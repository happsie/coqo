# Skeleton review

This page covers design board 9, "Skeleton review": how a proposed skeleton is reviewed in the workbench, and the skeleton's smaller surfaces. It comes from PLAN §7.11 and principle 9 ("Care over speed"), and issue #273. The board is in the private design canvas (`project/SkeletonReview.dc.html`). This page records its layout and visual language in words and tokens; the canvas itself is not copied here.

The board's example is a skeleton for partial refunds in a Kotlin payments service. It has two new files, one changed function with four flow steps, a removed function, a moved enum, a new enum constant and three decisions.

## v1 and later

The skeleton ships in two parts. The board draws the v1 surfaces in full and the later ones as lighter sketches in a section of their own, labelled "Later".

| Part | Surfaces |
|---|---|
| **v1** | `propose_skeleton`; the review (outline with seen marks, steps in place as ghost lines with a detail under each, decisions as anchored questions, review comments, Approve gated on every decision answered and every element seen, Send back); editing steps in the review; the chat card; the `skeleton.mode` control. Text only since #753: see *As built (#753)* at the end, which supersedes what this page says about stubs |
| **Later** | the drift banner; the session panel's stage line; the walkthrough grouped by skeleton element |

## Colours

The skeleton adds no tokens. Its code uses the editor's syntax theme (the same `highlight_theme` the editor and the diff view read) and re-reads it when the appearance changes, so a flow's code is as legible in light as the diff. It uses these, with the meanings they have elsewhere:

