# Skeleton review

This page covers design board 9, "Skeleton review": how a proposed skeleton is reviewed in the workbench, and the skeleton's smaller surfaces. It comes from PLAN §7.11 and principle 9 ("Care over speed"), and issue #273. The board is in the private design canvas (`project/SkeletonReview.dc.html`). This page records its layout and visual language in words and tokens; the canvas itself is not copied here.

The board's example is a skeleton for partial refunds in a Kotlin payments service. It has two new files, one changed function with four flow steps, a removed function, a moved enum, a new enum constant and three decisions.

## v1 and later

The skeleton ships in two parts. The board draws the v1 surfaces in full and the later ones as lighter sketches in a section of their own, labelled "Later".

| Part | Surfaces |
|---|---|
| **v1** | `propose_skeleton`; the review (the proposed code in the shared diff view, its file list as the outline with the seen ticks, decisions as in-code cards, review comments on lines, Approve gated on every decision answered and every file seen, Send back); editing the proposed code in the review; the chat card; the `skeleton.mode` control. Since #851 a skeleton is code (ADR 0054): see *As built (#851)* at the end, which supersedes the board where they differ |
| **Later** | the drift banner; the session panel's stage line; the walkthrough grouped by skeleton element |

## Colours

The skeleton adds no tokens. Its code is drawn by the shared diff view (board 4, [diff.md](diff.md)), with the editor's syntax theme. It uses these, with the meanings they have elsewhere:

| Token | In the skeleton |
|---|---|
| `blue` | The skeleton's own colour: the `TODO(skeleton):` pseudo-code tint, the review tab's icon, the `skeleton.mode` chip while it is not `never`, "edited" marks, the code editor's hairline |
| `sand` | What still needs the user: unanswered decisions, the Approve reason, pending review comments, the open decision's line, the proposed-skeleton chat card, the size and older-form banners |
| `sage` | Answered decisions, Approve itself, the ready state |
| `green` / `rose` | Added and removed lines, as in every diff; `rose` for a refusal notice |
| `text_subtle` | Counts, a file's revision tag in the file list |

## The review tab (v1)

The review is a workbench tab, "Skeleton · <title>", with the `list-tree` icon in `blue`. It opens from the chat card, from the alert, and from the session panel. The tab is the `panel` card at the panel radius. Inside it, top to bottom: the header, banners, the side panel beside the code, and the footer.

![The review on a 1440×900 screen: the side panel folded, a decision open at its line](screenshots/skeleton-review-dark.png)

![The same in the light appearance](screenshots/skeleton-review-light.png)

### Header

