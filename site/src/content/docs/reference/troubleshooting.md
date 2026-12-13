---
title: Troubleshooting
description: Messages Coqo shows when something is wrong, and what to do about each.
---

For language servers, see [Language troubleshooting](/coqo/languages/troubleshooting/).

## The daemon

The daemon status button sits in the top-right corner of the window. It reads one of these.

| It reads | Meaning | Do this |
| --- | --- | --- |
| `coqod · connecting` | Coqo is attaching to the daemon. | Wait a moment. |
| `coqod · not connected` | The connection dropped and the automatic reconnect failed. | Click **Retry**. |
| `coqod · stopped` | You stopped the daemon. | Click **Start coqod**. |

"coqod isn't connected" in a chat or a push means the message was not sent. Retry the daemon first, then send again.

**Restart** and **Stop** refuse while agents or terminals are busy. The menu lists what will end. Choose **Cancel**, or **Restart anyway** or **Stop anyway**.

## The agent

A new chat shows why it cannot start.

| Message starts with | Do this |
| --- | --- |
| "Claude Code isn't installed" | Install Claude Code so `claude` is on `PATH`, run `claude` once to sign in, then start a new chat. |
| "Codex isn't installed" | Install the Codex CLI so `codex` is on `PATH`, run `codex login`, then start a new chat. |
| "The Claude ACP adapter needs Node.js 22 or newer" | Install Node.js 22 or newer. |
| "The Codex ACP adapter needs Node.js 20 or newer" | Install Node.js 20 or newer. |
| "Claude Code chats need the Claude ACP adapter" | Click **Install Claude ACP adapter (npm)**. It needs `npm`, which comes with Node.js. |
| "The \"Codex command\" setting names" | Set it to the full path of `codex`, or clear it. |

If the agent needs a login, the chat shows a sign-in banner. Click **Open `claude` in a terminal** (or **Open `codex login` in a terminal**) and sign in there. Coqo never handles the login.

If a chat cannot be resumed after a restart, its transcript stays readable. Click **Start a new chat with this context**.

## Updates

- No **Update to vX.Y.Z** item: you may be on a development build, have `updates.check = false`, or be up to date. Run **Check for updates** from the command palette to see which.
- "GitHub is limiting update checks from this network": not a failure. Coqo tries again later, or click **Check now**.
- "Update to vX.Y.Z failed": read the reason in the popover and click **Try again**.
- "vX.Y.Z rolled back": the new version did not start, so Coqo went back to the previous one.

## Install

- "minisign is not installed": install it, or run the script with `COQO_SKIP_SIGNATURE=1` to check the sha256 only.
- "no Coqo release for": your system is not macOS on Apple silicon or Linux on x86_64.
- `coqo: command not found` on Linux: add `~/.local/bin` to your `PATH`.
- macOS refuses to open a downloaded app: see [Install](/coqo/start/install/).
