---
title: The bolt
description: Turn language servers on and off, and let agents use them.
---

The bolt turns a language server on or off for each language in the project. Syntax highlighting works without it.

![The Language intelligence popover with Kotlin ready, Java sleeping and Go missing](../../../assets/agents/bolt-dark.png)

## Use it

1. Click the bolt (the lightning icon) at the top right of the tab strip.
2. Find your language in the **Language intelligence** list.
3. If the row says `missing`, click **Install**.
4. Turn its switch on.

Each row shows a state, such as `ready`, `sleeping` or `indexing 40%`. Hover a row for details. [Languages overview](/coqo/languages/overview/) lists every state.

The bolt's tooltip says which languages are on and off. The status bar shows the languages that are on, such as "Kotlin on", and how much memory the servers use.

## Agents and language servers

An agent's `lsp_*` tools ask a language server for definitions, references, implementations and hierarchies. They work for a language that is on.

The tick box **Let agents wake a sleeping server for a tool call (sleeps again after 10 min idle)** lets them use a language that is off. It is ticked by default.

Agents can also use Coqo's symbol index, which needs no server. See [Agent tools](/coqo/reference/agent-tools/).
