---
title: Install and permissions
description: Install a mod, read what it asks for, and manage it in Settings.
---

Mods are managed in Settings → Mods. Each one asks before it starts, and you can turn it off or remove it at any time.

![Settings → Mods with five mod cards: one running, one crashed, one off needing review, one off, and one with a broken manifest.](../../../assets/mods/mods-settings.png)

## Install

1. Open Settings → Mods and click **Install mod**.
2. Choose **From a git repository…** or **From a local folder (development)…**.
3. For a repository, enter `owner/repo`, a GitHub URL, or any git URL your `git` can fetch. Add a branch, tag or commit, or a folder, if needed. Click **Check**.
4. Read the dialog: the command it runs, what it can change, what it can read, and what it adds.
5. For a repository, click **Install and turn on**, or **Install** to keep it off. For a local folder, click **Turn on**.

You can also click **Browse** and choose **Install…** on a result.

A repository mod is pinned to one commit. It never updates by itself. Coqo checks daily and shows, for example, "12 commits behind main". Click **Review changes**, then **Update…**. **Roll back** in the `⋯` menu returns to the commit before.

A local folder runs in place and shows "local, unpinned".

## Permissions

| Chip | Allows |
|---|---|
| workspace files | Read files, list folders, search. |
| git | Read status, diffs, log, branches and blame. |
| agent chats | List agent sessions. |
| open files and selection | Read the open files and selection. |
| keychain | Store the mod's own secrets. |
| change workspace files | Create, rename, copy, delete (to the trash) and write files. |
| stage and commit | Stage, unstage and commit. |
| questions in your code | Pin questions to your code. |
| alerts | Raise alerts in Coqo and system notifications. |
| propose changes | Propose edits. Nothing is written until you accept them in a diff. |

Chips for what it can change are highlighted. The card also lists the network hosts, programs and files the mod says it uses. Coqo does not enforce those.

Mods can never write to `.git`, `.claude` or `.coqo` folders, or to files such as `CLAUDE.md` and `AGENTS.md`. Those changes must be proposed.

If a mod's command, permissions or tools change, the card shows "What it runs or may do changed since you agreed" with **Review**.

## Manage a mod

The switch on the card turns a mod on or off. The `⋯` menu has:

- **Settings**, when the mod has its own. A required setting shows **Needs setup**.
- **Check now**, **Roll back**.
- **Show log**: the mod's output, kept for the last 2,000 lines.
- **Restart**.
- **Remove**. It asks first, with "Also delete its data" unticked by default.

If a mod crashes, Coqo restarts it. After five crashes in a row it stays `crashed` with the reason. Click **Restart** to try again.
