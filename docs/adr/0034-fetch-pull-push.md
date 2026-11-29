# 34. Fetch, pull and push through the user's own `git`

- **Status:** Accepted
- **Date:** 2026-11-28
- **Issue:** #398 (epic #90; PLAN §7.7). Builds on ADR 0018 (the git mod) and ADR 0032 (settings).

## Context

The status bar showed `main ↓21`, but Coqo had no way to fetch, pull or push. The maintainer asked for all three. Network operations need credentials, and Coqo's hard rules say secrets live only in the OS keychain and never in files or logs. So the question is how Coqo talks to remotes without ever handling a credential.

## Decision

**Shell out to the user's own `git`.** The git mod runs `git fetch`, `git pull` and `git push` in the workspace's work tree (`mods/git/src/remote.rs`), as it already does for writes (ADR 0018). The user's credential helpers, SSH agent, `~/.gitconfig` and hooks apply as they do in a terminal. Coqo never sees, stores or logs a credential. *Alternative:* gix's transport with our own credential handling. It would mean prompting for and holding secrets, and re-creating helper, proxy and SSH configuration that `git` already gets right.

**It never prompts.**
- `GIT_TERMINAL_PROMPT=0`, and stdin is closed.
- `GIT_ASKPASS` is set but empty. git then skips every askpass program (`GIT_ASKPASS`, `core.askPass` and `SSH_ASKPASS`), so a desktop's askpass dialog never pops up from the daemon. Credential helpers are a different mechanism and still work.
- `GIT_SSH_COMMAND="ssh -o BatchMode=yes -o ConnectTimeout=30"`, but only when the user has no ssh command of their own (`GIT_SSH_COMMAND`, `GIT_SSH`, `core.sshCommand`). Theirs is left alone.

**Errors name remotes, never URLs.**
- Everything `git` prints goes through `redact`, which drops the userinfo of any URL (`https://me:secret@host/x` becomes `https://host/x`) before it reaches a message or a log.
- When git couldn't sign in, the message is "Git couldn't sign in to origin. Set up a credential helper or SSH key, then try again." (`GIT_AUTH_FAILED`, 1605). When it couldn't reach the remote: "Git couldn't reach origin: <git's last line, redacted>".

**Fetch:** `git fetch --prune` from the current branch's remote (`branch.<name>.remote`, else the default remote), or from every remote with `all`. The ahead and behind counts come from `git/status` afterwards.

**Pull:**
- Fast-forward only by default (`git pull --no-rebase --ff-only`). The explicit flags override `pull.rebase` and `pull.ff` in the user's config, so the setting decides.
- The setting `git.pull_mode` is `ff-only`, `rebase` or `merge`. The git mod registers it with `register_settings`, in a "Git" section (order 35).
- When fast-forward-only fails because the branch diverged, the error is `GIT_DIVERGED` (1604): "main has diverged from origin/main (↑2 ↓3)". The UI then offers "Pull with rebase" and "Pull with merge" as one-off buttons.
- A merge, rebase, cherry-pick or revert in progress, or unmerged paths, refuse the pull before it starts (`GIT_IN_PROGRESS`, 1607).
- A dirty tree is up to git. Its refusal is shown as it said it.
- The result counts the upstream's commits the branch didn't have: "Pulled 21 commits", or "Already up to date".

**Push:**
- `git push`. A branch without an upstream goes up with `git push -u <remote> <branch>`, where the remote is `remote.pushDefault`, else `origin`, else the only remote. The result says that the branch now tracks it.
- **Never forced:** Coqo adds no `--force` of any kind. A non-fast-forward rejection is `GIT_PUSH_REJECTED` (1606): "origin has commits you don't have; pull first", and the UI offers Pull. A forced refspec in the user's own remote config is theirs.

**One at a time.** The daemon runs one network operation per repository, keyed by its common directory, so a repository's worktrees take turns too. The UI runs one per window and disables the buttons meanwhile.

**Auto-fetch:** `git.auto_fetch_minutes` (integer, 0 = off, the default; at most 1440). Fetching needs the network and the user's credentials, so it stays off until asked for.
- The window's `GitModel` fetches the shown root on that timer, and only when its branch tracks an upstream.
- It is quiet: a success shows nothing, and a failure shows once until it changes.

**UI** (`crates/coqo/src/git/network.rs`; design in `docs/design/git.md`):
- Fetch, Pull and Push icon buttons with tooltips beside the branch in the Git pane, with `↑n ↓m` on the branch button.
- A notice under the branch says "Pulling…" while it runs, then what happened, or why not with its offers.
- The status bar's branch opens a menu with the three operations. It stays open to show the result, and the bar itself shows "Pulling…" and then the result for a few seconds.
- The palette has "Git: Fetch", "Git: Pull" and "Git: Push".

**Clone** (added by #105 for the PR inbox): `git/clone { url, sshUrl?, dest, name? }` runs `git clone --quiet -- <url> <dest>` under the same rules: the user's `git`, prompts off, `core.sshCommand` and the ssh agent respected, output redacted, the same error classes. It refuses option-like and `ext::`/`fd::` URLs, a relative `dest`, a missing parent folder, and a `dest` that exists and isn't empty. When the caller gives both URLs, the daemon takes ssh if most remotes of the open workspaces' repositories use ssh, and https otherwise; the result says which it used.

The same change makes the branch picker a popover over the pane, as the worktree switcher's list is, instead of pushing the pane down. Its inline name field became a **New branch…** button that asks for the name in the popover.

## Consequences

- Whatever works in the user's terminal works in Coqo. A remote that only works with an interactive prompt (a passphrase without an agent, or a password without a helper) fails with a clear message instead. That is deliberate: a background daemon must not pop up dialogs.
- Error classification reads git's English messages (`LC_ALL=C` is set for that). A message that isn't recognised still reaches the user, redacted, as `GIT_FAILED`.
- Each operation is one `git` process. Network time dominates, and the per-repository lock keeps two of them from fighting over `index.lock` or the refs.
- Tests use real `git` with a bare repository in a temporary folder as the remote. A local HTTP server that answers 401 stands in for a remote that wants a password. Nothing touches a real remote.
