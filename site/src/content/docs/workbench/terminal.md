---
title: Terminal
description: Open a shell in a tab. Terminals keep running when you quit.
---

A terminal is a tab with your login shell. It splits, moves and groups like any other tab.

## Open one

- Press `` Ctrl ` `` (also `Ctrl` on macOS).
- Or click the **+** after the tabs and choose **New terminal**.

## Use it

- Keys go to the program. `Tab`, `Shift Tab` and `Esc` stay in the terminal. On Linux, so do `Ctrl W` and `Ctrl \`.
- Copy with `Ctrl Shift C` and paste with `Ctrl Shift V`. On macOS, use `Cmd C` and `Cmd V`.
- The mouse wheel scrolls the output. The last 10,000 lines are kept.
- The tab title follows the running program.

## What keeps running

Terminals run in the `coqod` daemon, not in the window.

- Quitting Coqo leaves them running. The tab reattaches on the next start.
- Closing the tab ends the terminal.
- When the program exits, the tab stays open with "Process exited with code N", so you can read the output.

A running terminal keeps the daemon from shutting down when idle.
