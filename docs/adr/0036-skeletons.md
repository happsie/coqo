# 36. Skeletons: the schema, revisions, the review state and `propose_skeleton`

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #274. Builds on [ADR 0013](0013-anchors.md) (anchors), [ADR 0014](0014-editor-tools-and-mod-tools.md) (core tools), [ADR 0016](0016-anchored-questions.md) (blocking tools and `needs_input`), [ADR 0019](0019-alert-engine.md) (alerts), [ADR 0020](0020-walkthroughs.md) (a draft checked in full) and [ADR 0035](0035-skeleton-plan-mode.md) (spike S8: plan mode). Approving and sending back are #275's, the review UI is #278's, and the chat card is #282's.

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

- **The UI reports.** `skeletons/markSeen { id, revision, elements }` adds to `review.seen`. `skeletons/answer { id, revision, decision, option?, text? }` sets a decision's answer: an option it offers, the user's own words, or both. Both calls refuse a revision that is no longer `proposed` (`SKELETON_CLOSED`, 2303).
- **The UI decides what counts as seen.** An element is seen once every changed line of it has been on screen in the stub diff; opening it from the outline only navigates (ADR 0035, Decision 9). The daemon records what the UI reports.
- **The daemon enforces the gate.** `Skeleton::review_gaps()` lists the decisions not answered and the elements not seen. Approving with any gap left is refused with `SKELETON_NOT_REVIEWED` (2304), the gaps in `data` as `ReviewGaps { unanswered, unseen }`. The UI keeps Approve disabled from the same data.

### How a proposal ends, for #275

`SkeletonService::resolve(id, revision, outcome)` is the one way a proposal ends; #275 builds `skeletons/approve` and `skeletons/sendBack` on it. The outcome is what #275 must produce:

```
SkeletonOutcome {
  verdict: approved | changes_requested | abandoned   (superseded is the daemon's own)
  note?:     what the user said about the whole skeleton (sending back: what to change)
  comments:  [{ element?, step?, lines?: { start, end } (0-based, of the stub or the flow's file), text }]
  edits:     [{ element, diff }]   the user's changes, a unified diff of the stub, or of the steps one per line
  written:   [{ root, path, change }]   approving: the files written into the worktree
  supersededBy?: revision
  at
}
```

The decisions' answers stay on the skeleton itself. `resolve` runs in this order:

1. Check the revision is still `proposed`, and for an approval check the gate.
2. **Await every `ResolveHook`** (`SkeletonService::on_resolved`), in order. A hook gets the revision and the outcome being made, and may add to it (`written`). For an approval, #275's hook switches the session out of `sessionMode` with `session/set_mode` and writes the stubs (ADR 0035, Decision 3). A hook that fails leaves the revision `proposed` and returns its error to the caller.
3. Only then store the outcome and the new state.
4. Publish to watchers, which ends the agent's tool call, and on `skeletons/changes`.
5. Record the revision in the transcript and update the session's state.

So the tool result reaches the agent only after the mode switch and the writes. A test build has `skeletons/testResolve`, which calls `resolve` with a given outcome, for the bridge and protocol tests. Nothing is approved without a user in a release build until #275 lands.

### Protocol

| Method / topic | Access | What |
|---|---|---|
| `skeletons/create` | session token (own workspace and session) | Check and store a draft as the next revision; `INVALID_SKELETON` with every problem |
| `skeletons/watch` (topic) | session token (own workspace and session) | The revision now, then each change to it (full `Skeleton`); how the agent waits |
| `skeletons/list` | daemon | A workspace's skeletons (one session's), newest first: each one's latest revision, or every revision (`allRevisions`); `SkeletonSummary` |
| `skeletons/get` | daemon | One revision (default the latest), flow anchors resolved against the files as they are now |
| `skeletons/markSeen`, `skeletons/answer` | daemon | The review state; return the `SkeletonSummary` |
| `skeletons/changes` (topic) | daemon | Live: `{ kind: proposed \| reviewed \| resolved, summary }`, filtered by workspace |

A watch for a skeleton that isn't the caller's session's is answered as if it did not exist (`UNKNOWN_SKELETON`, 2301).

### Waiting, `needs_input`, the alert and the transcript

- **The session waits.** While a revision is `proposed`, its session is `needs_input`, with the reason "Waiting for your review of the skeleton “…” (revision n)". Questions and skeletons share the state: the question service asks an `InputHold` (the skeleton service) before it ends `needs_input`. When neither waits, the session goes back to `working`, or to `done` if its turn has ended.
- **The alert.** A new core alert source, `agents.skeleton` ("Skeleton reviews"), raises a needs-you alert for a session waiting on a skeleton. A skeleton takes precedence over a question, since it is the plan the agent waits on. The target is the new `AlertTarget::Skeleton { session, skeleton, revision }`. Until #278 builds the review, the UI opens the chat. With no UI attached the alert is a new, unread needs-you occurrence, which is what desktop notifications (#77) will follow (ADR 0019).
- **The transcript.** Each proposal and each ending is a transcript update, `SessionUpdate::Skeleton(SkeletonSummary)`. The chat card for it is #282's.

### The tools

- **`propose_skeleton`** takes the draft plus `wait` (default true) and `timeout_s` (default 1800, at most 3600). It blocks, sending MCP progress every 10 s with what is left to review, until the revision ends. Its result gives:
  - the verdict, and what to do next;
  - the note and the decisions with their answers;
  - comments, edits and the files written, as absolute paths.

  With `wait: false` it returns the id at once. When the wait runs out, the skeleton stays under review. The structured result carries the same `message`, plus `reviewGaps` while the review is open.
- **`await_skeleton`** `{ id, revision?, timeout_s? }` waits again.
- **Annotations.** Both are annotated `readOnlyHint: true` (the bridge's `ToolDefinition::read_only`), and `propose_skeleton` also `openWorldHint: false` (the new `closed_world`). That is what lets the tool run in Claude Code's `plan` mode with no prompt (ADR 0035). Its description and the server's instructions say: "In plan mode, call this instead of writing a plan or calling ExitPlanMode."
- **The guide.** The guide rule and the skill are #281's. Until then the guide test exempts the two tools, and their descriptions and the instructions say when to call them.

## Consequences

- **Gated in the daemon.** An approval can't skip the review through a different client: the gate is in the daemon, with the gaps in the error's data.
- **The hook comes first.** Because the resolve hook runs before anything is stored or sent, a failed stub write never tells the agent "approved".
- **Revisions stay small to review.** A revision that changes one element asks the user to look at that element only, and answers carry over where nothing they were about changed.
- **One anchor per flow element.** It keeps the outline simple, and the model doesn't have to choose between granularities.
- **Not followed on a rename or move.** Skeleton anchors don't follow a path rename (`PathMoves`). A proposal lives minutes to hours, so a rename during review shows the flow as moved or orphaned until the next revision. Following moves can be added like questions do, if it matters.
- **Follow-ups:**
  - #275: approving and sending back with their hook;
  - #278: the review, the seen tracking, the diff source and the alert target;
  - #279: draft edits;
  - #280: `skeleton.mode`;
  - #281: the guide and the skill;
  - #282: the chat card.
