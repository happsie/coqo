---
title: Code graph
description: A map of what your change touches, who calls it, and what it calls.
---

The change map shows how far your uncommitted change reaches.

To open it, click **Change map** under History in the Git pane, or run **Change map** from the command palette.

![The change map with callers, changed symbols and calls](../../../assets/understand/change-map-dark.png)

## Read it

- **Callers:** code that calls the changed symbols.
- **Changed:** the symbols your change touches, grouped by file.
- **Calls:** what the changed symbols call.

Hover a card to light its links, and click it to open the symbol. The arrow on a caller or callee adds a layer.

## Certain and likely

- **Certain** links are solid.
- **Likely** links are dashed: matched by name, an import or the package. A card with only likely links says "likely".

Calls that matched several symbols by name are left out, and a note counts them.

## Language servers

When a language's server is ready, Coqo asks it too. It adds links and drops likely links it does not list. Coqo never starts a server for the map.

A **disputed** link, in rose, is one the index is sure of but the server did not list.

A line under the header says where links came from, such as "Rust: index + language server" or "Kotlin: index, server not ready". **Refresh** builds the map again.

## Limits

- At most 40 changed symbols, and 8 callers per symbol.
- The search stops after 8 seconds, and the note says so.
- A missing link is no proof that no call exists.
