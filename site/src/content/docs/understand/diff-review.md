---
title: Diff review
description: Read a change file by file, mark files viewed, comment, and stage or discard hunks and lines.
---

The diff view is where you read changes. The Git pane, commits, walkthroughs and pull requests all use it.

## Read

The header shows the two sides, the file count and the totals. When an agent changed the files, it says "made by Claude in" and the chat's title.

- The file list shows each file's change letter and counts. Click a row to show that file.
- Switch between **Side by side** and **Unified**.

| Key | Does |
| --- | --- |
| `j` / `k` | Next and previous hunk |
| `Shift J` / `Shift K` | Next and previous file |
| `v` | Mark the file viewed |
| `m` | Side by side or unified |

## Viewed marks

Tick a file's checkbox, or press `v`. The list shows "n of m viewed". A mark holds the file's change: if the change differs later, the file is no longer viewed.

## Comment and send

1. Click `+` beside a line, or drag over line numbers and click `+`.
2. Type a comment and click **Add to review**.
3. Comments collect as a pending review ("N pending").
4. Click **Send N comments to Claude**, pick the chat, and send.

The agent's replies appear in the same threads. **Resolve** closes a thread. In a file tab, `Ctrl Shift M` (`Cmd Shift M` on macOS) starts a comment on the selected lines.

## Stage and discard

In the Git pane's diff:

- Click a hunk's button to stage it. Drag over line numbers to select lines, then click **Stage n lines**.
- **Discard n lines...** asks first. Discarding cannot be undone.
