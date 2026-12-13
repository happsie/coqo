---
title: Diff review
description: Read a change file by file, mark files viewed, comment, and stage or discard lines.
---

The diff view is where you read a change. The Git pane, commits, walkthroughs and pull requests use it.

![The diff view with its file list and viewed marks](../../../assets/understand/diff-dark.png)

## Read

The header names the two sides, the file count and the totals. When an agent made the change, it ends with "made by Claude in" and the chat's title.

- Click a file in the list to show it.
- Switch between **Side by side** and **Unified**.

| Key | Does |
| --- | --- |
| `j` / `k` | Next and previous change |
| `Shift J` / `Shift K` | Next and previous file |
| `v` | Mark the file viewed |
| `m` | Side by side or unified |

## Viewed marks

Tick a file's box, or press `v`. The list counts them, for example "2 of 5 viewed". If the file's change moves on, the mark clears.

## Comment and send to the agent

1. Click `+` beside a line, or drag over line numbers and click `+`.
2. Type a comment and click **Add to review**. It stays pending.
3. Click **Send N comments to Claude** in the header, pick the chat, and send.

The agent's replies appear in the threads. **Resolve** closes a thread.

In a file tab, `Ctrl Shift M` (`Cmd Shift M` on macOS) comments on the selected lines.

## Stage and discard

In the diff of your changes from the Git pane:

- Click a hunk's gutter button to stage it, or to unstage it in the staged diff.
- Drag over line numbers to select lines, then click **Stage n lines** or **Unstage n lines**.
- **Discard n lines…** throws the selected lines away. It asks first, and it cannot be undone.
