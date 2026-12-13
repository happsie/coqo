---
title: Walkthrough
description: Replay an agent's change step by step, at the code, and mark each step understood.
---

A walkthrough is the agent's explanation of a change. Each step points at code and says what it does, why, and what could go wrong.

## Get one

The chat's session menu sets when the agent publishes one, under **Walkthrough**:

- **Always:** every change gets one.
- **Auto:** the agent publishes one when it finishes a change. This is the default.
- **Never:** no walkthroughs.

Open it from its card in the chat or the session panel's **Walkthroughs** card.

## Read it

![A walkthrough step open at its code](../../../assets/understand/walkthrough-dark.png)

The steps are listed on the left. A dot marks a risk, a check means understood, and `?` means you asked.

Each step's card shows what it does, why, its risks and the steps to read first.

- **← Previous** and **Next step →** move between steps.
- **Mark understood** ticks a step. The header counts them.
- **Ask** sends a question to the agent as a [thread](/coqo/understand/questions/) on the step's lines.
- **Editor** and **Diff view** switch between the file and the change.

Keys: `n` next, `p` previous, `u` understood, `d` editor or diff.

## Coverage

Coqo checks that every changed hunk belongs to a step. If some do not, the header shows a rose chip, for example "Coverage 2/3". Click it to list them. **Explain the rest** asks the agent to cover them.

Steps also show as numbered badges in file tabs. **Toggle walkthrough markers** in the command palette hides them.
