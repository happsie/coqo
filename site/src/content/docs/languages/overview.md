---
title: Languages overview
description: Turn a language on to get navigation, hover and problems from its language server.
---

A language server understands your code, for example where a symbol is defined. Servers use memory, so each language has a switch.

![The bolt's Language intelligence popover with Kotlin ready, Java sleeping and Go missing with an Install button](../../../assets/languages/bolt-dark.png)

## Turn a language on

1. Click the bolt (the lightning icon) at the top right of the tab strip.
2. Find the language. The list shows languages with files in the project.
3. If the row says `missing`, click **Install**.
4. Turn its switch on.

Coqo installs the server and any runtime it needs, such as a JDK. See [Supported languages](/coqo/languages/supported/). Turning a language off stops its server.

## What a row says

| Word | Meaning |
|---|---|
| `ready` | The server answers. |
| `sleeping` | Off. |
| `starting` | The server is launching. |
| `indexing 40%` | The server is loading the project. |
| `installing` | Coqo is installing the server or a runtime. |
| `missing` | Not installed. |
| `problem` | Running, but the server reports something wrong. |
| `stopped`, `expired`, `not responding` | See [Troubleshooting](/coqo/languages/troubleshooting/). |

Hover a row for details.

## What you get with a server

- **Go to Definition**, **Go to Type Definition**, **Go to Implementations** and **Peek Definition**.
- **Find References**, **Show Type Hierarchy** and **Show Call Hierarchy**.
- A hover card with types and docs.
- Problems as squiggles, with quick fixes in the hover card.
- The outline, and symbols in the palette's `@` search.
- **Format on save** and **Organize imports on save**, both off until you turn them on in Settings → **Editor**.

The navigation items are in the editor's right-click menu.

The editor does not show a server's completion, rename, inlay hints or signature help. While a language is off, the editor completes words from your open files.

## Without a server

Syntax highlighting, folding and the outline always work. Go to definition and find references then use Coqo's symbol index. A chip on the results says `index`. References are marked approximate, and a definition found by name is marked a best guess.
