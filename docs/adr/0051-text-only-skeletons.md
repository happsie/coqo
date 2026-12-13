# 51. Text-only skeletons: steps everywhere, approval writes nothing

- **Status:** Superseded by [ADR 0054](0054-code-skeletons.md): text steps were too vague; a skeleton is code again, written on approval. Both are superseded by [ADR 0064](0064-skeleton-map.md) (2026-12-13): the skeleton is a map with steps on the code graph
- **Date:** 2026-12-03
- **Issue:** #753. Amends [ADR 0035](0035-skeleton-plan-mode.md) (Decisions 3, 6, 9 and 10) and [ADR 0036](0036-skeletons.md) (*What a stub is*, the stub checks, writing the stubs on approval, `SKELETON_CONFLICT`).

## Context

A skeleton had two kinds of element in two forms. A **shape** was stub code: the whole file as it would be, with new declarations and unimplemented bodies. A **flow** was text: one-line intent steps anchored between the lines of existing code. The review showed the shapes as a diff against the worktree and the flows as ghost lines.

Using the review, the maintainer found this inconsistent: "sometimes the skeleton suggestion is an inline text, and sometimes its actual code changes". They asked for inline text only, with a dropdown for the longer explanation, "and nothing else". *Consistency is a keyword here.*

Stubs also cost more than they gave:

- **Reading.** A `modify` stub is the whole file. The reviewer has to find the three changed lines among a few hundred unchanged ones, and the seen tracker counted only the changed lines anyway.
- **Writing on approval.** Approving wrote the stubs through the buffers, all or none, refused when a file changed or had unsaved edits (`SKELETON_CONFLICT`), and undid a partial write. That was a lot of machinery for a proposal whose bodies are `todo!()` and that the agent rewrites straight away.
- **Editing.** The user edited a stub in a code editor, a second editing model next to rewording steps.

## Decision

**A skeleton is text only.** Every element is a list of **steps**. A step is one line of `text`, with an optional `detail`: a few short paragraphs (at most 4 KiB) that the review shows under the step, in its card. No element carries code.

| Kind | For | Steps |
|---|---|---|
| **Shape** | A file the change **adds**, **removes** or **moves** (`moved_from`) | 1 to 20, with no lines: a new file's public surface, one name or signature in words each; for a removed or moved file, why |
| **Flow** | A change inside an **existing** file | Anchored as before: each step goes after a line of the flow's anchored code. A new public name or a changed signature in an existing file is a step of its flow |

- **There is no `modify` shape.** A change to an existing file is a flow. `ShapeChange::Modify` stays in the protocol only so that revisions stored before this change still load; validation refuses it in a proposal and says to use a flow.
- **`stub` is refused.** A draft that sends one gets "a skeleton is text only, with no code", with the field's path, like every other problem (ADR 0036).
- **Approving writes nothing.** The `Approver` hook now only switches the session's mode (`session/set_mode`, ADR 0035 Decision 4) before the tool result goes out. The agent writes the code, from the approved steps and the user's answers and edits. `SkeletonOutcome.written`, `SkeletonSummary.written`, `WrittenFile` and `SkeletonConflict(s)` are removed, and error code **2305** (`SKELETON_CONFLICT`) is retired: it must not be reused.
- **Editing is steps only.** `skeletons/edit` takes `steps` for either kind. Each `StepEdit` carries its `text` and `detail`; `after_line` is for a flow only, and a shape's step with one is refused. Step ids stay unique across the whole skeleton. The outcome's `edits` are unified diffs of the steps, one line each with the detail indented under it (`a/<element> steps`).
- **Comments** go on a step (of either kind), or on a line of a flow's code. A comment with `lines` on a shape element is refused: its steps have no lines.

### The review

- **A flow's file** shows as it is in the worktree, read-only, with its steps as lines of their own between the code (as before, ADR 0035 Decision 6). There is no diff: nothing in the file changes before the agent builds it.
- **A shape's file** has no code. Its steps are all of it, as lines of the same read-only editor, so a shape and a flow look and behave the same: a numbered marker per step, the step's card on a click, decisions on the first step, a comment on any step.
- **The detail is the dropdown.** A step with a `detail` has `▾` after its number on its marker. The marker opens the step's card, which shows the detail under the step's line. The line itself stays one line.
- **Seen** (ADR 0035 Decision 9) is every step of the element on screen for about a second, for both kinds, or the user's tick in the outline (#752). Revision 2 against revision 1 shows a reworded step's old and new text, as flows did.
- **Size.** The split suggestion is above **40 steps** or 8 files, in place of 300 changed stub lines.

### What the drift guard loses

The drift guard (PLAN §7.11 step 5, #277) was to compare the build with the public symbols and signatures of the approved stubs, parsed with `coqo-syntax` (#276). With text steps there are no signatures to parse. The guard keeps what text can still check: the files added, removed or moved against the shapes, flow steps with no hunk, and hunks outside every element. A step's backticked names can be matched against the symbols the build added, as a hint, not a contract. The maintainer accepted this trade.

## Consequences

- **One reading model.** Every element reads the same way, in the same editor, with the same card. The user reads intent, not a re-typed file.
- **Less to go wrong on approval.** Nothing is written, so there is no conflict, no partial write to undo, and no buffer to save. Approval is the mode switch and the outcome.
- **The agent writes all the code.** Before, it filled in stubs that were already on disk. Now it starts from the steps. The skill (`coqo-skeleton`) says how to put a public surface into steps: names in backticks, signatures in words, the detail for anything longer.
- **Old revisions still load.** A stored `modify` shape keeps its change, and its `stub` and `baseHash` are dropped when it is read. It shows with no steps, and is seen by its file's header.
- **Follow-ups** that assumed stubs are re-scoped: the drift guard (#277), the symbol and signature extraction (#276), and the grouped walkthrough's "how the approved shape was filled in" (#283).
