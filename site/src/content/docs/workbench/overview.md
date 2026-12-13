---
title: The window
description: How the Coqo window is laid out and what each part is for.
---

The Coqo window keeps your projects, worktrees, files and agents in view at once. Every part below can stay open while you work.

## Parts

- **Rail.** The narrow column on the left. **Home** and **Pull requests** are at the top. Each project has a tile below them. The **+** tile opens a folder. At the bottom are buttons for the sidebar, agents, alerts and settings.
- **Worktree strip.** The row across the top. It shows the project name and one pill per worktree. See [Worktrees](/coqo/workbench/worktrees/). The **Run** button is at its end.
- **Sidebar.** The panel on the left. It has four panes, shown as icons: Files, Search, Questions and Git. The Chats list sits under the pane.
- **Dock.** The main area. It holds tabs: files, chats, terminals, diffs and more.
- **Status bar.** The bottom row. It shows the branch, problems and language server memory.

The rail's folder icon shows or hides the sidebar. It folds on its own in a window narrower than 1100 px.

## Tabs

- The **+** after the tabs opens a menu: **New chat**, **New terminal** and **New scratch file**.
- Drag a tab to move it. Drop it on the edge of a group to split.
- Use the split button, `Ctrl \` (right) or `Ctrl Alt \` (down) to split.
- Close a tab with `Ctrl W`. Close a group with `Ctrl Alt W`.

## Tab groups

Tabs can be grouped by colour, as in a browser.

1. Right-click a tab.
2. Choose **Add to new group** and type a name.
3. Click the group's chip to collapse or expand it.

Right-click the chip to rename, recolour, **Ungroup** or **Close group**.

Coqo saves the layout of each worktree.
