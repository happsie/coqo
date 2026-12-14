# Themes

Custom themes (epic #810, [ADR 0053](../adr/0053-theme-files.md)). The code is in `crates/coqo/src/themes/`: `file.rs` reads and writes theme files, `mod.rs` holds the folder and the choice, and `page.rs` is the Themes page. The palette and how it reaches the widgets is in `crates/ui/src/theme.rs` ([tokens.md](tokens.md)).

![The Themes page, dark](screenshots/themes-dark.png)

## Theme files

A theme is one TOML file in Coqo's themes folder: `~/.config/coqo/themes/` on Linux, `~/Library/Application Support/Coqo/themes/` on macOS, or `$COQO_CONFIG_DIR/themes/`. Its id is its file name without `.toml`. `system.toml`, `dark.toml` and `light.toml` are refused, because those names belong to the shipped choices.

```toml
name = "Nord-ish"
# dark or light: the base for colours left out
appearance = "dark"
author = "Ana"                  # optional
source = "https://…"            # written by Coqo when installed from a URL (#813)

[colors]
panel = "#2E3440"
text = "#ECEFF4"
blue = "#88C0D0"

[syntax]
keyword = "#81A1C1"
"comment.doc" = "#616E88"       # classes with a dot are quoted
```

- **`[colors]`** sets any of the palette tokens in [tokens.md](tokens.md) by name: the surfaces (`ground` … `raised_bottom`), the text tokens and the accents.
- **`[syntax]`** sets editor colours by tree-sitter highlight class: `keyword`, `type`, `function`, `string`, `number`, `comment`, `constant`, `operator`, `punctuation`, `property`, `variable`, `tag`, `attribute` and the rest of `coqo_ui::theme::syntax_classes()`. A class the file doesn't set keeps the colour derived from the palette (keywords `lavender`, strings `green`, …). Its font style (italic comments, bold titles) stays.
- **Everything is optional.** Whatever is left out comes from zen dark or zen light, chosen by `appearance`. `name` defaults to the id.
- **Problems don't stop a theme.** An unknown key, a token Coqo doesn't know or a colour that isn't `#RRGGBB` (or `#RGB`) is listed on the theme's row and the rest applies. A file that isn't TOML is listed as broken at the top of the page.
- Terminal colours are derived from the palette and aren't set by themes ([terminal.md](terminal.md)).

Coqo writes theme files through a temporary file, so a half-written theme is never read. A file written by **New theme** spells out every token, grouped under `# Surfaces`, `# Text` and `# Accents` comments.

## Choosing a theme

`appearance.theme` in the user's `settings.toml` is `system` (the default), `dark`, `light` or a theme file's id. It is user-only. `system` is zen dark or zen light, following the OS. An id with no file falls back to System, and the Themes page says so.

The theme applies at once, everywhere: picking it, a change to the setting by hand, and a save to the theme file in use all re-apply it. Coqo checks the folder for changes once a second.

## The Themes page

In the Settings page's section list after Appearance (order 12), from the Appearance section's theme row, or with "Choose a theme" in the palette (Preferences).

One `panel` card, 18 px padding, 12 px gap, scrolling. From the top:

1. **Title**: "Themes", `text_title` (14 px) semibold, and under it, in `text_muted`: "A theme is one file. Make your own, or share one on GitHub."
2. **Problem banner**, only while there is something to say. It has the settings page's banner style (rose at 14 % on `surface`, 35 % rose hairline, radius 12, 14 × 10 px padding), one line each:
   - "There is no theme `x` in the themes folder, so Coqo uses System."
   - "`broken.toml`: not a theme file: …" for each file that isn't TOML or has a reserved name.
   - Why the last action failed (a write or a delete).
3. **Rows**, 2 px apart: System, Zen dark, Zen light, then the user's themes by name. Each row is 10 × 6 px padding, at least 40 px high, radius 10, 10 px gap:
   - **Preview**: 40 × 22, radius 6, a `border_strong` hairline, filled with the theme's own `panel`. Inside, 4 × 3 px in, an 18 × 3 bar in its `text` and four 6 px dots in its `sage`, `blue`, `lavender` and `sand`. System's preview is half zen dark's panel and half zen light's.
   - **Name** in `text`, semibold when chosen. Under it, in `text_xs` `text_subtle`: "Shipped · dark", "Custom · light · by Ana". System's line is "Zen dark or zen light, following your operating system".
   - **"n problems"** in `text_xs` `rose`, when the file has problems. Its tooltip lists them.
   - **Edit** (the user's own themes) or **Duplicate** (shipped themes, and themes installed from a URL, which aren't edited in place), in `text_xs` `text_muted` with a `surface_strong` hover. Edit opens the editor; Duplicate copies the theme to "<name> copy" and opens the editor on the copy.
   - **Delete** in `text_xs` `text_subtle`, on the user's themes only. The first click turns it into "Delete?" in `rose`, and a second click deletes the file. Deleting the theme in use goes back to System.
   - The chosen row has a `surface_selected` fill and an 8 px `sage` dot at the end. Others get a `surface` fill on hover.
   - Clicking a row makes it the theme in use and saves it.
4. **Footer**: **New theme** (the primary button) on the left, and the folder's path on the right in mono `text_xs` `text_subtle`. New theme copies the theme in use into "<name> copy" (`zen-dark-copy.toml`; "… copy 2" when that exists), makes it the theme in use and opens it in the editor.

## The theme editor

#812. It replaces the list on the Themes page (same `panel` card, scrolling). The theme being edited is the theme in use, so the whole window is the preview.

![The theme editor, dark](screenshots/theme-editor-dark.png)

From the top:

1. **‹ All themes** in `text_sm` `text_muted` (`text` on hover) goes back to the list.
2. **Header row**: the name in a 260 px `ground` field (15 px semibold), "Base" and a Dark / Light segmented choice, and the file's path on the right in mono `text_xs` `text_subtle`. Renaming writes `name`; the file keeps its name. The base writes `appearance`.
3. **Groups**, each under a section label: Surfaces, Text, Accents, then Syntax (`keyword`, `type`, `function`, `string`, `number`, `constant`, `comment`, `operator`, `punctuation`, `property`, `variable`, `tag`, `attribute`). Rows sit in two columns (half the width each, at least 320 px), 10 × 6 px padding, radius 10, a `surface` fill on hover:
   - a 22 px swatch, radius 6, `border_strong` hairline;
   - the token's name in mono `text_sm` and what it colours in `text_xs` `text_subtle` ("Main tab area, editor", "if, fn, class");
   - for a text colour under 4.5:1 on any background, its worst pair in `text_xs` `rose` ("4.3:1 on panel");
   - **Reset** in `text_xs` `text_subtle`, when the file sets the colour: it removes the key, so the base's colour applies;
   - the hex field, 124 px, `ground` fill, radius 9, mono `text_sm`. It applies as soon as it holds a full `#RRGGBB` (the `#` is optional); until then a rose hairline marks it.

Each change is written to the file at once with `toml_edit`, so the file keeps its comments and layout, and the theme re-applies. A change to the file from elsewhere shows in every field that isn't being typed in.

![The Themes page, light](screenshots/themes-light.png)

## Sharing and installing

#813. A theme is shared as its file: commit it to a repository or paste it into a gist. **Share** on a theme's row copies its file to the clipboard (a shipped theme is spelled out as a file) and reads "Copied" until the next action.

**Install from URL…** (raised, beside New theme) opens a field under the rows: a `ground` field (radius 9) with the placeholder "https://github.com/…/theme.toml, or a gist", the primary **Install** (Enter does the same) and **Cancel** in `text_xs` `text_subtle`. While it fetches, Install becomes a 12 px spinner and "Installing…". A failure shows under the field in `text_sm` `rose`, and nothing is saved.

- **Links**: a GitHub file page (`github.com/<owner>/<repo>/blob/<ref>/<path>`, or `/raw/`) becomes `raw.githubusercontent.com/<owner>/<repo>/<ref>/<path>`. A gist page becomes the gist's `/raw`. Any other `https` URL is fetched as it is. `http`, a repository page and text that isn't a link are refused with a sentence that says so.
- **Fetching**: the daemon's `themes/download` fetches it with the updater's HTTPS client: `https` only, redirects only to `https`, 256 KiB at most, UTF-8 text.
- **Checking**: it must be TOML with a `name` or at least one colour. Unknown keys are problems on its row, as for any theme file.
- **Saving**: the file is saved as it is, comments included, with `source` set to the link the user pasted. Its id is its name's slug (`nord-ish.toml`), else the link's file name, with `-2`, `-3` … if that's taken. A link that is already installed replaces that theme instead. The new theme becomes the theme in use.
- An installed theme's row says "Installed from github.com" and has **Update**, which fetches its link again and replaces the file ("Updating…" while it runs; a failure shows in the problem banner). It has **Duplicate** instead of Edit, so local changes are never lost to an update.

Screenshots come from `settings::tests::settings_screenshots` (`#[ignore]`, needs a GPU).
