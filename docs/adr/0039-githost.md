# 39. Git hosts: a provider-neutral `GitHost` trait, GitHub over GraphQL and REST, account-wide inboxes

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #103 (epic #101; PLAN §7.8). Serves #104 (poller and alerts), #105 (inbox UI), #106 (PR view), #107 (review actions), #108 (worktree on demand), #234 (walkthrough attached to the PR) and #257 (GitHub backend for review threads, ADR 0022). Tokens come from #102 (ADR 0038).

## Context

The PR Inbox needs a client for a code host. Three requirements shaped it:

- **More providers later.** The maintainer asked for a design where GitLab, Bitbucket or Gitea can be added without touching the shared code. GitHub is the only one implemented now.
- **Scale.** The maintainer has more than 100 open pull requests at work. Listing them must stay cheap, there must be no request per row, and rate limits must be respected and visible.
- **The inbox is account-wide.** Every change request the user is involved in, on every signed-in account, shows up, including ones in repositories that are not cloned or not open in Coqo. Mapping a change request to local code is a separate, optional step.

Mods are set aside for now (maintainer, 2026-11-29), so this is a plain Rust crate, not the `coqo.githost@1` service of PLAN §6. It can become that service once #32 lands.

## Decision

### A provider-neutral trait in `coqo-githost`

`crates/githost` (package `coqo-githost`) holds the `GitHost` trait, the model, and the GitHub implementation (`github` module). One `GitHost` is **one signed-in account on one `(provider, host)`**. The trait is `dyn`-compatible (methods return `BoxFuture`), `Send + Sync`, and every method takes `&self`, so the daemon holds `Arc<dyn GitHost>`.

**Names are concepts, not GitHub types.** `ChangeRequest` (a GitHub pull request, a GitLab merge request), `ChangeDetails`, `ReviewThread`, `ThreadComment`, `Review`, `Check`, `Comment` (in the conversation), `Account`, `TimelineItem`. GitHub's names (`PullRequestReviewThread`, `statusCheckRollup`, …) appear only inside `github/`.

