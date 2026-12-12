# Walkthrough player

This page covers the player of board 3 ("Code walkthrough"): an agent's walkthrough of a change, replayed step by step at the code. It comes from PLAN §7.6, issue #100 and [ADR 0020](../adr/0020-walkthroughs.md) (the data), on the diff view of [ADR 0021](../adr/0021-diff-view.md).

- **Code:** `crates/coqo/src/walkthrough/` (`player.rs` the tab, `popover.rs` the step popover, `diff.rs` the walkthrough's `DiffSource` and `DiffOverlay`, `marks.rs` the steps in ordinary file tabs) and `crates/coqo/src/files/editor/steps.rs` (a file tab's side of #260). The step markers and the popover's place in a file use the editor hooks of the questions (#74): `StepMark` / `show_step` on `FileEditor`, and labelled `CodeMarker`s and `overlay_room` in `coqo_ui::editor`.
- **Screenshots:** offscreen renders from `walkthrough_screenshots` and, for file tabs, `file_steps_screenshots`:
  `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored walkthrough_screenshots file_steps_screenshots`, downscaled to 1440×900.

![Step 2 at its code, in the editor](screenshots/walkthrough-dark.png)

![The same in the light appearance](screenshots/walkthrough-light.png)

![Step 2 in the walkthrough's diff](screenshots/walkthrough-diff-dark.png)

Light: [diff](screenshots/walkthrough-diff-light.png).

On a laptop (#789): at 1470×880 the card sits under the step's lines and only its body scrolls; in the 720 px window's short editor it takes the editor and the lines scroll out of view.

![Step 2 on a 1470×880 window](screenshots/walkthrough-laptop-dark.png)

![Step 2 on a 1280×720 window](screenshots/walkthrough-1280x720-dark.png)

## Opening it

- The chat's card "Walkthrough published: <title> · n steps" and the rows of the session panel's "Walkthroughs" card dispatch `OpenWalkthrough`. The workbench opens the walkthrough's tab (or shows it if it is open) at the **first unread step**, with its popover at the code and the keyboard in the popover.
- The tab kind is `walkthrough`, keyed by the walkthrough id. Its saved state is `{ workspace, id, step, mode }`, so a restored tab comes back at the same step.

## Layout

The tab is padded 10 px, with 10 px between its parts, as the board's window is.

- **Header (declutter, #1171):** one row on a `border` hairline, no card (#1213): the code-file icon, "Walkthrough · <title>" at 14 px semibold (truncated; the scope, file count and "written by <provider>" are its tooltip), the scope and file count beside it at 12 px in `text_subtle` ("working tree vs HEAD · 2 files", as on the board), the coverage chip, **Explain the rest** (a neutral raised compact button, its label centred; only the coverage is `rose`, #1225) and the storage chip, all three 24 px high ("Stored locally", "In .coqo/walkthroughs", "Attached to PR #n" with **View comment**), an 80 px progress bar with "n of m understood", and the fold. A **Summary** toggle (chevron and the word) sits on the row when the walkthrough has a summary; the summary (markdown, links working) opens under the row and starts folded, so the header is one row. The choice lasts for the tab, like the header's and the step list's folds, and is not saved. Folded (small tab, or by the fold) it is the title (the summary stays folded away, its choice kept), coverage chip, **Explain the rest** and progress.
- **Coverage** (#264, board 3's coverage guard) is the header's chip, not a banner. "Coverage not checked" is a quiet `surface` chip (why in its tooltip). While changed hunks are uncovered the chip is `rose` ("Coverage 13/15", circle-alert); a click opens a floating list (`coqo_ui::popup`) under it: "14 of 15 changed hunks covered." in semibold `rose` with the chat card's sentence in `text_muted`, then up to eight hunks as mono `blue` `path:lines` links with their change in `text_subtle` ("and n more" after). A link goes to the hunk: in diff mode it scrolls the walkthrough's diff there; in the editor it opens the file at the hunk's lines in a tab of its own (a deleted file switches to the diff) and closes the list. **Explain the rest** ("Ask <provider> to explain it" in its tooltip) sends the publishing session the list, as the chat card's does: it opens (or shows) that session's chat and sends it, or leaves it in the composer while a turn runs. The chip follows `walkthroughs/get` and goes when every hunk is covered.
- **Step list:** 320 px wide by default (drag edge, saved width, fold), no fill: a `border` hairline on its right (#1213). Its rows are the shared 28 px list rows; the selected one is filled (`surface_selected`), without a border. Titles are regular weight, `text_muted` and `text` when selected; the number in `text_subtle` (#1225). The acceptance criteria sit under a hairline, not on a card. The code beside it runs flush, with no bordered card; its bar has the Editor | Diff view segmented control and **Open file** as a 22 px link button.
  - The `STEPS · READING ORDER` label.
  - One 28 px line per step: its number, the title (truncated), a dot in the step's worst risk colour for medium and high, and `✓` in `sage` (understood) or `?` in `sand` (asked about). The full title, kind and file, risk and state are its tooltip.
  - The shown step is `surface_selected` with a `sage` hairline at 45%; other rows get a `surface` hover. A click goes to the step.
  - At the bottom, on `surface`: **Acceptance criteria**, each with its status glyph (as in the session panel), its id in `blue`, "Met · steps 1, 3", and its text. The board has one line ("AC1 steps 1, 3"); the status and text were added because the scope asks for the criteria with their status.
- **Main card:** a `border` hairline at the panel radius.
  - **Bar:** "Step n of m" in `text_subtle`, the anchor as `path:start–end` in mono on `surface`, **Open file** (a file tab at the lines), and on the right the segmented **Editor | Diff view** toggle. In Diff mode the diff draws no header of its own (`DiffView::set_own_header(false)`, #1225): the bar has its file stepper (the versions and counts in its tooltip) and the **Side by side | Unified** toggle before **Editor | Diff view**; the diff's file list stays.
  - **Body:** the step's file in an editor (the file's live buffer: it can be edited, and its questions show), or the walkthrough's diff.

## Step markers

- **In the editor:** every step anchored in the file has a numbered badge in the gutter gap (16 px high, radius 5, 10 px bold `panel` text) and a 3 px strip. The shown step's badge, strip and lines are `sand` (#529): a 12 % `sand` band over every one of its ranges, its gutter strip the only edge (no outline, #1225), over the text without recolouring it. The other steps are `sage` at half strength, with no band. A click on a badge goes to that step and anchor.
- **In the diff:** the same badges in the diff's gutter lane on each step's first line (new side), and the popover in a slot under its last line. The shown step's ranges (every anchor of the step) are marked above the add and remove tints, which stay visible underneath (#529): a 2 px `sand` bar at the rows' left edge and a 12 % `sand` fill on every row of the range, a removed row between the range's lines included (no outline, #1225). The text keeps its colours; a soft-wrapped row is covered whole. Board 3 itself shows only the add tint on the step's rows. The diff is the scope's base (the commit it resolved to when published) against the working tree, or against the head commit for `commits` and `pr` scopes, untracked files included. It opens unified so the popover has room beside the step list; `m` switches as anywhere.

## In ordinary file tabs (#260)

![Step 2 of the walkthrough in the file's own tab, under an agent's question stacked on step 1](screenshots/file-steps-dark.png)

Light: [file tab](screenshots/file-steps-light.png).

A file opened on its own (Files, Open file, a link) shows the steps too, so the walkthrough is at hand while the code is edited.

- **Which walkthroughs:** the workspace's *active* ones (`WorkspaceWalkthroughs`, one per workspace):
  - each publishing session's **newest walkthrough that is not fully understood** (an older one of the same session is likely superseded; a finished one has nothing left to read);
  - every walkthrough **open in a player**, finished or not, while the player is open.
  The list comes from `walkthroughs/list` and follows `walkthroughs/changes`; the active ones are loaded with `walkthroughs/get` (anchors resolved against the files and open buffers), again on each change and when a file tab opens its buffer.
- **Markers:** the same numbered badges and strips as in the player, at **half strength**; the step whose popover is open is at full strength, with the `sand` band of its range. Orphaned anchors have none. A tab the player opened for itself shows only the player's markers.
- **Edits and live updates:** the badges follow edits like a question's, keep their place while the daemon's lines agree, and move when `walkthroughs/changes` brings a new resolution (another window's marks, a walkthrough published again). A walkthrough whose last step is marked understood stops being active and its markers go, unless a player shows it; closing that player takes them away.
- **Click:** opens the step popover in place (below), with the keyboard in it.
- **Popover in a file tab:** the player's popover with these differences:
  - the header says "<walkthrough> · Step n of m" and shows the anchor without the ‹ › arrows;
  - the buttons are **Open in player** (raised; the player at this step, see `OpenWalkthrough { step }`), a flat **Close** and the primary **Mark understood** / **✓ Understood**;
  - there is no Previous / Next and no asking (the player's). **View as diff** and the **Read first** links open the player at that step;
  - `Esc` closes it and `u` marks the step understood (key context `StepPopover`).
  Understood calls `walkthroughs/setStepState`: the player, the session panel and other windows follow through `walkthroughs/changes`.
- **Toggle:** **Toggle walkthrough markers** in the command palette (Walkthrough category, no default key) hides or shows them in the current workspace's file tabs. Hidden is kept in the workspace's state (`ui.walkthrough.markers: false`).
- **Renames:** the daemon moves the steps' anchors with a renamed or moved file (#288) and publishes the change; the tab follows its file and shows the steps at the new path.

## Markers on one line

Questions (#74), the user's threads (#229), walkthrough steps and review threads (#258) all use the gap between the line numbers and the code. When several start on the same line they **stack**: one glyph shows, with a 7 px dot in the colour of the next one at its top right. Which one shows is decided by priority (`files::editor::layer`), highest first:

1. a question an agent is **waiting** on (50);
2. an agent's **question or note** (40);
3. a **review thread**, pending or open (30);
4. a **walkthrough step** (20);
5. a **thread the user started** by asking about code (10);
6. a **resolved review thread** (5).

What blocks the agent or needs the user comes first, then what others wrote for the user, then the user's own notes. Among equals (two walkthroughs with a step on one line), the one set first wins: the newer walkthrough. While a marker's popover is open its glyph is the one shown, and a click on it opens the **next** marker of the stack, so repeated clicks cycle through them. Bands and strips are drawn for all of them. Opening a question over a file tab's step popover closes the step popover.

## Step popover

A `popover` card (radius 18, 20 × 18 px padding, 14 px gaps), under the step's lines with the caret pointing at them, like a question's (see [questions.md](questions.md)). Top to bottom:

- **Header:** the kind badge (upper case, `panel` text on `sage`), "Step n of m", in a file tab the anchor as `path:lines` on `panel` (the player's bar shows it there), and with several anchors "‹ anchor 1 of 3 ›" to cycle through them, kept together when the row wraps. The card is compact so it fits a laptop's editor: 16 × 12 px padding, 10 px gaps, 19 px lines in the columns, and buttons 5 px tall padding.
- **Title:** 16 px semibold.
- **Question field** while asking (see below).
- **Content**, which scrolls when the card is taller than the editor, so the buttons stay in sight: the editor gives the card the room under the step's lines (`overlay_room`), and the content takes what the header, title, question field and buttons leave of it, as laid out:
  - **Code moved:** when the anchor is fuzzy or orphaned, a `panel` box with a `sand` alert, "Code moved: …", **View as diff**, and the code as published in mono. An orphaned anchor has no marker; its popover sits at the top of the editor.
  - **What it does** and **Why it's done this way** side by side (each at least 240 px, wrapping), markdown.
  - **Risks:** a row per risk with no fill (#1213, board Next-Walkthrough): a 7 px dot and the severity in sentence case, **High** `rose`, **Medium** `sand`, **Low** `sage`, at 12 px semibold, then the text.
  - **Meets:** the criteria the step refers to, with status glyph, id in `blue` and text. **Read first:** the steps it depends on, as links.
- **Buttons:** **← Previous**, **Ask** ("Ask <provider> about this step" in its tooltip; raised, `sand` text and hairline, as the board's amber button), then on the right **Mark understood** / **✓ Understood** and the primary **Next step →**. Previous and Next dim at the ends.

### Asking about a step

**Ask** opens a field under the title ("Ask <provider> about this step"). `Enter` or **Ask** sends it, `Esc` or **Cancel** closes it. The question goes to the agent session that published the walkthrough as a thread pinned to the anchor's lines (`questions/ask`, #229), so the agent gets the code with it and its answer shows in the thread's popover and in the chat. The step is marked `question` (`?` in the list), and the popover shows "You asked <provider> about this step. Open the thread". If the session is busy or gone, the field shows why in `rose`.

## Keyboard

Key context `WalkthroughPlayer`. A focused text field (the code, the question) gets its characters first.

| Key | Does |
| --- | --- |
| `n`, `→` | Next step |
| `p`, `←` | Previous step |
| `u` | Mark understood, or unread again |
| `d` | Editor or diff |

## Progress

**Understood** and asking call `walkthroughs/setStepState`; the list, the bar and the tab's "n/m" change at once. The player follows `walkthroughs/changes` for its workspace and reloads its walkthrough when it changes (another window's marks show live; a deleted walkthrough says so). Reloads re-resolve the anchors; markers keep following edits made in the meantime.

## Not yet

- **Attach to PR** (board 3's header button): M8.
- Asking about a step and Previous / Next from a file tab's popover: the player has them (**Open in player**).
