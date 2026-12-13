---
title: Privacy and security
description: What Coqo does with your logins, secrets and code, and what it never does.
---

Coqo starts your own agent CLIs and leaves their logins to them.

## What Coqo never does

- It never implements a claude.ai or OpenAI login.
- It never reads `~/.claude` or `~/.codex` credential files.
- It never modifies or wraps the `claude` or `codex` binary.
- It never proxies the agents' traffic.
- It never calls the ACP `authenticate` method.

You sign in in the CLI. See [Claude Code and Codex](/coqo/agents/claude-and-codex/).

## Secrets

Secrets, such as code host tokens, are kept only in the OS keychain, never in files or logs. Without a keychain, Coqo does not store them.

## What runs on your machine

- The daemon `coqod`. The window reaches it through a socket only your user can open.
- Agents and language servers, as your own processes.

Coqo has no telemetry.

## When Coqo uses the network

Apart from the agents themselves, Coqo connects only:

- to GitHub Releases, to check for and download updates. Settings → **Updates** → **Check for updates** turns this off.
- with your own `git`, for git actions such as fetch, pull and push.
- to your code hosts' APIs, with your token, for pull requests.
- to download language servers and the runtimes they need, when you install them or turn a language on.
- with npm, to install an agent's ACP adapter, when you click its install button.
- to fetch a mod you install or update, and to look for mod updates once a day if **Check for mod updates** is on.
- to GitHub search, when you click **Browse** in Settings → **Mods**.
- to fetch a theme from a link you give it.

## Mods

A mod is a program you install. It runs as you. Through Coqo it can use only the permissions you agreed to, and a change asks you again. A mod cannot read a `.claude` folder through Coqo. See [Install and permissions](/coqo/mods/install-and-permissions/).
