---
title: Install and permissions
description: Install a mod, read what it asks for, and manage it in Settings.
---

Settings → **Mods** is where you install and manage mods. A mod runs only after you agree to what it runs and asks for.

![Settings → Mods with five mod cards, one crashed and one needing review](../../../assets/mods/mods-settings.png)

## Install

1. In Settings → **Mods**, click **Install mod**.
2. Choose **From a git repository…** or **From a local folder (development)…**.
3. For a repository, enter `owner/repo` or a git URL, and click **Check**.
4. Read what it runs, can change, can read and adds.
5. Click **Install and turn on**, or **Install** to leave it off. For a local folder, click **Turn on**.

**Browse** searches GitHub for repositories with the `coqo-mods` topic. Coqo does not review them.

## Updates

A repository mod is pinned to one commit and never updates by itself. With **Check for mod updates** on, Coqo looks once a day. A card then shows, for example, "12 commits behind main" and **Update…**.

A local folder runs in place. Its card says "local, unpinned".

## Permissions

| Chip | Allows the mod to |
|---|---|
| workspace files | Read your files, search them and find symbols. |
| git | Read status, diffs, history, branches and blame. |
| agent chats | Read your agent chats. |
| open files and selection | Read which files are open and what is selected. |
| keychain | Keep its own secrets in your keychain. |
| propose changes | Propose changes that you accept or reject. |
| change workspace files | Create, change, rename and move files to the trash. |
| stage and commit | Stage, unstage and commit. |
| questions in your code | Pin questions and notes to your code. |
| alerts | Raise alerts in Coqo and system notifications. |

The card also lists the network hosts, programs and files the mod says it uses. Coqo cannot check those.

A mod never writes inside `.git`, `.coqo` or `.claude` folders. It can change `CLAUDE.md`, `AGENTS.md` or `.mcp.json` only by proposing the change.

If what a mod runs or asks for changes, the card says "What it runs or may do changed since you agreed." Click **Review**.

## Manage a mod

The `⋯` menu has **Settings**, **Check now**, **Roll back to** a previous commit, **Show log**, **Restart** and **Remove**.

**Needs setup** means a required setting is empty. Coqo restarts a mod that crashes, five times at most, then shows the reason.