| Token | In the skeleton |
|---|---|
| `blue` | The skeleton's own colour: flow steps (ghost lines), step badges, the review tab's icon, the `skeleton.mode` chip while it is not `never`, "changed in r2" marks |
| `sand` | What still needs the user: unanswered decisions, the Approve reason, pending review comments, the proposed-skeleton chat card |
| `sage` | Seen marks, answered decisions, Approve itself, the ready state |
| `green` / `rose` | In a revision compare, a step that was added or removed (stub lines before #753) |
| `lavender` | The `MOVED` tag |
| `text_subtle` | An element that is not seen yet (hollow ring), file paths in the outline |

Change tags are upper case, 10–10.5 px bold, 0.06 em letter spacing, coloured text with no fill: `NEW` `green`, `CHANGED` `sand` (as the diff's `M`), `REMOVED` `rose`, `MOVED` `lavender`.

## The review tab (v1)

The review is a workbench tab, "Skeleton · <title>", with the `list-tree` icon in `blue`. It opens from the chat card, from the alert, and from the session panel. The tab is the `panel` card at the panel radius. Inside it, top to bottom:

### Header

- **Left:** "Skeleton review · <title>" at 15 px semibold. Under it, at 12 px in `text_muted`: `r1 · proposed by Claude in "<chat>" · nothing is written until you approve`. The counts are in the overview, not here.
- **Right:**
  - a `surface` chip, "Claude Code in plan mode · read-only", while the provider's read-only mode holds the session (spike S8);
  - From r2 on, a segmented control on `ground` (as board 4's layout toggle): **r2 vs r1** | **r2 vs working tree**.

### Overview

Under the header, a `panel_raised` card (radius 12) says what Claude intends: an `INTENT` section label with the counts on the right ("3 files · 4 elements · 2 flow steps · 2 decisions", 12 px `text_muted`), and under it the proposal's `summary` in 13.5 px `text` on 22 px lines, at most three lines (the tooltip has the whole text). It is the draft's `summary` field, so `propose_skeleton` needs no new field.

### Outline

The outline is a 300 px `panel_raised` card, radius 14, with 12 px padding. It scrolls on its own.

- **Head:** `OUTLINE · R1` (section label) and "n of 7 seen" in `text_subtle`.
- **Folder rows:** mono 11.5 px in `text_subtle`.
- **File rows:** 12.5 px, the language glyph, the file name and the file's change tag.
- **Element rows:** one 28 px line each, buttons, radius 10, indented 22 px, holding:
  - a kind glyph in mono 11 px `text_subtle` (`ƒ` function, `C` class, `E` enum or constant, `T` tests);
  - the symbol in mono 12.5 px, with an ellipsis when it is too long;
  - `edited` in `blue` 11 px when the user edited it, and the decision mark (`◆` or `✓`) when it has a decision;
  - the **seen mark** on the right: a 16 px `sage` disc with a `panel` check once seen, or a hollow 1.5 px `text_subtle` ring before. The accessible name says "seen" or "not seen yet". The mark is a toggle (#752): a click marks the element seen, or not seen yet, by hand, without navigating.
  - The current element is `surface_selected` with a `sage` hairline at 45 %. A changed element in a later revision has a `blue` 45 % hairline.
  - The role, the change tag and "changed in r2" are in the tooltip, not on the row.
- **Flow step rows**, under their function and indented 44 px, one 26 px line:
  - the step's number badge;
  - the step text at 12 px in `text_muted`, ellipsised (the tooltip has all of it);
  - on the right, `◆` in `sand` when the step's decision is unanswered, or `✓` in `sage` once it is answered.
  - A click shows the step in the diff and opens its decision.
- **Decisions:** a `DECISIONS` label with "n of 3 answered", then one line per decision, radius 10: the mark, the short question (ellipsised) and the answer's letter in `sage` ("B", "Your words" shows as its first word) or `open` in `sand`. The element, the question in full and the answer are in the tooltip.
  - An unanswered card is the board-2 sand card (`#2A2620` with the `#4A4232` hairline).
  - An answered card is `surface`.
  - The card whose popover is open is `surface_selected` with a `sand` hairline at 50 %.

### Stub diff (before #753)

The stub diff was the board-4 diff body, unified, one card per file in proposal order. Each card has radius 14 and a `#191A1D` body.

- **File header:** on `panel_raised`. It holds the glyph, the path in semibold, the change tag, and `+a −d`, plus "· n flow steps" when the file has any. "stubs vs working tree" is on the right in `text_subtle`.
  - A file whose element is not seen yet shows "Not seen yet" with the hollow ring.
  - A **moved** file with no other change is one header row only: `old/path → new/path` in mono and "<symbol>, unchanged".
- **Code rows:** mono 13 px on 23 px rows. The old and new line numbers are 40 px each, then an 18 px sign column. Added and removed lines are tinted as in the diff (`green` 11 %, `rose` 12 %). Stub bodies are the language's own placeholder (`TODO()` in Kotlin, `todo!()` in Rust).
- **Flow steps as ghost lines:**
  - Each step is a row of its own between the existing statements, at its insertion point, with no line numbers. Nothing is written into the file.
  - The row is at least 32 px high, with an indicator-colour 10 % band.
  - The **indicator colour** is `blue` with its saturation raised (about 1.7×, capped at 85 %), so it does not read as matte beside the muted palette. It is used for the number badge, the rule and the band. The badge sits right-aligned in the 98 px gutter: 16 px high, radius 5, 10 px bold `panel` text.
  - The text is indented to the code's indentation and starts at a 2 px solid indicator rule. It is in the UI font at 14 px, medium weight, `text`, on 22 px lines (the editor is 13 px mono), because it is intent and not code.
  - A step the user reworded has "· edited by you" after it in 11 px `text_subtle`.
  - A step with a decision has a chip on the right: "◆ Decision · not answered" (`sand` text on `sand` 16 %), or "✓ <answer>" (`sage` on `sage` 16 %). A click on the chip opens the popover.
- **Decisions on shape elements:** on the element's line. A `sand` ◆ goes in the gutter, with the board-2 tint (`sand` 7 %) and a 2 px `sand` inset on the line number, and the same chip on the right.
- **The open decision's range** is marked as the walkthrough's active step is (#529): while its popover is open, every row it is about (all the changed lines of its element, or all the current steps of a flow) has a 3 px `sand` bar at the left edge and a `sand` 10 % fill, and the rows together have one 1 px `sand` outline (top on the first row, bottom on the last). A one-row decision has the whole outline on its row. Closing the popover clears it.

### Editing in the review (v1)

Editing in the review is the normal path (PLAN §7.11).

- **Stubs** are editable text in place: rename, change a signature, move. The user's edits become the contract.
- **A hovered flow step:**
  - The band strengthens to `blue` 12 %.
  - Three controls appear at the right: a drag handle (six dots, `text_muted`, accessible name "Move step n"), a raised **Edit** and a flat **Delete**.
  - Dragging reorders the step, or moves it to another insertion point.
- **Adding a step:** after the last step of a function, a dashed `blue` hairline button, "+ Add a step here", radius 8, in `blue` 11.5 px.

### Decisions

A decision is the board-2 anchored-question popover, reused as it is. It has the `sand` DECISION badge, lettered option cards, "Or answer in your own words", and the caret 40 px from its left. It differs in these ways:

- **Placement:** the popover sits under the ghost step or line it is anchored to, inset 98 px to the code column, 620 px wide at most.
- **Header right:** "Needed to approve", in place of "Blocking the agent". The skeleton waits as a whole; one decision does not.
- **Answering:** a click on an option card answers the decision, and the card gets a `sand` border on `#2A2620`. Typing in the field answers it in the user's words and clears the option. There is no default answer and no "answer all".
- **Footer:**
  - on the left, **Open in chat** and the note "Your answer goes to Claude with the review";
  - on the right, a flat **Clear answer** and a raised **Done**, which closes the popover.
  - Answers are not sent one by one. They go with Approve or Send back.

### Review comments

A comment on a stub line is the board-4 thread card, reused as it is. It is `surface`, radius 16, with a `sand` 50 % hairline while pending, and holds the "You · line 34" head, the `PENDING` pill, and a footer band with "Add to this thread", **Edit** and **Discard**. It sits under its line, inset to the code column. The commented line gets a 3 px `sand` inset.

Comments stay pending and go back with Send back. Claude replies to them in the next revision, so a thread that r2 answers shows there folded as the resolved row: "Resolved · "<first comment>" · Claude: <reply>".

### Footer

The footer is a `panel_raised` card, radius 14, at the bottom of the tab.

- **Left:** "Your changes so far: 1 comment · 1 step reworded. Sending back gives them to Claude with your answers, and Claude proposes r2." The counts are in `text`, the rest in `text_muted`. It is one line, ellipsised, with the whole text in its tooltip, so the reason and the three actions stay on one row (#752).
- **The reason:** with a lock icon, in `sand` 12.5 px, it says what is missing: "2 decisions to answer · 1 element not seen yet". Each part is left out when it is done.
  - When nothing is missing it reads "Every decision answered and every element seen", in `sage` with a check.
- **Next unseen** is raised, as Send back, and sits just before it while an element is unseen (#752: it was a `blue` link in the header; the review's actions are in one place).
- **Send back** is raised and always enabled.
- **Approve and build →** is the primary sage button. It is disabled (45 % opacity, no pointer) until the reason is empty. A disabled Approve always has the reason beside it, and nothing else can approve.

### Seen

Seen follows ADR 0035, as the maintainer corrected it. An element is seen once **every changed line of it** has been on screen in the diff, with the review tab focused, for about a second per screenful. Picking it in the outline only navigates; it does not count. For a flow element the changed lines are its ghost steps. Editing or commenting on a line or a step counts that line or step as seen. **Next unseen** in the footer marks the current element seen (the user is done with it) and goes to the next unseen element after it, in the diff's order and around to the first, at its first row still to be seen; repeated presses walk through every unseen element and tick each one they leave (#752: it used to go to the first unseen row, so a row on screen but not yet timed kept it in place; it then only moved on, so the element left was ticked only if its lines had been on screen long enough). The outline's seen mark toggles by hand (#752). A mark cleared by hand stays cleared, whatever is on screen, until it is set by hand again (`skeletons/unmarkSeen`).

The seen mark is per element and revision. A later revision keeps the marks of unchanged elements and clears those of changed ones, and the answers of decisions about a changed element are cleared too (the daemon's `carry_review`).

## States (v1)

- **Ready to approve:** both counters are `sage`, "7 of 7 seen" and "3 of 3 answered". Every outline row has the sage disc, and every decision card shows its answer. The footer reads "Approving lets Claude build from these steps, with your edits." (it was "Approving writes the stubs, with your edits, to the working tree." before #753), with the sage reason and Approve enabled.
- **A later revision (r2 vs r1):** the header says "r2 · Claude's answer to your review of r1 · 2 elements changed · 1 step added", and the compare toggle is on **r2 vs r1**.
  - **Outline:** changed elements carry an `R2` tag in `blue` 10 px bold and a `blue` 45 % hairline, and their seen ring is hollow again. Unchanged elements fold into one "5 unchanged" row with the sage disc. Under a changed function, its changed steps are listed ("Reworded: …", "Added: …", an added step's badge in `green`). A `surface` note under the outline reads "Seen marks stay on unchanged elements. Your 3 answers carry over."
  - **Diff:** the stubs r1 → r2. A reworded step shows twice: the old text struck through on a `rose` 12 % band, then the new text on a `green` 12 % band. An added step is on a `green` band. Unchanged runs fold to one `text_subtle` line ("steps 3–4 and lines 37–38 unchanged").
  - **Footer:** the reason is "2 changed elements not seen yet".

## In the chat (v1)

### Chat card

The card for a proposed skeleton is board 1's "Answer in code" card. It is `#2A2620` with the `#4A4232` hairline and radius 16, and holds:

- the `list-tree` icon in `sand`;
- "Skeleton proposed: <title> · r1" in semibold;
- "5 files · 7 elements · 4 flow steps · 3 decisions · waiting for your review" at 12 px `text_muted`;
- the sand raised button **Review skeleton**.

The agent's message before it says why it proposed one ("This touches four files and adds public symbols, so I sketched it first. Nothing is written yet."). A later state of the same skeleton replaces the card in place. The card is then `surface`, radius 16:

- **Sent back:** the `undo` icon in `text_muted`, "Sent back: <title> · r1", and "3 answers · 1 comment · 1 step reworded · Claude is revising", with an **Open r1** link.
- **Approved:** a `sage` check, "Skeleton approved: <title> · r2", and "Stubs written to 5 files · Claude is building from them", with an **Open r2** link.

### `skeleton.mode` control

The control is a chip in the composer's settings row, right after the mode chip: "Skeleton: Auto ▾" with the `list-tree` icon.

- **Colours:** `blue` text on `blue` 14 % with a 45 % hairline, the on-state of a toggle chip in `blue` (chat.md uses `sage` for on/off options; the skeleton keeps its own colour). When the mode is `never` the chip is raised and muted.
- **Dropdown:** the shared popover card (`surface`, `border_strong`, radius 14, the deep shadow), 380 px wide.
  - A `SKELETON FIRST` label.
  - Three rows, each with a name in semibold and a 12 px `text_muted` description. The current row is `surface_selected` with a `sage` check.
    - **Always:** "Every code change starts with a skeleton. The session stays read-only until you approve."
    - **Auto:** "Claude proposes one when the change spans files, adds public symbols or holds several decisions. Speed is never a reason to skip it."
    - **Never:** "The skeleton tool isn't offered in this chat."
  - A hint line in `text_subtle` 11 px with where the default comes from: "This repo's default is Auto (.coqo/settings.toml)".
- **Scope:** a pick applies to this session. The global and per-repo defaults are in settings.

**As built (#280).** The setting is `skeleton.mode` (`always`, `auto` or `never`; default `auto`) in a "Skeleton" section of the settings page, with a global value in `settings.toml` and an override in a repo's `.coqo/settings.toml`. A pick in the chip is stored on the session in the daemon (`sessions/setSkeletonMode`), so it survives a restart, and it beats the setting; the dropdown's last line says whether the default comes from Settings or from this workspace. The chip is blue unless the mode is `never`. It has no `list-tree` icon yet, because the icon ships with the review tab. `never` takes `propose_skeleton` out of the session's `tools/list`. `always` starts ACP chats in the agent's plan mode and, until a skeleton is approved, refuses the agent's file edits with a plain deny (the request shows "Propose a skeleton first: skeleton mode is Always"). The agent's plan-mode exit is never answered by Coqo, because a reject there ends the turn. A terminal chat keeps its own mode.

## Later (after v1)

These are drawn as lighter sketches, in dashed `border_strong` frames, and are not final.

- **Session stage line:** a session-panel card, `#222327`, radius 14, with the `SKELETON` label and **Open review**.
  - Three pills joined by `→`:
    - **Skeleton:** done, `sage` on `sage` 16 %, with a check;
    - **Build:** current, `blue` on `blue` 16 %, with a dot;
    - **Walkthrough:** not yet, `text_muted` on `surface_strong`, with a hollow circle.
  - Under the pills: "Approved r2 · 12 min ago · 2 drifts", with the drift count in semibold `sand`.
- **Drift banner:** in the walkthrough player and the diff review, where board 3's coverage banner sits.
  - It is the sand card (`#2A2620`, `#4A4232` hairline, radius 14). Drift is flagged, not blocked, so it is sand rather than the coverage banner's rose.
  - Its first row: a circle-alert, "n differences from the skeleton you approved (r2)." in semibold `sand`, "Flagged, not blocked." in `text_muted`, and **Ask Claude to explain them**.
  - Then one line per difference, led by a coloured word:
    - **Added** in `green`, a public symbol;
    - **Renamed** in `lavender`, `old → new`;
    - **No hunk** in `rose`, a flow step with no code;
    - **Outside every element** in `sand`, a hunk.
    - Symbols and hunks are mono `blue` links.
- **Walkthrough grouped by element:** the step list's `STEPS · BY SKELETON ELEMENT`.
  - Each group starts with a `#222327` header: the element in mono and "You approved 5 flow steps; here is how they were filled in".
  - Its walkthrough steps follow, indented, each with the skeleton step badges it implements on the right (`1`, `3–4`).
  - Hunks outside the skeleton end the list as a sand row, "Not in the skeleton · Money.kt:40–52".

## Rules

- No key hints anywhere (README rule). The board's text has none, and nothing in it explains a key.
- Approve is never a single click on arrival. It is enabled only by answering every decision and seeing every element, and the reason is always shown while it is disabled.
- There is no "approve all", no default answer and no auto-approve.

## Decided (were open questions)

The maintainer answered the board's open questions:

- **Seen:** the corrected rule above: every changed line of the element on screen, the tab focused, about a second per screenful. Opening an element from the outline is navigation, not seeing.
- **Decisions across revisions:** an answer is cleared when the revision changes an element it is about. Other answers carry over.
- **Drift banner colour:** `sand`, as drawn.
- **`skeleton.mode` chip:** `blue`, as drawn.
- **Light appearance:** the light theme follows tokens.md (no separate board).
- **Board layout:** one tall board is fine.

## As built (#278)

The review tab is the `skeleton` tab kind (`crates/coqo/src/skeleton/`). The alert for a proposal and the `skeleton::OpenSkeletonReview { id }` action open it; the chat card (#282) dispatches the action. It follows `skeletons/changes`, so a new revision replaces the one shown and opens on **r2 vs r1**.

Offscreen renders, dark and light: `screenshots/skeleton-{dark,light}.png` (under review, with a pending comment and a decision open) and `screenshots/skeleton-ready-{dark,light}.png` (ready to approve), from `cargo test -p coqo -- --ignored skeleton_screenshots`.

How it differs from board 9, and why:

- **The diff renderer** was the review's own list of flat rows at first; #610 replaced it with the code editor. See "As built (#610)" below.
- **No "Clear answer".** `skeletons/answer` cannot clear an answer, so the popover has only **Done**. A new option or new words replace the answer.
- **No "Add to this thread"** on pending comments: each comment is one card, with **Edit** and **Discard**. Resolved threads from the previous revision are not shown yet.
- **Unchanged elements are not folded** into one outline row in r2; they keep their rows with the sage disc. Unchanged code runs fold in the diff as in r1.
- **Editing** is in the section below (#279).
- **Send back** opens a note field in the footer (pre-filled by the size banner's **Suggest a split**), then sends the note, the comments and the answers.
- **Approve refusals** show in a rose notice above the panes: 2304 (not reviewed). 2305 (a file in the way) is retired with #753, since approving writes nothing.
- **Large skeletons** (over 40 steps or 8 files since #753; 300 changed stub lines before) get a sand banner with the size and **Suggest a split**. It never blocks Approve.

## As built (#420)

The chat card and the waiting state came ahead of the stage line and drift banner (#282). The card follows the workspace's skeletons (`skeleton_status`: `skeletons/list` and `skeletons/changes`), so the counts move while the review is open, and falls back to the transcript's record. `SkeletonSummary` gained `written` for "n files written" (removed with #753: approving writes nothing). The card is blue under review, with a **Review** button, and plain once the revision ended (an "Open rN" link when approved or sent back). The agents overview and the welcome-back banner lead a session that waits for its skeleton to the review (`AgentTarget::Skeleton`), with "Waiting for your skeleton approval" as the link.

## As built (#279): editing in the review

Each change is one `skeletons/edit`. The daemon keeps the change as the revision's draft (ADR 0035 Q6), never in a file buffer, so nothing can be saved early. The review re-renders from the revision the daemon returns, with the draft applied. The daemon marks an edited element seen and lists it in `review.edited`. Edits never touch answers; only a new revision clears answers, on the elements it changes.

Offscreen renders of the editing state, a step reworded and a stub open in the editor, come from the same screenshot test as `coqo-skeleton-edit-{dark,light}.png`. They are not committed, because the board has no editing state to compare them with.

- **Stubs.** A shape file's header has a raised **Edit stub** button. A removed file has none. The button swaps the file's rows for the code editor (`coqo_ui::editor::CodeEditor`, with syntax highlighting) holding the whole stub, in a `blue` 60 % hairline box. Under the box are a `text_subtle` note, a flat **Cancel** and a primary **Save**. Save sends the new stub. Saving the proposal's own text drops the edit, because the daemon compares with the proposal. The rows come back from the new stub.
- **Steps.** On hover, a ghost step shows:
  - its comment `+`;
  - **move up** and **move down** arrows. They replace the board's drag handle, because one line at a time is exact and testable. Past a step on the same line, a move swaps the two steps. Otherwise the step moves to the next line of the flow's anchored code. Lines the stub removes are skipped, because a step there would show at the line above. An arrow is hidden at either end of the code;
  - a raised **Edit**, which turns the text into a one-line field with **Cancel** and **Save**;
  - a flat **Delete**, hidden on a flow's last step. A flow keeps at least one step; to drop the whole element, say so in a comment.
- **Adding steps.** "+ Add a step here" under a flow's last step adds a step after it, on the same line. Every code line inside a flow's anchor also gets a hover "+ Step" (dashed `blue`, beside the comment `+`), which adds a step after that line, below the steps already there. The new step's field sits where the step will go, with its number badge.
- **What is sent.** `steps` is the flow's whole list in order. A moved or added step carries `afterLine`: the 1-based line of the file as it is now, inside the anchor. Every other step keeps its pinned line.
- **"Edited by you"** is 11 px `text_subtle` text in three places:
  - in the outline, after an edited element's role;
  - in the diff, on a shape's file header, or on the row after a flow's last step;
  - after each step the user reworded, moved or added in this tab. The protocol has only the draft, not the proposal's steps, so this per-step mark is kept in the tab and resets when the tab reopens.
- **Revert to proposal** is a flat button with the `undo` icon next to "edited by you". It drops the element's edit (a `skeletons/edit` with neither `stub` nor `steps`).
- **Footer.** It counts the edits: "Your changes so far: 1 comment · 2 elements edited", or "no changes yet". The send-back form says "with 1 comment, 2 edited elements and your answers". Approve writes the draft. Send back carries the draft as the outcome's `edits`, as unified diffs against the proposal.
- **Not built:** moving or renaming a proposed file needs a `path` in `skeletons/edit` (#422). Undo inside the stub editor is the editor's own; once a change is saved, **Revert to proposal** is the way back.

## As built (#610): the stub diff on the code editor

The stub diff is now drawn by the code editor that file tabs use (`coqo_ui::editor::CodeEditor`), read-only, instead of the review's own row renderer (#278). The maintainer decided this so that a decision opens in the same in-code card as walkthrough steps and anchored questions, with the same markers and behaviour, and so that an item anchored to a range of lines marks every line of it, as an anchored question does. A third renderer with its own popovers would drift from the other two.

What the own renderer was for, and how the editor covers it now:

- **Seen** needs the lines on screen. The editor reports its visible lines (`CodeEditor::visible_lines`), and each line maps back to its row's probe.
- **Ghost steps between lines.** The editor has no block rows, so each step is a line of the editor's text, indented as the code under it. The text is the file's unified diff plus the steps (`skeleton::doc`). Nothing of it is written into the file.
- **Line numbers.** The editor's numbers would count the step lines, so the review gives it labels instead (`CodeEditor::set_line_labels`): the old and new numbers and the sign of a code line, and nothing on a step.
- **Popovers and thread cards** are the editor's one in-code card (`CodeEditor::set_overlay`).

How it looks and behaves:

- **One file at a time**, as a file tab. The file's header bar is above the code, with "‹ 2 of 5 ›" to move between files. The outline, **Next unseen**, a decision, a comment and a question go to the file they need. A file that only moves has its bar and the note "Nothing in the file changes; it only moves.", with its decision's card under it.
- **Code lines.** Added and removed lines keep the diff's tints (`green` 11 %, `rose` 12 %) across the row, and each side is highlighted as before, so a removed line looks as the old file had it. Unchanged runs are not folded: the editor shows the whole file.
- **Steps** are lines in the code font (13 px mono), medium weight in `text`, with an indicator-colour 10 % band and the number badge in the gutter as a marker label. That differs from the board's 14 px UI font, because the editor draws one font. A step struck in r2 vs r1 is struck through in `text_muted`, with a `rose` badge; an added step has a `green` badge.
- **Markers.** A decision is a ◆ on its line (`sand` while open, `sage` once answered, above the step's badge while unanswered). A pending comment is a `sand` bubble. A pinned question of the proposing session is a ◆ over every line of its range.
- **The in-code card**, one at a time, opens on a click on a marker and closes with its close button or a second click:
  - **a decision**: the board-2 card as before (badge, "Needed to approve", lettered options, own words, **Open in chat**, **Done**). While it is open, its marker covers every line the decision is about (all the changed lines of its element, or all the current steps of a flow) with a `sand` 10 % band and a `sand` outline (#529);
  - **a step**: its number, "Step n of m · <symbol>", its words ("edited by you" when reworded), its decision chips, and **Comment**, the move arrows, **Edit**, **Delete** and "+ Add a step after it" (they were hover controls on the row);
  - **a pending comment**, with **Edit** and **Discard**, and the comment field;
  - **the step being added**, its field at the line it goes after;
  - **a pinned question**: the file tab's own question card (`QuestionPopover`), answered right there.
- **Commenting** is the editor's ask button on the hovered line, "Comment on this line": on a code line it comments the line, on a step the step. Every line takes one (#752): on a line with a marker (a step's badge, a decision's ◆) the bubble sits just left of the marker, and it stays while an in-code card is open (`CodeEditor::set_ask_beside_markers`).
- **Adding a step on a line** is the editor's right-click item "Add a step after this line" (it was the hover "+ Step"). Outside a flow's code it says where a step can go.
- **"Edited by you" and Revert to proposal** for a flow are on its file's bar now, beside the shape's, since there is no row after the last step.
- **The card's height** follows the editor's placement (#579). A decision card fits under its marker in the usual window; a card taller than the room is #587's case, as for questions and walkthrough steps.

## As built (#753): text only

A skeleton is text only ([ADR 0051](../adr/0051-text-only-skeletons.md)). The maintainer found stubs beside text steps inconsistent, and asked for inline text with a dropdown for the longer explanation, and nothing else. Every element is steps; no element carries code. This supersedes what the sections above say about stubs, the stub diff, **Edit stub**, `written` and 2305.

- **One form for both kinds.** A flow's file is the worktree file, read-only, with its steps as lines between the code (the editor of #610). A shape's file (added, removed or moved) has no code: its steps are its only lines, in the same editor, with the same badges, card, decisions and seen tracking. The file bar says "n steps", a moved file "old/path → new/path".
- **The detail is the dropdown.** A step with a `detail` has `▾` after its number on its badge (`1▾`). The badge opens the step's card, which shows the detail under the step's words in the 13 px UI font, a paragraph per blank-line-separated block, in `text` (`text_muted` on a step struck in r2 vs r1). The step line itself stays one line.
- **Editing.** The step card's **Edit** edits the words; the step keeps its detail. Editing the detail in the review is not built: `skeletons/edit` takes it, so it can follow. Move arrows, **Delete** and "+ Add a step after it" work for shape steps too; a shape's steps reorder by swapping neighbours, since they have no lines. There is no **Edit stub** and no stub editor.
- **Seen** is every step on screen, for both kinds, or the user's tick in the outline (#752).
- **Compare** reads "r2 vs r1" and "r2 alone". In r2 vs r1 a reworded step shows its old and new words, for shapes as for flows.
- **Size.** "A large skeleton: 5 files · 6 elements · 46 steps", and **Suggest a split** above 40 steps or 8 files.
- **Footer.** "Approving lets Claude build from these steps, with your edits."; once approved, "Approved. Claude is building from these steps." The chat card shows "rN · Approved", with no file count.
- **Comments** go on a step (of either kind) or on a line of a flow's code; a shape has no lines to comment on.
