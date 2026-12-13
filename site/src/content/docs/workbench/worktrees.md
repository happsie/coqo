---
title: Worktrees
description: Work on several branches at once, each in its own git worktree.
---

A git worktree is another checkout of the same repository. In Coqo each one has its own files, tabs, chats and terminals. Agents keep running in the worktrees you leave.

## The strip

The worktree strip along the top shows the project name and one pill per worktree. A pill shows the branch. The window's worktree is lit.

- Click a pill to switch to it.
- A number on a pill counts agent sessions waiting for you. A dot shows an agent working, done or failed.
- A play icon means a run is going there.
- The **x** on a pill hides it from the strip. The worktree stays in the list.

## The list

The chevron after the pills opens the list of every worktree git knows, including ones made outside Coqo.

- Click a row to switch.
- The pin keeps a worktree at the top.
- The trash button removes a worktree. Uncommitted changes stop the removal. The main worktree cannot be removed.

## Create one

1. Open the list and choose **New worktree…**.
2. Type a **Branch** name. The **Base** is the current branch. Pick another or type a tag or commit.
3. Leave **Pull <base> first** ticked to start from the base's latest commit on the remote.
4. Click **Create**.

The worktree goes in `<repo>-worktrees/<branch>` next to the repository, and the window switches to it.

Switching projects on the rail, or with `Ctrl 1` to `Ctrl 9`, shows that project's most recent worktree.
