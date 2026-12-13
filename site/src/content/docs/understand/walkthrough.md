---
title: Walkthrough
description: Replay an agent's change step by step, at the code, and mark each step understood.
---

A walkthrough is the agent's explanation of a change. Each step points at code and says what it does, why, and what could go wrong.

## Open it

Click the walkthrough card in the chat, or a row in the session panel's Walkthroughs card. The tab opens at the first step you have not read yet.

## Read the steps

The step list is on the left, in reading order. A dot marks a medium or high risk. A check means understood, and `?` means you asked about it.

Each step has a card at its code:

- What it does and why it is done this way.
- Risks, rated High, Medium or Low.
- Read first: the steps this one depends on.

Use **Next step**, **Previous**, or the keys below. **Editor** and **Diff view** switch between the live file and the change.

| Key | Does |
| --- | --- |
| `n` or `→` | Next step |
| `p` or `←` | Previous step |
| `u` | Mark understood, or unread again |
| `d` | Editor or diff |

## Mark and ask

Click **Mark understood** when a step is clear. The header shows "n of m understood".

Click **Ask** to put a question to the agent that wrote the walkthrough. It becomes a [thread](/coqo/understand/questions/) pinned to the step's lines.

## Coverage

Coqo computes the change itself and checks that every changed hunk belongs to a step. The header chip reads "Coverage 13/15" when hunks are left out.

Click the chip to see them. Each opens at its lines. **Explain the rest** asks the agent to cover them. The check flags, it never blocks.

Steps also show as numbered badges in file tabs. **Toggle walkthrough markers** hides them.
