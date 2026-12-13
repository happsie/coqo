---
title: Mods overview
description: Mods are programs that add panes, tabs, commands, status items and agent tools to Coqo.
---

A mod adds your own panes, tabs, commands and agent tools to Coqo. It is a program, in any language, that Coqo starts and restarts. No mods are built in.

## What a mod can add

- **Panes** in the sidebar.
- **Tabs** in the dock.
- **Commands** in the palette.
- **Status items** in the status bar.
- **Tools** that agents in Coqo can call.
- **Settings**, which Coqo draws and stores.

A mod draws its panes and tabs with Coqo's own widgets, so they follow your theme. Coqo puts "Mod · " and the mod's name above every mod view and on its status items. A mod cannot hide it.

With your permission, a mod can also read files, git and agent chats, raise alerts, pin questions in your code, stage and commit, change files, or propose changes for you to accept. See [Install and permissions](/coqo/mods/install-and-permissions/).

## Mods are not Claude plugins

Mods have nothing to do with Claude Code plugins, skills or hooks. Coqo never installs those for you. A mod cannot read a `.claude` folder through Coqo or write to one.

## Safety

A mod runs as you, like any program you start. Its permissions limit what it can ask Coqo for. They do not sandbox the program. Install only mods you trust.
