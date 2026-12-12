# Diff review

This page covers the review surface of board 4 ("Diff review"): a file list with "viewed" checkboxes, and one file's diff side by side or unified. It comes from PLAN §7.7, issue #93 and [ADR 0021](../adr/0021-diff-view.md).

- **Code:** `crates/coqo/src/diff/` (`DiffView`, the sources, hunks, viewed marks) on `coqo_ui::diff` (the body, over gpui-component's `Diff`).
- **Where it shows:** the `git-diff` tab, one per root and side (see [git.md](git.md)). Walkthroughs (#100) and pull requests (#103) reuse it with their own sources.
- **Screenshots:** offscreen renders from `diff_screenshots`:
  `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored diff_screenshots`.

![The review surface, side by side](screenshots/diff-dark.png)

![The same in the light appearance](screenshots/diff-light.png)

## Layout

Since the declutter (#1170, [declutter.md](declutter.md)) the view is one `panel`: its regions are divided by `border` hairlines, not cards.

- **Header row** (about 40 px, a hairline under it), left to right:
  - the source's title ("Review changes") at `text_md` semibold, cut with an ellipsis;
  - in `text_muted` at `text_xs`: `<head> vs <base> · N files ·`, then the total `+a` in `green` and `−d` in `rose`, then, when an agent session changed the files, `· made by Claude in "<chat>"` (the provider's display name and the chat's title, from the daemon's record, #286; cut with an ellipsis, the whole phrase in its tooltip);
  - the **file stepper**: a `chevron-left` button, "2 of 4" (its tooltip says "n of m viewed"), a `chevron-right` button. The buttons show the previous and next file, as `Shift K` / `Shift J` do, and are dimmed at the ends;
  - the layout toggle, a segmented control on `ground`: "Side by side" and "Unified"; the chosen one is raised in `text`, the other is flat in `text_muted`;
  - the overlays' header content (the pending review's count and send button, the change map).
  - What doesn't fit in a narrow tab wraps under it rather than leave the view.
  - An owner with a header of its own draws the stepper and the toggle there instead (`DiffView::set_own_header`, `diff::stepper`, `diff::mode_toggle`): the skeleton review does.
- **File list:** 280 px wide (dragged from 140 to 640 px, `ui.diff.files_width`), a hairline on its right, then the drag edge.
  - **Head row:** the `FILES` section label, `n of m viewed` in `text_subtle`, and the fold button.
  - **Rows:** the shared 28 px list row, radius 8, `text_sm`; the selected one a plain `surface_selected` fill with no border (#1225): the viewed checkbox first (as on board 9), the change letter in mono semibold (`M` in `sand`, `A` in `green`, `D` in `rose`, `?` in `text_subtle`, `T` in `lavender`), the file name (in `text`, or `text_muted` once viewed; cut with an ellipsis; a name the list has twice gets its folder's name in front, `pricing/mod.rs`), the overlays' badges ("1 pending"), `+a` in `green` and `−d` in `rose` (or `binary`). The viewed checkbox is 16 px, radius 5, with a `border_strong` hairline, or `sage` with a `ground` check). The full path (`old → new` for a rename) is in the row's tooltip. The language glyph is in the file header.
  - **Row states:** the shown file is `surface_selected` with a `sage` hairline at 40%. Other rows get a `surface` hover.
  - **Clicks:** clicking a row shows that file. Clicking its checkbox only marks it.
  - **Fold:** the fold button, or a view narrower than 760 px, folds the list to a slim strip with the unfold button and `viewed/total` (#769).
- **No file list** (`DiffView::set_file_list(false)`): a caller that has a list of its own beside the view leaves it out. Every git diff tab (the working tree's or the index's changes) does, whoever opens it: the Git pane is its list ([git.md](git.md#diff-tab)). Every other view (a commit, a pull request's Files tab, a skeleton, a walkthrough, a mod's proposal) keeps it. Without it there is no fold strip and no drag edge, the diff has the full width, and what the list showed moves:
  - the shown file's viewed checkbox sits at the start of the file header (its tooltip "Mark viewed"), and its badges after its counts;
  - the stepper moves between files, and `Shift J` / `Shift K` still do;
  - an overlay's note under the list sits under the body (the pending review has none: its explanation is the tooltip of its count);
  - the Git pane's rows show each file's counts, viewed mark and badges, and the shown file's row is selected.
- **The diff:**
  - **Without a file list** (the Git pane's diff, board Next-Git, #1213) there is one header row: the shown file's viewed box, glyph and path (14 px semibold) are its title, then "<head> vs <base>" with the file's `+a −d` (the view's title and totals in their tooltip), the stepper, the layout toggle, and on the right the file's badges, the overlays' actions and **Discard n lines…** / **Stage n lines**. The code runs flush under the header's hairline, with no card and no box: the diff body draws no border of its own (#1225, `third_party/gpui-component/PATCHES.md`). The header's facts are 11.5 px `text_subtle`, the counts in mono. The file header shows the folder in `text_subtle` and the name in semibold `text`. Fold rows ("n lines not in patch", "n unchanged lines") are 22 px.
  - **File header** (with a file list): one fixed 38 px row on a hairline: the glyph, the path in semibold, `+a −d`, then, on the right, `base → head` in `text_subtle` and `text_muted`. With lines selected in a stageable diff, a raised **Stage n lines** (or **Unstage n lines**) button sits before the sides. A rename's path reads `old → new`.
  - **Discard (#226):** in a diff whose source can discard (the unstaged git diff), a selection also shows a raised **Discard n lines…** in `rose` before the stage button. It never discards at once. A confirmation band opens under the header, in `surface` with a `border_strong` hairline and radius 10:
    - the `undo-2` icon in `rose`;
    - "Discard n changed lines in “a.rs”?" in semibold;
    - which lines go and come back, and that this can't be undone, in `text_muted`;
    - a raised Cancel, and **Discard n lines** in `rose` at 18%.

    A hunk is discarded the same way (`DiffView::request_discard_hunk`). Showing another file drops the question.
  - **Error band:** a failed stage shows git's message on a `rose` 12% band under the header. Clicking the band dismisses it.
  - **Body:** in a card inset 12 px, with radius 14 and a `border` hairline.
  - **Footer:** in a stageable diff, a centred hint between two hairlines: "Drag line numbers to select lines, or use a hunk's button, to stage" ("…to select lines to stage or discard, or use a hunk's button to stage" where discarding is possible).

## The body

- **Type:** mono at 13 px on a 20.8 px row (gpui-component's 1.6 line height). Board 4 has 12.5 px on 23 px. The component sizes rows from the theme's mono size, and the editor's 13 px is kept for both.
- **Gutter:** line numbers in `text_muted`. In split mode, the old side's numbers are on the left and the new side's on the right.
- **Line tints:** removed lines are `rose` at 12% and added lines `green` at 12%. Changed words between paired lines are the same colour at 30%. Split mode shows no signs (as on the board), and unified mode shows `+` and `−`. A line with no counterpart in split mode gets an empty filler.
- **Syntax:** the editor's highlight theme (keywords `lavender`, types `bolt`, functions `blue`, strings `green`, comments `text_subtle` italic) on both sides.
- **Folds:** unchanged runs fold to three lines of context. A fold row holds "N unchanged lines" (opens all of them), plus up and down arrows that open 20 lines at a time when the run is longer than that.
- **Staging (git sources):** each hunk's first changed line has a button in the marker lane: `+` to stage or `−` to unstage, in `sage`, with a `surface_strong` hover. Drag over the line numbers to select lines; `Shift` extends the selection.

## Comment threads

Threads and the pending review come from #94, sending it to the agent from #95, and both are in [ADR 0022](../adr/0022-review-threads.md). The code is in `crates/coqo/src/threads/` (`WorkspaceThreads`, `ThreadsOverlay`), and the overlay is attached to every `git-diff` tab. Screenshots are offscreen renders from `threads_screenshots`:
`COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored threads_screenshots`.

![Threads in the review surface](screenshots/threads-dark.png)

![The same in the light appearance](screenshots/threads-light.png)

![The send popover (#95)](screenshots/threads-send-dark.png)

![Claude addressing the review: its reply in the thread, which stays open until the turn ends](screenshots/threads-addressing-light.png)

(`threads-send-light.png` and `threads-addressing-dark.png` are the other appearances.)

- **Starting one:**
  - The `+` beside the hovered line, or at the end of a selection (drag the line numbers), opens a composer under that line.
  - The composer is a `surface` card, radius 16, with a `border_strong` hairline. It holds a "You · line N" head, a "Leave a comment" field, a raised **Add to review** button and a flat **Cancel**. `Enter` adds, and `Esc` cancels.
  - A new comment is *pending*.
- **Where it shows:** a thread shows on the side whose file version it was made on, under its last line. A thread on the whole file, or one whose code changed away or is outside the diff, shows under the file's header ("Outdated", with the original code in mono).
- **Thread card** (as on board 4):
  - The card is `surface`, radius 16, with a `border_strong` hairline, or `sand` at 50% while pending.
  - **Each comment:**
    - a 22 px avatar (radius 8): the author's initial on their colour at 18%. The user is `sage`, an agent `lavender`, and GitHub `blue`;
    - the name in semibold, and "line N" on the first comment;
    - "edited", when the comment was edited;
    - on the right, **Edit** (the user's comments) and a `sand` **Pending** pill with `ground` text;
    - the body, rendered as markdown.
  - **Footer band** (`panel_raised`):
    - the "Add to this thread" field (`Enter` adds a pending reply);
    - a raised **Reply** button;
    - flat **Resolve** or **Reopen**;
    - **Discard**, which drops the user's pending comments, and the thread with them if nothing else is left.
- **Resolved threads** fold to one `surface` row: a `sage` ✓, `Resolved · "first comment" · last comment`, and a **Show** button.
- **Gutter and tints:**
  - A `MessageCircle` marker on the thread's first line: `sand` while it has pending comments, `sage` once it is resolved, `blue` otherwise. Clicking it focuses the reply field, or opens a resolved thread.
  - Pending threads' lines are tinted `sand` at 10%.
- **The pending review:**
  - **Header, after the layout toggle:** "N pending" in `sand` semibold (its tooltip explains the pending review: "Comments collect as a pending review. Sending delivers them to the agent in one message, with the code they point at and the surrounding diff. Claude's replies appear in the same threads."; #1170), a flat **Discard**, and the primary **Send N comments to Claude ↑** (the default chat's agent; #95).
  - **Send popover** (#95), under the button, as the ask popover (#229): a `MessageCircle` in `sage` and "Send N comments to the agent"; a "To" row of pills, one per chat ("Claude · <chat title>", the default first and selected in `blue`) and **New chat**. The default is the chat whose agent last changed the commented files, as the daemon records it (#286), even when its tab is closed or after a restart; without a record, an open chat tab whose transcript edits them; then the shown chats; a muted note ("\"<chat>\" made this change. Each comment goes with its lines, the code and the thread so far; the replies land in these threads."); an error line in `rose` (a chat in a turn: "\"<chat>\" is in the middle of a turn. Wait for it to finish or pick another chat; your N comments stay pending."); raised **Cancel** and primary **Send** ("Sending…" while it goes). A click outside closes it.
  - **While the agent addresses the review:** a `lavender` pill at 14% in the header, a dot and "Claude is addressing N comments". Replies land in the cards live, with the agent's `lavender` avatar and name. A thread the agent resolves stays open until the turn ends, then folds; the folded row names the agent: `Resolved · "first" · Claude: last`.
  - **File rows:** "N pending" in `sand` before the stats (on the Git pane's rows, and in the shown file's header, when the view has no file list).
  - **Footer hint:** "Press + beside a line, or after selecting lines, to comment", joined to the staging hint.
  - The counts cover threads started in this diff.

## Keyboard

The keys work while the diff has focus (click the code or a file row):

- `j` / `k`: next and previous hunk;
- `Shift J` / `Shift K`: next and previous file;
- `v`: mark the shown file viewed, or not;
- `m`: side by side or unified.

The body's own keys also work: arrows and page keys scroll, `Ctrl C` / `Cmd C` copies the selection.

## State

- **Layout:** the last one chosen, per workspace (`ui.diff.mode`).
- **Viewed:** per workspace and diff (for example "this root's unstaged changes"). A mark holds the file's change: when the change differs (new edits, or a hunk staged out of it), the file is no longer viewed. The tab label shows `viewed/total`.
- **No file list:** not saved: a git diff tab never has one, and a tab saved with `"files"` in its state loads without it.
- **Viewed held by an owner (#851):** a view whose owner keeps the marks itself (`DiffView::set_external_viewed`) stores nothing; a tick is reported to the owner (`DiffViewEvent::ViewedSet`), and the owner's marks win. The skeleton review does this: the tick is its seen mark, and the source names it ("n of m seen"). An overlay can also put actions in the shown file's header (`DiffOverlay::file_actions`, the skeleton's **Edit**), and the view tells which lines are on screen (`DiffView::visible_lines`).

## In file tabs (#258)

![A pending review thread open in the file's own tab](screenshots/file-threads-dark.png)

Light: [file tab](screenshots/file-threads-light.png). Offscreen renders from `file_threads_screenshots`: `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored file_threads_screenshots`.

A thread is visible where the code is edited, not only in the diff.

- **Which threads:** those pinned to the **work tree** version of the open file (`version: worktree`, the new side of the unstaged diff), whose code was found. Threads pinned to the **index** or a **revision** are not shown in file tabs: their text is not what the tab edits, and their lines may not exist in it. The staged diff and the PR view show them. Orphaned threads ("Outdated") show in the diff only.
- **Marker:** a 13 px `MessageCircle` in the gutter gap on the thread's first line, as in the diff: `sand` while it has pending comments, `blue` when open, `sage` once resolved, with the 3 px strip over its lines and, while pending, the `sand` 10% band. **Resolved threads are hidden** unless "Toggle resolved review threads in files" (command palette, Review category) shows them; the choice is per workspace, for the session.
- **Where:** the daemon resolves a thread's anchor against the saved file. The marker follows edits in the tab while the daemon's lines stay what they were when it was placed; saving the file lists the threads again, and the new lines win.
- **Click:** opens the thread's card in place, under its lines (the same card as in the diff: comments, the reply field, **Reply**, **Resolve** / **Reopen**, **Discard** of pending comments, **Edit** of the user's own; a resolved thread does not fold), with the keyboard in the reply field, plus **Open in diff** (the root's unstaged diff, at the thread) and **Close**. `Esc` closes it (outside the field). A reply is pending, as in the diff, and shows there at once: both follow the workspace's `WorkspaceThreads`.
- **Stacking:** a review thread ranks below an agent's question and above a walkthrough step; a resolved one below everything (see [Markers on one line](walkthrough.md#markers-on-one-line)).

### Starting a thread in a file tab (#311)

![The diff's composer under the selected lines of a file tab](screenshots/file-comment-dark.png)

Light: [composer](screenshots/file-comment-light.png). Offscreen renders from `file_comment_screenshots`: `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored file_comment_screenshots`.

- **Entry points:**
  - **Add review comment** (command palette, Review category), `Ctrl Shift M` (`Cmd Shift M` on macOS) in a file tab. It comments on the selected lines, or the cursor's line without a selection; a selection ending at the start of a line leaves that line out (as asking about code).
  - **Alt-click** (`Option`-click on macOS) on the gutter's blue ask button (#229, [questions.md](questions.md#asking-about-code-229)). A plain click still asks an agent: the one button keeps its one-click meaning, and the gutter gap stays one glyph wide. A menu on the button was considered and left out: it would cost asking a second click.
- **The composer:** the diff's own (the `surface` card, "You · lines 3–5", "Leave a comment", raised **Add to review**, flat **Cancel**), drawn over the code under the lines as the thread card is, with the keyboard in its field. `Enter` adds; `Esc` cancels, and the keyboard goes back to the code. Typing in the field fires no shortcut (the tab's keys are behind a modifier, and view keys are kept out of text fields, #266).
- **The thread:** `threads/create` on the **work tree** version of the file (`version: worktree`, `side: new`), the lines 1-based, `diff: git:<root>:index..worktree`, pending. So it is in the root's **unstaged diff**: its "N pending", the file row's count, and **Send N comments to <agent>** (#95) count it, and its card shows there.
- **Afterwards:** the composer gives way to the new thread's card at its sand marker, with the keyboard on the card (`Esc` closes it; a click in the field replies).
- **Unsaved edits:** the daemon pins a thread to the saved file, whose lines may differ from the tab's. While the tab has unsaved edits the composer opens anyway, with a `sand` note, "Save the file first: review comments are pinned to the saved file.", and **Add to review** waits. Saving (`Ctrl S` works from the field) lifts it. Coqo never saves for the user.
- **Not in** a walkthrough player's own tab, which shows no review threads.
- **Not yet:** threads on the index or a revision from a file tab.

## Not yet (later issues)

These parts of board 4 come with the issues that give them meaning:

- The **Walkthrough overlay** button. The walkthrough player (#100, [walkthrough.md](walkthrough.md)) shows its change in a `DiffView` of its own instead, with its steps as an overlay.
- Provenance ("made by Claude in …") in the header, and defaulting the send target to the session that made the change after its chat is closed (#286).
