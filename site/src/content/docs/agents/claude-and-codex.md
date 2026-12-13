---
title: Claude Code and Codex
description: Which agents Coqo works with and how they are set up.
---

Coqo works with Claude Code and Codex. It starts your own, unmodified `claude` or `codex`. You sign in there, never in Coqo.

## Set up an agent

1. Install the CLI (`claude` or `codex`) so it is on your `PATH`.
2. Install Node.js and npm. Claude Code needs Node.js 22 or newer. Codex needs 20 or newer.
3. Sign in to the CLI: run `claude` and use `/login`, or run `codex login`.
4. Open the agent list in a new chat. Pick the agent and run its action, "Install Claude ACP adapter (npm)" or "Install Codex ACP adapter (npm)". Coqo installs the adapter into its own data folder, only when you ask.

An agent that is not ready shows what is missing.

## Choose the agent

The agent's name is at the left of the composer's footer. Click it to pick another before you send the first message. After that the chat keeps its agent.

## What each one supports

| | Claude Code | Codex |
|---|---|---|
| Coqo's editor tools | Yes | Yes |
| Skeleton and walkthrough | Yes | Yes |
| Coqo's plugin (`/coqo:walkthrough`) | Yes | No |
| Continue in the terminal | Yes | No |

Codex often changes files through shell commands. Coqo compares the work tree before and after each command and shows the changes in the chat.

See [Privacy and security](/coqo/reference/privacy-and-security/) for what Coqo never does with your logins.
