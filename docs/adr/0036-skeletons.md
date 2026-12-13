# 36. Skeletons: the schema, revisions, the review state and `propose_skeleton`

- **Status:** Superseded in part by [ADR 0064](0064-skeleton-map.md) (2026-12-13): the draft, the review state (`review.seen`, `skeletons/markSeen`) and approval's file writes are gone; revisions, the states and the outcome path below still hold. Before that: amended by [ADR 0064](0064-skeleton-map.md) (the map with steps and its draft; `review.seen` and the seen gate are removed, approval writes nothing) and before it by [ADR 0054](0054-code-skeletons.md): the draft is code, one element per file (`content`, or `edits` the daemon applies into the stored `stub`), with a decision's `at`; approval writes the files as this ADR describes. ADR 0051's text-only amendment is superseded; amended by [0065](0065-no-acceptance-criteria.md): no acceptance criteria (`set_acceptance_criteria`, `criteria_refs` removed)
- **Date:** 2026-11-29
- **Issue:** #274; approving, sending back, the draft edits and abandoning are #275's (the section *Ending a proposal*). Builds on [ADR 0013](0013-anchors.md) (anchors), [ADR 0014](0014-editor-tools-and-mod-tools.md) (core tools), [ADR 0016](0016-anchored-questions.md) (blocking tools and `needs_input`), [ADR 0019](0019-alert-engine.md) (alerts), [ADR 0020](0020-walkthroughs.md) (a draft checked in full) and [ADR 0035](0035-skeleton-plan-mode.md) (spike S8: plan mode). The review UI is #278's, and the chat card is #282's.

## Context

PLAN §7.11 has the agent propose a change's **skeleton** before it writes the change: **shape** elements (files with their stubs) and **flow** elements (intent steps anchored in existing code), plus the **decisions** that are the user's. The user approves it, edits it or sends it back. Approval means understanding (principle 9), so the daemon, not only the UI, must refuse an approval while a decision is unanswered or an element is unseen.

This issue settles the data model, the protocol, validation, storage and the blocking tool. The review UI and approving or sending back are built on top of it, so it also defines what they must produce. Spike S8 (ADR 0035) asked for four things here:

- the tool's annotations;
- the plan-mode wording;
- a `modify` stub as the whole new file;
- whether a flow element has one anchor or one per step.

## Decision

### Two shapes, one source

`coqo_protocol::methods::skeletons` has two shapes, as the walkthrough has (ADR 0020):

- **The draft** (`SkeletonDraft`, snake_case) is what agents write. `protocol/schema/skeleton.schema.json` is generated from it with schemars (`COQO_BLESS=1 cargo test -p coqo-protocol schema`) and checked against it. It is compiled in (`SCHEMA_JSON`), served as the MCP resource `coqo://schemas/skeleton.json`, and used as `propose_skeleton`'s input schema:

  ```
  SkeletonDraft { title, summary, criteria_refs[], elements[1..60], decisions[0..20] }
  ElementDraft  { id, role, kind: shape|flow, shape?, flow? }
  ShapeDraft    { path, root?, change: add|modify|remove|move, moved_from?, stub? }
  FlowDraft     { anchor: { path, root?, start_line, end_line?, text? },
                  steps[1..20]: { id, text, after_line? } }
  DecisionDraft { id, question, options[0 or 2..6], element_refs[1..] }
  ```

