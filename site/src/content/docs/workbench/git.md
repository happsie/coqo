---
title: Git
description: Review changes, commit, and read history from the Git pane.
---

The Git pane shows what changed in the worktree. Its tab shows the count of changed files.

## Changes and commits

1. Open the Git pane.
2. Click a file to see its diff in a tab. Stage hunks or selected lines there.
3. Use the plus on a row to stage a file, or **Stage all**.
4. Type a message and press `Enter`, or click **Commit**. `Shift Enter` adds a line.

**Draft** asks your agent to write the commit message for the staged changes. The text follows the **Commit message instructions** setting.

The groups are **Staged**, **Changes** and, when needed, **Conflicts**. **Discard all** and the discard button on a row ask before they act.

## Branch row

- The branch button lists local branches and has **New branch…**.
- The three icons are Fetch, Pull and Push.
- The pull request icon opens a form with a title, a description and a base branch. **Draft** fills them in.
- **Stashes** is a fold at the bottom. It lists stashes with Apply, Pop and Drop.

## History

- **Toggle blame** in the palette shows author, summary and age beside each line. Hover a row for the commit card.
- **File history** lists the commits that changed a file, across renames.
- **Line history** does the same for the selected lines.
- **Git log** shows the log graph.
