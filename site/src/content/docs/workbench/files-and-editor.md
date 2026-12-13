---
title: Files and editor
description: Browse the worktree's files, edit them, and keep notes in scratch files.
---

The Files pane shows the worktree's folders. A file you open shows in a tab.

## The Files pane

- Click a file to open it.
- A changed file ends in a git letter: `M` modified, `A` added, `R` renamed, `?` untracked, `U` conflict. A folder with changes inside is tinted.
- Ignored files are dimmed.
- The arrow keys move. `Enter` opens a file or folds a folder.
- Drag a row onto a folder to move it.

Right-click a row for **New File…**, **New Folder…**, **Rename…**, **Duplicate**, **Copy**, **Paste**, **Copy Path**, **Copy Relative Path**, **Reveal in File Manager** (**Reveal in Finder** on macOS) and **Delete…**.

**Delete…** asks, then moves the file to the trash. `Ctrl Z` in the tree undoes the last file operation.

## The editor

- The bar above the text shows the path and the symbols around the cursor. Its outline button lists the file's symbols.
- Fold a block with the arrow in the gutter. **Fold all**, **Unfold all** and **Fold imports** are in the palette.
- `Ctrl S` saves. A dot on the tab means unsaved changes.
- An agent's edits show as they happen.

If the file changed on disk while you edited it, a bar offers **Reload from disk** or **Overwrite**.

A Markdown file can show its source, a preview, or both side by side.

## Scratch files

**New scratch file** opens a note tab named Scratch 1. Coqo keeps its text until you close the tab, and never writes it to the repository. **Save as…** turns it into a file.