- **The skeleton** (`Skeleton`, camelCase) is one revision as stored and served:

  ```
  Skeleton { id, revision, workspace, title, summary, criteriaRefs, elements, decisions,
             state, review, outcome?, createdBy { session, agent }, sessionMode?, createdAt }
  Element  { id, role, kind, shape?: Shape, flow?: Flow }
  Shape    { root, path, change, movedFrom?, stub?, baseHash? }
  Flow     { anchor: SkeletonAnchor, steps[{ id, text, after: SkeletonAnchor }] }
  Decision { id, question, options, elementRefs, answer?: { option?, text?, at } }
  SkeletonReview { seen[], changed[] }
  ```

  - A `SkeletonAnchor` is a `coqo-anchors` anchor in its ADR 0016 wire form (`CodeAnchor`), plus a `resolution` that `skeletons/get` fills in.
  - `baseHash` is the `text_hash` of the file being changed, or of the file a move starts from, when the proposal was made. #275 compares it before it writes, so a file that changed meanwhile is noticed.
  - `sessionMode` is the session's mode at proposal time (ACP `current_mode_id`). #275 uses it to know what to switch back to (ADR 0035, Decision 3).
  - `state` is `proposed | changes_requested | approved | superseded | abandoned`. PLAN's four states plus `abandoned`, for a skeleton the user drops altogether.

### What a stub is

A stub is always the **whole file as it will be**:

- for `add`, the new file;
- for `modify`, the existing file with the new or changed declarations stubbed in, and the code that stays left as it is. That is what every real proposal in S8 sent, and it is what #275 writes and what the diff source (#278) shows against the worktree;
- for `move`, optional, if the file's declarations change too;
- for `remove`, none.

New declarations have a one-line doc comment each and bodies left unimplemented. A stub may be up to 128 KiB. S8's largest was a 467-line data-model file of about 20 KiB.

### One flow anchor per element

A flow element has **one anchor**: the existing code the logic goes into, usually the whole function (at most 2,000 lines, as any anchor). Each step says where its code goes with `after_line`, a 1-based line inside that anchor. It defaults to the line of the step before, and the first step defaults to the anchor's first line, typically the signature.

- **Two places in one function** are one element. PLAN's own example (two steps after `load`, one after the gateway call) is one flow anchored on `process_refund`, with steps after line 2 and line 3.
- **Two functions** are two elements. Every S8 proposal already did this.
- **Why not an anchor per step.** It would let one element spread over unrelated code, and the outline (files → symbols → steps) could no longer place it under one symbol.

The daemon pins the flow's anchor and one single-line anchor per step (the line the step goes after). The ghost lines follow the code through edits as questions do.

### Checking a draft: every problem at once

`skeletons/create` takes the draft as raw JSON and reports every problem with its JSON path and what to do, as ADR 0020 does:

1. **The shape**, parsed by hand from JSON:
   - unknown fields are named with the one probably meant;
   - fields Coqo fills in (`id`, `revision`, `state`, `review`, `outcome`, `session_mode`, …) are refused as such;
   - an element whose shape or flow is broken is not checked again later, so one mistake is reported once.
2. **What the schema cannot say:**
   - unique, well-formed ids, with step ids unique across the skeleton;
   - a `shape` element has a shape and no flow, and a `flow` element the other way round;
   - what each change needs: `add` and `modify` need a stub; `remove` has none; `move` needs a `moved_from` that differs from `path`;
   - steps inside their anchor and in the order the code runs;
   - a decision's options are none or 2 to 6, each one line and none repeated;
   - `element_refs` name elements;
   - `criteria_refs` name the session's acceptance criteria (ADR 0017), or the message says to set them first.
3. **The workspace:**
   - **Inside the workspace.** Every path is inside the workspace, even one that does not exist yet: it is checked lexically, and its nearest existing ancestor is canonicalised, so a symlinked folder can't lead out.
   - **Targets that must not exist.** `add` targets and move destinations must not exist.
   - **Targets that must exist.** `modify` and `remove` targets and move sources must exist, and a `modify` target must be text.
   - **One owner per file.** A file is added, removed or moved by one element only.
   - **Flow files.** No flow may sit in a file the skeleton removes or moves away.
   - **Flow anchors.** Every anchor is checked against the file as it is now (open buffer first): lines inside the file, not blank, and the quoted `text` present.

