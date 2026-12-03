---
name: coqo-skeleton
description: Propose the skeleton of a code change to Coqo with the coqo-editor `propose_skeleton` tool, and write nothing until the user approves it. Use before any change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point, and in plan mode instead of a plan file and ExitPlanMode. Not for a change in one place (a bug fix inside one function, a one-branch edit, a rename or formatting), even with its tests: a regression test does not count as a second file.
---

# Coqo skeleton

A skeleton is the change's structure without its details: where the pieces go and the order things happen in. It is text only, steps of one line each: there is no code in it. The user reads it in place, answers its decisions, edits it and approves it; only then do you write the code. Approval means understanding, so keep it short, concrete and limited to what they could disagree with.

## In plan mode

In plan mode, `propose_skeleton` **is** the plan approval. Call it there: it writes nothing. Do not write a plan file and do not call ExitPlanMode, before or after it. On approval Coqo takes the session out of plan mode itself, and you go straight on to building.

## When

Propose before writing a change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point. Skip it only for a change in one place: a bug fix inside one function, a one-branch edit, a rename or formatting. The tests that come with such a change, like a regression test for a fix, do not count as a second file: write them as you would anyway. Never leave work out to stay under this rule. Speed is never a reason to skip the skeleton. If the user asks for one (`/coqo:skeleton`), propose it whatever the size. If the `coqo-editor` server offers no `propose_skeleton`, skeletons are off: go ahead without one.

## 1. Explore first

Read the code the change touches until you know where each piece goes. Write no file before the user approves the skeleton.

## 2. Steps: one line, with detail when needed

Every element has `steps`, each with an `id`, a one-line `text` and, if one line is not enough, a `detail`: short plain paragraphs the user opens under the step. Never put code in either: name things in backticks and say signatures in words.

## 3. Shape: files added, removed or moved

One element of `kind` `shape` per file the change adds (`add`), deletes (`remove`) or moves (`move`, with `moved_from`), with its `path`, `change` and `steps`. A new file's steps are its public surface, one each: a type, a function and its signature, a test named after an acceptance criterion. A removed or moved file gets one step saying why. Private helpers are yours to decide. There is no `modify`: what changes in an existing file is a flow.

## 4. Flow: what changes in existing code

For a change inside an existing file, a `flow` element. Its `anchor` is the existing code the change goes into, usually the function (`path`, `start_line`, `end_line` and a line of its `text`), and its `steps` are in the order the code runs, each with the `after_line` of the anchored code it goes after. A change in a second place is a second element. A new public name or a changed signature in an existing file is a step of its flow. Every step is something the user could disagree with:
- a branch or a rule ("Reject if the code has expired");
- an ordering constraint ("before the gateway call");
- a side effect ("record the code on the order");
- an error path ("unknown code: raise, do not ignore");
- a boundary ("at exactly the threshold, the discount applies").

Details are not steps ("loop over the items"), nor are wiring, registration, docs edits or test lists: they are left out, or a new file's step. A docs file never gets a flow element. A step that keeps today's behaviour ("unchanged", "as it does now") is not a step. If a step would read the same in any implementation, drop it.

## 5. Decisions: real choices only

Approve waits until the user has answered every entry in `decisions[]`, so each one must be worth that. A decision is a `question` with 2 to 4 concrete `options` and the `element_refs` it affects. Ask only what changes the code and that you cannot settle yourself: a product rule, data you can't know, a public name, a trade-off. Never filler: no "Is this OK?", nothing the request already says, nothing that is yours to decide. Zero decisions is fine.

## 6. Propose and end your turn

Call `propose_skeleton` once, with `title`, `summary` (two or three sentences: the approach), `elements` (each with an `id` and a one-line `role`), `decisions` and, if you set acceptance criteria, their ids in `criteria_refs`. Its schema is also the MCP resource `coqo://schemas/skeleton.json`. If it lists problems, nothing was proposed: fix them all and call it again. Otherwise it is up for review and the call returns at once: end your turn with a line saying so. The outcome comes as the user's next message.
- **Approved:** Coqo wrote nothing. Write the code now as the approved steps say, with the user's answers and edits, keeping names, placement and order. If it needs another shape, propose a revision instead of drifting.
- **Sent back:** the message has the user's comments and edits, and nothing was written. Call `propose_skeleton` again with a revision that starts from the user's edited steps, keeps their edits as they are, and applies every comment. Start its `summary` with what changed since the last revision ("Changed: …"). Do not write code.
- **A skeleton of one step** is a question: ask it with `ask_question` instead.
