---
title: Settings
description: Change how Coqo looks and behaves, for you or for one project.
---

The Settings tab lists sections on the left. Each change applies at once.

## Open it

- Press `Ctrl ,` (`Cmd ,` on macOS).
- Or click the cog on the rail, or run **Open settings** in the palette.

## Scope

Each section has a **User** and a **Workspace** switch.

- **User** settings apply everywhere. They are saved in `settings.toml` in Coqo's config folder.
- **Workspace** settings override them for one project. They are saved in `.coqo/settings.toml`.

The theme is user-only.

## Controls

- A switch turns an option on or off.
- A segmented choice picks one value.
- Text fields save a moment after you stop typing.
- **Reset** next to a value removes it from the file.

A wrong key or value shows in a red banner. Coqo keeps the earlier values until you fix the file.

## Sections

Settings includes Appearance, Themes, Files, Chat, Claude Code, Code hosts, Intellisense, Language servers, Mods and Keyboard shortcuts. A search in the palette with `#` jumps to any setting.

The Keyboard shortcuts page is described in [Shortcuts](/coqo/workbench/shortcuts/).
