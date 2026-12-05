---
name: coqo-skeleton
description: Propose the skeleton of a code change to Coqo with the coqo-editor `propose_skeleton` tool, and write nothing until the user approves it. Use before any change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point, and in plan mode instead of a plan file and ExitPlanMode. Not for a change in one place (a bug fix inside one function, a one-branch edit, a rename or formatting), even with its tests: a regression test does not count as a second file.
---

# Coqo skeleton

A skeleton is the change as **code without its bodies**: real declarations, and pseudo-code in comment blocks where the logic will go. The user reads it as a diff in Coqo, answers its decisions, edits it and approves it; Coqo then writes it, and you fill in the bodies.

## In plan mode

In plan mode, `propose_skeleton` **is** the plan approval. Call it there; proposing writes nothing. Do not write a plan file and do not call ExitPlanMode, before or after it. On approval Coqo takes the session out of plan mode itself, and you go straight on to building.

## When

Propose before writing a change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point. Skip it only for a change in one place: a bug fix inside one function, a one-branch edit, a rename or formatting. The tests that come with such a change, like a regression test for a fix, do not count as a second file: write them as you would anyway. Never leave work out to stay under this rule. Speed is never a reason to skip the skeleton. If the user asks for one (`/coqo:skeleton`), propose it whatever the size. If the `coqo-editor` server offers no `propose_skeleton`, skeletons are off: go ahead without one.

## 1. Explore first

Read the code the change touches until you know where each piece goes. Write no file before the user approves the skeleton.

## 2. What the code holds

- **Declarations are real**, as they will be: types, fields, variants, signatures, implementations, modules, imports. A doc comment on each new public one.
- **A new body is a pseudo-code block plus a placeholder.** The block starts with `TODO(skeleton):` and is the language's line comments. It says what the body does, in order: each branch or rule, each side effect, each error path and boundary. Then the language's not-implemented placeholder: `todo!()`, `TODO()`, `throw new UnsupportedOperationException("todo")`, `raise NotImplementedError`. Never a silent default return.
- **Logic inside an existing body** is a `TODO(skeleton):` block at the exact spot it goes, between the existing statements, which stay as they are. If it will replace a statement, the block says so.
- **A changed signature** changes its call sites for real. Where a new argument's value is not decided yet, use the placeholder, with a block saying what it will be.
- **Tests** the change adds are declarations named after the acceptance criteria, each body a block and the placeholder.
- Private helpers are yours to decide.
- **Write it to compile.** Coqo does not check that it does.

Pseudo-code says what the user could disagree with; not details ("loop over the items"), wiring or today's behaviour.

## 3. Elements: one per file

Each element has an `id`, a one-line `role` (what the file is for in the change), a `path` and a `change`:
- `add`: a new file, its whole code in `content`.
- `modify`: an existing file, changed by `edits`. Each edit has an `old_text` that occurs exactly once in the file and its `new_text`; the edits apply in order, each to the file as the ones before left it. Quote enough lines to be unique.
- `remove`: a file that goes; its `role` says why.
- `move`: from `moved_from` to `path`, with `edits` if it changes too.

A file has one element: put all its edits in it. A docs file is never an element.

## 4. Decisions: real choices only

Approve waits until the user has answered every entry in `decisions[]`, so each one must be worth that. A decision is a `question` with 2 to 4 concrete `options` and the `element_refs` it affects. `at` is the line of the first element's code it sits on, usually its `TODO(skeleton):` line. Ask only what changes the code and that you cannot settle yourself: a product rule, data you can't know, a public name, a trade-off. Never filler: no "Is this OK?", nothing the request already says, nothing that is yours to decide. Zero decisions is fine.

## 5. Propose and end your turn

Call `propose_skeleton` once, with `title`, `summary` (two or three sentences: the approach), `elements`, `decisions` and, if you set acceptance criteria, their ids in `criteria_refs`. Its schema is also the MCP resource `coqo://schemas/skeleton.json`. If it lists problems, nothing was proposed: fix them all and call it again. Otherwise it is up for review and the call returns at once: end your turn with a line saying so. The outcome comes as the user's next message.
- **Approved:** Coqo wrote the skeleton, with the user's edits, into the files it lists. Build on it: replace every `TODO(skeleton):` block and placeholder with the code, with the user's answers, and keep the approved declarations: names, signatures, placement and order. If it needs another declaration or file, propose a revision instead of drifting.
- **Sent back:** the message has the user's comments and edits, and nothing was written. Call `propose_skeleton` again with a revision that starts from the user's edited code, keeps their edits as they are, and applies every comment. Start its `summary` with what changed since the last revision ("Changed: …"). Do not write code.
- **A skeleton of one change** with nothing to show but a question: ask it with `ask_question` instead.
