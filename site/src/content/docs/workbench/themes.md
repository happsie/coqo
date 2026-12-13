---
title: Themes
description: Choose, make and share colour themes.
---

A theme sets Coqo's colours. Coqo ships Zen dark and Zen light. System follows your operating system's light or dark mode.

![The Themes page listing System, Zen dark, Zen light and custom themes](../../../assets/workbench/themes.png)

## Choose a theme

1. Open **Settings** and choose **Themes**. Or run **Choose a theme** in the palette.
2. Click a theme. It applies at once.

## Make one

1. Click **New theme**. Coqo copies the theme in use into a new file and opens its editor.
2. Type a hex value such as `#2E3440` for any colour. The window shows the change at once.
3. **Reset** on a row goes back to the base theme's colour.

A text colour that is hard to read shows its contrast ratio.

A theme is one TOML file. Themes live in `~/.config/coqo/themes/` on Linux and `~/Library/Application Support/Coqo/themes/` on macOS.

## Share and install

- **Share** on a row copies the theme file.
- **Install from URL…** takes a GitHub file link or a gist and installs the theme.
- An installed theme has **Update**.
- Your own themes have **Edit**. Shipped and installed themes have **Duplicate**, which makes a copy to edit.
