---
title: Terminal
description: Shell sessions that live in tabs and keep running when you quit Coqo.
---

A terminal is a tab, so it splits, drags and groups like any other.

## Open one

- Press `` Ctrl ` ``.
- Or use the **+** after the tabs and choose **New terminal**.

It starts your login shell.

## Use it

- Typing goes to the program. Keys such as `Ctrl W` and `Tab` are not taken by Coqo while the terminal has focus.
- Copy with `Ctrl Shift C` and paste with `Ctrl Shift V`. On macOS use `Cmd C` and `Cmd V`.
- The mouse wheel scrolls the output. The last 10,000 lines are kept.
- The tab title follows the running program.

## What stays running

Terminals run in the `coqod` daemon, not in the window.

- Quitting Coqo leaves them running. The tab reattaches on the next start.
- Closing the tab ends the terminal.
- When a program exits, the tab stays open with "Process exited with code N" so you can read the output.

Open terminals keep the daemon awake.
