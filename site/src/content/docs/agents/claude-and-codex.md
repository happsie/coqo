---
title: Claude Code and Codex
description: Which agents Coqo works with and how to set them up.
---

Coqo works with Claude Code and Codex. It starts your own, unmodified `claude` or `codex`. You sign in there, never in Coqo.

OpenCode, Gemini CLI and other agents that speak ACP are on [Other ACP agents](/coqo/agents/other-agents/).

## Set up an agent

1. Install the CLI so `claude` or `codex` is on your `PATH`.
2. Install Node.js with npm. The Claude adapter needs Node.js 22 or newer. The Codex adapter needs 20 or newer.
3. Sign in to the CLI. Run `claude` and use `/login`, or run `codex login`.
4. Click the agent's setup button: **Install Claude ACP adapter (npm)** or **Install Codex ACP adapter (npm)**. It shows under **Chats** in the sidebar, and on the agent's row in the composer's agent menu.

Coqo installs the adapter into its own data folder, and only when you click. An agent that is not ready says what is missing.

When an agent needs a login, the chat says how, with a button that opens the CLI in a terminal tab.

## Choose the agent

Pick the agent in the composer's footer before you send the first message. After that the chat keeps its agent. To use another agent, start a new chat.

## What differs

| | Claude Code | Codex |
|---|---|---|
| Coqo's agent tools, skeleton and walkthrough | Yes | Yes |
| Images in a message | Yes | Yes |
| **Continue in the terminal** | Yes | No |
| Coqo's skills, such as `/coqo:walkthrough` | Yes | No |

Coqo's skills come as a plugin that Coqo loads into its own Claude Code sessions only. It never installs anything into your Claude Code setup.

An agent may change files through shell commands. In a git repository, Coqo compares the work tree before and after each command and shows the changes in the chat.

See [Privacy and security](/coqo/reference/privacy-and-security/) for what Coqo never does with your logins.
