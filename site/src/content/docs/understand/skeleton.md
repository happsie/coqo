---
title: Skeleton
description: Review the agent's plan as a map before it writes any code, and approve it.
---

A skeleton is the agent's plan for a change, drawn as a map. It holds no proposed code. Nothing is written until you approve.

## What the agent proposes

- **Boxes:** symbols it will change, and new ones it will add. Each has a one-line note, and new ones have a signature.
- **Steps:** a box opens into numbered steps in plain words. Long boxes group them into named parts. Branches nest, so step 6 can hold 6.1.
- **Links:** calls the change adds (planned, blue) or removes (removed, rose, dotted).
- **Decisions:** questions for you, placed at the step where they arise.

## What Coqo computes

For each touched box, Coqo finds callers and callees in its [code graph](/coqo/understand/code-graph/). They are grey: solid when certain, dashed when likely. The agent's links are checked against real symbols. The header says where links came from, per language.

## Review the map

![The skeleton map with its side panel](../../../assets/understand/skeleton-map-dark.png)

Three columns: "Calls this", "The change" and "Is called". The side panel holds the intent, the decisions and a legend.

- Hover a box to bring out its links.
- Click a box to open its panel. The side panel folds away.
- Above eight boxes the map is compact: one row per box, and files fold. Select a box to see its links.
- Above 12 boxes or 80 steps, a banner offers **Suggest a split**.

![A box open beside the map](../../../assets/understand/skeleton-box-dark.png)

The box panel shows the signature, steps, failure cases and data. Filters narrow the steps: **All**, **Calls**, **Decisions**, **Failures**. **Focus** gives the box the whole tab. "Map" goes back.

## Answer decisions

An open decision is a card under its step, with lettered options and a field for your own words. The side panel lists them ("1 of 2 answered"). A click opens the box at the step.

## Give feedback

Hover a step, a part, a box or a planned link for three buttons:

- **Comment:** shown as "not sent yet".
- **Edit the words:** marked "you edited".
- **Remove:** struck through, marked "you removed".

Each can be discarded until sent. Computed links take no feedback. A fourth button on a step [asks the agent](/coqo/understand/questions/) a question.

Click **Send back**. It reads "Send back · 3" with items waiting. The agent proposes the next revision.

## Approve

**Approve** writes nothing. It records the map as the contract for the build.

- It waits only for open decisions. The footer says "1 decision open".
- You do not have to open every box.
- Feedback still waiting goes along as notes: "Approve · 2 notes". Edits and removals are applied, and the agent follows the comments.

## Revisions

A new revision marks changes: "r2" on changed items, with the earlier words in the tooltip, and "new in r2" on added ones. Removed items show struck through under "Gone since r1". Your earlier notes show the agent's outcome (done, done differently or declined) and its reason, under "Your notes on r1".

## When the code changes

If the code graph changes during review, a line says "The code graph changed since this was proposed · Refresh". The tooltip says what changed. It turns rose if a touched symbol or a link's end is gone.

Nothing moves until you click **Refresh**. Then anything gone shows "no longer in the code". This never blocks **Approve**.

A skeleton from an older Coqo shows "Proposed by an older Coqo". Only **Send back** works.

After the build, see [Drift check](/coqo/understand/drift/).
