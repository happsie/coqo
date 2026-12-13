---
title: Overview
description: The parts of the Coqo window.
---

The Coqo window shows your projects, worktrees, files and agents side by side.

![A new Coqo window with no folder open: the rail on the left, the strip along the top, the sidebar with its four pane icons, Open Folder… and the Chats list, and the empty tab area with the plus, Commands and bolt icons at the top right](../../../assets/workbench/overview.png)

## Parts

- **Rail.** The column on the left: **Home**, **Pull requests**, a tile per project and the dashed **+** to open a folder. At the bottom: sidebar, agents, alerts and settings.
- **Worktree strip.** The top row: the project, a pill per worktree and **Run**. See [Worktrees](/coqo/workbench/worktrees/).
- **Sidebar.** Four panes, shown as icons: Files, Search, Questions and Git. The **Chats** list is under them.
- **Tabs.** Files, chats, terminals and diffs open here.
- **Status bar.** The bottom row: the branch, problems, language servers and updates.

The sidebar folds on its own in a window narrower than 1100 px. The right end of the tab strip has the **Commands** icon, the bolt for languages and the daemon's status.

## Tabs

- The **+** after the tabs opens **New chat**, **New terminal** and **New scratch file**.
- Drag a tab to move it. Drop it on the edge of a group to split.
- The split button splits right. Shift-click splits down.
- `Ctrl W` closes a tab. `Ctrl Alt W` closes a group.

## Tab groups

1. Right-click a tab.
2. Choose **Add to new group** and type a name.
3. Click the group's chip to collapse or expand it.

Right-click the chip for **Rename…**, a colour, **Ungroup** or **Close group**.

Coqo saves the layout of each worktree.