**Ids.**
- Human ids are stable everywhere and never collide across accounts: `RepoRef { provider, host, owner, name }` and `ChangeRef { repo, number }`. The daemon can key its store on them. For GitLab, `owner` is the whole namespace path.
- Remote ids are opaque strings owned by the provider: `ThreadId`, `CommentId` and `ReviewId` (GitHub's GraphQL node ids). They are only passed back to the same host.
- Timestamps are Unix milliseconds, as in Coqo's protocol.

**Capabilities.** `GitHost::capabilities()` returns a `Capabilities` struct: pending reviews, verdicts, request-changes, resolvable threads, multi-line threads, file threads, suggestions, editing and deleting comments, checks, drafts, and batched search. The UI hides what a provider cannot do. A call to something unsupported returns `GitHostError::Unsupported` and never half-works.

**Provider extras.** Anything only one provider has goes in a `provider_data` JSON field (`ProviderData = serde_json::Value`) on `ChangeRequest`, `ChangeDetails`, `ReviewThread` and `ThreadComment`, never in the shared fields. Shared code must not read it. GitHub puts the pull request's `node_id` and `is_cross_repository` there.

**The methods.**

| Group | Method | What for |
|---|---|---|
| Meta | `provider()`, `capabilities()`, `rate_limit()`, `viewer()` | Which host; what it can do; the last known quota and backoff (no request); the `@me` login |
| Inbox | `search_changes(&[ChangeSearch])` | One page of each search, in one round trip. `ChangeQuery { filter: ReviewRequested / Authored / Assigned / Mentioned / Involved / Any, repo, state, terms }` |
| PR view | `change_details(&[ChangeRef])` | Many change requests' headers at once; a missing one is an `Err` in its slot |
| | `merge_base(repo, base, head)` | The diff's old side (memoised; commits never change) |
| | `files(change, after)` | Changed files with patches, paged |
| | `file_at(repo, path, sha)` | Raw bytes for the shared diff; `None` when absent |
| | `threads(change, after)` | Review threads with comments, path, line, side, start line and side, original lines, outdated, resolved, and the viewer's permissions |
| | `reviews(change, after)`, `pending_review(change)` | Reviews; the user's own pending review |
| | `checks(change, after)` | The head commit's check runs and statuses, plus the rollup |
| | `conversation(change, after)` | Comments plus a few timeline events: reviews, commits, force pushes, review requests, ready or draft, merged, closed, reopened |
| Writes | `start_review`, `add_thread`, `reply`, `edit_review_comment`, `delete_review_comment`, `set_thread_resolved`, `submit_review(Verdict)`, `discard_review`, `post_comment`, `edit_comment` | #107, #257 and #234. Suggestions are comment bodies: `suggestion(note, replacement)` builds the fenced block |
| Conveniences | `list_changes(query, after)`, `change(ref)` | Single-item wrappers over the batch methods |

Writes are never retried by the implementation, because a failed write may have gone through. Nothing posts on its own. Comments go into a pending review until `submit_review`. Only `reply` without a review, `post_comment`, and resolving or unresolving a thread take effect at once, and the docs say so.

### Inbox scope = accounts; local mapping = remotes

- **Which hosts:** the signed-in accounts that auth knows (`TokenSource::hosts()`, #102's Settings → Code hosts). `registry::HostRegistry::sync` opens a `GitHost` for each signed-in host and drops the ones signed out. Providers are never discovered from git remotes.
- **Which change requests:** account-scoped searches across every repository the account can see (GitHub: `search(type: ISSUE, query: "is:pr is:open review-requested:@me …")`).
- **Mapping to local code** is optional and separate. Every `ChangeRequest` carries `clone_urls { https, ssh }`. `remote::RemoteKey::parse` normalises a git remote URL into `host/owner/name`, and `RepoRef::remote_key()` gives the same key. It handles https or http, ssh, scp-like `git@host:owner/name`, userinfo, ports, `.git`, trailing slashes, case, Enterprise hosts, GitLab subgroups, and the SSH-over-443 hosts. #105 and #108 compare these keys against Coqo's projects and known clones.

### Auth through a `TokenSource` seam

`coqo-githost` never signs in and never stores a token. It asks a `TokenSource` for every request, keyed by `(provider id, host)`, and calls `rejected(provider, host)` on a 401. The seam in `src/auth.rs` is a re-export of `coqo-host-auth`'s trait (#102, [ADR 0038](0038-code-host-sign-in.md); #429): `token(provider, host) -> Result<Secret, AuthError>`, `hosts()`, `rejected()`, plus its `StaticTokens` fake for tests. The daemon's `DaemonContext::git_hosts` is a `HostRegistry` it syncs from its code-host service at start and on every sign-in change. A host's endpoints come from auth's `HostInfo.api_url` (`GitHubConfig::from_host_info`): GraphQL is next to the REST base.

### GitHub: GraphQL first, REST where GraphQL has no answer

- **GraphQL** (hand-written documents in `github/queries.rs`) for searches, details, threads, reviews, checks, the conversation and every write. One document can hold many aliased fields:
  - all the inbox's sections are **one request** (`s0: search(…) s1: search(…)`, up to 10 per document);
  - details of up to **20 change requests** go in one request (`c0: repository { pullRequest }`). Per-alias errors (`errors[].path[0]`) become per-slot results.
- **REST** only for what GraphQL lacks:
  - files with patches: `GET /repos/{o}/{r}/pulls/{n}/files`, 100 a page, with `Link` paging;
  - raw files: `GET /repos/{o}/{r}/contents/{path}?ref={sha}` with `application/vnd.github.raw+json`;
  - the merge base: `GET /repos/{o}/{r}/compare/{base}...{head}`, whose `merge_base_commit` is the diff's old side. `baseRefOid` is the base branch's tip, not the merge base.
- **Endpoints:** github.com uses `https://api.github.com/graphql` and `https://api.github.com`. Enterprise Server uses `https://<host>/api/graphql` and `https://<host>/api/v3`.
- **The list query is small.** For each row, it fetches the id, number, title, url, state, draft, author, times, line counts, head sha, review decision, the check rollup of the last commit, the first 10 review requests (users and teams), and the clone URLs. It asks for no bodies, labels or threads. The PR view asks for those per change request, and only when one is opened.
- The documents are **checked against GitHub's public schema**. The ignored test `dump_graphql` writes them out (`GITHOST_GRAPHQL_DUMP=<dir> cargo test -p coqo-githost -- --ignored dump_graphql`), and they validate with graphql-js against `https://docs.github.com/public/fpt/schema.docs.graphql`. All 20 passed when this was written. Re-run the check when a query changes; CI does not fetch the schema.

### Caching

- **ETags on REST.** Every REST `GET` remembers its `ETag` and sends `If-None-Match` the next time. A `304` answers from the cache, and GitHub does not count it against the rate limit. So reopening a PR's files, or polling an unchanged one, is free.
  - The cache holds 512 entries and 32 MiB, and entries over 4 MiB are not kept. The oldest entries go first.
  - It is cleared when the token changes, so one account never sees another's responses.
- **GraphQL has no ETags.** It is POST. PLAN §7.8's "GraphQL with ETags" was imprecise. GraphQL polling stays cheap through small, batched queries, and callers compare `updated_at` and `head_sha` to decide what to refetch.
- **Memoised forever:** merge bases (keyed by repository and two shas), pull request node ids (learnt from searches and details, so writes need no lookup), and the viewer.

### Rate limits and backoff

- Every response's `X-RateLimit-Limit/Remaining/Reset` and every query's `rateLimit { cost limit remaining resetAt }` update `RateLimitState`. It has a `Quota` for each of the `graphql` and `rest` buckets, `last_graphql_cost`, and `backoff_until`. The log gets a `debug` line per response and a `warn` line under 10 % left.
- **Primary limit:** a bucket at 0 remaining, a `403`/`429` with `x-ratelimit-remaining: 0`, or GraphQL's `RATE_LIMITED` blocks that bucket until its reset.
- **Secondary limit:** a `429`, a `Retry-After`, or a "secondary rate limit" message blocks the bucket for `Retry-After`. Without one, the block is 60 s, doubling each time it happens again, up to 15 min. A success resets the doubling.
- **Gateway errors (#768).** GitHub's gateway drops a request now and then with a `502`, `503` or `504`, and answers a GraphQL query it cannot finish in about 10 s with a `502`. A read (a REST `GET` or a GraphQL query, never a mutation) that fails fast that way is sent again twice, after 1 s and then 2 s. A slow one (over 5 s) is a query that was too big, so it is not sent again. Instead the caller asks for less: `search_changes` sends the searches of a failed batch one at a time, and a single search, like the PR view's threads, reviews, checks and conversation, asks for half the page (50, 25, 12, then 10) until GitHub answers. Callers already follow `next`, so they still get every item.
- While a bucket is blocked, requests to it **fail fast** with `RateLimited { kind, reset_at }` without touching the network. The other bucket keeps working. The implementation never sleeps out a rate limit; the caller (the poller) decides when to try again.

### Errors

`GitHostError` is typed:
- `Auth`: 401, or no token. Auth also hears `rejected()`.
- `Forbidden`: 403 that is not a rate limit, such as SAML SSO or a missing scope.
- `NotFound`: 404 or 410, GraphQL `NOT_FOUND`, or another host's `RepoRef`.
- `RateLimited { kind, reset_at }`.
- `Rejected`: 400, 409, 422, or a GraphQL validation error.
- `Server`: 5xx.
- `Network`: unreachable or timed out (30 s).
- `Protocol`: an unexpected body.
- `TooLarge`: over 32 MiB.
- `Unsupported`.

`is_transient()` is true for rate limits, server errors and network errors. Messages never contain a token. Redirects are followed only within the same origin, so a token never goes to another host, and only `https` is fetched outside tests.

### Scaling to 100+ change requests

Example: a refresh of four sections at 50 a page.

- **One inbox refresh** is one GraphQL request for every section's first page.
  - GitHub costs a search alias about 1 + 2 × page size nested requests (review requests and last commit), divided by 100. That is about 4 points for four sections at 50, or about 8 at 100.
  - Each further 100 in a section is one more request.
  - Nothing is fetched per row.
- **Polling every 60 s** costs about 240 to 480 points an hour of the 5 000.
- **After a refresh,** the poller compares each row's `updated_at` and `head_sha` with what it stored. It fetches details only for the changed ones, 20 per request.
- **Opening one PR** costs:
  - one request each for details, threads, conversation and checks;
  - one REST request per 100 files, a free `304` on reopen;
  - raw files lazily, per file shown, each with ETags;
  - one merge-base request, memoised.

### How another provider fits

A GitLab implementation would be a `gitlab` module (or crate) implementing `GitHost`, with `Capabilities` set to what GitLab offers. Nothing in the shared model changes. A sketch of the mapping (GitLab REST v4 unless marked GraphQL):

| `GitHost` | GitLab |
|---|---|
| `search_changes` | `GET /merge_requests?scope=all&reviewer_username=@me / author_username / assignee_id / my_reaction_emoji…` (one request per section; `batched_search: false`), or GraphQL `currentUser { reviewRequestedMergeRequests assignedMergeRequests authoredMergeRequests }` in one request |
| `change_details` | `GET /projects/:id/merge_requests/:iid` (GraphQL `project { mergeRequest }` aliased for batches) |
| `merge_base` | `diff_refs.base_sha` of the merge request, or `GET /projects/:id/repository/merge_base` |
| `files` | `GET /projects/:id/merge_requests/:iid/diffs` (paged) |
| `file_at` | `GET /projects/:id/repository/files/:path/raw?ref=:sha` |
| `threads` | `GET /projects/:id/merge_requests/:iid/discussions` (diff notes carry `position { old_line, new_line, line_range }`, `resolvable`, `resolved`) |
| `reviews` | `GET …/approvals` (approvals only; no per-review summaries) |
| `checks` | `GET /projects/:id/pipelines/:pipeline_id/jobs` for the head pipeline, plus commit statuses |
| `conversation` | `GET …/notes` (non-diff notes, system notes for events) |
| `pending_review`, `start_review`, `submit_review`, `discard_review` | GitLab's draft notes: `POST …/draft_notes`, `POST …/draft_notes/bulk_publish`; a verdict is a separate approve (`POST …/approve`); older GitLab versions have no request-changes (`request_changes: false` there) |
| `add_thread`, `reply` | `POST …/discussions` with a `position`; `POST …/discussions/:id/notes` (or draft notes while pending) |
| `edit_review_comment`, `delete_review_comment` | `PUT` / `DELETE …/discussions/:id/notes/:note_id` |
| `set_thread_resolved` | `PUT …/discussions/:id?resolved=true/false` |
| `post_comment`, `edit_comment` | `POST` / `PUT …/notes` |
| `viewer` | `GET /user` |
| Rate limits | `RateLimit-*` headers into the same `RateLimitState` |

## Consequences

- #104 (poller) polls `HostRegistry::all()`, one `search_changes` call per host per tick, and reads `rate_limit()` for its log and pacing. On `RateLimited`, it waits until `reset_at`.
- #105 (inbox UI) gets everything a row on board 5 shows from `ChangeRequest`:
  - repo and number, title, the time since `updated_at`, author, checks, `+additions −deletions`;
  - the team or user in `review_requests`, and the review decision;
  - the section counts from `Page::total`.

  The mention snippet ("can you confirm…") is not in the list. It needs the conversation, fetched when the row is opened, or the notifications API (see the note below).
- #106 builds the shared diff from `files` (patches), `merge_base` and `file_at` (old side at the merge base, new side at `head_sha`). It maps `threads` onto lines with `side`, `line` and `start_line`, and shows outdated threads on the file.
- #107 and #257 use the writes:
  - `ThreadSubject::File` maps to `subjectType: FILE`;
  - `DiffSide` maps to `LEFT`/`RIGHT`;
  - a pending comment is `add_thread` or `reply` with the review id.

  #257's remote ids are `ThreadId`, `CommentId` and `ReviewId`.
- #234 posts and updates its single walkthrough comment with `post_comment` and `edit_comment`, and finds it again through `conversation`.
- **A note for #104:** GitHub's REST notifications (`GET /notifications`, with `Last-Modified` and `X-Poll-Interval`, where a `304` is free) are a cheaper "did anything change" signal than a search. They are not in the trait yet. Add them if the poller wants them; GitLab has todos as the equivalent.
- Not done here: no poller, no UI, no protocol routes (#104/#105), no checkout (#108), no GitLab.

## The inbox poller (#104)

Added with #104. It follows the consequences above; this section records how.

- **Where:** `crates/coqod/src/inbox` (the service, `inbox/*` routes, the `inbox/changes` topic), with the protocol types in `coqo-protocol` (`methods::inbox`). It polls the hosts of `DaemonContext::git_hosts`, the registry `codehosts/*` keeps in step with sign-ins. The accounts come from `TokenSource::hosts()`: a signed-out one is listed as `signed_out` and never polled, and a sign-in change wakes the poller, so the account states update at once.
- **Requests per tick, per account:**
  - one `search_changes` with the four sections (review requested, assigned, authored, mentioned), at 50 a page;
  - then one more request, of its own, for change requests the user has reviewed (`ChangeFilter::ReviewedByMe`; GitHub: `reviewed-by:@me -author:@me`), first page only. GitHub clears a review request when the review is submitted, so a change request that got commits afterwards would otherwise leave every section. Those whose head commit differs from the commit of the user's latest review (`ChangeRequest::needs_re_review`) join the review-requested section, with `InboxRow.re_review` set. Only this search asks for `viewerLatestReview`. In 0.7.2 it rode in the sections' request, with that field on every row, and GitHub answered large accounts with a 502; so the sections never depend on it, and when it fails the last poll's re-review rows are kept;
  - one more call per further page of a long section (all the sections' next pages batched together), up to 300 rows a section;
  - one `change_details` call for the rows whose `updated_at` or `head_sha` changed since their details were fetched (GitHub: 20 a request). Details give the head branch, for the worktree match.
  - The user's login is asked once (`viewer`), when auth did not know it.
- **The list query grew three counts** (`ChangeRequest::check_counts` and `ChangeRequest::activity`, both optional for providers that cannot count): the rollup's check-run and status counts by state, and `comments(last: 1)` and `reviews(last: 1)` with their `totalCount` and newest author (and verdict). That is what an inbox row's "2 of 14 failing" shows and how the poller sees a new comment, review or verdict without listing them. It adds roughly two nested requests per row, about 1 point per section of 50. The documents still validate against GitHub's public schema (all 20).
- **Pacing:** `inbox.poll_interval_s` (15–3600, default 60). While a client is attached and has sent `inbox/focus { focused: true }`, a third of it (at least 15 s). Once the daemon's idle phase has stopped services, five times it. Before each poll the poller reads `rate_limit()`: during a backoff, or with less left than twice the last poll's cost or a twentieth of the quota (kept for the PR view), it waits until the reset and reports `rate_limited { resetAt }`. A `RateLimited` error waits until its `reset_at`. Server and network errors back off: the interval, then twice it, four times it, up to 15 minutes. `poll_due()` polls what is due and returns when the next poll is; it never sleeps, so tests drive it with a manual clock. The loop waits at least a second, so nothing can make it spin.
- **Store:** global migration 20. `inbox_accounts` keeps each account's last snapshot as JSON: the rows, deduplicated by `ChangeRef` (each lists its sections), with the details fetched for them. `inbox_read` keeps when the user last opened each change request (the `updated_at` they saw). An account's first sync marks every row read; read marks of change requests that left the inbox are dropped.
- **Local mapping:** from the workspaces' roots: each root's repository (git common directory, ADR 0028), its remotes read from its `config` and normalised with `RemoteKey`, and the repository's worktrees with the branch each has checked out (read from the files, no `git` runs). A row's `local` lists the workspaces with a clone of its repository (the main worktree's first) and the worktree on its head branch; a fork's head branch counts only where the fork is a remote. A worktree made outside Coqo has no `workspace` yet. It is rebuilt on `workspace/events` and on every poll, so a branch switched outside Coqo shows within a poll. `include` and `insteadOf` in the git config are not followed.
- **Alerts:** four core sources, so each can be muted: `inbox.review_requested` (needs you; resolved when the change request leaves the section), `inbox.ci_failed` (error, on a change request you authored; resolved when the checks stop failing), `inbox.verdict` (approved: done; changes requested: needs you) and `inbox.activity` (info: someone else commented or reviewed). Each compares a row with the previous snapshot of the same account, so nothing fires on an account's first sync, and a change request in several sections raises one alert. Each source has one alert per change request; a new event of the same kind is a new occurrence. The target is `AlertTarget::ChangeRequest { id }`. Bots' and the user's own comments and reviews do not alert.
- **Not done:** the notifications API as a cheaper "did anything change" signal; saved searches; GitLab.

## Local worktrees (#108)

Added with #108: a worktree per change request, **on demand** (the maintainer decision of 2026-11-29: "I may have over 100 PRs at work"). Opening, listing and reviewing never touch git.

- **Provider-neutral fetch.** `GitHost::head_refspec(&ChangeRef) -> Option<String>` names the ref the host keeps for a change's head (GitHub: `refs/pull/<n>/head`; GitLab would say `refs/merge-requests/<n>/head`). Default `None`; `None` makes `prs/checkout` fail with `UNSUPPORTED`. The daemon never spells a ref. The head ref also exists when the head branch lives in a fork or was deleted.
- **Routes** (`methods::pr_worktree`, `crates/coqod/src/pr_worktree.rs`): `prs/checkout { id, reason? } -> { worktree: { workspace, path, branch }, created }` (idempotent), `prs/localState { id }` (`none | ready | behind | dirty`), `prs/updateWorktree { id }`, and the live topic `prs/progress` ("Checking out #123 locally…", then done, failed, updated or removed). Error codes in the git range: `1608 PR_NOT_CLONED` (data: the `RepoRef`; the UI offers "Clone owner/repo…", #105), `1609 PR_WORKTREE_BUSY` (data: `{ dirty, agentRunning, unsavedBuffers }`), `1610 PR_NO_WORKTREE`. The inbox row's `local.worktree.state` carries the same state for the worktree Coqo made.
- **Which clone:** the inbox's local mapping (the first workspace root whose repository has a remote of the change's repository). The fetch uses the remote that matches (`origin` first). A clone with only a fork's remote is "not cloned" for this purpose.
- **Fetch and branch.** The head is fetched through the user's own `git` (ADR 0034: no prompts, redacted URLs, forced, no tags) into `refs/remotes/coqo-pr/<remote>/<n>`. That is a remote-tracking ref, not a branch: no workspace's branch changes, and the PR's commits count as pushed to git's `worktree remove` check, so cleanup does not mistake them for local work. The worktree is `git worktree add -b pr/<n>-<slug> <path> <sha>`, with the slug from the title (40 characters at most). A leftover branch from an earlier checkout is fast-forwarded to the head.
- **Where.** `<data>/pr-worktrees/<owner>-<name>-<n>-<hash of the change key>`, with `index.json` beside the folders (a file, not a `coqo.db` migration). Never inside the user's repository. The worktree is opened as a workspace named `#<n> <title>`, so it is in the project's worktree list (#92) and removable there (#399); a folder removed by hand is forgotten at the next upkeep.
- **State.** `dirty` (uncommitted changes, or commits only the worktree has) beats `behind` (the inbox's polled head is a commit the worktree does not contain) beats `ready`. Computed after each poll and after each checkout, update and removal, and on `prs/localState`; published to the inbox rows.
- **Update** is never automatic. It is refused (`1609`) with uncommitted work, a running agent session (in a workspace on it, or with its cwd or tool calls there) or a buffer with unsaved edits; otherwise it fetches and `git merge --ff-only`s.
- **Cleanup** runs after every poll. A change request in the open list resets its worktree's clock. One that is not is asked for its details (a few worktrees, so a few calls, once); when not open it is noted as ended at that moment, and after `inbox.worktree_grace_h` (default 24) the worktree is removed with git's own safe removal: never forced, never unlocking, only when clean, with no agent running in it and no unsaved buffers. Otherwise it stays and shows as `dirty`. The grace period runs from when Coqo first saw it ended, not from the host's timestamp, so a worktree made for an old merged PR is not removed straight away.
- **Walkthroughs (#109):** a PR walkthrough is generated and played in this worktree (`reason: walkthrough`); a walkthrough published in it is linked to its change request through `PrIndex` (ADR 0020, *PR walkthroughs*).
- **Not done:** a GitLab `head_refspec`; checking out a PR whose clone is only a fork's; removing the `coqo-pr` refs and leftover `pr/*` branches (a removed worktree keeps its branch, as `git/removeWorktree` does).

## The PR view (#106)

Added with #106. The daemon reads one change request for the UI's PR view; the UI shows it in the shared diff.

- **Routes** (`crates/coqod/src/pr_view`, daemon token, types in `coqo-protocol` `methods::prs`). Each is answered by the host of the account for the `ChangeRef`'s (provider, host), from `DaemonContext::git_hosts`:
  - `prs/get {id}`: details, checks (when `Capabilities::checks`), submitted reviews (pending ones are left out), the merge base and the host's capabilities. One `change_details` and one `merge_base`, then checks and reviews in parallel.
  - `prs/files {id}`: the changed files without contents (every page, up to 3000, GitHub's limit).
  - `prs/file {id, path, side: base|head}`: one side's raw text. `base` is the file at the merge base, `head` at the head commit, both read from the base repository (a fork's head commit is reachable there). It answers `missing`, `text`, `binary` (a NUL byte or invalid UTF-8) or `tooLarge` (over 4 MiB). The commits are remembered from the last `prs/get`; without one they are fetched first. Repeated reads are conditional through githost's ETag cache.
  - `prs/threads {id}` and `prs/conversation {id}`: every page, up to `MAX_PAGES` (10), with `truncated` past that.
- **Errors** map to codes: signed out 2510, auth failed 2511, forbidden or SAML 2512 (the host's message is kept), rate limited 2513 with `{resetAt}`, not found 2514, rejected or too large 2515, server or network 2505 (`CODE_HOST_UNREACHABLE`), unsupported 1106.
- **Lazy, read-only, nothing local:** opening a PR makes no worktree, switches no branch and runs no `git`. File contents are read only for the file the view shows: a 150-file pull request costs one `prs/files` and two `prs/file` per file looked at. Writing (replies, resolving, a pending review) is #107; a worktree per PR is #108.
- **The diff is computed in the UI**, from the two sides, like the skeleton's: every line of both is there, so a thread on any line of the head or the merge base finds its row and every fold can open. The patch GitHub sends per file is not used: it is missing for large files and has only three lines of context.
- **Viewed marks** of a lazy source are keyed by a fingerprint of the file's path, counts and the head commit (`SourceFile::hash`), because the content hash is known only after the file is read.

## Review threads on the host (#257)

Added with #257: a change request's review threads use the unified thread model of ADR 0022 (`Thread`, `threads/*`, `threads/changes`), so the PR view and later features (#107's review, #110's AI drafts) work on one model. The backend is provider-neutral: it talks to the `GitHost` trait through `DaemonContext::git_hosts`. Only githost's GitHub implementation knows GitHub's mutations.

- **Model decisions.**
  - `Backend::Host` replaces the unused `Backend::Github`, and `Author::Host { provider, login }` replaces `Author::Github { login }`, so GitLab threads need no new variants. The provider is also in the thread's change request.
  - The viewer's own comments are `Author::User`, so the rules of ADR 0022 (only the user's comments are pending, editable, deletable) hold unchanged.
  - A host thread carries `Thread::host` (`HostThread`): the change request, the host's opaque thread id, `outdated`, `resolved_by`, `can_reply`, `can_resolve`, the first comment's diff hunk, and `comments_truncated`.
  - **Scope, not workspace.** A change request may not be cloned, so its threads are not in a workspace. Their `workspace` is the change request's scope, `change:<provider>:<host>/<owner>/<name>#<n>` (`threads::change_scope`). No workspace has such an id, so `threads/changes { workspace: <scope> }` follows one change request. `threads/create`, `review/discard` and `review/send` refuse a scope.
  - **The host anchors them.** `anchor.side` is `old` (`DiffSide::Left`, GitHub `LEFT`) or `new` (`Right`, `RIGHT`). `anchor.lines` is `start_line`–`line` (`startLine`/`line`), absent for a file thread (`ThreadSubject::File`, `subjectType: FILE`). There is no fingerprint (`code` is absent). `resolution` is `exact`, or `orphaned` for an outdated thread (`isOutdated`, or a line thread the host no longer places), whose lines are the original ones; the UI shows it on the file with its hunk. `version` is the commit the host placed it at (informational).
- **Storage:** global migration 21 (append-only) adds `review_threads.remote_id` (the host's thread id), `review_threads.remote` (the `HostThread` JSON), `review_comments.remote_id` (the host's comment id) and an index on `(workspace, remote_id)`. The `workspace` column holds the scope: the change request a thread belongs to.
- **The host is the record.** A write goes to the host first; the store then takes what the host answered, with its ids. A refused write changes nothing locally. `HostBackend::mirror` is a no-op, because there is nothing left to mirror.
- **Import** (`prs/threads`, now the thread service's): every page of `threads` (up to `MAX_PAGES`) and the viewer's login. Each host thread is matched to its row by remote id and comment by comment, so Coqo's thread and comment ids are stable across imports and restarts. New ones are added, changed ones updated (body, edit time, pending, resolved, outdated, permissions), and ones gone from the host removed (unless the listing was truncated). A sync that changes nothing publishes nothing and takes no seq.
- **Kept in step with the poller** (`threads::host::follow_inbox`): after each poll, the change requests whose threads were imported and whose inbox row's `updated_at` is newer than their last sync are imported again, at most 10 a poll. A change request never opened is never read.
- **Writes, and nothing posts before submit.**

  | Route | `GitHost` | GitHub |
  |---|---|---|
  | `prs/createThread { id, path, side, lines?, body }` | `pending_review`, else `start_review`; then `add_thread(review, …)` | `addPullRequestReview`, `addPullRequestReviewThread` |
  | `threads/reply` | `reply(thread, Some(review), body)` | `addPullRequestReviewThreadReply` with the review |
  | `threads/editComment`, `threads/deleteComment` | `edit_review_comment`, `delete_review_comment` | `updatePullRequestReviewComment`, `deletePullRequestReviewComment` |
  | `threads/resolve`, `threads/reopen` | `set_thread_resolved` | `resolveReviewThread`, `unresolveReviewThread` |

  - Every new comment goes into the user's pending review. A reply is pending even when `pending: false` is asked. Only comments still in the pending review can be edited or deleted from Coqo; a posted one is refused (`INVALID_PARAMS`) without a request. A host without pending reviews is refused (`UNSUPPORTED`) rather than posting at once.
  - The pending review's id is remembered per scope in memory and found again with `pending_review` after a restart (the host keeps it). It is forgotten after a failed write, in case the review was submitted or discarded elsewhere.
  - Resolving and reopening are the one exception: hosts apply them at once. They need `Capabilities::resolvable_threads` and the thread's `can_resolve`.
  - The tests run against the scripted `MockHost` (`pr_view::testing`). It now acts on writes like a host: one pending review per change request, pending comments, submitting and discarding. It logs every call, and `Call::is_visible_write` tells reads and pending-review mutations from everything others can see.
- Submitting, discarding and the PR view's write UI were added by #107 (below).

## The review (#107)

- **`prs/submitReview { id, verdict, body? }`** (`PrVerdict`: `comment`, `approve`, `request_changes`) posts the user's pending review: `pending_review` (or `start_review` for an approval with no comments), then `submit_review(review, verdict, body)` (GitHub's `submitPullRequestReview`).
  - **It is the only route that posts review comments,** and the UI calls it only when the user clicks **Submit to GitHub**.
  - A verdict the host lacks is `UNSUPPORTED` (`review_verdicts`, `request_changes`).
  - Comment or Request changes with nothing pending and no summary is refused (`INVALID_PARAMS`) before any request.
  - The answer is the submitted `PrReview` and the threads read again (the comments are posted now).
  - The pending review's id is forgotten. The account's inbox is polled again (`inbox/refresh` for its provider and host), so the row shows the review.
- **`prs/discardReview { id }`** deletes the pending review and its comments on the host (`deletePullRequestReview`), then reads the threads again. Threads whose only comment was pending go with it. With nothing pending, it does nothing.
- **Suggestions:** `prs/createThread` takes `suggestion` (the replacement for the lines of the head). The daemon writes the body with `coqo_githost::suggestion(note, replacement)`, the host's ```` ```suggestion ```` block, fenced longer than any fence in the replacement. Only on `side: new` lines, and only with `Capabilities::suggestions`.
- **`prs/get`** fills `viewer` (the account's login, cached by githost). The UI compares it with the author to hide Approve and Request changes on the user's own change request. GitHub refuses both there.
- **Survives a restart:** the pending review lives on the host. `prs/threads` lists its comments again (pending), and the first write or submit finds the review with `pending_review` instead of starting another.
- **How "nothing posts before submit" is tested:**
  - Against `MockHost`'s call log (`Call::is_visible_write`): threads, replies, edits and deletions touch only the pending review, and a submit is the single visible write, with its verdict and body.
  - Against the UI's `StaticBackend` write log (`PrWrite::posts`): every click short of Submit writes only to the pending review.
- The UI is in [the design note](../design/pr-inbox.md#your-review-107).
- **AI review drafts (#110)** were accepted into the same pending review; deferred (#614), see the next section.

## Opening a change request (#755)

Coqo opens a change request from the branch a workspace root is on (a worktree branched from `main`, typically). The daemon does the host side; the Git pane's button and form, with an agent-drafted description, are #756.

- **`GitHost::create_change(repo, NewChange { base, head, title, body, draft })`**, behind `Capabilities::create_changes`; `Unsupported` by default. GitHub: `repository(owner, name) { id }`, then the `createPullRequest` mutation. It returns the new change request's summary (its node id is remembered, so a review needs no lookup). An open change request for the same head is GitHub's refusal, `Rejected` with its message. A write, never retried.
- **`prs/target { workspace, root, base? }`** says where a change request from the root's branch would go (`PrTarget`), from the clone's own state and one search on the host; it fetches and pushes nothing:
  - **The remote** is the one `git/push` would push to (`branch.<name>.pushRemote`, `remote.pushDefault`, `branch.<name>.remote`, the upstream's remote; without an upstream, the default remote), and **the head** is the branch's name there (`@{push}`, else the local name). Both come from `coqo_git::Repo::push_target`, which shares the remote choice with `push`.
  - **The account:** the remote's URL normalised (`RemoteKey`) names the host; the signed-in account for it answers. No account is `CODE_HOST_SIGNED_OUT`; a remote that is a local path, or a host Coqo can't create on, is `UNSUPPORTED`. The URL is never returned (it may hold credentials).
  - **The base:** the one asked for, else the remote's default branch (`refs/remotes/<remote>/HEAD`, which `git clone` sets), else `main` or `master` if the remote has it. `baseRev` (`origin/main`), the merge base with `HEAD` and the commits ahead come from the remote-tracking ref, so a stale local `main` doesn't skew them. `git/log { hide: [mergeBase] }` lists the branch's own commits (the new `hide`, `git log revs ^hide`, through gix's `with_hidden`).
  - **`pushed`** is the remote-tracking ref of the head at `HEAD`; `remoteSha` is where it is.
  - **`existing`:** a search in the repository for `head:<head> base:<base>`, open, then each hit's details (at most five): only one whose head branch is in this repository (`head_repo` none, so not a fork's branch of the same name) and whose base matches counts. A rate limit or a network error leaves it out rather than failing the answer; a rejected sign-in fails it.
- **`prs/create { workspace, root, base, title, body, draft }`** works the repository and head out again rather than trust the UI. It refuses (`INVALID_PARAMS`) a blank title, a branch the remote doesn't have or doesn't have at `HEAD` ("push it first"), and a base that is the head. `draft` is dropped where the host has no drafts. It returns the id (from the host's answer, so in the host's own case) and the URL.
- **Pushing is the UI's:** `git/push` first when `pushed` is false, with the user's own git and credentials (ADR 0034).
- **Not yet:** forks (a branch pushed to one repository, the change request in another), reviewers, labels and templates.
- Tested in `coqo-githost` against the fake GitHub (the two requests and their variables, the refusal, another host's repository), in `coqo-git` (`push_target`, `merge_base`, `count_commits`, `log` with `hide`), and in coqod (`pr_create/tests.rs`: a clone whose GitHub `origin` is rewritten by `insteadOf` to a bare repository, so pushes work offline, against `MockHost`).

## AI review drafts (#110)

> **Deferred (#614).** The AI review tab, `review.skill`, `prs/reviewSession`, `prs/proposeDrafts` and the other `prs/*Draft*` routes, the `propose_review_comments` tool and the drafts table (dropped by global migration 24) were removed: the review-skill setup was too loose and its empty state did not fit Coqo. Git history keeps the design below for a later redesign; nothing in it is current.

The PR view's **AI review** tab runs a review skill the user chose on the change request, and the skill's findings come back as **drafts**: comments only the user sees, until they add them to their review. Nothing is posted, accepted or written to the host by the agent.

- **The skill:** the setting `review.skill` (ADR 0032, section *AI review*): the name of a Claude Code skill the user has, or the path of a `SKILL.md`; empty means none is chosen. It is resolved for the repository's **clone** workspace (the inbox row's first local project), never for the pull request's worktree, whose `.coqo/settings.toml` is the pull request's own and could otherwise pick what reviews it. With none chosen, the tab says how to choose one: type a name, or pick one of the review skills the user's agent reported in its open sessions (`sessions/get`'s ACP `available_commands`, those that say "review"). Coqo never reads `~/.claude` to list skills. **Run Coqo's default review** runs a built-in prompt instead.
- **Running it:** `prs/checkout { reason: "review" }` (#108; brought up to the head when behind), a session with the user's own agent in the worktree (`sessions/create`), `prs/reviewSession { id, session, skill? }` (coqod remembers what the session reviews, and with which skill, for the cards), then a prompt: use the skill on the pull request, the change is `git diff <merge base> <head>`, report every finding through `propose_review_comments` and only that way, post nothing, do not call the host, do not edit files. The tab shows the session's dot, state and status line, and **Open chat**.
- **The tool,** `propose_review_comments` (a core bridge tool, `crates/mcp/src/tools/ai_review.rs`, ADR 0014): `{ comments: [{ path, side?: "new"|"old", start_line?, end_line?, title, body, suggestion?, severity?: "blocking"|"important"|"suggestion"|"nit" }] }`, 1 to 50 per call. Paths are relative to the repository root (absolute ones inside the worktree are made relative). Its description says these are drafts the user reviews and nothing is posted. It calls `prs/proposeDrafts { workspace, session, drafts }`, which a session token may call for its own workspace and session only (`Access::check`).
- **Which change request:** the session's workspace must be a pull request's worktree (`PrIndex::change_of`), else `NOT_A_PR_WORKTREE` (1611). An agent in any other workspace cannot draft.
- **Anchors are checked against the pull request's diff** (`prs/proposeDrafts` reads the files with their patches, `GitHost::files`): the file must be one of the changed files (a renamed file's old path on side `old`); lines must lie within one hunk on that side (the patch's `@@ -a,b +c,d @@` headers), at most `MAX_THREAD_LINES`; a removed file takes no `new` side, an added one no `old`; a multi-line range, a file comment and a suggestion each need the host's capability (`multi_line_threads`, `file_threads`, `suggestions`), and a suggestion only on `new` lines. A draft that fails comes back in `rejected` with the reason (it says where the hunks are), so the agent can fix and resend only those. Empty titles or bodies, and more than 200 drafts for a change request, are refused. A draft identical to an open one at the same head (path, side, lines, title) is not stored twice.
- **The store:** coqod's global database, `ai_review_drafts` (global migration 22), keyed by the change request's thread scope (`change:<provider>:<host>/<owner>/<repo>#<n>`) with the head SHA it was made at, its anchor, text, severity, skill, session and state (`open` or `accepted`, with the thread it became). **Never on the host.** `prs/drafts { id }` lists them with `outdated` set when the host's head moved since; `prs/draftChanges` is the live topic (`added`, `accepted`, `discarded`).
- **Accepting:** `prs/acceptDraft { draft, edit? }` makes exactly one pending thread through #107's path (`ThreadService::create_host_thread`: the pending review, else a new one), with the body `**<title>** <body>` and the suggestion, or the user's edited text (`edit: { body, suggestion? }`). An accepted or outdated draft is refused (`DRAFT_NOT_ACCEPTABLE`, 1805), and a second accept of the same draft while one is in flight too, so a double click makes one thread. The draft is marked accepted with its thread id, which is how the UI marks the thread "from AI draft" and counts it apart in the footer. Severity and skill are never posted. `prs/discardDraft { draft }` deletes it (`UNKNOWN_DRAFT`, 1804, if it is gone).
- **Never posted, never accepted by itself:** only `prs/acceptDraft` writes, and only to the pending review; only `prs/submitReview` posts, on the user's click (see the previous section). The UI calls `prs/acceptDraft` only from **Add to my review** (or the composer opened by **Edit**). Tested:
  - in coqod (`ai_review/tests.rs`, over `MockHost`'s call log): proposing makes only reads (no `PendingReview`, `StartReview`, `AddThread` or visible write), across a restart; accepting makes exactly one `AddThread`, pending, and a second accept none; discarding and an outdated draft write nothing; the anchor checks; a session outside a pull request's worktree is refused;
  - through the bridge (`mcp_tools/bridge_tests.rs`): the tool outside a pull request's worktree says so;
  - in the UI against the in-process daemon (`pr_view/ai_review_tests.rs`): the run checks out for `review`, starts the session in the worktree and prompts with the skill and the tool; the agent's draft shows; nothing reaches the host until **Add to my review**, which makes one `AddThread` and no visible write;
  - in the UI against `StaticBackend` (`pr_view/tests.rs`, `drafts`): the card, accept, edit, discard, outdated, the tab's count and the footer's wording, the guidance without a skill.
- The UI is in [the design note](../design/pr-inbox.md#ai-review-110).

## Alternatives considered

- **One query per section, or per pull request.** Simpler, but N+1 requests and N times the points. Aliased batches cost the same points in one round trip.
- **REST only.** Thread positions, resolve and unresolve, and pending reviews are GraphQL-only or awkward in REST. Search over REST has its own 30-a-minute limit.
- **GraphQL only.** GraphQL has no patches, no raw file contents (blobs are text only and capped) and no merge base.
- **`async fn` in the trait.** Not `dyn`-compatible today, and the daemon needs `Arc<dyn GitHost>` per account. `BoxFuture` matches the rest of the workspace (`ThreadBackend`, `TokenSource`).
- **Providers detected from git remotes.** Rejected by the maintainer: the inbox must show change requests in repositories that are not cloned.
