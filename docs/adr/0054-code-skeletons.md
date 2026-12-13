# 54. Code skeletons: real declarations, pseudo-code bodies, applied on approval

- **Status:** Superseded by [ADR 0064](0064-skeleton-map.md) (2026-12-13, outright: the code form, its review and its write path are removed from Coqo). Before that, in part: the skeleton is a map with steps on the code graph, with no proposed code; approval writes nothing again (2305 retired again), the "every element seen" gate is removed, and the drift check compares the real change map. Revisions stored in this form load with no boxes and can only be sent back. What this ADR says about plan mode, revisions and ending a proposal stands; amended by [0065](0065-no-acceptance-criteria.md): no acceptance criteria (`set_acceptance_criteria`, `criteria_refs` removed)
- **Date:** 2026-12-04
- **Issue:** #851. Supersedes [ADR 0051](0051-text-only-skeletons.md). Amends [ADR 0035](0035-skeleton-plan-mode.md) (Decisions 6, 8, 9 and 10) and [ADR 0036](0036-skeletons.md) (the draft, *What a stub is*, validation and editing), and restores what 0051 took out of 0036's approval (writing the files, `SKELETON_CONFLICT`). It also amends [ADR 0021](0021-diff-view.md): the skeleton review is a view on the shared diff surface.

## Context

ADR 0051 made a skeleton text only: one-line steps with an optional detail, anchored between the lines of existing code, and no code anywhere. The maintainer had found the earlier mix of stubs and text inconsistent, and text-only fixed that.

Using it, the maintainer found text too vague. A step that describes more than one line of code is hard to judge without seeing the code it stands for. "Partial refunds are allowed, but the currency must match" doesn't say where the check sits, what it returns or what the caller does with it. Making the text more precise turns it into pseudo-code written as prose. The agent then writes the solution twice, once in words and once in code, and the words are thrown away.

The maintainer's alternative: write the skeleton **as code**, the real declarations with empty bodies, and put the pseudo-code in comment blocks inside them. "As a developer, you will understand better with empty methods with pseudo code in comment blocks." Coqo applies it as soon as it is approved, and the build fills in the bodies. What was reviewed is then the code itself and is kept: nothing is written twice.

Cost is not a reason to stop short. In the maintainer's words, "This editor is not to token optimise, its to boost output and confidence and security."

## Decision

### A skeleton is code

Every element is **one file** the change adds, modifies, removes or moves. The words *shape*, *flow*, *step* and *ghost line* no longer apply to skeletons.

What the code holds:

- **Declarations are real.** Types, fields, enum variants, function and method signatures, trait and interface implementations, module declarations and imports are written as they will be. A new public name or a changed signature is code, not a description of it.
- **New bodies hold pseudo-code and a placeholder.** A body holds a **pseudo-code comment block** saying what it will do, in order, with its branches, side effects and error paths. Then comes the language's *not implemented* placeholder: `todo!()` in Rust, `TODO()` in Kotlin, `throw new UnsupportedOperationException("todo")` in Java, `throw new Error("todo")` in TypeScript and JavaScript, `raise NotImplementedError` in Python, `panic("todo")` in Go. A body that silently returns a default is not allowed. It would compile, pass some tests and look finished.
- **Changes inside existing bodies are pseudo-code blocks at the exact spot.** The block goes where the code will go, between the existing statements, so its place ("after the load, before the gateway call") is part of what is reviewed. The existing statements stay as they are, and a block that will replace one says so.
- **Every pseudo-code block starts with `TODO(skeleton):`.** It is the first line of a block of the language's line comments, so it is easy to find in the review, in a search and in the drift guard. A declaration's own doc comment is ordinary documentation and stays after the build.
- **Call sites follow a changed signature for real.** Where the new argument's value is not decided yet, the placeholder goes there and a block says what it will be.
- **Tests.** A test the change adds is a declaration named after its acceptance criterion, with a pseudo-code block and the placeholder for a body.
- **Private helpers** are the agent's choice. It adds one when it makes the structure clearer.

