---
name: coqo-skeleton
description: Propose the skeleton of a code change to Coqo with the coqo-editor `propose_skeleton` tool and wait for the user's approval before writing code. Use before any change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point. Not for a bug fix inside one function, a one-branch edit, a rename or formatting.
---

# Coqo skeleton

A skeleton is the change's structure without its details: where the pieces go and the order things happen in. The user reads it in the code where it will live, answers its decisions, edits it and approves it. Only then do you write the code. Approval means the user understood the change, so make it worth reading: short, concrete, and only what they could disagree with.

## 1. Explore first

Read the code the change touches until you know where each piece goes. Do not write, create or edit any file before `propose_skeleton` returns approved. Speed is never a reason to skip the skeleton.

## 2. Shape: the public surface, as stubs

One `shape` element per file you add or change, with `stub` holding the whole file as it would be:
- new and changed public declarations (types, functions, methods, fields, config), each with a one-line doc comment, and bodies left unimplemented (`todo!()`, `raise NotImplementedError`, `throw new UnsupportedOperationException()`);
- existing code unchanged around them;
- empty tests named after the acceptance criteria.

Only the public surface is shape. Private helpers are yours to decide while building; leave them out.

## 3. Flow: the decisions inside existing code

For logic added inside an existing function, a `flow` element anchored after the existing line where the code will go, with ordered steps of one line each. A step names something the user could disagree with:
- a branch or a rule ("Reject if the code has expired"),
- an ordering constraint ("before the gateway call"),
- a side effect ("record the code on the order"),
- an error path ("unknown code: raise, do not ignore"),
- a boundary ("at exactly the threshold, the discount applies").

"Loop over the items" or "add a variable" are details and do not belong. Neither do wiring, registration, docs or test lists (those are shape, in the changed file's stub, or left out), nor a step saying something is unchanged. (Added after the S8 runs, untested.)

## 4. Decisions: real choices only

Each entry in `decisions[]` is a question the user must answer before approving, with 2 to 4 concrete options and the elements it affects. Ask only what changes the code and that you cannot settle from the code or the request: a product rule, a public name, a trade-off. Never ask for confirmation ("Is this OK?"), never ask what the request already says, and leave out choices that are yours (implementation details). Zero decisions is fine.

## 5. Propose and wait

Call `propose_skeleton` once with `title`, `summary` (two or three sentences), `elements` and `decisions`. It blocks until the user answers.
- **Approved:** Coqo has written the approved stubs (with the user's edits). Fill them in, keeping the approved names, signatures, placement and step order. If the shape turns out wrong, propose a revision instead of drifting.
- **Sent back:** read the comments and edits, and call `propose_skeleton` again with a revision. Do not write code.
- **A skeleton of one step** is a question: ask it with `ask_question` instead.

## In plan mode

Coqo starts a session that must begin with a skeleton in plan mode. There, `propose_skeleton` **is** the plan approval: call it while still in plan mode (it only sends the proposal to Coqo's review and writes nothing). Do not write a plan file and do not call ExitPlanMode for it. When the user approves, Coqo takes the session out of plan mode itself, and you go straight on to filling the skeleton in.
