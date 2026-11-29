# Coqo brand assets

Coqo's logo (issue #484). The mark is the **checkpoint**: the o of coqo, left open at a gate and closed by a sage dot. The agent's work comes full circle only when a person signs off (PLAN §1, "care over speed").

The logo is part of the project and is licensed under Apache-2.0 like the rest of the repository. The wordmark is drawn from circles and strokes, so it needs no font.

## Files

| File | What | Use it on |
|---|---|---|
| `coqo-logo.svg` | Mark + "coqo" wordmark | Light grounds |
| `coqo-logo-on-dark.svg` | Mark + wordmark | Dark grounds |
| `coqo-logo-mono.svg` | Mark + wordmark in one colour (`currentColor`) | Print, embossing, single-colour UIs |
| `coqo-mark.svg` | The mark alone | Light grounds |
| `coqo-mark-on-dark.svg` | The mark alone | Dark grounds |
| `coqo-mono.svg` | The mark in one colour (`currentColor`) | Favicons, tinted UIs |
| `icon/coqo-icon-macos.svg` | macOS app icon master: a dark superellipse tile on Apple's 1024 grid | Source of `coqo.icns` |
| `icon/coqo-icon-linux.svg` | Linux app icon master: a dark round tile | Source of the hicolor PNGs and `coqo.ico` |
| `icon/coqo.icns` | macOS icon, 16 to 1024 px | `Coqo.app/Contents/Resources` |
| `icon/hicolor/<size>/apps/coqo.png` | Linux icons, 16 to 512 px, plus `scalable/apps/coqo.svg` | `~/.local/share/icons/hicolor` |
| `icon/coqo.ico` | Windows icon, 16 to 256 px (not a v1 platform) | Later |

## Colours

The mark uses the Zen tokens ([docs/design/tokens.md](../../docs/design/tokens.md)):

| | Ring and wordmark | Dot | Icon tile |
|---|---|---|---|
| On light | `text` `#23221F` | `sage` `#3D6840` | |
| On dark | `text` `#E8E6E1` | `sage` `#9DBF9E` | `#2E2F35` → `#17181B` |

## Rules

- Keep the gap and the dot as they are. The dot fills the gap at the top right, so the ring reads as a closed loop and not as a spinner. Never animate the mark.
- Leave clear space of at least the dot's diameter around the mark.
- Don't recolour the dot with an attention colour (`sand`, `bolt`, `rose`), and don't add Claude or Anthropic branding.
- In the app, use `coqo_ui::widgets::logo_mark`. It draws `crates/ui/assets/icons/coqo-mark-{ring,dot}.svg` (the master split in two layers) in the active theme's `text` and `sage`. A test in `crates/ui/src/assets.rs` keeps those layers in step with `coqo-mark.svg`.

## Geometry

The mark sits on a 100-unit grid: a ring of radius 30 with a 14-unit stroke and round caps, open from 12 to 3 o'clock (`M80 50A30 30 0 1 1 50 20`), and a dot of radius 8.5 at (71.21, 28.79). The wordmark uses rings of radius 17 and 9-unit strokes, 50 units apart. The macOS tile is a superellipse (n = 5) 824 units wide, inset 100 for the drop shadow, with the mark at 440 units. The Linux tile is a circle 896 units wide with the mark at 470.

## Regenerating the icons

After changing a master in `icon/`, run:

```sh
scripts/brand/render.sh
```

It needs an SVG renderer (`rsvg-convert`, `resvg` or `inkscape`) and `python3`. It writes the hicolor PNGs, `coqo.icns` (with `iconutil` on macOS, otherwise with `scripts/brand/pack_icons.py`) and `coqo.ico`. Commit the outputs: the release scripts copy them and don't render anything. `scripts/test-install-icons.sh` checks the `.icns` and the Linux install.

## Where the icon is used

- **macOS:** `scripts/release/package-macos.sh` copies `coqo.icns` into `Coqo.app` and sets `CFBundleIconFile`.
- **Linux:** `scripts/release/package-linux.sh` ships `hicolor/` in the tarball as `coqo/bin/icons/hicolor/` (inside `coqo/bin/`, the only folder the updater accepts). `scripts/install.sh` copies it to `${XDG_DATA_HOME:-~/.local/share}/icons/hicolor/` and writes `coqo.desktop` with `Icon=coqo` and `StartupWMClass=dev.coqo.Coqo`, the window's app id. On X11 the window also carries the 128 px icon.
- **In the app:** Settings → About.
- **README:** the header.
