# PR Inbox

This doc covers the list of open pull requests that involve the user, across every signed-in code host account (PLAN §7.8, design board 5, issue #105). The UI side is in `crates/coqo/src/inbox/`. `mod.rs` holds the `Inbox` global (the daemon's snapshot, focus and clones) and the pure rules (filters, sections, local actions). `view.rs` holds the tab. The daemon polls the hosts and serves `inbox/get`, `inbox/refresh`, `inbox/focus`, `inbox/markRead` and the resumable `inbox/changes` topic (#104). Signing in lives in Settings → Code hosts (#102). The PR view itself (board 5's right-hand side) is #106.

![The inbox with two accounts, one rate limited, dark](screenshots/inbox-dark.png)

## Opening it

- **Rail button:** a 42 px button with Lucide's `git-pull-request` icon, above the agents overview button. It is lit (the current workspace's raised surface) while the inbox is the shown tab of a tab group.
- **Badge:** the number of pull requests in *Review requested*, in a `sand` badge at the top right, the same as the workspace buttons' waiting badge. "99+" above 99. There is no badge at zero. The tooltip reads "Pull requests · 3 reviews requested".
- **Command:** "Show pull requests" (`inbox.show`) in the palette. It has no default key.
- The inbox is a tab of kind `inbox`, keyed `inbox`, so a window has at most one. Showing it again brings that tab forward. It is restored with the layout.
- **Alerts:** clicking an inbox alert (`AlertTarget::ChangeRequest`) shows the inbox, clears any filter that hides the row, selects the row and scrolls it into view.

## Layout

The tab is one column, at most 760 px wide, padded 14 px, gap 12 px. Board 5 puts this list in a narrow left column next to the PR view. Until #106 adds that view, the list gets the whole tab, and the cap keeps lines readable.

- **Header:** the PR icon in `sage` (20 px), "Pull requests" (15 px, semibold), and a refresh icon button on the right. While a refresh is running, the button shows a spinner.
  - With one account, the header names it on the right ("@you · github.com", `text_xs`, `text_subtle`), like board 5's "via gh · github.com".
  - With several, a row of chips sits under the header: "All accounts", then one chip per account. An account that isn't polled normally has a dot: `sand` when it is rate limited, `rose` when it is signed out or failing. Choosing an account narrows the list and the notes to that account.
- **Notes:** one card per account that isn't polled normally, on `surface`, radius 12, `text_sm`, `text_muted`:
  - **Signed out:** a sign-in icon in `sand`, "Not signed in to {host}.", and a "Sign in from Settings" link (`blue`). The link opens Settings at Code hosts.
  - **Rate limited:** an alert icon in `sand`, "{host} is rate limited. The inbox refreshes again in 12 min." The time is relative and redraws every minute.
  - **Failing:** an alert icon in `rose`, "Couldn't refresh {host}: {message}", and a "Try again" link that refreshes that account.
- **Filter field:** "Filter by repo, author, title" on `ground` with a `border` hairline, radius 12 (board 5). Every word must appear, in any case, in "owner/name #n title author".
- **Filter chips** (`text_xs`, radius 9): a hairline when off, raised and semibold when on.
  - **All repositories ⌄** opens a menu of the repositories in the inbox, each with its count.
  - **Ready** and **Drafts**, only when an account's host has drafts.
  - **CI failing**, only when an account's host reports checks.
  - **Waiting on me:** the reviews asked of the user, and the user's own pull requests with changes requested or failing checks.
- **Sections:** *Review requested*, *Assigned*, *Yours* and *Mentioned*, in that order. Each has a label in 11 px semibold capitals with .08em tracking in `text_subtle` (board 5): "REVIEW REQUESTED · 3". A pull request in several sections is listed once, in the first. Empty sections are left out. When the host had more than the daemon fetched, the count reads "· 50+".
- **Rows** are cards with radius 14, padding 12, gap 5, and three lines:
  1. "owner/name #482" on the left and the age ("8h") on the right, `text_xs`, `text_muted`.
  2. The title, semibold. An unread row starts with a 7 px `blue` dot. A draft gets a small "DRAFT" chip on `surface_strong`.
  3. The facts, `text_xs`:
     - the author, or "team: payments" when a team's review is asked;
     - the checks: "✓ checks" in `green`, "◌ checks running" in `blue`, or "✕ 2 of 14 checks failed" in `rose`;
     - for the user's own pull requests, the review: "approved" in `green`, "changes requested" in `sand`, or "waiting for review" in `text_muted`;
     - "+96 −3";
     - on the right, the local action as a `blue` link.
  - **Hover** shows `surface`. **Selected** shows `surface_selected` with a hairline of `surface_selected` mixed 35 % toward `sage`, which is board 5's green inset ring in either appearance.
