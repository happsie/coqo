---
name: coqo-skeleton
description: Propose the skeleton of a code change to Coqo with the coqo-editor `propose_skeleton` tool, and write nothing until the user approves it. Use before any change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point, and in plan mode instead of a plan file and ExitPlanMode. Not for a change in one place (a bug fix inside one function, a one-branch edit, a rename or formatting), even with its tests: a regression test does not count as a second file.
---

# Coqo skeleton

A skeleton is the change as a **map with steps** on Coqo's code graph. It has no code except signatures. You name the symbols you change and add, and describe their logic as short steps; Coqo computes their callers and callees. The user reviews and approves it; then you write the code.

## In plan mode

In plan mode, `propose_skeleton` **is** the plan approval. Call it there; proposing writes nothing. Do not write a plan file and do not call ExitPlanMode, before or after it. On approval Coqo takes the session out of plan mode itself, and you go straight on to building.

## When

Propose before writing a change that touches more than one file, adds files or public symbols, changes a signature, or adds logic with more than one decision point. Skip it only for a change in one place: a bug fix inside one function, a one-branch edit, a rename or formatting. Its tests (a regression test for a fix) are not a second file. Never leave work out to stay under this rule. Speed is never a reason to skip the skeleton. If the user asks for one (`/coqo:skeleton`), propose it whatever the size. If the `coqo-editor` server offers no `propose_skeleton`, skeletons are off: go ahead without one.

## 1. Explore first

Read the code, and call `map_symbols` (the graph tool) first, on the symbols you will change: it shows their callers and callees as the user sees them, and the names to use. Write no file until the skeleton is approved.

## 2. Boxes: what the change touches and adds

`boxes[]`, each with an `id` and a one-line `note`:
- **touches**: an existing symbol you change, as `{ path, name, line }`. `name` is dotted with its containers (`RefundService.refund`). `line` is needed only when the name has several definitions. Set `change` to `remove` if it goes (default: modify). Give a `signature` only if it changes.
- **new**: a symbol the change adds: `{ path, container, name, kind }`, where `kind` is function, method, type, field, constant or module. A new function, method or field needs its `signature` (the declaration, no body); a new type lists its `members` (`name`, one line of `text`). Never the name of a symbol already there: that is `touches`.

Do not list callers or callees that stay as they are: Coqo computes them.

## 3. Steps: the logic, in plain words

A box's `steps` say what it will do, in order. Each step has an `id` and one line of `text`, at most 300 characters. Branches nest as `steps` of a step (6, 6.1, 6.2), at most 3 levels deep. Put at most 7 steps at one level. A longer box uses `parts` instead: at most 7, each with an `id`, a `title`, a one-line `summary` and at most 7 steps. Say what the user could disagree with, not wiring.

- A step that makes a call names it in `call`: the id of a planned link, or `{ "symbol": … }` for a call the box already makes today.
- `failures`: `{ id, when, then, step }`, at a step of their box.
- `data`: what the box `reads` and `writes`.

## 4. Links: only the calls that change

`links[]`: `{ id, kind, from, to }`. Use `planned` for a call the change adds and `removed` for one it takes out. `from` is a box (`{ "box": "b1" }`). `to` is a box or an existing `{ "symbol": … }`. Every planned link from a box with steps is named by one of its steps.

## 5. Decisions: real choices only

Approve waits until the user has answered every entry in `decisions[]`, so each must be worth it. Each has an `id`, a `question`, either no options (a free answer) or 2 to 6 `options`, the `box` it is about, and the `step` where it arises. Ask only what changes the code and you cannot settle: a product rule, unknown data, a public name, a trade-off. Never filler: nothing the request already says or that is yours to decide. None is fine.

**Ids** (`b1`, `s4`, `l2`, `d1`) are lowercase and kept: a thing that stays the same keeps its id in the next revision. Box, link and decision ids are unique across the skeleton; part, step and failure ids only within their box, so every box may number its steps `s1`, `s2`, …

## 6. Propose and end your turn

Call `propose_skeleton` once, with `title`, `summary` (the approach, in two or three sentences), `boxes`, `links` and `decisions`. Its schema is the MCP resource `coqo://schemas/skeleton.json`. If it lists problems, nothing was proposed: fix them all and call it again. Otherwise it is up for review and the call returns at once: end your turn with a line saying so. The outcome comes as the user's next message.
- **Approved:** nothing was written. The message is the approved skeleton, with the user's answers, edits and notes: your instructions (also `coqo://skeletons/approved`). Write the code now. Keep each box's name, place and signature, and follow or answer every note. If the code needs another box, signature or call, propose a revision first instead of drifting.
- **Sent back:** the message lists each feedback item with its id. Do not write code. Call `propose_skeleton` again with a revision that keeps the ids, applies every item and answers each one in `responses`: `{ feedback, outcome, note }`, where `outcome` is done, done_differently or declined and `note` is one line.
- **Nothing to show but a question:** ask it with `ask_question` instead.

## 7. After the build

In the walkthrough, each step names in `skeleton_refs` what it explains, anchored inside that box: a box by its id (`b1`), a part or step with its box (`b1/p1`, `b1/s2`), never a bare step id; an approved step no step covers is listed as uncovered. Coqo compares the code with the approved skeleton; the result starts with `DRIFT:` when they differ (a box missing or extra, another signature, a planned link missing, an unplanned call, a removed box or call still there, a change outside every box). Fix each item, or explain it in one line in `drift_notes` (`{ "item": "<id>", "text": … }`), and publish again. The user sees every item and your note; nothing is blocked.
