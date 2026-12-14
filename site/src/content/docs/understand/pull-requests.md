---
title: Pull requests
description: One inbox for the pull requests that need you, with review and a walkthrough for each.
---

Pull requests lists the open pull requests that involve you, in any repository. Click its button on the rail, under Home.

Coqo works with GitHub: github.com and GitHub Enterprise Server.

## Connect an account

In Settings, open **Code hosts** and pick one:

- **Sign in:** enter the code Coqo shows on GitHub's page.
- **Use gh's login:** reuse the GitHub CLI's login.
- **Paste token:** a classic token with the `repo` and `read:org` scopes.

Coqo keeps its tokens in your OS keychain. For GitHub Enterprise Server, click **Add host** first.

## The inbox

![The inbox with its sections, filters and row actions](../../../assets/understand/inbox-dark.png)

Rows are grouped under Review requested, Assigned, Yours and Mentioned. A blue dot marks an unread one. A pull request you reviewed that got new commits since then returns to Review requested, marked **re-review**.

- Filter by text, repository, **Ready**, **Drafts**, **CI failing** or **Waiting on me**.
- A row's link opens it locally: **Open worktree**, **Open project**, or **Clone owner/repo…**.

## Review

A row opens as a tab with **Conversation**, **Files** and **Walkthrough**.

**Files** uses the [diff view](/coqo/understand/diff-review/). Comments wait in a pending review on GitHub.

1. Click `+` beside a line and write a comment, or **Suggest a change**.
2. Click **Add to my review**.
3. In the footer, choose **Comment**, **Approve** or **Request changes**, then click **Submit to GitHub**.

**Discard review** deletes them. **Resolve** and **Unresolve** act at once.

**Check out locally** makes a worktree for the branch.

## Walkthrough

The **Walkthrough** tab plays the pull request's [walkthrough](/coqo/understand/walkthrough/). If none exists, **Generate a walkthrough** asks your agent for one.
