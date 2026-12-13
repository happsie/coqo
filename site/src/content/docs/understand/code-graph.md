---
title: Code graph
description: A map of what a change touches, who calls it, and what it calls.
---

The change map draws the code around a change. Use it to see how far a change reaches.

## Open it

In the Git pane, click **Change map**, or run **Change map** from the command palette.

## What it draws

Three columns:

- **Callers** on the left: code that calls the changed symbols.
- **Changed symbols** in the middle, grouped by file.
- **Callees** on the right: code the changed symbols call.

Hover a card to bring out its links. Click one to open the symbol. A caller card has a left arrow to show its own callers. A callee card has a right arrow to show what it calls.

## Certain and likely links

Every link says whether Coqo is sure of it.

- **Certain** links are solid.
- **Likely** links are dashed, for example a call matched by name. Cards with only likely links carry a "likely" tag.

A call Coqo can only match by name, with several candidates, is left out and counted in the header.

## Language servers

If a language server is ready for a language, Coqo asks it too. It adds links the index cannot see and drops likely links the server does not confirm. Coqo never starts a server for this. Turn languages on in the bolt.

A **disputed** link, in rose, is one the index calls certain but the server did not list.

The header says where links came from, per language: "Rust: index + language server · Kotlin: index, server not ready". **Refresh** asks again.

## Limits

- At most 40 changed symbols (the most changed first), and 8 callers per symbol.
- The search has an 8 second budget. The header says when time ran out.
- A missing link is not proof that no call exists.
