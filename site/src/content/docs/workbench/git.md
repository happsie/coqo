---
title: Git
description: Stage, commit, branch, push and read history in the Git pane.
---

The Git pane shows what changed in the worktree and lets you commit it. Its icon in the sidebar shows the number of changed files.

![The Git pane with staged and unstaged files, the commit box, Stashes and History, beside a staged diff shown side by side](../../../assets/workbench/git.png)

## Commit

1. Open the Git pane.
2. Click a file to see its diff in a tab. You can stage single hunks or lines there.
3. Click the stage button on a row, or **Stage all**.
4. Type a message and press `Enter`, or click **Commit**.

**Draft** asks your agent to write the message from the staged changes. The **Commit message instructions** setting in **Git** tells it how.

The groups are **Staged**, **Changes** and, when needed, **Conflicts**. **Discard all** and the discard button on a row ask first.

## Branches and remotes

- The branch button lists local branches and ends with **New branch…**.
- The icons beside it are Fetch, Pull and Push.
- The pull request icon opens **New pull request**, with a title, a description and a base branch. **Draft** fills them in.
- **Stashes** lists stashes with **Apply**, **Pop** and **Drop**.

## History

The pane's **History** section has:

- **Show blame**: author, summary and age beside each line of the open file.
- **File history**: the commits that changed the open file, across renames.
- **Git log**: the log graph.
- **Change map**: see [Code graph](/coqo/understand/code-graph/).

**Line history** in the palette lists the commits that changed the selected lines.
