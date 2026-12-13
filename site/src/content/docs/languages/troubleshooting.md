---
title: Language troubleshooting
description: What to do when a language server does not work.
---

Hover the language's row in the [bolt](/coqo/agents/bolt/) to read the server's own message. The status bar also names a problem, such as "Go not installed".

## missing

The server is not installed. Click **Install** on the row. If Coqo cannot install it here, the tooltip says why. A server you must bring yourself, such as JetBrains' IntelliJ server, shows **Docs** instead.

Phpactor needs your own PHP 8.

## installing

Wait. The row says what it installs, for example `installing JDK 25`. Settings → **Language servers** shows a failed install.

## indexing

Large Java, Kotlin and TypeScript projects take a while to load. Navigation still asks the loading server first. After 3 seconds the symbol index answers instead.

## problem

The server runs but reports something wrong, such as a failed Gradle or Maven import, or a `go.mod` that does not parse. The tooltip has its words. Fix the project and the row clears.

## stopped

The server kept crashing, and Coqo stopped restarting it after five tries. Turn the language off and on to try again.

## expired

JetBrains' kotlin-lsp builds stop working on a date.

- An expired copy on your `PATH` is skipped. Coqo installs and runs its own.
- A copy named in `lsp.kotlin-lsp.command` is not replaced. Update it, or clear the setting.
- If Coqo's own copy has expired, the tooltip says what to do.

## not responding

The server has not answered for a while and may be stuck. Turn the language off and on.

## No definition found

Coqo says why, for example "No definition found yet. The Kotlin server is still loading the project". When the language is off, missing or stopped, the notice has a **Turn on intellisense** button that opens the bolt.
