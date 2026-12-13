---
title: Worktrees
description: Work on several branches of one repository at the same time.
---

A git worktree is another checkout of the same repository. Each one has its own files, tabs, chats and terminals. Agents keep running in the worktrees you leave.

## The strip

The strip above the sidebar shows the project name and one pill per worktree. A pill shows the branch. The active one is highlighted.

- Click a pill to switch to it.
- A number on a pill counts agent sessions waiting for you. A coloured dot shows working, done or failed.
- A play icon means a run is going there.
- The **x** on a pill hides it from the strip. The worktree stays in the list.

## The list

The chevron after the pills opens **All worktrees**, with every worktree git knows, including ones made outside Coqo.

- Click a row to switch.
- The pin icon keeps a worktree at the top.
- The trash button removes a worktree. Uncommitted changes stop the removal.

## Create one

1. Open the list and choose **New worktree…**.
2. Type a branch name. The base is the current branch.
3. Leave **Pull <base> first** ticked to start from the latest upstream commit.
4. Press `Enter` or click **Create**.

The worktree goes in `<repo>-worktrees/<branch>` next to the repository. The window switches to it.

Switching projects with the rail, or with `Ctrl 1` to `Ctrl 9`, shows that project's latest worktree.
