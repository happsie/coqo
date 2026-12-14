---
title: Settings
description: Change Coqo's settings for you or for one project.
---

Settings opens in its own view, not as a tab in a project. It lists its sections on the left. A change applies at once. To go back, click a project on the rail.

## Open it

- Press `Ctrl ,` (`Cmd ,` on macOS).
- Or click the cog at the bottom of the rail, or run **Open settings** in the palette.
- In the palette, `#` searches every setting by name.

## User or workspace

The switch at the top chooses where a change goes.

- **User** settings apply everywhere. They are saved in `settings.toml` in Coqo's config folder.
- **Workspace** settings override them for one project. They are saved in `.coqo/settings.toml` in the project.

Some settings, such as the theme, are user-only.

## Controls

- A switch turns an option on or off.
- A segmented choice picks one value.
- A text field takes text, numbers or lists.
- **Reset** beside a value removes it from the file.

If a settings file has a wrong key or value, a red banner above the section says what is wrong.

## Sections

Sections include **Appearance**, **Themes**, **Editor**, **Chat**, **Claude Code**, **Codex**, **Git**, **Language servers**, **Updates** and **Keyboard shortcuts**. Mods can add their own.

For **Keyboard shortcuts**, see [Shortcuts](/coqo/workbench/shortcuts/).
