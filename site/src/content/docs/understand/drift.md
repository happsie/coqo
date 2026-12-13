---
title: Drift check
description: After the build, Coqo compares the code with the skeleton you approved.
---

The drift check shows where the code differs from the [skeleton](/coqo/understand/skeleton/) you approved. It is a report. It never blocks anything and never changes code.

Coqo runs it when the agent publishes its [walkthrough](/coqo/understand/walkthrough/). The agent can explain an item. Its line shows in the item's tooltip.

![An approved skeleton with drift marks and the Drift list](../../../assets/understand/drift-dark.png)

## Differs and can't confirm

- **Differs:** Coqo is sure. These read in sand.
- **Can't confirm:** Coqo cannot tell, for example when a call was only matched by name. These read fainter. The tooltip says why.

## The marks

| Mark | Meaning |
| --- | --- |
| not written | An approved box is not in the code |
| not in the skeleton | A changed symbol has no box |
| not removed | A box approved for removal is still there |
| another signature | A signature is not the approved one |
| planned call missing | A planned call is not in the code |
| unplanned call | A box makes a call nobody planned |
| call not removed | A call the change should remove is still there |
| outside every box | A file with no box changed outside any symbol |

On the map, a link says "missing" or "still called".

Each approved step also needs a walkthrough step inside its box. A step without one is marked "no walkthrough step" and counted as uncovered.

## Where it shows

- **The approved skeleton:** marks on boxes and links, and a **Drift** list in the side panel.
- **The header chip:** for example "4 differ · 1 can't confirm · 1 uncovered", or "No drift".
- **The walkthrough player:** the same chip. Click it for the list and **Open the skeleton**.
- **The session panel:** the skeleton's stage line ends with the count, for example "Approved r2 · 12 min ago · 2 drifts".

## Check by hand

Before a walkthrough exists, the Drift list says "Not checked yet". Click **Check now** to compare the code with the map. After a check, the button reads **Check again**.