A refused draft gets `INVALID_SKELETON` (2302). The message lists up to 50 problems, and `data` holds all of them as `SkeletonProblems { problems: [{ path, message }] }`. Nothing is stored and nothing is announced. The bridge doesn't check the arguments first (`checks_own_arguments`).

### Revisions and supersede

- **One skeleton per session.** Every proposal in the session is the next revision: the same id (a slug of the first title plus 8 hex digits) and `revision` 1, 2, …. Each revision is a row of `skeletons` in `coqo.db` (global migration 17), keyed `(id, revision)`, with the document as JSON and its state, session and workspace as columns. Every revision is kept.
- **A new proposal supersedes the open one.** A `proposed` revision becomes `superseded`, with the outcome `{ verdict: superseded, supersededBy }`.
- **An approved revision is superseded too.** The agent found the shape wrong and proposed again, as PLAN §7.11's step 4 says. It keeps its approved outcome on record.
- **A sent-back or abandoned revision stays as it ended.**
- **Changed between revisions.** Each element of the new revision is compared with the same id in the one before (`Element::unchanged_from`). An element counts as unchanged when it has the same role and kind and, for a shape, the same file, change and stub. For a flow, it needs the same anchored code and steps, compared by `text_hash`, so a step that only moves down a line with its code is unchanged. `review.changed` lists the changed elements, and the UI can mark them.
- **What the review keeps.** An unchanged element stays seen. A decision keeps its answer if it is unchanged (question, options, elements) and none of its elements changed. Everything else is to be seen and answered again (`Skeleton::carry_review`).

### The review state, and the gate in the daemon

