---
description: Propose a change's skeleton in Coqo before building it (propose_skeleton)
argument-hint: "[the change to make; default: the task we are discussing]"
---

Propose the skeleton of this change to Coqo with `propose_skeleton`, following the `coqo-skeleton` skill. A skeleton is a map: the existing symbols the change touches and the new ones it adds (with signatures), each box's logic as short numbered steps, the calls it adds or removes, and only real choices in `decisions`. There is no code except signatures. Propose it whatever the size of the change, since the user asked for one. Explore first (`map_symbols`), propose it, end your turn, and write nothing until the user approves it. Then write the code from the approved skeleton, keeping each box's name, place and signature, and fix or explain the drift the walkthrough reports.

The change: $ARGUMENTS

If that is empty, propose the skeleton of the task we are discussing.
