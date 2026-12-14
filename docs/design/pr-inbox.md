# PR Inbox

This doc covers the list of open pull requests that involve the user, across every signed-in code host account (PLAN §7.8, design board 5, issue #105). The UI side is in `crates/coqo/src/inbox/`. `mod.rs` holds the `Inbox` global (the daemon's snapshot, focus and clones) and the pure rules (filters, sections, local actions). `view.rs` holds the tab. The daemon polls the hosts and serves `inbox/get`, `inbox/refresh`, `inbox/focus`, `inbox/markRead` and the resumable `inbox/changes` topic (#104). Signing in lives in Settings → Code hosts (#102). The PR view itself (board 5's right-hand side) is #106.

![The inbox with two accounts, one rate limited, dark](screenshots/inbox-dark.png)

## The Pull requests place

![Pull requests shown: Home and the lit pull-request button at the top of the rail, no project lit, the strip saying only "Pull requests" with its count, no sidebar, one dock with Inbox and two PR views, the window's controls at the end of its strip](screenshots/pull-requests-shown-dark.png)

The inbox and every PR view live in **Pull requests**, a place of the window, not in a workspace's dock (#1231, [ADR 0063](../adr/0063-pull-requests-place.md); board *Worktree strip*, `Strip-PR`). It takes over the window the way Home does. Pull requests are account-wide, so they no longer mix with one worktree's files and chats, nor go when the window switches worktree.

- **The strip:** while the window shows Pull requests, the [worktree strip](workbench.md#worktree-strip) says only that, as Home's row says "Home": the pull-request glyph, **Pull requests** in semibold `text`, and the count of review requests in a `sand` badge (as the rail's button; none at zero). There is no project name, no worktree pills, no chevron or plus. While a worktree is shown, the strip has no Pull requests item.
- **The rail:** the pull-request button, under Home, is lit, and no project's tile is (nor Home's), as when Home is shown.
- **Shown:** the sidebar is not drawn and one dock fills the row: **Inbox** and a tab per opened PR view, in one tab strip (a PR view opens as a tab beside the inbox's, in front). Its top-right strip ends with the window's controls (search, slot items, bolt, `coqod`, split), as every top-right group does. Splits, tab groups, drag, closing and the palette work as in any dock. With no tab it says "No pull request open" and offers **Show the inbox**.
- **Its layout is the user's**, not a workspace's: tabs, splits and each PR view's saved state, in `layouts/pull-requests.json` in the UI's data dir. It is saved with the workspace's layout and when the window leaves the place. Switching worktree and back keeps its tabs.
- **After a restart:** if the window showed Pull requests at quit, it shows it again, with its tabs and the keyboard in it, and the worktree the window reopens behind it doesn't take the window. A folder given at start (`coqo <folder>`) is the user's open: the window shows that folder, not the place. Otherwise the window starts on its worktree, and the place's tabs come back on the first click.
- **Going back to a project**, as leaving Home does:
  - Any project's tile on the rail (also the project the window had), `Ctrl/Cmd+1..9`, the Home button and the palette's switch commands show that project's most recently opened worktree, or Home.
  - The rail's sidebar button and a sidebar pane go back to the window's worktree, with the sidebar open.
  - Anything of a worktree the user opens (a chat, a file, a walkthrough, a terminal, the agents overview, Settings) opens in the worktree's dock and shows it. Nothing of a worktree opens inside the place.
- **Nothing takes the window out of it but the user:** what opens without the user (an agent's reveal of a file) opens in the worktree's dock, where it waits. The window stays on the pull request being read, and the keyboard stays in the place.
- **From a pull request:** **Open worktree**, **Open project**, a clone, and what a walkthrough or review starts (a session in the PR's worktree) switch the window to that worktree as before. The rail's button goes back.
- **Status bar:** while it is shown, the items about the workspace (branch, problems, the language and navigation chips) are left out, as in a window with no workspace; the others stay.
- **Windows:** one window at a time shows the place, as a workspace is shown: opening it from another window focuses the window that shows it.
- **Old layouts:** inbox and PR tabs saved in a workspace's layout before #1231 move into the place's layout when that layout loads. One already there is kept, not doubled.

![A worktree shown: the project's strip has no Pull requests item, the rail's button is unlit under Home](screenshots/pull-requests-worktree-dark.png)

![Pull requests in a 900 x 600 window](screenshots/pull-requests-small-dark.png)

**Differences from board Strip-PR.**
- The board draws Pull requests as an item on a project's strip, in the older boxed style. Since the maintainer's take-over decision the strip says only "Pull requests" while it is shown, as Home's does.
- The Inbox tab keeps the pull-request icon: the board's list icon is not bundled.
- The board's status bar text "Pull requests · 2 accounts" is not added: the inbox's header already shows the accounts.

In the light appearance: [shown](screenshots/pull-requests-shown-light.png), [a worktree shown](screenshots/pull-requests-worktree-light.png), [900 x 600](screenshots/pull-requests-small-light.png).

## Opening it

- **Rail button:** in the rail's fixed top, directly under Home and above the hairline over the projects, with Home's size and shape (a 30 px tile, Lucide's `git-pull-request` glyph at 16 px), so the two read as a pair. Like Home it is not a project: no `Ctrl/Cmd+1..9`, no drag, no menu. A click shows the Pull requests place with the inbox in front. It is lit (the current workspace's raised surface) while the window shows the place.
- **Badge:** the number of pull requests in *Review requested*, in a `sand` badge at the top right, the same as the workspace buttons' waiting badge. "99+" above 99. There is no badge at zero. The tooltip reads "Pull requests · 3 reviews requested".
- **Command:** "Show pull requests" (`inbox.show`) in the palette. It has no default key.
- The inbox is a tab of kind `inbox`, keyed `inbox`, titled **Inbox**, in the Pull requests place, so there is at most one. Showing it again brings that tab forward. It is restored with the place's layout.
- **Alerts:** clicking an inbox alert (`AlertTarget::ChangeRequest`) shows the place, clears any filter of the inbox that hides the row, selects the row and scrolls it into view, and opens the PR view in front.

## Layout

The tab is one panel that fills its width (declutter, [declutter.md](declutter.md)), no title of its own (the tab says "Inbox", the strip "Pull requests"). The list keeps the full tab width; it is not a centred column.

- **Header row:** a full-width row with a hairline under it (the shared `header_row`, at least 38 px; it wraps only when the tab is too narrow): the PR icon in `sage` (its tooltip says "Pull requests"), the filter field (at most 320 px), the scope pills, the account, and the refresh icon button (30 px). While a refresh is running, the button shows a spinner.
  - **Filter field:** "Filter by repo, author, title" on `ground` with a `border` hairline. Every word must appear, in any case, in "owner/name #n title author".
  - **Scope pills** (the shared `pill`: 24 px, 12 px text, radius 8, a long label ends in an ellipsis with a tooltip): a hairline when off, raised when on.
    - **All repositories ⌄** opens a floating menu of the repositories in the inbox, each with its count.
    - **Ready** and **Drafts**, only when an account's host has drafts.
    - **CI failing**, only when an account's host reports checks.
    - **Waiting on me:** the reviews asked of the user, and the user's own pull requests with changes requested or failing checks.
  - With one account, the row names it ("@you · github.com", `text_xs`, `text_subtle`). With several, they fold into one dropdown pill, "All accounts ⌄" (the chosen account's name when one is chosen); its menu lists "All accounts" and each account. An account that isn't polled normally has a dot, on its menu row and on the pill: `sand` when it is rate limited, `rose` when it is signed out or failing. Choosing an account narrows the list and the notes to that account.
- **Notes:** under the header, one inline line per account that isn't polled normally, with no fill or card, `text_xs`, `text_muted`:
  - **Signed out:** a sign-in icon in `sand`, "Not signed in to {host}.", and a "Sign in from Settings" link (`blue`). The link opens Settings at Code hosts.
  - **Rate limited:** an alert icon in `sand`, "{host} is rate limited. The inbox refreshes again in 12 min." The time is relative and redraws every minute.
  - **Failing:** an alert icon in `rose`, "Couldn't refresh {host}: {message}", and a "Try again" link that refreshes that account.
- **Sections:** *Review requested*, *Assigned*, *Yours* and *Mentioned*, in that order. Each has a caption in sentence case, `text_label` on a tight line, regular weight, in `text_subtle`: "Review requested · 3". A pull request in several sections is listed once, in the first. A pull request the user has reviewed that got new commits since comes back into *Review requested*, with a "re-review" fact on its row and "new commits since your review" in the tooltip. Empty sections are left out. When the host had more than the daemon fetched, the count reads "· 50+".
- **Rows** are one line (the shared `list_row_lg`: 32 px, radius 8, 13 px text), left to right:
  1. a 7 px `blue` dot when unread (the space stays when read);
  2. the title (13 px), semibold, cut with an ellipsis (tooltip: the whole title), and a small "Draft" chip for a draft;
  3. "owner/name #482 · author" (or the teams) in `text_xs`, `text_subtle`, taking the room that is left (tooltip: the whole text);
  4. the facts, `text_xs`: the author (or "team: payments, team: infra" when a team's review is asked), the checks as an icon (`green` check, `blue` spinner, `rose` cross with "2/14" for failures), "+96 −3", and for the user's own pull requests "approved" (`green`) or "changes requested" (`sand`). The facts' tooltip says it all: "sam-r · 2 of 14 checks failed · +96 −3 · waiting for review";
  5. the age ("8h");
  6. the local action as a `blue` link, cut at 200 px (tooltip: its whole label).
  - The local action (`blue`) follows, then "approved" / "changes requested" when it applies, then the fixed slots: the checks (14 px), the counts (72 px, right-aligned, mono, `green` `+n` and `rose` `−n`) and the age (28 px, right-aligned), so they line up from row to row.
  - **Hover** shows `surface`. **Selected** is a plain `surface_selected` fill.
- **Virtualised:** the rows are a GPUI `list`, so only the rows on screen are laid out. 300 rows scroll as smoothly as 10. The list keeps its scroll position when the snapshot changes.

## Long text in a row

A row never lets its text run into the local action (**Open project**, **Open worktree**, **Clone…**): the title, the repository, the facts and the action are cut with an ellipsis and carry the whole text in a tooltip, and the line stays one line in a narrow window (#552, declutter). The action keeps its place at the end of the line.

## Opening a row

- Clicking a row selects it, marks it read (`inbox/markRead`, and the dot goes at once) and opens its [PR view](#the-pr-view) in a tab beside the inbox's, in front. An inbox alert does the same: it reveals the row and opens the view.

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

The daemon polls faster while an inbox is on screen. The shell tells the `Inbox` whenever the inbox becomes, or stops being, the shown tab of a tab group of the Pull requests place while its window shows the place. The `Inbox` sends `inbox/focus { focused }` when that changes across all windows: true when the first window shows it, false when the last one hides or closes it. After a reconnect it sends the current state again.

![The same, light](screenshots/inbox-light.png)

## Differences from board 5

- **The PR view is a tab beside the list's,** not a fixed right pane (see [The PR view](#the-pr-view)).
- **Account chips instead of "via gh".** Board 5 names one source. Coqo can have several accounts, so with more than one it shows a switcher, and each account's trouble shows as a note.
- **Filter chips.** Board 5 has only the text field. The chips add the filters #105 asks for: repository, draft or ready, CI failing, and waiting on me.
- **Assigned.** Board 5 shows three sections. The daemon also reports pull requests assigned to the user, so they get their own section between *Review requested* and *Yours*.

## The PR view

One pull request, read from its code host (#106). It opens whether or not the repository is cloned, and opening it creates no worktree and changes no branch.

![The PR view, dark](screenshots/pr-view-dark.png)

### Layout

- **A tab per pull request** (kind `pull-request`, keyed `provider:host/owner/name#n`), in the [Pull requests place](#the-pull-requests-place), from wherever it is opened (an inbox row, an alert, the Git pane's new pull request). Opening one that is open shows its tab.
- **Where it opens:** in the group that already holds a PR view; otherwise in the inbox's group, as a tab after the inbox's; otherwise in the active group. It comes in front. So the place holds one tab strip, Inbox and the PR tabs, as board Strip-PR draws it. This replaces board 5's list and view side by side as the default ([ADR 0063](../adr/0063-pull-requests-place.md#its-tabs)): in a place of their own the inbox is one tab away. A split is the user's, by dragging a tab or the split button, and the place's layout keeps it; the next PR views then open beside the ones moved. Keeping the inbox its own tab (capped at 760 px) rather than a fixed 340–380 px column was chosen because the dock already gives a list beside a view when wanted, a view can also be opened alone (from an alert, later from a link), and several PRs can be open at once.
- **Header:** no card: **one row** on the panel with a hairline under it that wraps only when the tab is too narrow, left to right:
  - `owner/repo · #n` in 12 px `text_muted`;
  - the title (14 px semibold, cut with an ellipsis, the whole title in its tooltip), with a *Draft*, *Merged* or *Closed* pill when it applies (draft only when the host has drafts);
  - the branches as mono text, `head → base` (the tooltip says "jonas-b wants to merge head into base"), then the checks, only when the host has checks: a `green` check when all passed (tooltip "all 6 checks passed"), `rose` "2 of 14 checks failing" or `blue` "3 of 14 checks running" as text;
  - the local chip, then **Open on GitHub**, then **Open walkthrough** (raised);
  - the tabs, as board 5's pills (see below), and the fold.
  - **Local chip**, from the inbox row's local match, which the daemon keeps current (#108): a `sage` dot, with "Local worktree ready" in its tooltip; "Local worktree has changes" (`sand` dot) when it has work of its own; "Local worktree behind" (`sand` dot) with **Update** (`prs/updateWorktree`) when the PR has new commits; **Check out locally** (raised, `prs/checkout`) when there is a clone but no worktree; "Not cloned" in `text_subtle` otherwise (the inbox row offers the clone). While a checkout or update runs, from this view or elsewhere (`prs/progress`), the chip shows the daemon's message with a `blue` dot ("Checking out #482 locally…"). A refusal shows its reason in `rose` beside the button ("Not updated: an agent is working in it").
  - **Tabs:** the selected one raised, the others plain. *Conversation n* (comments and submitted reviews), *Files n*, *Walkthrough*. It opens on Files.
  - **Fold:** in a tab shorter than 620 px or narrower than 640 px the header folds on its own to the title, the state pill, the tabs and the fold button; the user can unfold it, and it stays unfolded.
  - The Files tab's side by side / unified switch is the shared diff's own, in its header under this one.
- **Body** on the same panel, flush under the header (no nested cards).

### Files

- The shared diff (ADR 0021), the same as the Git tab's and the walkthrough's: the file list with viewed boxes, side by side or unified. Base is each file at the merge base, head the file at the head commit. Only the shown file is read; a file's diff appears when its two sides are in.
- **Threads** sit under their last line on their side: a `left` thread under the base's line, a `right` one under the head's. The card is board 4's: `surface`, radius 12, at most 760 px wide; an avatar letter on `blue` at 18 %, the author, "on GitHub · 1h", "line 10" or "lines 14–16", then the body as markdown. A gutter marker (`blue`; `sand` when outdated, `sage` when resolved) marks the first line.
- **Outdated** threads, and threads on the whole file, sit under the file's header. An outdated thread is **one line** until opened: a `sand` dot, "sam-r · lines 14–16 · outdated · 2 replies · "first words…"" and **Show**. Opened in place it has a `sand` hairline, "Outdated · the code it was on changed since" in `sand`, the last lines of the hunk it was written on in mono on `panel`, everything it had before, and **Hide**. An outdated thread with a pending comment of the user's, or an open reply field, stays open.
- **Resolved** threads fold to one line the same way: a `sage` ✓, "sam-r · line 10 · resolved · 1 reply · "first words…"" and **Show**; open, they have **Hide**.
- The file list shows a file's open threads (a `blue` speech bubble and count); the summary says "4 threads · 3 open".

### Your review (#107)

Everything the user writes goes into their **pending review** on the host. Nothing is posted until they press Submit.

- **Reply:** the card's "Reply" field opens a text field with **Add to my review** (primary) and *Cancel*. The reply shows at once with the `sand` **Pending** pill and no "on GitHub" time.
- **New threads:** the diff's `+` beside a line, or a selection, opens the composer under the last line. It is a card with a `sand` hairline at 45 % and a `sand` tint on the lines. It shows "New comment · lines 14–15", the field, **Add to my review**, *Suggest a change* (raised) and *Cancel*. **Comment on file** in the diff's header opens it on the whole file. A selection across both sides comments on the last line.
- **Suggest a change** appears only on lines of the head, and only on hosts with suggestions. It adds a mono field titled "Suggested change", pre-filled with those lines as they are at the head. The daemon turns it into the host's suggestion block (`coqo_githost::suggestion`).
- **Your pending comments** have *Edit* (in place, with **Save** and *Cancel*) and *Delete*. Others' comments, and your posted ones, have neither.
- **Resolve / Unresolve** are enabled. The tooltip says they take effect on GitHub right away, not when you submit, because hosts apply them at once.
- **The footer** is one hairline-topped row, no fill, under the diff (it wraps only in a narrow tab):
  - the pending count ("2 comments", `semibold`; the tooltip says "Your review · 2 comments · nothing is posted until you submit"), and "Submitted to GitHub · …" after a submit;
  - the "Leave a summary (optional)" field, filling the room that is left;
  - the verdict control: an inset track on `ground` with Comment (raised when chosen), Approve (`sage` tint) and Request changes (`sand` tint, `sand` text);
  - *Discard review* while something is pending;
  - **Submit to GitHub**, primary, named by the provider, and dimmed while there is nothing to submit.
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

- A reading column centred in the tab, at most 960 px wide (the chat transcript's width, #1299); the cards take its width.
- The description first, as a card (author, "opened on GitHub · 3h", the body as markdown, or "No description.").
- Then the timeline, oldest first: comments as cards; a review with a body as a card ("approved · 1h"); without one, a line with a coloured dot ("sam-r approved"). Pushes, force-pushes, review requests, ready for review, draft, merged, closed and reopened are one-line entries. "Older entries are on GitHub." when the host had more.
- No comment box: conversation comments are not part of a review. The review footer is on Files.

### Walkthrough

The tab plays the PR's walkthrough in board 3's player (ADR 0020, *PR walkthroughs*). It looks for one the first time it shows; *Open walkthrough* opens the tab and plays it, a committed one too.

- **Found** (published in Coqo for this PR): the player fills the tab, in the PR's worktree. A bar above it on `panel` with a hairline under it: "12 of 14 hunks covered" (`sage` with a check when complete, `rose` with an alert otherwise) for the PR's diff, and, when the PR's head moved since, "Made for an older version of this PR · Regenerate" in `sand` with a history glyph (*Regenerate* is a `blue` link). It still plays; drifted anchors are flagged by the player.
- **Committed in the PR** (`.coqo/walkthroughs/`): a card on `surface` (radius 14, at most 720 px, centred in the tab both ways as are all of the tab's cards, #1299), a `sage` list glyph, "<title> · n steps", why a checkout is needed, **Play walkthrough** (raised) and *Generate a new one* (outlined).
- **None:** the card with a `lavender` glyph, "No walkthrough for this pull request yet", what a walkthrough is, and **Generate a walkthrough** (raised).
- **Under way:** the card with a `blue` spinner glyph and the step: "Checking out #482 locally…", "Updating #482 locally…", "Starting the agent…", "Cloning owner/repo…", "Loading the walkthrough…".
- **Writing:** "Claude is writing a walkthrough of #482", that it plays here when published, then the agent's dot, state and status line, and an **Open chat** link to its session. Ended without publishing: a `sand` alert glyph, "Claude finished without publishing a walkthrough", *Open chat* and **Try again**.
- **Not cloned:** a `sand` branch glyph, "owner/repo isn't cloned here", and **Clone owner/repo…**, which asks for a folder, clones, and carries on.
- **Failed:** a `rose` alert glyph, the reason, and *Try again*.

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
- **The diff's own header stays** ("Review changes", the counts and the side-by-side switch): it is the shared diff's, and the PR header above it is the PR's.
- **The view is a tab, beside the inbox's,** rather than a fixed pane; see Layout.
