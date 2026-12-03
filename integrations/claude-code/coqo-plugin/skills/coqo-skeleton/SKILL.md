---
name: coqo-skeleton
description: Propose the skeleton of a code change to Coqo with the coqo-editor `propose_skeleton` tool, and write nothing until the user approves it. Use before any change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point, and in plan mode instead of a plan file and ExitPlanMode. Not for a change in one place (a bug fix inside one function, a one-branch edit, a rename or formatting), even with its tests: a regression test does not count as a second file.
---

# Coqo skeleton

A skeleton is the change's structure without its details: where the pieces go and the order things happen in. The user reads it in place, answers its decisions, edits it and approves it; only then do you write the code. Approval means understanding, so keep it short, concrete and limited to what they could disagree with.

## In plan mode

In plan mode, `propose_skeleton` **is** the plan approval. Call it there: it writes nothing. Do not write a plan file and do not call ExitPlanMode, before or after it. On approval Coqo takes the session out of plan mode itself, and you go straight on to building.

## When

Propose before writing a change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point. Skip it only for a change in one place: a bug fix inside one function, a one-branch edit, a rename or formatting. The tests that come with such a change, like a regression test for a fix, do not count as a second file, even in a new test file: write them as you would anyway. Never leave work out, or narrow the change, to stay under this rule. Speed is never a reason to skip the skeleton. If the user asks for one (`/coqo:skeleton`), propose it whatever the size. If the `coqo-editor` server offers no `propose_skeleton`, skeletons are off: go ahead without one.

## 1. Explore first

Read the code the change touches until you know where each piece goes. Write, create or edit no file before the user approves the skeleton.

## 2. Shape: the public surface, as stubs

One element of `kind` `shape` per file you add or change, with `path`, `change` (`add`, `modify`, `remove` or `move` with `moved_from`) and `stub` holding the whole file as it would be:
- new and changed public declarations (types, functions, methods, fields, config), each with a one-line doc comment, and bodies left unimplemented (`todo!()`, `raise NotImplementedError`);
- existing code unchanged around them;
- wiring and registration (a `mod` line, an export, a list entry), so they are not flow steps;
- empty tests named after the acceptance criteria.

Only the public surface is shape: leave private helpers out, they are yours to decide.

## 3. Flow: the decisions inside existing code

For logic added inside an existing function, a `flow` element. Its `anchor` is the existing code the logic goes into, usually the function (`path`, `start_line`, `end_line` and a line of its `text`), and its `steps` are one line each, in the order the code runs, each with the `after_line` of the anchored code it goes after. Logic in a second place is a second element. Every step is something the user could disagree with:
- a branch or a rule ("Reject if the code has expired");
- an ordering constraint ("before the gateway call");
- a side effect ("record the code on the order");
- an error path ("unknown code: raise, do not ignore");
- a boundary ("at exactly the threshold, the discount applies").

Details are not steps: "loop over the items", "add a variable". Neither are wiring, registration, docs edits or test lists: they belong in the shape stubs or are left out. Flow is only for code, so a docs file never gets a flow element. A step that keeps today's behaviour ("unchanged", "as it does now") is not a step. If a step would read the same in any implementation, drop it.

## 4. Decisions: real choices only

Approve waits until the user has answered every entry in `decisions[]`, so each one must be worth that. A decision is a `question` with 2 to 4 concrete `options` and the `element_refs` it affects. Ask only what changes the code and what you cannot settle from the code or the request: a product rule, data you can't know, a public name, a trade-off. Never filler: no "Is this OK?", nothing the request already says, nothing that is yours to decide. Zero decisions is fine.

## 5. Propose and end your turn

Call `propose_skeleton` once, with `title`, `summary` (two or three sentences: the approach), `elements` (each with an `id` and a one-line `role`), `decisions` and, if you set acceptance criteria, their ids in `criteria_refs`. Its schema is also the MCP resource `coqo://schemas/skeleton.json`. If it lists problems, nothing was proposed: fix them all and call it again. Otherwise the skeleton is up for review and the call returns at once: end your turn with a line or two saying so, and write nothing. The user reviews it in Coqo; its outcome comes to you as their next message.
- **Approved:** Coqo has written the approved stubs, with the user's edits, and the message has their answers. Fill the stubs in, keeping the approved names, signatures, placement and step order. If the shape turns out wrong, propose a revision instead of drifting.
- **Sent back:** the message has the user's comments and edits, and nothing was written. Call `propose_skeleton` again with a revision that starts from the user's edited stubs and steps, keeps their edits as they are, and applies every comment. Start its `summary` with what changed since the last revision ("Changed: …"). Do not write code.
- **A skeleton of one step** is a question: ask it with `ask_question` instead.