- **Virtualised:** the rows are a GPUI `list`, so only the rows on screen are laid out. 300 rows scroll as smoothly as 10. The list keeps its scroll position when the snapshot changes.

## Long text in a row

A row never lets its text run into the local action (**Open project**, **Open worktree**, **Clone…**): the repository and the title are cut with an ellipsis and carry the whole text in a tooltip, and the last line wraps, so its facts (author or teams, checks, size, review) take as many lines as they need and the action keeps its own room at the end of a line, or on a line of its own in a narrow window (#552).

## Opening a row

- Clicking a row selects it, marks it read (`inbox/markRead`, and the dot goes at once) and opens its [PR view](#the-pr-view) beside the inbox. An inbox alert does the same: it reveals the row and opens the view.

## The local action

What the link on a row says depends on where its code is on this machine (`row.local`, which the daemon matches against the workspaces):

- **Open worktree:** a worktree has the pull request's branch checked out. If it is a workspace, the window switches to it; if another window shows it, that window comes forward. A worktree made outside Coqo opens as a new workspace.
- **Open project:** the repository is a root of a workspace, but not on this branch. The window switches to that workspace.
- **Clone owner/repo…:** the repository isn't on this machine. A folder picker ("Clone owner/repo here") asks for the parent folder. Then `git/clone` clones it into `<parent>/<name>` with the user's own git, and the new folder opens as a workspace.
  - The daemon picks the URL. It uses ssh when the host gave one and most of the user's known remotes are ssh; otherwise it uses https. Git never prompts (ADR 0034): it uses the user's credential helper and ssh agent, and fails instead of asking.
  - While it runs, the link reads "Cloning…" in `text_subtle`. If it fails, the row says "Couldn't clone: {why}" in `rose`, with "Try again".

## Empty states

- "Loading pull requests…" until the first snapshot.
- "No code host account yet." with "Sign in from Settings", when no account is signed in.
- "Couldn't read the inbox: {error}" when the daemon can't be reached.
- "No pull requests match the filters." with "Clear filters".
- "No open pull requests involve you."

## Polling focus

The daemon polls faster while an inbox is on screen. The shell tells the `Inbox` whenever the inbox becomes, or stops being, the shown tab of a tab group in its window. The `Inbox` sends `inbox/focus { focused }` when that changes across all windows: true when the first window shows it, false when the last one hides or closes it. After a reconnect it sends the current state again.

![The same, light](screenshots/inbox-light.png)

## Differences from board 5

- **The PR view is a tab beside the list,** not a fixed right pane (see [The PR view](#the-pr-view)).
- **Account chips instead of "via gh".** Board 5 names one source. Coqo can have several accounts, so with more than one it shows a switcher, and each account's trouble shows as a note.
- **Filter chips.** Board 5 has only the text field. The chips add the filters #105 asks for: repository, draft or ready, CI failing, and waiting on me.
- **Assigned.** Board 5 shows three sections. The daemon also reports pull requests assigned to the user, so they get their own section between *Review requested* and *Yours*.

## The PR view

One pull request, read from its code host (#106). It opens whether or not the repository is cloned, and opening it creates no worktree and changes no branch.

![The PR view, dark](screenshots/pr-view-dark.png)

### Layout

- **A tab per pull request** (kind `pull-request`, keyed `provider:host/owner/name#n`). Opening one that is open shows its tab.
- **Where it opens:** in the group that already holds a PR view; otherwise in a split to the right of the inbox, when the inbox is open; otherwise in the active group. So the first PR opened from the inbox gives board 5's list-and-view, and the next ones stack as tabs beside it. The split is half and half, and the user can drag it. Keeping the inbox its own tab (capped at 760 px) rather than a fixed 340–380 px column was chosen because the dock already gives a list beside a view, a view can also be opened alone (from an alert, later from a link), and several PRs can be open at once.
- **Header** on `panel_raised`, radius 16:
  - `owner/repo · #n` in 12 px `text_muted`;
  - the title in 18 px semibold, with a *Draft*, *Merged* or *Closed* pill when it applies (draft only when the host has drafts);
  - "jonas-b wants to merge `head` into `base`", the branches as mono pills on `surface`, then `· all 6 checks passed` in `green` (failing in `rose`, running in `blue`), only when the host has checks;
  - on the right: the local chip, then **Open walkthrough** (raised).
  - **Local chip**, from the inbox row's local match, which the daemon keeps current (#108): "Local worktree ready" with a `sage` dot; "Local worktree has changes" (`sand` dot) when it has work of its own; "Local worktree behind" (`sand` dot) with **Update** (`prs/updateWorktree`) when the PR has new commits; **Check out locally** (raised, `prs/checkout`) when there is a clone but no worktree; "Not cloned" in `text_subtle` otherwise (the inbox row offers the clone). While a checkout or update runs, from this view or elsewhere (`prs/progress`), the chip shows the daemon's message with a `blue` dot ("Checking out #482 locally…"). A refusal shows its reason in `rose` beside the button ("Not updated: an agent is working in it").
  - **Tabs** under it, as board 5's pills: the selected one raised, the others plain. *Conversation n* (comments and submitted reviews), *Files n*, *Walkthrough*, *AI review n drafts* (the drafts still to handle, in `lavender`). It opens on Files.
- **Body** on `panel`, radius 16.

### Files

- The shared diff (ADR 0021), the same as the Git tab's and the walkthrough's: the file list with viewed boxes, side by side or unified. Base is each file at the merge base, head the file at the head commit. Only the shown file is read; a file's diff appears when its two sides are in.
- **Threads** sit under their last line on their side: a `left` thread under the base's line, a `right` one under the head's. The card is board 4's: `surface`, radius 14, at most 760 px wide; an avatar letter on `blue` at 18 %, the author, "on GitHub · 1h", "line 10" or "lines 14–16", then the body as markdown. A gutter marker (`blue`; `sand` when outdated, `sage` when resolved) marks the first line.
- **Outdated** threads, and threads on the whole file, sit under the file's header. An outdated one has a `sand` hairline, "OUTDATED · the code it was on changed since" in `sand`, and the last lines of the hunk it was written on in mono on `panel`.
- **Resolved** threads fold to one line: a `sage` ✓, `Resolved · "first line…"` and **Show**; open, they have **Hide**.
- The file list shows a file's open threads (a `blue` speech bubble and count); the summary says "4 threads · 3 open".

### Your review (#107)

Everything the user writes goes into their **pending review** on the host. Nothing is posted until they press Submit.

- **Reply:** the card's "Reply" field opens a text field with **Add to my review** (primary) and *Cancel*. The reply shows at once with the `sand` **PENDING** pill and no "on GitHub" time.
- **New threads:** the diff's `+` beside a line, or a selection, opens the composer under the last line. It is a card with a `sand` hairline at 45 % and a `sand` tint on the lines. It shows "New comment · lines 14–15", the field, **Add to my review**, *Suggest a change* (raised) and *Cancel*. **Comment on file** in the diff's header opens it on the whole file. A selection across both sides comments on the last line.
- **Suggest a change** appears only on lines of the head, and only on hosts with suggestions. It adds a mono field titled "SUGGESTED CHANGE", pre-filled with those lines as they are at the head. The daemon turns it into the host's suggestion block (`coqo_githost::suggestion`).
- **Your pending comments** have *Edit* (in place, with **Save** and *Cancel*) and *Delete*. Others' comments, and your posted ones, have neither.
- **Resolve / Unresolve** are enabled. The tooltip says they take effect on GitHub right away, not when you submit, because hosts apply them at once.
- **The footer** is a card on `panel_raised` (radius 16) under the diff, laid out as on the board:
  - "Your review" and "2 comments · nothing is posted until you submit";
  - the verdict control: an inset track on `ground` with Comment (raised when chosen), Approve (`sage` tint) and Request changes (`sand` tint, `sand` text);
  - *Discard review* while something is pending;
  - **Submit to GitHub**, primary, named by the provider, and dimmed while there is nothing to submit;
  - under them, a full-width "Leave a summary (optional)" field.
- **Hidden verdicts:** on your own pull request the footer shows only Comment, since the host refuses the other two. A host without verdicts shows only Comment too.
- **Discard** first asks in the page, on a `rose` tinted row: "Discard your pending review? Its 2 comments will be deleted from GitHub." with **Discard** (`rose`) and *Keep it*.
- **After Submit:**
  - "Submitted to GitHub · Changes requested" in `sage`;
  - the verdict goes back to Comment and the summary empties;
  - the threads, the header and the conversation are read again;
  - the daemon polls the account again, which updates the inbox row.
- **Errors** (a refusal, a rate limit) show in `rose` under the card, composer or footer they came from.

![Your review, dark](screenshots/pr-review-dark.png)

![Your review, light](screenshots/pr-review-light.png)

### Conversation

- The description first, as a card (author, "opened on GitHub · 3h", the body as markdown, or "No description.").
- Then the timeline, oldest first: comments as cards; a review with a body as a card ("approved · 1h"); without one, a line with a coloured dot ("sam-r approved"). Pushes, force-pushes, review requests, ready for review, draft, merged, closed and reopened are one-line entries. "Older entries are on GitHub." when the host had more.
- No comment box: conversation comments are not part of a review. The review footer is on Files.

### Walkthrough

The tab plays the PR's walkthrough in board 3's player (ADR 0020, *PR walkthroughs*). It looks for one the first time it shows; *Open walkthrough* opens the tab and plays it, a committed one too.

- **Found** (published in Coqo for this PR): the player fills the tab, in the PR's worktree. A bar above it on `panel` with a hairline under it: "12 of 14 hunks covered" (`sage` with a check when complete, `rose` with an alert otherwise) for the PR's diff, and, when the PR's head moved since, "Made for an older version of this PR · Regenerate" in `sand` with a history glyph (*Regenerate* is a `blue` link). It still plays; drifted anchors are flagged by the player.
- **Committed in the PR** (`.coqo/walkthroughs/`): a card on `surface` (radius 14, at most 640 px), a `sage` list glyph, "<title> · n steps", why a checkout is needed, **Play walkthrough** (raised) and *Generate a new one* (outlined).
- **None:** the card with a `lavender` glyph, "No walkthrough for this pull request yet", what a walkthrough is, and **Generate a walkthrough** (raised).
- **Under way:** the card with a `blue` spinner glyph and the step: "Checking out #482 locally…", "Updating #482 locally…", "Starting the agent…", "Cloning owner/repo…", "Loading the walkthrough…".
- **Writing:** "Claude is writing a walkthrough of #482", that it plays here when published, then the agent's dot, state and status line, and an **Open chat** link to its session. Ended without publishing: a `sand` alert glyph, "Claude finished without publishing a walkthrough", *Open chat* and **Try again**.
- **Not cloned:** a `sand` branch glyph, "owner/repo isn't cloned here", and **Clone owner/repo…**, which asks for a folder, clones, and carries on.
- **Failed:** a `rose` alert glyph, the reason, and *Try again*.

### AI review (#110)

The tab runs the user's review skill on the PR and lists its drafts. Cards on `surface` (radius 14), as the Walkthrough tab's, then the drafts.

- **A skill chosen** (`review.skill`, the clone's workspace settings over the user's): a `lavender` sparkle, "Review skill: acme-backend-review", what happens (an agent runs it in the PR's worktree, findings come back as drafts, nothing is posted until you submit), **Run acme-backend-review on this PR** (raised) and *Change in Settings* (`blue` link, Settings → AI review).
- **None chosen:** "Choose a review skill", how (a Claude Code skill's name, from a plugin or the skills folder, or a `SKILL.md` path; a repository can name its own in `.coqo/settings.toml`), a mono field with **Use this skill**, then "Your agent has:" and `lavender` chips of the review skills the agent reported in its open sessions, and **Run Coqo's default review** (outlined) with *Change in Settings*. Coqo never lists `~/.claude`.
- **Under way:** the `blue` spinner card: "Checking out #482 locally…", "Updating #482 locally…", "Starting the agent…", "Cloning owner/repo…".
- **Reviewing:** "Claude is reviewing #482 with acme-backend-review", that findings show here and in the diff as it drafts them, then the agent's dot, state and status line, and **Open chat**. **Finished:** a `sage` check, "Claude finished the review · 3 drafts" (or "finished without drafting comments", and that its chat says why), *Open chat* and **Run again**.
- **Not cloned** and **Failed**: as on the Walkthrough tab.
- **Drafts:** "Drafts" and "2 to review · 1 in your review", then the open drafts' cards, then the accepted ones (their footer reads "In your review · nothing is posted until you submit" in `sage`). In the tab the card's header also says where: `path · line 14` in mono. A draft being edited shows the composer in its place.

**The draft card** (board 5's, in the diff under its last line on its side, and in the tab):

- A `surface` mixed 8% with `lavender`, radius 14, a 1 px **dashed** `lavender` border at 50%, so it never reads as a posted comment; in the diff at most 760 px, margin 8 × 14.
- **Header:** the pill "AI DRAFT" (10.5 px bold, `lavender` at 24% behind `lavender` mixed with `text`, radius 7), the severity ("Blocking" `rose`, "Important" `sand`, "Suggestion" and "Nit" muted), then "review skill: acme-backend-review · not posted" (or "Coqo's default review · not posted") in `text_muted`.
- **Text:** the title in bold `text`, then the body inline, 13 px on 20.
- **Suggested change:** a `panel` block, radius 10, mono 12 px, each line on a 12% `sage` tint with a `sage` "+".
- **Footer:** a strip of `panel` mixed 7% with `lavender`: **Add to my review** (the sage primary), **Edit** (raised), **Discard** (outlined, transparent).
- **Outdated** (the head moved since): "OUTDATED · made for an older version of this PR; run the review again" in `sand` with a history glyph, under the header; only **Discard** is offered, and the card sits under the file's header.
- In the gutter, a `lavender` sparkle on the draft's first line; the file list shows a `lavender` sparkle count beside the thread count.
- **Add to my review** makes a pending thread; its first comment says "from AI draft" with a `lavender` sparkle, before "PENDING". **Edit** opens the composer ("Editing an AI draft · line 14") with the draft's text, and its suggested change open; **Add to my review** there adds the edited text. An error shows on the card.

**The footer** counts them apart: "1 comment, 1 accepted AI draft · nothing is posted until you submit".

![An AI draft, dark](screenshots/pr-ai-draft-dark.png)

![An AI draft, light](screenshots/pr-ai-draft-light.png)

### States

- **Loading:** "Loading…" as the title, "Loading files…" in the body.
- **Signed out** (or the token was rejected): a card with "Not signed in to github.com. Sign in to read this pull request." and **Sign in from Settings**, which opens Settings → Code hosts.
- **Rate limited:** "github.com is rate limited until 12 min from now. The pull request loads again then." It reloads by itself after the reset; **Try again** reloads now.
- **Forbidden / SAML:** the host's message, what to do about SAML single sign-on, and a link to Code hosts.
- **Not found:** "This pull request isn't on github.com, or this account can't see it."
- A failed file shows its error in the diff; failed threads show a line above the diff, and the diff still shows.

![The PR view, light](screenshots/pr-view-light.png)

### Differences from board 5

- **The footer has a summary field** under its row. The board has none, but GitHub's review takes one.
- **The suggestion editor is a plain field:** Shift+Return adds a line in it, as in every prompt field.
- **The AI draft card says the severity** ("Blocking") between the pill and the skill. The board has none; the severity is the agent's and is never posted.
- **The AI review tab is ours:** board 5 shows drafts only in the diff. The tab holds the skill, the run's progress and every draft, with where it is.
- **An outdated draft** (the head moved) can only be discarded; the board has no such state.
- **The diff's own header stays** ("Review changes", the counts and the side-by-side switch): it is the shared diff's, and the PR header above it is the PR's.
- **The view is a tab, beside the inbox,** rather than a fixed pane; see Layout.
