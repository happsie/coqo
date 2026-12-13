---
title: Themes
description: Choose a colour theme, or make and share your own.
---

A theme is one TOML file. Coqo ships Zen dark and Zen light. System follows your operating system.

![The Themes page listing System, Zen dark, Zen light and custom themes](../../../assets/workbench/themes.png)

## Choose a theme

1. Open **Settings** and choose **Themes**. Or run **Choose a theme** in the palette.
2. Click a theme. It applies at once.

## Make one

1. Click **New theme**. Coqo copies the current theme and opens its editor.
2. Set colours for surfaces, text, accents and syntax. Type a hex value such as `#2E3440`.
3. **Reset** on a row goes back to the base colour.

The file is saved as you type. A text colour that is hard to read shows its contrast ratio.

Themes live in `~/.config/coqo/themes/` on Linux and `~/Library/Application Support/Coqo/themes/` on macOS. The theme's id is its file name.

## Share and install

- **Share** on a row copies the theme file.
- **Install from URL…** takes a GitHub file link or a gist and installs it.
- An installed theme has **Update**.

Shipped and installed themes have **Duplicate** instead of **Edit**.
