---
title: Drift check
description: After the build, Coqo compares the code with the skeleton you approved.
---

Drift is what differs between the approved [skeleton](/coqo/understand/skeleton/) and the code the agent wrote. Coqo reports it. It never blocks anything and never changes code.

## When it runs

Coqo checks when the agent publishes its [walkthrough](/coqo/understand/walkthrough/). It compares the real change with the approved map: boxes, signatures and links. A change can also differ from the plan for a good reason, so the agent may add a one-line explanation, shown as "Claude: ...".

## Two certainties

- **Differs.** Coqo found the difference.
- **Can't confirm.** Coqo cannot tell. For example, the symbol index matched a call by name only, and no language server confirmed it. The reason is in the tooltip.

## What it reports

| Finding | Meaning |
| --- | --- |
| "not written" | An approved box is missing from the code |
| "another signature" | A signature differs from the approved one |
| "not removed" | A box approved for removal still exists |
| "missing" | A planned call does not exist |
| "unplanned call" | A call exists that the skeleton did not plan |
| "still called" | A call the change should remove is still there |
| Changed symbol with no box | A symbol changed that the skeleton did not name |
| Changed file outside every box | A hunk lies in no box |

It also lists approved steps that no walkthrough step covers, as "no walkthrough step".

## Where it shows

- **The skeleton map** marks boxes and links, and lists the findings under "Drift" in the side panel.
- **The header chip** reads, for example, "4 differ · 1 can't confirm · 1 uncovered", or "No drift".
- **The walkthrough player** has the same chip, with **Open the skeleton**.
- **The session panel's Skeleton card** shows the counts.

Before any walkthrough exists, the panel says "Not checked yet". Click **Check now** to compare against the work tree, or **Check again** later.
