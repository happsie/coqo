# 53. Theme files

- **Status:** Accepted
- **Date:** 2026-12-04
- **Issue:** #811 (epic #810). Amends [ADR 0032](0032-settings.md) on `appearance.theme`.

## Context

Coqo shipped two hard-coded palettes, zen dark and zen light, and `appearance.theme` was an enum of `system`, `dark` and `light`. The maintainer wants users to make their own themes, edit them visually in Coqo, and share them on GitHub so others can load them (2026-12-04). PLAN §8 already lists `themes` in the config directory, and PLAN §3 puts themes on the UI's side.

## Decision

- **A theme is one TOML file** in `<config dir>/themes/`. Its id is the file name without `.toml`. It has `name`, `appearance` (`dark` or `light`), optional `author` and `source`, a `[colors]` table of palette tokens and a `[syntax]` table of highlight classes, every colour `"#RRGGBB"`. The format is in [docs/design/themes.md](../design/themes.md).
- **Everything is optional.** What a file leaves out comes from zen dark or zen light, chosen by its `appearance`. A three-line theme is valid, and a theme keeps working when Coqo adds a token.
- **Problems don't stop a theme.** An unknown key or a bad colour is listed on the theme's row and the rest applies. Only a file that isn't TOML is refused, and it is listed as broken.
- **Terminal colours stay derived** from the palette, as they are for zen ([terminal.md](../design/terminal.md)). Themes don't set them.
- **`appearance.theme` is a string**: `system`, `dark`, `light` or a theme file's id. The daemon can't know the UI's folder, so it accepts any string. The UI falls back to System for an id that has no file, and says so on the Themes page. `dark` and `light` keep their meaning, so existing settings files are unchanged.
- **The UI owns the folder.** It reads it, writes it (atomically, through a temporary file) and checks it for changes once a second. A theme edited in any editor applies on save, without a daemon round trip.
- **System stays zen.** `system` follows the OS with zen dark and zen light. Pairing a custom dark and light theme with the OS is left for later.

## Consequences

- `coqo_ui::theme` has a `Theme` (id, name, appearance, palette, syntax colours), token access by name (`Palette::TOKENS`, `get`, `set`) and `apply_theme`. `Tokens` carries the theme's id, name and syntax colours.
- The Settings tab has a Themes page (order 12). The Appearance section's theme row shows the theme's name and opens that page.
- Sharing a theme is sharing its file. Installing one from a URL goes through the daemon's `themes/download` (its HTTPS client, `https` only, 256 KiB), so the UI needs no network stack. The file is saved as it is, with `source` set to the link, and Update fetches it again (#813). An installed theme isn't edited in place: Duplicate makes an editable copy (#812).
