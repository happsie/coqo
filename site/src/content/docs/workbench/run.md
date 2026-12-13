---
title: Run
description: Start your service from the worktree you are in, with its own port.
---

A run configuration names a command to start. Each worktree runs its own copy, so two branches do not fight over a port.

## Run a configuration

1. Click the chevron next to **Run** on the strip, then **Add configuration…**.
2. Fill in **Name** and **Command**. The other fields are optional.
3. Click **Save**.
4. Click **Run**. The output opens in a Run tab.

The fields are **Directory in the worktree**, **Before** (a step that must succeed first), **Env file** and **Env** (`NAME=value` lines).

Tick **Give it a free port (PORT)** to get a free port in `PORT`. Use `${PORT}` in the command. `${WORKTREE}` is the worktree's root.

## Where it is saved

Configurations belong to the project and show in every worktree. They are saved in Coqo by default. Tick **Save to repo (.coqo/run.toml)** to share them through git.

When a configuration comes from the repository's file, Coqo asks first: **Trust and run** or **Cancel**. Your own configurations never ask.

## The Run tab

The header shows the state, the port and the command. **Stop**, **Run**, **Restart** and **Clear** sit at the right. Click the port to open it in the browser.

Closing the tab does not stop the run. Stop it from the tab or from the dropdown.

The palette has **Run…**, **Rerun**, **Stop run**, **Add run configuration…** and **Edit .coqo/run.toml**.