```kotlin
fun processRefund(orderId: OrderId, amount: Money): Refund {
    val order = load(orderId)
    // TODO(skeleton):
    // if amount > order.refundable() (paid − already refunded): throw RefundExceedsPaid
    // if amount.currency != order.currency: throw CurrencyMismatch (partial refunds allowed)
    val tx = gateway.refund(order, amount)
    // TODO(skeleton):
    // in one DB transaction: insert the Refund row, set order.status to
    // PARTIALLY_REFUNDED or REFUNDED by what is left
    notify(order.customer)
}

/** What can still be refunded on this order. */
fun Order.refundable(): Money {
    // TODO(skeleton):
    // paid total minus the sum of this order's refunds, in the order's currency
    TODO()
}
```

**It is written to compile, and Coqo does not check that.** The skill tells the agent to write a skeleton that compiles. Coqo runs no compiler and asks no language server: a skeleton that doesn't compile is still reviewed, and its build fixes it. Applied, the skeleton changes no existing behaviour, because the pseudo-code is comments and only new code reaches a placeholder.

### The draft

```
SkeletonDraft { title, summary, criteria_refs[], elements[1..60], decisions[0..20] }
ElementDraft  { id, role, path, root?, change: add|modify|remove|move, moved_from?,
                content?, edits?[{ old_text, new_text }] }
DecisionDraft { id, question, options[0 or 2..6], element_refs[1..], at? }
```

- **`add`** has `content`: the whole new file.
- **`modify`** has `edits`, applied in order to the file as it is now (an open buffer first). Each `old_text` must occur exactly once in the file as the edits before it left it. This is the form agents already use for their own edits, and it keeps a proposal to what changes rather than a re-typed file.
- **`move`** has `moved_from` and, if the file changes too, `edits` against the file it starts from.
- **`remove`** has neither. Its `role` says why.
- **A decision's `at`** is a line of the first referenced element's new text that the decision's card sits on. Without it, the card sits on the element's first change.

