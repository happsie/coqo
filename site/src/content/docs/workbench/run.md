---
title: Run
description: Start your app or server from a run configuration, in each worktree.
---

A run configuration names a command to start, such as your dev server. Each worktree runs its own copy, so two branches do not fight over a port.

## Add and run one

1. Click the chevron next to **Run** on the worktree strip, then **Add configuration…**.
2. Fill in **Name** and **Command**.
3. Click **Save**.
4. Click **Run**. The output opens in a Run tab.

The other fields are optional:

- **Directory in the worktree**: where the command runs.
- **Before**: a step that runs first. The command runs only if it succeeds.
- **Env file** and **Env** (one `NAME=value` a line).
- **Give it a free port (PORT)**: a free port per worktree in `PORT`. Write `${PORT}` in the command to use it.

`${WORKTREE}` is the root of the worktree.

## Where it is saved

Configurations belong to the project and show in every worktree. Coqo saves them by default. Tick **Save to repo (.coqo/run.toml)** to share one through git:

```toml
[[config]]
name = "API"
command = "cargo run -- --port ${PORT}"
cwd = "."
before = "cargo build"
env_file = ".env"
env = { RUST_LOG = "info" }
```

Only `name` and `command` are required. `port = true` gives a port without `${PORT}`.

The first run from this file, and the first after it changes, asks **Trust and run** or **Cancel**.

## The Run tab

The header shows the state, the port and the command, with **Stop** or **Run**, **Restart** and **Clear**. Click the port to open it in the browser.

Closing the tab does not stop the run. Stop it in the tab or in the Run dropdown.

The palette has **Run…**, **Rerun**, **Stop run**, **Add run configuration…** and **Edit .coqo/run.toml**.
