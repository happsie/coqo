---
title: Files and editor
description: Browse the project in the Files pane and edit in file tabs.
---

The Files pane shows the worktree's folders. Opening a file puts it in a tab.

## The Files pane

- Click a file to open it. Opening it again shows the same tab.
- Changed files end in a git letter: `M` modified, `A` added, `D` deleted, `?` untracked, `U` conflict.
- Ignored entries are dimmed.
- Use the arrow keys to move, `Enter` to open or fold.

Right-click a row for **New File…**, **New Folder…**, **Rename…**, **Duplicate**, **Copy**, **Paste**, **Copy Path**, **Copy Relative Path**, **Reveal in File Manager** and **Delete…**. You can also drag a row onto a folder to move it.

Delete moves the entry to the system trash after asking. `Ctrl Z` undoes the last file operation while the tree has focus.

## The editor

- A breadcrumb bar shows the path and the symbols around the cursor.
- The outline button at the right of the bar lists the file's symbols.
- Fold blocks with the arrow in the gutter. **Fold all**, **Unfold all** and **Fold imports** are in the palette.
- Save with `Ctrl S`. A dot on the tab means unsaved changes.
- Find with `Ctrl F`.
- Changes by an agent appear live.

If the file changed on disk, a bar offers **Reload from disk** or **Overwrite**.

Markdown files have a toggle for source, preview or both side by side.

## Scratch files

**New scratch file** opens a note tab named Scratch 1. It is never saved in the repository. Use **Save as…** to turn it into a file.