- **The UI reports.** `skeletons/markSeen { id, revision, elements }` adds to `review.seen`, and `skeletons/unmarkSeen` with the same params takes them out (the user's manual toggle, #752). `skeletons/answer { id, revision, decision, option?, text? }` sets a decision's answer: an option it offers, the user's own words, or both. Both calls refuse a revision that is no longer `proposed` (`SKELETON_CLOSED`, 2303).
- **The UI decides what counts as seen.** An element is seen once every changed line of it has been on screen in the stub diff; opening it from the outline only navigates (ADR 0035, Decision 9). The daemon records what the UI reports.
- **The daemon enforces the gate.** `Skeleton::review_gaps()` lists the decisions not answered and the elements not seen. Approving with any gap left is refused with `SKELETON_NOT_REVIEWED` (2304), the gaps in `data` as `ReviewGaps { unanswered, unseen }`. The UI keeps Approve disabled from the same data.

### How a proposal ends

`SkeletonService::resolve(id, revision, outcome)` is the one way a proposal ends; `skeletons/approve`, `skeletons/sendBack` and abandoning are built on it (#275, below). The outcome:

```
SkeletonOutcome {
  verdict: approved | changes_requested | abandoned   (superseded is the daemon's own)
  note?:     what the user said about the whole skeleton (sending back: what to change)
  comments:  [{ element?, step?, lines?: { start, end } (0-based, of the stub or the flow's file), text }]
  edits:     [{ element, diff }]   the user's changes, a unified diff of the stub, or of the steps one per line
  written:   [{ root, path, change }]   approving: the files written into the worktree
  mode?:     approving: the mode the session goes on in, if it was switched
  supersededBy?: revision
  at
}
```

The decisions' answers stay on the skeleton itself. `resolve` runs in this order:

1. Check the revision is still `proposed`, and for an approval check the gate. The user's draft edits become the outcome's `edits`.
2. **Await every `ResolveHook`** (`SkeletonService::on_resolved`), in order. A hook gets the revision with the user's draft applied (what is approved) and the outcome being made, and may add to it (`written`, `mode`). For an approval, the `Approver` switches the session's mode and writes the stubs (below). A hook that fails leaves the revision `proposed` and returns its error to the caller.
3. Only then store the outcome and the new state.
4. Publish to watchers, which ends the agent's tool call, and on `skeletons/changes`.
5. Record the revision in the transcript and update the session's state.

So the tool result reaches the agent only after the mode switch and the writes. One ending runs at a time (a lock the next proposal's supersede also takes), so a cancel during an approval cannot end the revision a second time. A test build has `skeletons/testResolve`, which calls `resolve` with a given outcome, hooks included.

### Ending a proposal (#275)

**Approving** (`skeletons/approve { id, revision, mode?, note? }`, daemon token). The gate first (`SKELETON_NOT_REVIEWED`). Then the `Approver` hook, registered in `routes.rs`, in the order ADR 0035 (Decision 3) fixes, all before the tool result goes out:

1. **Check the worktree.** Every file the approved skeleton changes, removes or moves must still have its `baseHash` (the open buffer's text, else the disk), every file it adds or moves to must still be free, and a file it writes must not have unsaved edits in an editor. Anything in the way refuses the approval with the new `SKELETON_CONFLICT` (2305), every file in `data` as `SkeletonConflicts { files: [{ root, path, reason }] }`. Nothing changes, the mode included, and the revision stays `proposed`, so the user can fix it and approve again. An open buffer with unsaved edits is refused rather than saved, since saving would write the user's unsaved text without asking and could not be undone cleanly.
2. **Switch the mode** with `sessions.set_mode` (ACP `session/set_mode`) while the agent's tool call is still open: to the mode the user picked (`mode`), else the mode it was proposed in (`sessionMode`), else `acceptEdits` when that was `plan` or unknown. Nothing happens when the session is already in that mode, is closed, or has no modes, or when no editing mode is offered. A failed switch refuses the approval before anything is written. The outcome's `mode` says what the session now runs in, and the tool result tells the agent not to call ExitPlanMode. Coqo never answers Claude Code's ExitPlanMode permission request itself.
3. **Write the stubs**, with the user's draft, through the daemon's own paths. A file open in a buffer gets the stub as a tracked, revertible `agent` change of the proposing session (`Origin::agent`), and the buffer is saved (`BufferService::write_whole`). A closed file is written atomically, its encoding kept, with the folders it needs. A `remove` goes to the trash like `fs/delete`. A `move` is `fs/rename`'s (`move_files` and `PathMoves`), so open buffers and anchored things follow, then its stub is written. Each file is recorded as the session's write in provenance (#286): the stubs are the agent's proposal, written on the user's approval.
4. **All or none.** If a write fails, the ones done are put back, last first (the buffer's text and file, the bytes, the trashed file, the move), and the mode is switched back. The error says nothing was written, and the revision stays `proposed`.
5. Fill in `written`, in element order. Flow elements write nothing.

**Sending back** (`skeletons/sendBack { id, revision, note?, comments[] }`) is always allowed, with no gate. Comments name an element, a step and lines that exist. The outcome is `changes_requested` with the note, the comments and the draft as `edits`. Nothing is written, and the session stays in its mode (`plan`).

**The user's edits** (`skeletons/edit { id, revision, element, stub? | steps? }`) are the revision's **draft**: a JSON list of each edited element's stub or steps, in a `draft` column of the revision's row (global migration 19). The proposal (`document`) stays as the agent sent it, and nothing is written to a file before approval (ADR 0035, Decision 10).

- **What an edit is.** An edit replaces the element's earlier edit. Sending the proposal's own stub or steps, or neither, drops it.
- **Steps.** A flow's edit is its whole list of steps, `{ id?, text, afterLine? }`, reworded, reordered, added or deleted. An existing step keeps its pinned line unless `afterLine` (a line of the file as it is now, inside the flow's anchored code) moves it. A new step without one goes where the step before it goes, and gets an id (`u1`, `u2`, …). Step ids stay unique across the skeleton.
- **What an edit does.** It marks the element seen (S8: editing is engaging), and lists it in `review.edited`.
- **What reads it.** `skeletons/get` and `skeletons/edit` return the revision with the draft applied: the new side of the review's diff source (#278). The agent's `skeletons/watch` sees the proposal. Approving writes the draft. The outcome's `edits` are the draft as unified diffs against the proposal: of the stub, or of the steps one per line (`text (after line n)`).
- **A new revision starts with no draft.** The agent was told the edits and takes them on.

**Abandoning.** While a session has a revision under review, the service follows its transcript. The session closing ends the revision as `abandoned`, with a note saying so, and writes nothing. A daemon restart interrupts turns without abandoning: the revision stays under review.

**A stopped turn** (#560, amending the first version of this ADR, which abandoned on a turn that ended `cancelled`). Stopping the turn (Stop, or Escape in the composer) while the agent waits on its skeleton stops the agent, not the review. The user often stops to ask something in the chat, and a skeleton they had not reviewed yet was lost. Now:

- **The revision stays under review.** After any turn ends (stopped, or a turn about something else), the session waits for the review again (`needs_input`).
- **Who heard the outcome.** A `skeletons/watch` counts as a tool call waiting for the outcome while the turn it began in still runs (the session's turn count and whether it runs). A watch from a turn that has ended since waits for nobody, even if the cancelled MCP call has not let go of it yet.
- **An outcome nobody heard** (approved or sent back) is marked `unheard` on its row (global migration 23) and goes out with the session's next prompt, as a note before the user's words and out of the transcript (`SessionManager::add_prompt_notes`). The note is the text the tool result would have had. An idle session gets that prompt at once, its visible line in the user's words ("I approved the skeleton “…” (revision n) in Coqo."). A busy one gets it when its turn ends of itself, or with the user's next prompt. A stopped or failed turn starts nothing.
- **Still under review.** A prompt sent while a revision is under review tells the agent so: write nothing of that change meanwhile, answer, end the turn; the outcome comes when the user ends the review.
- **Heard once.** A watch that starts on a revision already ended returns its outcome at once and clears `unheard`, as the prompt note does once sent.

**The review does not hold the turn** (amending the first version of this ADR, in which `propose_skeleton` blocked until the review ended). A blocking call kept the agent's turn running for as long as the user took to review: the chat looked busy, the composer offered only Stop, and the only way to say something was to stop the turn. A review is not something the chat waits on. Now:

- **`propose_skeleton` returns once the revision is stored**, and tells the agent to end its turn and write nothing of the change. It takes no `wait` or `timeout_s` (sent anyway, they are ignored). `await_skeleton` is gone: no tool call waits on a review, so the chat is never held by one.
- **The outcome goes out as the next turn**, by the path above for an outcome nobody heard: an idle session gets a prompt at once; a busy one gets it when its turn ends, or with the user's next prompt.
- **The session still waits** (`needs_input`, the alert) while the revision is under review, but the chat says it only with the skeleton's card: it adds no "Waiting for your review" notice, at a turn's end or any other time.
- **The mode switch** on approval lands between turns (`session/set_mode` on an idle session), before the prompt that tells the agent.

### Protocol

| Method / topic | Access | What |
|---|---|---|
| `skeletons/create` | session token (own workspace and session) | Check and store a draft as the next revision; `INVALID_SKELETON` with every problem |
| `skeletons/watch` (topic) | session token (own workspace and session) | The revision now, then each change to it (full `Skeleton`); how the agent waits |
| `skeletons/list` | daemon | A workspace's skeletons (one session's), newest first: each one's latest revision, or every revision (`allRevisions`); `SkeletonSummary` |
| `skeletons/get` | daemon | One revision (default the latest), flow anchors resolved against the files as they are now, the user's draft applied (`review.edited`) |
| `skeletons/markSeen`, `skeletons/unmarkSeen`, `skeletons/answer` | daemon | The review state; return the `SkeletonSummary` |
| `skeletons/edit` | daemon | A stub or a flow's steps edited in the review: the revision's draft, never on disk; marks the element seen; returns the revision as `get` does |
| `skeletons/approve` | daemon | The gate, the mode switch, the stubs written (all or none), then the outcome; `SKELETON_NOT_REVIEWED` or `SKELETON_CONFLICT` |
| `skeletons/sendBack` | daemon | `changes_requested` with the note, comments and edits; always allowed; nothing written |
| `skeletons/changes` (topic) | daemon | Live: `{ kind: proposed \| reviewed \| resolved, summary }`, filtered by workspace |

A watch for a skeleton that isn't the caller's session's is answered as if it did not exist (`UNKNOWN_SKELETON`, 2301).

### Waiting, `needs_input`, the alert and the transcript

- **The session waits.** While a revision is `proposed`, its session is `needs_input`, with the reason "Waiting for your review of the skeleton “…” (revision n)". Questions and skeletons share the state: the question service asks an `InputHold` (the skeleton service) before it ends `needs_input`. When neither waits, the session goes back to `working`, or to `done` if its turn has ended.
- **The alert.** A new core alert source, `agents.skeleton` ("Skeleton reviews"), raises a needs-you alert for a session waiting on a skeleton. A skeleton takes precedence over a question, since it is the plan the agent waits on. The target is the new `AlertTarget::Skeleton { session, skeleton, revision }`. Until #278 builds the review, the UI opens the chat. With no UI attached the alert is a new, unread needs-you occurrence, which is what desktop notifications (#77) will follow (ADR 0019).
- **The transcript.** Each proposal and each ending is a transcript update, `SessionUpdate::Skeleton(SkeletonSummary)`. The chat card for it is #282's.

### The tools

- **`propose_skeleton`** takes the draft and returns the id and revision at once, telling the agent to end its turn (see "The review does not hold the turn"). The outcome reaches the agent with its next prompt, as a note that gives:
  - the verdict, and what to do next;
  - the note and the decisions with their answers;
  - comments, edits and the files written, as absolute paths.
- **`await_skeleton`** was removed with the blocking call.
- **Annotations.** It is annotated `readOnlyHint: true` (the bridge's `ToolDefinition::read_only`), and `propose_skeleton` also `openWorldHint: false` (the new `closed_world`). That is what lets the tool run in Claude Code's `plan` mode with no prompt (ADR 0035). Its description and the server's instructions say: "In plan mode, call this instead of writing a plan or calling ExitPlanMode."
- **The guide.** The guide rule and the skill are #281's. Until then the guide test exempts the two tools, and their descriptions and the instructions say when to call them.

## Consequences

- **Gated in the daemon.** An approval can't skip the review through a different client: the gate is in the daemon, with the gaps in the error's data.
- **The hook comes first.** Because the resolve hook runs before anything is stored or sent, a failed stub write never tells the agent "approved".
- **One approval, as S8 found it works.** The mode switch lands before the agent hears of the approval, so the turn that tells it goes straight on to the build in `acceptEdits` with no further prompt.
- **Unsaved edits block an approval.** A user typing in a file the skeleton changes saves or reverts first. It is rarer than it sounds: the hash check already refuses a file edited since the proposal.
- **Revisions stay small to review.** A revision that changes one element asks the user to look at that element only, and answers carry over where nothing they were about changed.
- **One anchor per flow element.** It keeps the outline simple, and the model doesn't have to choose between granularities.
- **Not followed on a rename or move.** Skeleton anchors don't follow a path rename (`PathMoves`). A proposal lives minutes to hours, so a rename during review shows the flow as moved or orphaned until the next revision. Following moves can be added like questions do, if it matters.
- **Follow-ups:**
  - #278: the review, the seen tracking, the diff source and the alert target;
  - #279: editing in the review UI, on `skeletons/edit`;
  - #280: `skeleton.mode`;
  - #281: the guide and the skill;
  - #282: the chat card.
