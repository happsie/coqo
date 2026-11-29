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

## Opening a row

- Clicking a row selects it, marks it read (`inbox/markRead`, and the dot goes at once) and opens the pull request's page in the browser. #106 replaces the browser with the PR view tab. The hook is `InboxTab::open`.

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

- **No PR view yet.** Board 5 shows the selected pull request on the right; that is #106. Until then the list is a single capped column, and opening a row opens the browser.
- **Account chips instead of "via gh".** Board 5 names one source. Coqo can have several accounts, so with more than one it shows a switcher, and each account's trouble shows as a note.
- **Filter chips.** Board 5 has only the text field. The chips add the filters #105 asks for: repository, draft or ready, CI failing, and waiting on me.
- **Assigned.** Board 5 shows three sections. The daemon also reports pull requests assigned to the user, so they get their own section between *Review requested* and *Yours*.
