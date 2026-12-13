---
title: The bolt
description: Turn language servers on and off, and let agents use them.
---

The bolt button controls language servers: completion, navigation and diagnostics. Syntax highlighting is always on.

![The bolt popover with Kotlin ready, Java sleeping and Go missing](../../../assets/agents/bolt-dark.png)

## Use it

1. Click the bolt at the end of the tab strip's controls.
2. Find your language in the list.
3. Turn its switch on. If the server is missing, click **Install** first.

Each row shows a state: `ready`, `sleeping`, `starting`, `indexing`, `installing`, `missing` or `stopped`. Hover a row for details.

The bolt is lit while a language runs. Its tooltip lists what is on.

## Agents and language servers

An agent can ask a running server for definitions, references and call hierarchies. A tick box in the popover reads "Let agents wake a sleeping server for a tool call (sleeps again after 10 min idle)".

Agents also have a symbol index that works without a server. See [Agent tools](/coqo/reference/agent-tools/).

More in [Languages](/coqo/languages/overview/).