The daemon applies the edits when it checks the draft and stores each element as ADR 0036's `shape`: its path, change, `movedFrom`, `baseHash` (the file it starts from) and `stub`, now the file's whole **proposed text** (an `add`'s content, or the file with the edits applied). So the stored form, the user's draft, approval and the outcome's edits work on whole texts as before 0051, and `skeletons/get` serves the proposed text with the user's draft applied.

### Validation

Validation stays as ADR 0036 describes it: every problem is reported at once, with its JSON path. These checks are added or come back:

- `add` needs `content`, and its target must not exist.
- `modify` needs at least one edit, and its target must exist and be text. Every `old_text` occurs exactly once in turn; a miss or a repeat is reported with the edit's path and the number of matches. Edits that leave the file as it was are refused.
- `move` needs a `moved_from` that differs from `path`. Its source must exist and its destination must be free. Its `edits` are checked like a `modify`'s.
- `remove` takes no `content` and no `edits`.
- A file has one element, `modify` included: two elements' texts would each be written whole, and the second would undo the first.
- `content` and each proposed text are at most 128 KiB.
- A decision's `at` must occur exactly once in the element's proposed text.
- `steps`, `kind`, `shape`, `flow` and `stub` are refused in a new proposal. The message says that a skeleton is code, and how to write it.

There is no check that the code compiles, and none that each body has a `TODO(skeleton):` block: a signature change alone has none.

### The review

- **It is the shared diff view.** The review is board 4's review surface (`DiffView`, ADR 0021) over a `SkeletonDiffSource`: the files as they are against the proposed texts, with a skeleton overlay for decisions, comments and the pseudo-code tint, as the walkthrough player shows a change. There is one code-review renderer, not one per feature. The text-row renderer of #610/#656 is removed.
- **Each element is a file of that diff**, read-only. Unchanged runs are folded. `TODO(skeleton):` blocks are tinted as pseudo-code, set apart from the real code.
- **Seen** is every changed line of the element on screen for about a second, or the user's tick (ADR 0035 Decision 9, as amended by #752). The tick is the diff view's *viewed* checkbox in its file list, so there is one seen control, and that file list is the outline. A removed or only moved file is seen by its header.
- **Decisions** are in-code cards on their `at` line, or on the element's first change without one (under the header of a removed file), as before. Approve waits for every answer and every element seen. The daemon enforces this.
- **Comments** go on any line of the proposed text, or on the whole file.
- **Editing is editing the code.** A file can be switched to an editor on its proposed text, as the walkthrough player switches between editor and diff. The user's text is the element's draft, kept by the daemon (`skeletons/edit { element, stub }`), never written to a file before approval. The outcome's `edits` are unified diffs of the draft against the proposal.
- **The side panel** keeps what is the skeleton's own: the intent, the decisions with how many are answered, and the proposing session's open questions.
- **Size.** The review suggests a split above about **8 files or 400 changed lines**.
- **Revisions.** A new revision shows each element against the one before it. Unchanged elements keep their seen mark, as ADR 0036 had.

### Approval applies it

Approving does what ADR 0036 did before 0051, in the same order and before the tool result goes out:

1. **The gate:** `SKELETON_NOT_REVIEWED` while anything is unanswered or unseen.
2. **Check the worktree.** Every file the skeleton changes, removes or moves still has its `baseHash`. Every target it adds or moves to is free. No file it writes has unsaved edits in an editor. Anything in the way refuses the approval with **`SKELETON_CONFLICT` (2305), reinstated with the meaning it had**, every file listed. Nothing changes, the mode included.
3. **Switch the mode** (`session/set_mode`, ADR 0035 Decision 3).
4. **Write every file, with the user's draft, all or none.** A file open in a buffer gets the text as a tracked, revertible `agent` change of the proposing session and is saved. A closed file is written atomically. A `remove` goes to the trash, and a `move` goes through `fs/rename`'s path, so open buffers and anchors follow. Each file is recorded as the session's write in provenance. A failed write puts the ones done back, last first, and switches the mode back.
5. The outcome lists the files in `written`.

Sending back and abandoning write nothing, as before.

### The build

The approval's message tells the agent that Coqo wrote the approved skeleton. The agent replaces every `TODO(skeleton):` block and every placeholder it added with code, keeping the approved declarations: names, signatures, placement and order. If the build needs a different declaration, it proposes a revision rather than drifting. The revision's files start from the worktree, the written skeleton included.

### The drift guard

The contract is the approved revision: its files, and the public declarations of its proposed texts (their signatures from `coqo-syntax`, #276). At `publish_walkthrough` and `request_review`, the guard flags these, without blocking:

- files added, missing or moved against the skeleton;
- public declarations added, removed or with a changed signature;
- `TODO(skeleton):` blocks and placeholders left in the files the skeleton wrote;
- changed files outside the skeleton.

Where a language's signatures are unknown, the guard compares declaration names only, and says so. Restoring the signature contract is what 0051 gave up, and this ADR brings it back.

### Old revisions

A revision stored as text steps still loads. The review shows its steps as a list in each element's card. It can be sent back or abandoned but not approved, and sending it back asks the agent for a code skeleton. The text-only stored types stay only for that.

## Consequences

- **Precise, and written once.** The user reviews the real declarations and the logic in place. What they approve is on disk the moment they approve it and is never re-typed. Only the bodies are left to the build.
- **The worktree holds the skeleton between approval and build.** Tests that reach a placeholder fail until it is filled in. Existing behaviour is unchanged, because the pseudo-code is comments.
- **Approval can conflict again.** A file edited since the proposal, or one with unsaved edits, refuses the approval, as before 0051. That cost is accepted.
- **Proposals are larger** than text steps, and so are revisions. That is accepted too: the point is confidence, not tokens.
- **One review renderer.** The skeleton review, the walkthrough's diff mode and the diff review share `DiffView`. The diff body gained one more additive patch in the vendored gpui-component (the lines on screen), for seen.
- **Nothing checks that it compiles.** A skeleton that doesn't compile is visible in the diff, and the build fixes it.
- **The drift guard gets its signature check back** (#276, #277), and the walkthrough's grouping (#283) shows the approved declaration or pseudo-code block in each group's header.
- **Built with this ADR (#851):** the draft and its checks, approval writing the files, the review on the diff view, the `coqo-skeleton` skill (plugin 0.4.0) and `/coqo:skeleton`.
- **Follow-ups:** #276, #277 and #283, re-scoped to this ADR; board 9 in the design canvas, which still shows text steps.
