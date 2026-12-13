---
title: Skeleton
description: Review the agent's plan as a map before it writes any code, and approve it.
---

A skeleton is the agent's plan for a change, drawn as a map. It holds no code except signatures. Nothing is written until you approve.

## What the map shows

- **Boxes:** the symbols the change touches, and new ones with their signature.
- **Steps:** numbered steps in plain words. Long boxes group them into parts.
- **Links:** calls the agent plans (blue) and calls the change removes (rose, dotted).
- **Decisions:** questions only you can answer, at their step.
- **Computed links:** callers and callees from the [code graph](/coqo/understand/code-graph/), in grey. Solid is certain, dashed is likely.

![The skeleton map with its side panel](../../../assets/understand/skeleton-map-dark.png)

The map has three columns: "Calls this", "The change" and "Is called". The side panel holds the intent, the decisions and a legend.

- Hover a box to light its links. Click to open it.
- Above eight boxes the map turns compact: one row per box, and files fold.
- Above 12 boxes or 80 steps, a banner offers **Suggest a split**.

## The box panel

![A box open beside the map](../../../assets/understand/skeleton-box-dark.png)

The panel shows the signature, the steps, the failure cases and the data read and written.

- Filter steps with **All**, **Calls**, **Decisions** or **Failures**.
- **Focus** gives the box the whole tab. **‹ Map** goes back.

## Answer decisions

An open decision is a card under its step. Pick a lettered option or write your own answer, then click **Done**.

## Give feedback

Hover a step, a part, a box or a planned link for its buttons:

- **Comment**, marked "not sent yet".
- **Edit the words**, marked "you edited".
- **Remove**, marked "you removed".

**Discard** takes an item back until it is sent. A step also has a button to [ask the agent](/coqo/understand/questions/) about it.

**Send back** asks for a new revision. With items waiting it reads, for example, "Send back · 3".

## Approve

**Approve** records the map as the plan for the build. It writes nothing.

- Only open decisions block it. The footer says, for example, "1 decision open".
- Waiting feedback goes along, as in "Approve · 2 notes". Edits and removals apply, and the agent follows the comments.

## Revisions

A new revision marks what changed: "r2" on changed items, "new in r2" on added ones. Hover for the earlier words.

- "Gone since r1" lists removed items.
- "Your notes on r1" shows each note with the agent's outcome: done, done differently or declined.

A skeleton from an older Coqo shows "Proposed by an older Coqo". It has no map and can only be sent back.

## When the code changes

If the code changes, a line says "The code graph changed since this was proposed". Its tooltip says what changed. It is rose when a touched symbol or a link's end is gone.

Click **Refresh** to redraw the map. Items that are gone show "no longer in the code". This never blocks **Approve**.

After the build, Coqo runs the [drift check](/coqo/understand/drift/).
