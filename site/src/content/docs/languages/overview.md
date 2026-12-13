---
title: Languages overview
description: Turn a language on to get definitions, references, hover and problems from its language server.
---

Syntax highlighting, folding and the outline work for every language, with nothing to set up. A language server adds answers that need to understand the code. Servers use memory, so each language is a switch you turn on.

## Turn a language on

1. Click the bolt in the tab strip, at the top right of the window.
2. Find the language in the list. Only languages with files in the project appear.
3. Switch it on.

If the server is missing, Coqo installs it, and the runtime it needs, such as a JDK or Node.js. The row shows `installing` while it works. Click **Install** on a row to install without switching on. See [Supported languages](/coqo/languages/supported/) for what each one installs.

Switching a language off stops its server and frees the memory. The bolt also has a checkbox that lets agents wake a sleeping server for a tool call. The server sleeps again after 10 minutes idle.

## What a row says

| Word | Meaning |
|---|---|
| `ready` | The server answers. |
| `sleeping` | Off, or woken by an agent and since stopped. |
| `starting` | The server is launching. |
| `indexing 40%` | It is loading the project. |
| `installing` | Coqo is installing the server or a runtime. |
| `missing` | Not installed. Click **Install**. |
| `problem` | Running, but the server says something stops it working. Hover the row. |
| `stopped`, `expired`, `not responding` | See [Troubleshooting](/coqo/languages/troubleshooting/). |

Hover a row for the server name, memory use and the server's own message.

## What you get

With a server ready:

- Go to Definition, Type Definition and Implementations, and Peek Definition.
- Find References.
- Show Type Hierarchy and Show Call Hierarchy.
- Hover with types and docs.
- Problems as squiggles, and quick fixes from the hover card.
- The outline from the server.
- Symbols from the server in the palette's `@` search.
- Format on save and organise imports on save, when the server supports them.

All of these are in the editor's right-click menu or the palette. What you get depends on what the server offers for that language.

## Without a server

The symbol index is always on. When no server answers, go to definition and find references use it. These answers match by name and scope, so they can be approximate. Coqo marks them as coming from the index. The index also feeds the [code graph](/coqo/understand/code-graph/).
