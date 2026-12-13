---
title: Language troubleshooting
description: What the bolt's states mean when a language server does not work, and what to do.
---

Hover the language's row in the [bolt](/coqo/agents/bolt/) to read the server's own message. The status bar also lists languages that failed or are not installed.

## missing

The server is not installed. Click **Install** on the row. If Coqo cannot install it, the tooltip says why. Servers you must bring yourself, such as JetBrains' IntelliJ server, show a **Docs** button.

For PHP, Coqo needs your PHP 8. Go and Node.js are installed for you if missing.

## installing

Wait. The row names what is being installed, for example `installing JDK 25`. A failed install is shown in Settings → Language servers.

## indexing for a long time

Large Java, Kotlin and TypeScript projects take a while to load. While the server loads, Coqo still asks it first and falls back to the symbol index after 3 seconds. A Gradle or Maven import that fails leaves the row at `problem` with the cause in the tooltip.

## problem

The server runs but cannot load the project. The tooltip has its words, such as a failed import or a `go.mod` that does not parse. Fix the project, and the row clears.

## stopped

The server crashed repeatedly and Coqo stopped restarting it. Switch the language off and on to try again. The tooltip says what failed.

## expired

JetBrains' preview builds stop working on a date. The message reads "This build of kotlin-server has expired."

- An old copy on your `PATH` is skipped, and Coqo installs and runs its own.
- A copy named in `lsp.kotlin-lsp.command` is not replaced. Update it, or clear the setting.
- If Coqo's own copy has expired, update Coqo.

## not responding

The server has not answered for a while and may be stuck. The tooltip says so. Switch the language off and on.

## No definition found

Coqo shows a notice instead of nothing. It says whether the server is off, missing, stopped or still loading. "Turn on intellisense" in the notice opens the bolt.