One row (#1170), with a hairline under it; the diff view's own header is folded into it (the view draws none, `DiffView::set_own_header(false)`). What doesn't fit in a narrow tab wraps.

- **Left:** the title at `text_md` semibold ("Skeleton review · <title>" in its tooltip; the tab names the kind, #1225), then, on the same line at `text_xs` in `text_muted`, "skeleton r1" and the state when it is not an open proposal ("sent back", "approved"). Who proposed it, where, and "nothing is written until you approve" are its tooltip (#1213, board 9).
- **The diff's:** "3 files +14 −2" (`<head> vs <base>`, for example "r1 proposal vs working tree", in its tooltip), the file stepper ("1 of 3", previous, next) and the layout toggle ([diff.md](diff.md#layout)).
- **Right:**
  - a `surface` chip, "Claude Code in plan mode · read-only", while the provider's read-only mode holds the session (spike S8);
  - "2 questions" in `sand` while the proposing session has questions open (#561);
  - from r2 on, a segmented control on `ground` (as board 4's layout toggle): **r2 vs r1** | **r2 vs working tree**.

### Banners

Under the header, each a card at radius 14 with a 8 % fill and a 30 % hairline of its colour:

- **A large skeleton** (`sand`): "A large skeleton: 9 files · 420 changed lines", "Smaller skeletons are easier to review well. You can still approve this one.", and a raised **Suggest a split**, which opens Send back with a note asking for a split. It shows above 400 changed lines or 8 files (ADR 0054) and never blocks Approve.
- **The older text form** (`sand`): a revision stored by an older Coqo, as text steps (ADR 0051), reads "Written as text by an older Coqo" and "It can't be approved. Send it back, and Claude proposes it as code."
- **A refusal** (`rose`): what the daemon said when it refused a request (Approve before review, a file in the way).

### Side panel

A 280 px side pane left of the code, with no fill: a `border` hairline on its right (#1213); folded, a strip with the same hairline. The code runs flush beside it, under the header's hairline, with no card. It scrolls on its own, and its rows keep their height.

- **It folds** (#769, #871): the `panel-left-close` button beside `INTENT` folds it to a slim strip with the `panel-left-open` button and "answered/total" decisions. It folds on its own in a tab narrower than 1200 px, so on a 1440×900 screen the code and its decision cards get the room; a choice the user makes holds until the tab's width crosses that again.

- **Intent:** the `INTENT` section label, the counts ("3 files · +40 −3 · 2 decisions", 11.5 px `text_subtle`), and the proposal's `summary` rendered as markdown at 13 px.
- **Decisions:** a `DECISIONS` label with "n of m answered", then one 24 px line per decision, radius 10: the mark (`◆` `sand` while open, `✓` `sage` once answered), the question (ellipsised) and the answer's letter in `sage` or `open` in `sand`. The question in full, the file and the answer are in the tooltip. A click opens the decision's card at its line.
  - An unanswered row is `sand` 8 % with a `sand` 30 % hairline; an answered one is `surface`; the open one is `surface_selected` with a `sand` 50 % hairline.
- **Questions:** the proposing session's open questions, a card each; a click opens the question in its file, where it is answered.
- **Steps (older form):** for a revision in the older text form only, its flows' steps, one numbered line each, read only (the whole text in the tooltip).

### The code

The code is board 4's review surface, the shared diff view (`crate::diff::DiffView`, [diff.md](diff.md)), in unified mode, one file at a time. The old side is each file as it is in the working tree (the r1 proposal when comparing r2 with r1); the new side is the proposal with the user's edits. A skeleton overlay (`SkeletonOverlay`) adds what is the skeleton's:

- **The file list is the outline.** A row per file in proposal order, with the change letter and counts of every diff. Its **viewed** tick is the seen mark: "n of m seen" heads the list. A row's badge says `◆2` (`sand`) for decisions still open on the file, `edited` (`blue`) when the user edited it, and `r2` (`text_subtle`) for a file the revision changed.
- **Pseudo-code is set apart.** The `TODO(skeleton):` blocks of the proposed text (the marked line comment and the line comments right under it, in `//`, `#` or `--`) have a `blue` 8 % tint over the add tint, so the reader tells intent from real code at a glance.
- **A decision** is a `◆` in the gutter of its line (`sand`, `✓` `sage` once answered); the line is its `at` line of the proposed text, or the file's first change. A click on it opens its card under the line, and a second click closes it. While the card is open the line has a 2 px `sand` bar over a `sand` 12 % fill (#529, #1225). The card sits 6 px under its line and 8 px over the next. A decision on a removed file sits under the file's header.
- **The decision card** is the board-2 card, kept compact so it fits a laptop screen's diff (#871): a 7 px `sand` dot and "Decision" in `sand` semibold (sentence case, #1213), "Claude · skeleton r1 · <declaration>" (the element's role in its tooltip), "Needed to approve", a close button, the question, lettered option rows (each at least 30 px, padded 5 px, 8 px apart, a flat `surface_selected` fill on a `border_strong` hairline, growing with its text so a long option wraps and never draws over the next, as in 0.5.1; #1213, #1225), then the field, whose placeholder says "Or answer in your own words" (no caption row, #1225), with **Clear answer** once answered and **Open in chat** beside it (the shared multi-line field frame: it grows with its lines, never clamped) with **Done** beside it ("Your answer goes to Claude with the review" in its tooltip). A click on an option answers; typing answers in the user's words. **Done** closes it and opens the next decision still open. The first unanswered decision is open when a revision opens.
- **Comments** go on any lines: the diff's `+` beside a line, or on a selection. A comment on lines of the proposed text sits under its last line, and the lines get a `sand` 8 % tint; old lines alone comment on the whole file, under its header. The card is the board-4 thread card: "You · lines 8–9", the `PENDING` pill, the text, "Goes to Claude when you send the review back", **Edit** and **Discard**.
- **The file's header** has, on the right, "edited by you" (`blue`), a flat **Revert to proposal**, and a flat **Edit** (not on a removed file).

### Editing the code

**Edit** puts the file's proposed text, whole, in the code editor in place of the diff: one header row: the file's glyph and path ("Your text replaces the proposal's. Nothing is written until you approve." in its tooltip), a quiet **Cancel** and a primary **Save**, both compact, over the editor in a `blue` 60 % hairline box. **Save** is one `skeletons/edit`; the review goes back to the diff with the edit in it, and the file is seen and edited. Saving the proposal's own text drops the edit. **Revert to proposal** drops it from the diff. Edits never touch answers.

### Footer

The footer is one action bar at the bottom of the tab, behind a hairline (#1170). While the revision is open it names what blocks approval and nothing else:

- **What sending back and approving do** are in the buttons' tooltips: **Send back**'s says "Your changes so far: 1 comment · 1 file edited. Sending back gives them to Claude with your answers, and Claude proposes r2."; **Approve**'s says "Approving writes this code, with your edits, to the working tree." (or what still blocks it). A closed revision has no actions, and its state stays on the bar, one line with the whole text in its tooltip (#752): "Approved. …", "Sent back. …", "A newer revision replaced this one.", "This skeleton was abandoned."
- **The reason:** with a lock icon, in `sand` 12.5 px: "2 decisions to answer · 1 file not seen yet" (in a later revision, "1 changed file not seen yet"); for the older form, "Written as text by an older Coqo: send it back for code". When nothing is missing it reads "Every decision answered and every file seen", in `sage` with a check.
- **Next unseen** is raised and sits before Send back while a file is unseen.
- **Send back** is raised and always enabled. It opens a note field in the footer, then sends the note, the comments and the answers.
- **Approve and build →** is the primary sage button. It is disabled (45 % opacity, no pointer) until the reason is empty. A disabled Approve always has the reason beside it, and nothing else can approve.

### Seen

Seen follows ADR 0035 Decision 9 and ADR 0054. A file (an element) is seen once **every changed line of it** has been on screen in the diff, with the review tab focused, for about a second each: in any order and across visits. Lines on screen are the diff body's own (`DiffView::visible_lines`). A removed file, a move alone and an older revision's flow are seen by their file's header. Comparing r2 with r1, the changed lines are those r2 changed. Commenting on lines counts them; editing a file makes it seen. Showing a file from the list only navigates.

The file list's tick marks a file seen, or not seen yet, by hand (#752); a mark cleared by hand stays cleared, whatever is on screen, until it is set by hand again (`skeletons/markSeen`, `skeletons/unmarkSeen`). **Next unseen** marks the current file seen (the user is done with it) and goes to the next unseen file after it, around to the first, at its first changed line still to be seen.

The seen mark is per element and revision. A later revision keeps the marks of unchanged elements and clears those of changed ones, and the answers of decisions about a changed element are cleared too (the daemon's `carry_review`).

## States (v1)

- **Ready to approve:** "3 of 3 seen" in the file list, every decision row answered, the footer reads "Approving writes this code, with your edits, to the working tree." with the sage reason and Approve enabled.
- **A later revision (r2 vs r1):** the header says "r2 · Claude's answer to your review of r1", and the compare toggle is on **r2 vs r1**. The diff shows what r2 changed against r1; a file r2 left alone has no changed lines. Changed files carry the `r2` badge and their tick is clear again. The footer's reason is "1 changed file not seen yet".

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

## As built (#420)

The chat card and the waiting state came ahead of the stage line and drift banner (#282). The card follows the workspace's skeletons (`skeleton_status`: `skeletons/list` and `skeletons/changes`), so the counts move while the review is open, and falls back to the transcript's record. `SkeletonSummary` gained `written` for "n files written" (removed with #753: approving writes nothing). The card is blue under review, with a **Review** button, and plain once the revision ended (an "Open rN" link when approved or sent back). The agents overview and the welcome-back banner lead a session that waits for its skeleton to the review (`AgentTarget::Skeleton`), with "Waiting for your skeleton approval" as the link.

## As built (#851): code on the shared diff view

A skeleton is code ([ADR 0054](../adr/0054-code-skeletons.md)): each element is one file, added, changed, removed or moved, with real declarations, `TODO(skeleton):` pseudo-code blocks and not-implemented placeholders where the bodies go. The review draws it with the diff view every other review uses, so it reads and behaves as a pull request does. This supersedes the review's earlier renderers: the flat rows of #278, the code editor with ghost step lines and line labels of #610, and the text-only steps of #753 (ADR 0051).

How it differs from board 9, and why:

- **The outline is the diff's file list.** Board 9 has an outline of files, elements and flow steps beside the diff; with one element per file, the file list is that outline, and its viewed tick is the seen mark. Declarations are not listed under a file; the code shows them.
- **One file at a time**, as the diff view shows any review, in unified mode so a decision's card has the code's width.
- **Questions** of the proposing session are cards in the side panel and open in their file; they are no longer drawn in the review's code.
- **Comments** go on lines of the proposed text, or on the whole file; old lines alone comment on the file.
- **The older text form** loads and shows its steps read only in the side panel, with a banner; it can be sent back but not approved (the daemon refuses too).
- **Offscreen renders:** `skeleton_screenshots` (ignored; needs a GPU) renders the review at 1440×900 with a decision open, in both appearances (#871).
