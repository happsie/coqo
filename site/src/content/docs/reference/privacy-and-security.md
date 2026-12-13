---
title: Privacy and security
description: What Coqo does with your logins, secrets and code, and what it never does.
---

Coqo starts your own agent CLIs. It does not handle their logins.

## What Coqo never does

- It never implements a claude.ai or OpenAI login.
- It never reads `~/.claude` or `~/.codex` credential files.
- It never modifies or wraps the `claude` or `codex` binary.
- It never proxies the agents' traffic.
- It never calls the ACP `authenticate` method.

You sign in in the CLI. See [Claude Code and Codex](/coqo/agents/claude-and-codex/).

## Secrets

Secrets, such as code host tokens, are kept in the OS keychain. They are not written to files or logs.

## What runs locally

- The daemon `coqod` runs on your machine. Coqo's window and CLI reach it through a socket only your user can open.
- Agents and language servers run as your own processes.
- Coqo sends no telemetry by default.

Coqo uses the network to install adapters and language servers, to check for updates and to reach your code hosts.

## Mods

A mod is a program you install. It can use only the permissions you grant when you install it, such as reading files, git or chats, or writing files. Changing its permissions asks for your consent again. A mod cannot read a `.claude` folder through Coqo. See [Install and permissions](/coqo/mods/install-and-permissions/).
