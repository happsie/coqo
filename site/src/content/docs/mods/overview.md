---
title: Mods overview
description: Mods are programs that add panes, tabs, commands, status items and agent tools to Coqo.
---

A mod is a program, in any language, that Coqo runs and supervises. It draws its views with Coqo's own widgets, so they match the theme. Mods are optional and none are built in.

## What a mod can add

- **Panes** in the sidebar.
- **Tabs** in the dock.
- **Commands** in the palette.
- **Status items** in the status bar.
- **Tools** for agents in Coqo.
- **Settings**, which Coqo draws and stores. Secrets go in your OS keychain.

With your permission, a mod can also read files, git state and agent chats, raise alerts, ask questions in your code, stage and commit, write files, or propose edits for you to accept. See [Install and permissions](/coqo/mods/install-and-permissions/).

Every mod view starts with a **Mod** marker and the mod's name. Coqo draws it, so a mod cannot hide it.

## Mods are not Claude plugins

Mods have nothing to do with Claude Code plugins, skills or hooks. Coqo never installs or bundles those. A mod cannot read Claude's credentials, add Claude settings, or drive an agent session.

## Safety

A mod runs as you. It can do what any program you start can do. The permissions limit what it can ask Coqo for. They do not sandbox the program. Install mods you trust.

## Find a mod

Settings → Mods → **Browse** lists GitHub repositories with the `coqo-mods` topic. Coqo does not review them.
