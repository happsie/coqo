---
title: Pull requests
description: One inbox for pull requests across all your repositories, with review and a walkthrough for each.
---

Pull requests is a place of its own in the window. Click its button on the rail, under Home. The inbox covers every signed-in account and every repository, cloned or not.

![The inbox with sections, filters and local actions](../../../assets/understand/inbox-dark.png)

## The inbox

Pull requests are grouped as Review requested, Assigned, Yours and Mentioned. A row shows the title, repository, author, checks, `+/-` counts and age. An unread one has a blue dot.

- Filter by text, repository, **Ready**, **Drafts**, **CI failing** or **Waiting on me**.
- The refresh button reloads now.
- The rail badge counts review requests.

The link at the end of a row depends on your machine:

- **Open worktree:** a worktree has the branch.
- **Open project:** you have the repository, not the branch.
- **Clone owner/repo...:** the repository is not here. Pick a folder, and Coqo clones it with your own git.

## Open a pull request

Click a row. It opens as a tab next to **Inbox**, with tabs for Conversation, Files and Walkthrough. It opens on Files. Opening one creates no worktree and changes no branch.

The header shows a local chip. **Check out locally** or **Update** prepares a worktree.

## Review

Files uses the [diff view](/coqo/understand/diff-review/). Comments go into your pending review on the host, and nothing is posted until you submit.

1. Click `+` beside a line, or select lines, and write a comment. **Suggest a change** is available on head lines.
2. Click **Add to my review**.
3. In the footer, choose Comment, Approve or Request changes, add an optional summary, and click **Submit to GitHub**.

**Discard review** deletes the pending comments. Resolve and Unresolve take effect at once on the host.

## Walkthrough of a pull request

The Walkthrough tab plays the PR's [walkthrough](/coqo/understand/walkthrough/). If none exists, click **Generate a walkthrough**. Coqo checks out the branch and asks your agent to write one. **Open walkthrough** in the header opens the tab.

## Code hosts and tokens

Add accounts in Settings, under Code hosts. For each host you can:

- **Sign in** with a device code.
- **Use gh's login**, if the GitHub CLI is signed in.
- **Paste token**, a classic personal access token with the `repo` and `read:org` scopes.

Coqo keeps tokens in your OS keychain. A signed-out or rate-limited account shows a note in the inbox.
