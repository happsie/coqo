# Git pane and diff tabs

This page covers the Git sidebar pane (board 1's "Git" tab) and the `git-diff` tab kind, from PLAN §7.7, #91 and #93.

- **Code:** `crates/coqo/src/git/`.
- **Data:** the daemon's `git/*` methods and `git/changes` (ADR 0018).
- **Screenshots:** offscreen renders from `git_screenshots`, `git_discard_screenshots` (#226) and `git_network_screenshots` (#398, #756).

![The Git pane with a staged diff open](screenshots/git-dark.png)

![Discard all, asked, and the note of an earlier discard](screenshots/git-discard-dark.png)

![A fast-forward-only pull of a diverged branch, with its offers](screenshots/git-remote-dark.png)

![The New pull request form, drafted, for a branch not pushed yet](screenshots/git-pr-dark.png)

![The branch picker over the pane, asking for a new branch's name](screenshots/git-picker-dark.png)

![The status bar's branch menu while a push runs](screenshots/git-status-menu-dark.png)

Light: [pane](screenshots/git-light.png), [discard](screenshots/git-discard-light.png), [pull](screenshots/git-remote-light.png), [picker](screenshots/git-picker-light.png), [status bar menu](screenshots/git-status-menu-light.png).

## The pane

From top to bottom, 6 px under the pane strip and 6 px between the parts (board Next-Git, #1225); the pull request form takes room only while it is open or says what the last create did:

- **Root chips:** shown only when the workspace has more than one root that is a repository. The chip for the root being shown is raised.
- **Branch row:** the branch button, then Fetch, Pull and Push (#398, ADR 0034), then Pull request (#756).
  - **Branch button:** a raised button with the `git-branch` icon, the branch name in semibold `text` at 12 px, and `↑n ↓m` against the upstream in `text_subtle` at `text_xs` (board Next-Git, no chevron, #1213). It takes the row's room; the name ends in an ellipsis, whole in the tooltip. A detached `HEAD` shows `detached at <short oid>`.
  - **Branch picker:** clicking the button opens a popover over the pane (the worktree switcher's: `popover`, deferred, closed by a click outside). The pane below it doesn't move.
    - Under a `BRANCHES` label, the local branches. The current one has a sage check on `surface_selected`. Clicking another branch switches to it.
    - After a hairline, **New branch…** (a `plus` row, like the switcher's "New worktree…"). Clicking it shows a `NEW BRANCH` form in the popover: a "Branch, from HEAD" field and a sage **Create** button. Create (or submitting the field) makes the branch at `HEAD`, switches to it and closes the popover.
  - **Fetch, Pull, Push:** flat 30 px icon buttons (no frame until hovered, 2 px apart; #1213) (`refresh-cw`, `arrow-down`, `arrow-up`) in `text_muted`.
    - Tooltips say what each does: "Fetch from origin", "Pull from origin/main", "Push main to origin", or "Push main and set its upstream".
    - Pull is off with no upstream, and Pull and Push are off on a detached `HEAD`; the tooltip says why.
    - While one runs, its icon is a `sand` loader and all three are off.
  - **Notice:** under the row, a `surface` band says "Fetching…", "Pulling…" or "Pushing…" with a `sand` loader. What happened then shows as a **toast** at the window's bottom right, not in the pane (#1299): the same 340 px popover card and place as the alerts' toast, with a `green` check ("Fetched origin: origin/main has 3 new commits", "Pulled 21 commits", "Already up to date", "Pushed main to origin") or a `rose` alert icon for a failure, and an `x`. It shows for as long as the status bar's result (6 s). A **failure** also stays in the pane as before, on a `rose` tint with its offers, until its `x` closes it.
    - A failure is a `rose` 12% band with a `rose` alert and the reason, for example "main has diverged from origin/main (↑2 ↓3)" or "Git couldn't sign in to origin. Set up a credential helper or SSH key, then try again."
    - A diverged branch offers raised **Pull with rebase** and **Pull with merge** buttons, for that pull only. A rejected push ("origin has commits you don't have; pull first") offers **Pull**.
  - **Pull request:** a flat 30 px `git-pull-request` icon button after Push (#756, ADR 0039 "Opening a change request"). It is off on a detached `HEAD`, and the tooltip says why. It is `sage` while its form is open, and a click closes the form again.
  - **New pull request form:** a card under the notice (`surface`, `border_strong`, field radius). Top to bottom:
    - A `NEW PULL REQUEST` label with a close `x`.
    - The branch in semibold `text`, "into", and the base as a small raised chip with a chevron; under it, "2 commits · on origin" (or "· pushed to origin first") in `text_muted` at `text_xs`. While `prs/target` runs, a `sand` loader and "Looking up where the branch goes…". A reason it can't go anywhere (not on a code host, signed out: "sign in from Settings → Code hosts") is in `rose`.
    - Clicking the base chip lists the remote's branches on `panel_raised`, in the worktree form's base dropdown rows (#743): the current one has a sage check on `surface_selected`. Picking one reloads the target.
    - A one-line Title field and a Description field (4–14 rows; `Enter` adds a newline).
    - **Draft** (raised, sparkles) asks the agent for both, as the commit box's Draft does. It starts by itself when the form opens with both fields empty. While it runs it is "Drafting…" in `sand`, and a click stops it. Beside it, **Open as a draft** (a check box) when the host has drafts.
    - **Cancel** and a sage **Create pull request**. Create is off without a title, while the target loads, when the branch has no commits the base lacks, and while a fetch, pull or push runs; the tooltip says why. It pushes first when the remote doesn't have `HEAD` ("Pushing…", using the notice above), then opens the pull request ("Creating…").
    - Errors are one `rose` line at the bottom, and what was typed stays.
  - When the pull request is open, the form closes, its PR view tab opens, and a `surface` band with a `green` check says "Opened #12 on github.com". If one is already open for the branch, the button shows that one instead ("#9 is already open for loyalty").
- **Commit box:** a `PromptInput` (2–8 rows) on `surface`, with the field radius and a `border` hairline.
  - `Enter` commits and `Shift+Enter` adds a newline.
  - Below it are two buttons:
    - **Commit** fills the row. With something staged and a message typed, it is the sage primary button "Commit N files"; otherwise it is raised, in `text_subtle`.
    - **Draft** sits to its right (#224, ADR 0024). It is raised, with the sparkles icon, and asks an agent (the user's own Claude Code) for a commit message for what is staged, following the "Commit message instructions" setting (`git.commit_message_prompt`, Settings → Git; Conventional Commits by default). The tooltip names the agent.
      - While it works, it reads "Drafting…" in `sand` with a loader icon. A click cancels, and the commit box keeps what it had.
      - The reply replaces the commit box's text, to edit before committing.
      - With nothing staged, no agent available, or coqod down, it is in `text_subtle` and does nothing; the tooltip says why.
      - A failed draft shows under the buttons in `rose`. A click dismisses it.
      - The command palette's "Draft commit message" (Git) shows the pane and starts a draft.
- **Groups:** an upper-case section label with the count (`STAGED · 3`, `CHANGES · 3`, and `CONFLICTS · n` only when there are conflicts), plus a "Stage all" or "Unstage all" link in `text_subtle` on the right. "Changes" also has "Discard all" before it, which turns `rose` on hover.
- **File rows:**
  - Sizing: 26 px tall, `text_sm`, radius 9, with a `surface` hover.
  - Status letter: mono semibold at `text_xs`, 10 px wide. `M` is `sand`, `A` is `green`, `D` and `U` are `rose`, `T` is `lavender`, `R` (renamed, #226) is `blue`, and `?` is `text_subtle`.
  - After the letter comes the file name in `text`, then its folder in `text_subtle` at `text_xs` (the folder gives way first, then a long name ends in an ellipsis), then a 22 px `plus` (stage) or `minus` (unstage) icon button, always shown (tooltip "Stage" / "Unstage"). The full path is in the row's tooltip.
  - A rename reads `old → new`: the old name if the file stayed in its folder, else its old path. Staging or unstaging a rename moves both paths together.
  - An unstaged row that can be discarded has a 22 px discard button (`undo-2`, `text_muted`) before `+`, shown on the row's hover, or while the row's diff is shown (#1170). Intent-to-add files, unstaged renames, conflicts and nested repositories have none.
  - **Counts** (#1170): every row (not conflicts) has its `+a` in `green` and `−d` in `rose` (or `binary`) at `text_xs`, right-aligned in a 60 px slot that is there before they load, so a row does not shift when they land. They come from `git/diffFiles`, one call per side (HEAD → index for "Staged", index → work tree for "Changes"), off the UI thread: on first show, then on each `git/changes` event that touches the side (work tree or index for "Changes", index or `HEAD` for "Staged"). The rows keep the previous counts until the new ones arrive.
  - **While the side's diff tab is open** (#1170): the tab has no file list of its own, so the rows carry what it showed: the overlays' badges ("1 pending"), its counts, and the viewed checkbox (`diff::viewed_box`; a click marks the file, as the list's did). The row of the file the active diff tab shows is `surface_selected`.
  - **Menu** (right-click): **Open changes**, **Stage** / **Unstage**, **Discard changes…** (where discard is offered) and, while the diff tab is open, **Mark viewed** / **Mark not viewed**. A popover under the row; a click outside closes it.
  - Clicking a row opens its diff tab.
- **Discard confirmation:** discarding always asks first, in a card under the "Changes" label. It uses the file tree's delete-card language: `surface`, a `border_strong` hairline, the field radius and 12 px padding.
  - **Title:** "Discard the changes to “a.rs”?", or "Move “new.txt” to the trash?" when only untracked files are discarded. The icon is in `rose`.
  - **Files:** one mono `text_xs` line per file, up to six, then "and n more". Each line has the path, then, on the right in `text_subtle`, what the file loses:
    - `+a −d` (index → work tree);
    - "untracked";
    - "brings it back", for a deleted file;
    - "binary change".
  - **Detail**, in `text_muted`:
    - tracked files go back to their staged version (or the last commit's), and this can't be undone;
    - untracked files move to the trash, and Undo brings them back.
  - **Unsaved edits:** open tabs with unsaved edits to these files are named, with a `sand` alert icon.
  - **Buttons:** Cancel is raised. **Discard** (or **Move to Trash**) is `rose` at 18% with a 45% `rose` border.
- **Discard note:** after a discard, a `surface` band at the top of the pane shows a `green` check and says what happened, for example "Discarded the changes to “a.rs”" or "Moved “new.txt” to the trash".
  - While the trashed files are still the newest entries in the window's file history, a `sage` **Undo** link (a 22 px ghost button) restores them. The file tree's undo does the same.
  - An `x` (a 22 px icon button) closes the band.
- **Stashes:** one line: a chevron in the captions' column and "Stashes · n" after it (#1225) (no number when there are none), and a "Stash changes" link with a 22 px hit box (untracked files included) on the right. "Discard all", "Stage all" and "Unstage all" are such links too. A click on the line opens the list in place: one row per stash with Apply, Pop and Drop links. It starts folded; opening or folding it is saved in the workspace's state (`ui.git.stashes_open`, #1170).
- **Errors:** a failed write shows git's message on a `rose` 12% band above everything else. Clicking the band dismisses it.

The pane keeps itself current from `git/changes`, which covers edits, `git` runs in a terminal and other tools. A window's `GitModel` holds the state, and `GitModel::letter(root, path)` gives the same letters to the file tree (#163).

## Tab badge and status bar

These describe the root the pane shows (`GitModel::shown_root`: the picked root chip, else the first repository). Both update live, even while another sidebar pane is open (#227, `crates/coqo/src/git/chrome.rs`).

- **Tab badge:** the sidebar's "Git" tab reads "Git N", where N is the number of changed files (staged, unstaged, untracked or conflicted, each file once) in `sand`, 4 px after the title. A clean tree, or a folder that isn't a repository, shows no number.
- **Status bar:** the `branch` item at the start of the status bar shows the `git-branch` icon and the branch, with `↑n ↓m` against the upstream (`detached at <short oid>` for a detached `HEAD`). Without a repository it reads "No repository".
  - With a repository it is a button (a `surface` hover). It opens a 300 px popover above it with Fetch, Pull and Push rows: the icon, the name in semibold, and a short detail in `text_subtle` (`origin`, `origin/main`, `main → origin`).
  - The menu stays open while the operation runs (a `sand` loader on its row) and then shows the pane's notice, offers included. A click outside closes it.
  - While an operation runs, the bar adds "· Pulling…" after the branch. Afterwards it shows the result for six seconds (`rose` for a failure), so an operation started from the palette is seen without the pane.

## Fetch, pull and push

- **Palette:** "Git: Fetch", "Git: Pull" and "Git: Push" act on the root the pane shows.
- **Palette:** "Git: Create pull request" (`git.create_pr`) shows the pane with the form open.
- **Settings** (the "Git" section): `git.pull_mode` (Fast-forward only, the default, Rebase or Merge) and `git.auto_fetch_minutes` (0 = off, the default). **Pull the base before a new worktree** (`git.update_base_on_new_worktree`, on by default) sets how the New worktree form's "Pull <base> first" starts ([workbench.md](workbench.md), #1305). "Pull request instructions" (`git.pr_description_prompt`, multi-line) says how Draft writes a pull request's title and description. Auto-fetch is quiet: it shows nothing on success, and a failure only once until it changes.
- One operation runs at a time per window, and the daemon runs one at a time per repository. They run the user's own `git`, which never prompts (ADR 0034).

## Diff tab

The `git-diff` tab kind shows a root's changes in the review surface of board 4 ([diff.md](diff.md), #93): one tab for the unstaged changes (index → working tree, untracked files included) and one for the staged ones (`HEAD` → index).

- **Opening:** clicking a file row in the pane opens its side's tab, or switches to it, and shows that file.
- **No file list (#1170):** a git diff tab has no file list, whoever opens it: the pane, a review link in a chat, **Open in diff** in a file tab, a mod, a restored layout (a tab saved with a list loads without one). The pane is its list, and the header's stepper ("2 of 4", previous, next) moves between files. When the sidebar shows another pane, or is folded, nothing opens it: the tab still names the shown file (the file header's path, the stepper's "n of m", the tab label's `viewed/total`), and the stepper reaches the others. See [diff.md](diff.md#layout).
- **Label:** the `git-branch` icon, "Changes" or "Staged changes", and `viewed/total` in `text_subtle`.
- **Staging:** hunk buttons and line selections stage (in "Changes") or unstage (in "Staged changes") through `git/stage` / `git/unstage`.
- **Discarding lines:** in "Changes", a line selection also offers **Discard n lines…** ([diff.md](diff.md)).
- **Renames:** a rename is listed under its new path, and the header reads `old → new`. The diff compares the old path's content with the new path's.
- **Updates:** the tab reloads when `git/changes` reports the sides it shows.
