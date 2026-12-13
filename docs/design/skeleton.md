# Skeleton review

This page covers how a proposed skeleton is reviewed: the **skeleton map** of [ADR 0064](../adr/0064-skeleton-map.md) (epic #1256), and the skeleton's smaller surfaces. It comes from PLAN §7.11 and principle 9 ("Care over speed"). The boards are on the private design canvas, page **Skeleton map**: `project/SkelMap-Map`, `SkelMap-Box`, `SkelMap-Long`, `SkelMap-Focus` and `SkelMap-Feedback` (they replace board 9, `project/SkeletonReview`, for the review). This page records their layout and visual language in words and tokens; the canvas itself is not copied here.

The boards' example is invented: partial refunds in a Kotlin payments service. One existing method changes (`RefundService.refund`, which hands over to the new one), and three boxes are new: `refundPartial`, `RefundPolicy.check` in a new file, and the field `Payment.refundedAmount`. Three callers and four callees are computed; there are two decisions.

> **As built today.** The daemon side of the map is built (#1266, #1267), and the map replaces the code skeleton outright: there is no switch-on step and no setting. The review tab shows the map (#1268): header, side panel, the three columns and the footer below, and the compact mode for many boxes; a box opens in its 500 px panel with parts, filters and Focus (#1269). Opening a box folds the side panel to its strip; the open decision's card sits under its step in the box, the box's other decisions are one-line rows there. Feedback is built (#1270): hovering a step, a part's header or the box panel's header shows comment, edit and remove; a planned link takes them on its card, opened by clicking the link's middle on the map. Approve with items waiting reads "Approve · 3 notes" and sends them with the approval. From r2 on, the revision's marks ("new in r2", "r2" with the words before in its tooltip) sit after the words, what the box lost shows struck through under "Gone since r1" at the end of the box, and each note of the revision before shows its outcome and the agent's line under its target and in the side panel ("Your notes on r1"). A revision stored by an older Coqo has no boxes: a banner says "Proposed by an older Coqo", the footer's reason reads "From an older Coqo: send it back", and only Send back is available. After the build, drift is marked on the map, in the walkthrough player and in the session panel (#1274, below). When the code moves on during the review, a one-line notice under the header says "The code graph changed since this was proposed · Refresh" in `text_muted` (a refresh icon), what changed in its tooltip ("Kotlin's language server answers now · 2 more callers · 1 likely link confirmed"); it turns `rose` (an alert icon) when a touched symbol or a planned link's end is gone. **Refresh** stores the graph as it is now; a box whose symbol is gone then carries a `rose` "no longer in the code" mark on its second line and a `rose` hairline, and a link whose end is gone the same mark over its middle. After a refresh the notice reads "… since the last refresh". Neither ever gates Approve (#1268). The code skeleton's review, described under [Before the map (ADR 0054)](#before-the-map-adr-0054) at the end, is gone.

## Colours

The map adds no tokens. It uses these, with the meanings they have elsewhere ([tokens.md](tokens.md)):

| Token | In the map |
|---|---|
| `text_subtle` | Computed links (Coqo's): solid for certain, dashed 4/4 for likely; column captions; counts. The boards draw the grey a step darker than `text_subtle`; the build uses the token (or adds a `link` token to tokens.md first, never a hard-coded colour) |
| `blue` | What the agent adds: a new box's fill (`blue` 14 % over `panel_raised`) and hairline (`blue` about 40 %), the `new` chip, planned links (solid), the call chip on a step, the skeleton tab's icon |
| `rose` | A link the change removes: dotted 2/5, with its arrowhead |
| `sand` | What needs the user: an open decision (`◆`), the decision card, the footer's reason, feedback not sent yet |
| `sage` | An answered decision (`◆` in `sage`), Approve |
| `surface` / `surface_selected` | Boxes of computed symbols / the open box |
| `text` / `text_muted` | A box's name (mono) / its file path and note |

Link strokes are 1.5 px with a small open arrowhead at the target.

## The map (board SkelMap-Map)

The review is a workbench tab, "Skeleton · <title>", with the skeleton's icon. Top to bottom: one header row, the body (side panel and map), the footer.

### Header

One row with a hairline under it (declutter rule 1): the title at `text_md` semibold, "skeleton r1" in `text_muted`, and the counts in `text_subtle`: "4 in the change · 3 new · 3 callers · 4 called". On the right, the proposing session's open questions ("2 questions", `sand`) and, while the provider's read-only mode holds the session, "Claude Code in plan mode · read-only". No seen count.

Two more facts share the row, quiet unless something needs the user (declutter rule 5):

- **Where the links came from,** per language (#1264): a small source chip, "index" or "index + language server", with the per-language detail in its tooltip ("Kotlin: language server · Rust: index, server not ready · caller search cut at 400 references"). A language whose server is not ready reads `text_subtle`, never an alarm.
- **The graph changed since the proposal** (ADR 0064, "The graph over time"): "The code graph changed since this was proposed" with a flat **Refresh**, in `text_muted`, or `rose` when a touched symbol or a planned link's end is gone. What changed is in its tooltip. Nothing redraws until the user refreshes. After a refresh, a box or link that no longer holds is marked "no longer in the code" in `rose` on the map.

### Side panel

280 px on the left, no fill, a `border` hairline on its right; it folds to a slim strip that shows "answered/total" decisions (as today).

- **Intent:** the caption and "4 boxes · 2 decisions" on the right, then the summary as markdown at 13 px.
- **Decisions:** the caption and "1 of 2 answered", then one 24 px row each: the `◆` (`sand` open, `sage` answered), the question ellipsised, and `open` (`sand`) or the answer's letter (`sage`). An open row is `sand` 8 % with a `sand` 30 % hairline. A click opens the decision's box at its step.
- **Questions:** the proposing session's open questions, as today.
- **Links:** the legend, one row each with a 34 px sample stroke: "certain", "likely: matched by name", "planned by the agent", "goes away". Under it in `text_subtle`: "Boxes and grey links come from Coqo's code graph. The agent added only the blue boxes and links, and each of its links ends at a real symbol." (a tooltip on the caption when space is short).

### Three columns

The map is the change map's layered layout (ADR 0052), not a force graph:

- **Left, "Calls this · computed":** callers of the touched boxes. Each a `surface` card 240 px wide, radius 10: the name in mono (`Container.name`), the path under it in `text_muted`, or for a likely-only caller "likely · matched by name". A test caller has a `test` chip and "6 tests call refund".
- **Middle, "The change":** the boxes, grouped by file. A file group is a quiet `panel_raised` frame, radius 12, with the path in mono at the top and "new file" in `blue` for a file the change adds. Inside, one box per row, 300 px wide:
  - first line: the name in mono, then on the right the `new` chip (new boxes only) and the decision mark (`◆` `sand` while a decision on it is open, `sage` once all are answered);
  - second line, `text_muted` 11.5 px, what is inside: "7 steps · 4 calls · 1 decision", "16 steps in 4 parts · 5 calls · 1 decision", "field · Money, starts at zero", or for a touched box its note ("changes: hands over to refundPartial");
  - a touched box is `surface`; a new box has the `blue` fill and hairline; the open box has a 1.5 px `blue` ring.
- **Right, "Is called · computed":** callees, and every existing symbol a planned link ends at, as on the left ("likely · matched by an import").
- **Links:** grey links from the computed graph, blue planned links, rose dotted removed links; links between boxes of the change arc out to the right of the middle column. Hovering a box brings out its links and dims the rest. A computed link's tooltip says its confidence and source ("certain · language server", "likely · matched by name, index"); a link the index calls certain but the server did not list (#1264) carries a small `sand` "disputed" mark.

### Many boxes (boards SkelMap-Many, SkelMap-ManySel)

Above eight boxes the map goes compact (decided in #1279):

- **One row per box,** 32 px: the name, `new` and the decision mark. What is inside moves to the box's tooltip. Callers and callees are one-line rows too.
- **A file folds to one line** (its header has a chevron): "3 boxes · 2 new", and a `sand` `◆` while a decision inside is open. Files start open; the user folds them.
- **Nothing selected:** links are drawn per file, one plain grey line between a file and each symbol or file it is linked to, with no kind and no count. The middle caption reads "The change · 14 boxes in 7 files".
- **A box selected or hovered:** its own links are drawn in full, in their real kinds; every card and file it does not touch is dimmed (cards to 38 %, folded files to 45 %) and the per-file lines go. The selected box has a 1.5 px `blue` ring.

Up to eight boxes, every link is drawn, as on SkelMap-Map.

### Footer

One action bar behind a hairline: on the left "No code is written until you approve." in `text_muted`; on the right the reason in `sand` 12.5 px ("1 decision open"; with feedback pending, "3 changes to send · 1 decision open"), then **Send back** (raised, always enabled) and **Approve** (primary `sage`, disabled at 45 % while a decision is open). Nothing else gates Approve: there is no seen or read state anywhere (ADR 0064 §6).

## A box opened (board SkelMap-Box)

A click on a box opens a **500 px panel** at the right of the map; the map narrows (cards shrink, names ellipsise) and the side panel folds to its strip. The panel scrolls on its own.

- **Header row:** the name in mono semibold, the `new` chip, the file in `text_muted`; on the right **Focus** and a close cross.
- **Signature:** the signature in mono, in a `panel_raised` block, radius 10, wrapped by parameter when long.
- **What it will do:** the caption, and on the right "7 steps · 4 of them are calls on the map". Then the steps, one row each: the number in `text_subtle` mono (right-aligned in 18 px), the words at 13 px. A step that is a call carries a **call chip** on the right: `›` and the target's name in mono `blue`, on `blue` 10 %, radius 6. Hovering the chip (or the step) lights its link on the map and dims the rest.
- **A decision** sits under the step where it arises: the `sand` card (`sand` 6 % fill, `sand` 45 % hairline, radius 10) with `◆` and the question in semibold, then option rows ("A Reject the refund and say why") with a radio, each a `surface` row radius 6. Under the options, "Or answer in your own words" (the free-text answer, as today's card; *not on a board yet*), with Clear answer once answered.
- **When it goes wrong:** a bullet list, "PSP timeout: the payment is unchanged, the result is Pending."
- **Data:** "reads `capturedAmount`, `refundedAmount` · writes `refundedAmount`, `status`", names in mono.

## A long function (board SkelMap-Long)

A box with parts shows them as folds:

- **Filters** under the caption, segmented pills: **All 16 steps** | **Calls 5** | **Decisions 1** | **Failures 3**. A filter shows only the matching steps (with their part headers), and every step keeps its number.
- **A part** is a header row on `surface`, radius 8: a chevron, "1 · Check the request" in semibold, "4 steps · 1 call" in `text_muted`, and the decision mark when one is open in it. Folded, it shows one line under the header: its summary and its call chips. The part with an open decision starts open; the others start folded.
- **Branches nest:** "6 If the payment has line items:" in semibold, then "6.1", "6.2" indented 16 px; "7 Otherwise: …" back at the step level. Numbers run through the whole function.
- "When it goes wrong · 3 cases" and "Data · reads 2 · writes 2" fold to one line each at the end.

## Focus (board SkelMap-Focus)

**Focus** gives the box the whole tab; the map is one click away.

- **Header row:** "‹ Map" (raised, back to the map), the breadcrumb "RefundService.kt › **refundPartial** `new`", and on the right "box 2 of 4" with previous and next.
- **Left column (240 px), the neighbours as lists:** "Called by", "Calls" and "Touches", each with its count; a row has a 16 px stroke sample of the link kind, the name in mono and "new · planned", "planned", "likely" or "new field · writes" under it. A click focuses that box, or opens the symbol.
- **Middle:** all parts and steps, as in the panel, with the filters.
- **Right column (380 px), the shape:** "Signature" in its block; "Returns" for a new type: one row per member, name in mono and its line ("Rejected · the policy's reason"), with "RefundResult · new type" on the caption's right; "When it goes wrong" with each case as a card naming its step ("The PSP times out (step 9)"); "Data" as reads and writes rows.
- No code anywhere except the signature and the members' names.

## Feedback (board SkelMap-Feedback)

- **On a step:** hovering it shows three small icon buttons at its end: comment, edit the words, remove. The same three work on a part header, a box (in its panel header and on the map's card menu) and a planned link (its tooltip card on the map).
- **Comment:** a field under the step, placeholder "Say what should change in step 8". Saved, it is a card under the step: "You · on step 6.2 · not sent yet" in `text_muted`, the text, a discard cross. `sand` 30 % hairline.
- **Edit:** the step's words become an inline field; saved, the new words show with the changed part in `blue` and a "you edited" chip (`blue` on `blue` 14 %).
- **Remove:** the step stays, struck through in `text_subtle`, with a "you removed" chip (`rose` on `rose` 14 %). Each mark has a discard on hover.
- **The footer counts them:** "3 changes to send · 1 decision open", and the button reads **Send back · 3**.
- **The next revision** marks what the agent changed: "r2" chips on changed steps and boxes (`blue`), added ones with "new in r2", removed ones struck with "removed in r2"; hovering a changed step shows its r1 words. Each of the user's notes shows under its target with its outcome (`sage` "done", `blue` "done differently", `sand` "declined") and the agent's one-line note.

### Not on a board yet (ADR 0064)

- **Asking about a step** without sending back (built, #1277): a fourth hover action on a step row, a sparkles icon ("Ask Claude about this step"), in the box panel and in Focus (not on the box header, parts or links). It opens the same field as a comment, with **Ask Claude**. The thread is a card under the step, after the comments: `blue` 6 % fill, `blue` 30 % hairline, radius 10; "You asked Claude · 3 min ago" with **Resolve** (ghost, compact) on the right, then each message and the reply under it behind a `blue` 50 % left rule headed "Claude" in `blue`, the reply in `text_muted` as it streams and "answering…" in `text_subtle` until the turn ends. Resolve closes the thread (it stays in the questions list, where its place reads "skeleton r2 · step b1/s5"). It never blocks Approve and does not go with the send-back.
- **Approving with notes:** with feedback pending, Approve reads "Approve · 2 notes" and sends them as the agent's instructions with the approval.
- **A free-text answer** to a decision when no option fits (the decision card's own-words field).

## States

- **Ready to approve:** every decision `sage`; the footer reads "Every decision answered" with a `sage` check, Approve enabled.
- **A large skeleton:** above 12 boxes in the change or 80 steps, a `sand` banner under the header: "A large skeleton: 14 boxes · 96 steps", "Smaller skeletons are easier to review well. You can still approve this one.", **Suggest a split**.
- **A closed revision:** no actions; its state stays in the footer ("Approved. …", "Sent back. …", "A newer revision replaced this one.", "This skeleton was abandoned.").
- **An older revision** (code, ADR 0054; text, ADR 0051): the map replaces those forms outright (the maintainer, 2026-12-13). A row stored by an older Coqo loads with no boxes; it can't be approved, only sent back, and the agent proposes it again as a map. There is no read-only review for it.
- **A refusal** (`rose` banner): what the daemon said.
- **Unchecked box:** a box in a language the index doesn't map shows "not checked" in `text_subtle` and has no computed links.

## Rules

- No key hints anywhere.
- Approve is enabled by answering every decision, and by nothing else. A disabled Approve always has its reason beside it. No "approve all", no default answer, no auto-approve.
- Nothing in the review is code except signatures and a new type's members.

## In the chat

### Chat card

The card for a proposed skeleton: the skeleton's icon in `sand`, "Skeleton proposed: <title> · r1" in semibold, "4 boxes · 16 steps · 2 decisions · waiting for your review" at 12 px `text_muted`, and **Review skeleton**. A later state replaces it in place: **Sent back** ("3 answers · 3 changes · Claude is revising", **Open r1**) and **Approved** ("Claude is writing the code", **Open r2**). As built (#420), the card is blue under review with **Review**, and its counts follow `skeletons/changes`.

### `skeleton.mode` control

Unchanged by ADR 0064. A chip in the composer's settings row after the mode chip, "Skeleton: Auto ▾", `blue` text on `blue` 14 % with a 45 % hairline while not `never`. The dropdown (`surface`, `border_strong`, radius 14, 380 px) has the three rows **Always**, **Auto**, **Never** with their descriptions, the current one `surface_selected` with a `sage` check, and where the default comes from.

**As built (#280).** `skeleton.mode` (`always`, `auto`, `never`; default `auto`) in settings, with a per-repo override; a pick in the chip is stored on the session (`sessions/setSkeletonMode`). `never` takes `propose_skeleton` out of the session's tools. `always` starts ACP chats in the agent's plan mode and refuses file edits until a skeleton is approved. A terminal chat keeps its own mode.

## Drift after the build (#1274)

No board was drawn for it; it follows board 9's "Later" sketches in the map's visual language. Drift is a report, never a gate: nothing is blocked or rewritten. `differs` is a fact and reads `sand`; `cant_confirm` reads visibly weaker, an outline in `text_subtle` with no fill, and says why in its tooltip ("Can't confirm: the index matches it by name only…"). The agent's explanation (`drift_notes`) goes with its item, as "Claude: …" under the row and in the tooltip.

- **On the map of an approved revision** (asked from `skeletons/drift` when it opens, and again when the proposing session publishes a walkthrough):
  - a box with an item carries a mark at the start of its second line, the item in a few words ("not written", "another signature", "not removed", "unplanned call") or "3 drifts"; a box with a fact gets a `sand` 70 % hairline. A compact row carries the mark on its one line. The box's tooltip adds the items in full;
  - a planned or removed link with an item has a short mark centred over its middle: "missing", "still called";
  - the open box lists its items at the top of its panel, under "AFTER THE BUILD · 1 DRIFT", on a `sand` 6 % card; a planned link's card lists its own;
  - a step no walkthrough step covers has a "no walkthrough step" outline mark at its end.
- **The header** has one chip: "4 differ · 1 can't confirm · 1 uncovered" (`sand` while a fact differs, an outline otherwise), "No drift" (`sage` outline) or "Drift not checked"; the headline is its tooltip, and a click unfolds the side panel.
- **The side panel's "Drift" section** (after Intent; approved revisions only), with **Check again** on the caption's right: the headline ending "Flagged, not blocked.", "3 items are marked on the map.", one row per item with no place on the map (a changed symbol that is no box, a file changed outside every box), the ones that can't be confirmed folded under "n can't confirm", and the approved steps no walkthrough step covers as "13 Publish the refund event…" rows that open the box at the step.
- **A row** is one line: the marker (`sand` alert icon, or an empty `text_subtle` ring), the kind in a few words, and what it is about in mono; a click opens its place in the code (the `Navigator`).
- **Plain states:** "No drift: the code matches the skeleton you approved (r2)." with a `sage` check; "Drift not checked: <why>"; and before the first walkthrough since the approval, "Not checked yet: the code is compared with this map when Claude publishes its walkthrough." with **Check now** (against the work tree). Nothing is marked until there is a report.
- **The walkthrough player** has the same chip in its header row, beside the coverage chip, and works as that one does: a click opens a floating list with the headline, one row per fact, "n can't confirm" folded, "1 approved step no walkthrough step covers: s13" and **Open the skeleton (r2)**.
- **The session panel's Skeleton card**, for an approved revision, adds the stage line: "✓ Skeleton → ○ Build → ○ Walkthrough" (`sage` when done) and "Approved r2 · 12 min ago · building", which becomes "… · 2 drifts · 1 can't confirm" (`sand`) or "… · no drift" once a walkthrough compared with that revision is published (`WalkthroughSummary.drift`, the report's counts).

Not built from the sketches: the walkthrough's steps grouped by box (`skeleton_refs`), and a drift banner in the diff review.

## Before the map (ADR 0054)

Before the map, the review was ADR 0054's code skeleton on the shared diff view (#851), removed with #1266:

![The review on a 1440×900 screen: the side panel folded, a decision open at its line](screenshots/skeleton-review-dark.png)

![The same in the light appearance](screenshots/skeleton-review-light.png)

- **Header:** title, "skeleton r1" and state; the diff's "3 files +14 −2", file stepper and layout toggle; the plan-mode chip, "2 questions", and from r2 on **r2 vs r1** | **r2 vs working tree**.
- **Banners:** a large skeleton (above 400 changed lines or 8 files) with **Suggest a split**; the older text form; refusals.
- **Side panel** (280 px, folds below 1200 px): Intent, Decisions ("n of m answered"), the session's open questions, and for a text revision its steps.
- **The code:** one file at a time in unified mode; the file list is the outline, its viewed tick the seen mark ("n of m seen"); `TODO(skeleton):` blocks tinted `blue` 8 %; decisions as `◆` gutter marks opening the decision card (options, own words, Clear answer, Open in chat, Done); comments on lines as PENDING thread cards; per file "edited by you", **Revert to proposal** and **Edit** (the proposed text in a code editor, Cancel / Save).
- **Footer:** the reason ("2 decisions to answer · 1 file not seen yet"), **Next unseen**, **Send back** (with a note field), **Approve and build →**.
- **Seen:** every changed line of a file on screen for about a second, or the tick. Approve waits for every decision and every file seen; approving writes the files (`SKELETON_CONFLICT` if one is in the way).

ADR 0064 replaced all of it except what its §11 keeps. Its offscreen renders went with it.
