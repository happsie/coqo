---
description: Propose a change's skeleton in Coqo before building it (propose_skeleton)
argument-hint: "[the change to make; default: the task we are discussing]"
---

Propose the skeleton of this change to Coqo with `propose_skeleton`, following the `coqo-skeleton` skill: stubs for the public surface, flow steps that are decisions, and only real choices in `decisions`. Propose it whatever the size of the change, since the user asked for one. Explore first, propose it, end your turn, and write nothing until the user approves it; then build it as approved.

The change: $ARGUMENTS

If that is empty, propose the skeleton of the task we are discussing.
