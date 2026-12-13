---
title: Troubleshooting
description: Messages Coqo shows when something is wrong, and what to do about each.
---

What to do when Coqo shows one of these messages. For language servers, see [Language troubleshooting](/coqo/languages/troubleshooting/).

## The daemon

The daemon's status sits at the right end of the tab strip. When all is well it is just a dot.

| It reads | Do this |
| --- | --- |
| `coqod · connecting` | Wait a moment. |
| `coqod · not connected` | Click **Retry**. |
| `coqod · stopped` | You stopped it. Click **Start coqod**. |

"coqod isn't connected" anywhere else means the same. Click **Retry**, then try again.

Click the dot for **Restart coqod** and **Stop coqod**. If agents or terminals are busy, Coqo lists what will end. Choose **Cancel**, **Restart anyway** or **Stop anyway**.

## The agent

When an agent cannot start, the chat says why.

| Message starts with | Do this |
| --- | --- |
| "Claude Code isn't installed" | Install Claude Code so `claude` is on `PATH`. Run `claude` once to sign in, then start a new chat. |
| "Codex isn't installed" | Install the Codex CLI so `codex` is on `PATH`. Run `codex login`, then start a new chat. |
| "The Claude ACP adapter needs Node.js 22 or newer" | Install Node.js 22 or newer. |
| "The Codex ACP adapter needs Node.js 20 or newer" | Install Node.js 20 or newer. |
| "Claude Code chats need the Claude ACP adapter" | Click **Install Claude ACP adapter (npm)**. It needs `npm`, which comes with Node.js. |
| "The \"Codex command\" setting names" | Set it to the full path of `codex`, or clear it. |

If the agent needs a login, click **Open `claude` in a terminal** (or **Open `codex login` in a terminal**) and sign in there. Coqo never handles the login.

"The agent can't resume this chat" means the transcript stays readable but takes no more messages. Click **Start a new chat with this context**.

## Updates

- No **Update to vX.Y.Z**: you may be up to date, on a development build, or have update checks turned off. Run **Check for updates** in the palette to see which.
- **Checking for updates later**: GitHub is limiting update checks from your network. Coqo tries again later, or click **Check now**.
- **Update to vX.Y.Z failed**: click it to read why, then click **Try again**.
- **vX.Y.Z rolled back**: the new version did not start, so Coqo went back to the previous one.

## Install

- "minisign is not installed": install it, or run the script with `COQO_SKIP_SIGNATURE=1` to check the sha256 only.
- "no Coqo release for": your system is not macOS on Apple silicon or Linux on x86_64.
- `coqo: command not found` on Linux: add `~/.local/bin` to your `PATH`.
- macOS refuses to open a downloaded app: see [Install](/coqo/start/install/).
