# Zen theme tokens

The visual language from PLAN §14, as implemented in [`crates/ui/src/theme.rs`](../../crates/ui/src/theme.rs). Views read these through `cx.tokens()` and never hard-code colours. The values come from design board 1 (Workbench). The light palette isn't on a board yet; it's derived from the dark one, with accents darkened to keep contrast.

![The empty workbench in the dark appearance](screenshots/shell-dark.png)

## Appearance

`Appearance::System` (the default) follows the OS and switches live when the OS changes. `Dark` and `Light` force one palette. gpui-component's theme is mapped from the same tokens, so its widgets match.

The tables below are the shipped zen themes. A user's theme file ([themes.md](themes.md)) sets any of these tokens by name and takes the rest from zen dark or zen light.

## Colours

| Token | Dark | Light | Used for |
|---|---|---|---|
| `ground` | `#16171A` | `#ECE9E3` | Window background the panels float on |
| `panel` | `#1C1D21` | `#F7F5F1` | Main tab area |
| `panel_raised` | `#1F2024` | `#FBFAF7` | Sidebar panel, inset fields (command search), pills |
| `surface` | `#26272C` | `#F0EDE7` | Cards and popovers |
| `surface_strong` | `#2A2B31` | `#E8E5DE` | Key caps, chips |
| `surface_selected` | `#2E2F35` | `#E4E0D8` | Selected list rows |
| `border` | `#2C2D33` | `#DEDAD2` | Hairlines, field borders |
| `border_strong` | `#3A3B42` | `#CFCAC0` | Raised controls, dashed "add" buttons |
| `raised_top` → `raised_bottom` | `#34353C` → `#2B2C32` | `#FFFFFF` → `#F1EEE8` | Raised-control gradient |
| `text` | `#E8E6E1` | `#23221F` | Primary text |
| `text_muted` | `#B4B1AA` | `#55524C` | Secondary text, inactive tabs, icons |
| `text_subtle` | `#9A978F` | `#64615A` | Labels, hints, empty states |
| `sage` | `#9DBF9E` | `#3D6840` | Primary / OK |
| `sand` | `#E2B97F` | `#7A5712` | Needs you (questions, waiting agents) |
| `bolt` | `#E6C384` | `#765610` | ⚡ language intelligence on |
| `blue` | `#8FB3D9` | `#2E5D8C` | Info, links, focus ring |
| `rose` | `#D98E8E` | `#9A3C3C` | Risk, removed lines |
| `lavender` | `#C4A7E7` | `#664A96` | Kotlin, syntax |
| `peach` | `#E69875` | `#94461F` | Java, syntax |
| `green` | `#A7C080` | `#4A6721` | Added lines, passing tests |

Terminal colours (`TerminalPalette`, `tokens.terminal()`) are derived from these tokens rather than defined separately. [terminal.md](terminal.md) gives the mapping.

Attention colours (`sand`, `bolt`, `rose`) appear only when something needs the user. The empty shell, for example, shows the bolt in `text_muted`.

## Contrast

Every text token meets WCAG AA (4.5:1) on every background token in both appearances. `theme::tests` enforces this. These are the worst cases, which are all on `surface_selected`:

| Text token | Dark | Light |
|---|---|---|
| `text` | 10.70:1 | 12.08:1 |
| `text_muted` | 6.23:1 | 5.91:1 |
| `text_subtle` | 4.57:1 | 4.69:1 |
| `sage` | 6.59:1 | 4.90:1 |
| `sand` | 7.29:1 | 4.99:1 |
| `bolt` | 7.94:1 | 5.13:1 |
| `blue` | 6.11:1 | 5.21:1 |
| `rose` | 5.22:1 | 5.17:1 |
| `lavender` | 6.37:1 | 5.34:1 |
| `peach` | 5.79:1 | 5.06:1 |
| `green` | 6.67:1 | 4.90:1 |

When you add or change a colour, keep it in `Palette::text_pairs` so the test covers it.

## Metrics: the thin scale

These are the sizes of every surface ([declutter.md](declutter.md), "The thin scale"). Views take them from `cx.tokens().metrics`, or from the widgets built on them (below), and never hard-code a size of their own.

| Token | Value | Used for |
|---|---|---|
| `gap` | 8 px | Gap between panels, and window padding |
| `radius_panel` | 14 px | Floating panels |
| `radius_control` | 9 px | Tabs, buttons |
| `radius_field` | 8 px | Text and number fields, command search, pills |
| `radius_rail` | 11 px | Workspace-rail project tiles |
| `rail_width` / `rail_button` | 44 / 36 px | Workspace rail |
| `sidebar_width` | 250 px | Sidebar panel |
| `text_md` | 13 px | Body text, the chat composer and transcript |
| `text_sm` | 12.5 px | Rows, controls, tabs, fields |
| `text_xs` | 11.5 px | Meta text, the status bar |
| `text_label` | 11.5 px | Section captions (sentence case, `text_subtle`), chips |
| `text_kbd` | 10.5 px | Key caps (mono) |
| `text_badge` | 10 px | Count badges (bold) |
| `text_title` | 14 px | A view's or a card's title |
| `header_height` | 38 px | A view's header row (36 to 40) |
| `row_height` | 28 px | One-line list rows |
| `row_height_lg` | 32 px | Tall one-line rows: inbox rows, in-code options |
| `menu_row_height` | 26 px | A popup menu's rows |
| `row_pad_x` | 8 px | A row's sideways padding |
| `tab_height` | 30 px | Dock and sidebar tabs; the strip pads them 6 × 8 px |
| `control_height` | 30 px | Buttons (12 px sideways) |
| `control_height_compact` | 24 px | Segments, and the small controls of a header row and the composer |
| `control_height_sm` | 22 px | Small buttons inside a row |
| `icon_button` / `icon_button_sm` | 30 / 22 px | Icon buttons, and icon buttons inside a row (24 px compact) |
| `field_height` | 30 px | Single-line text and number fields; the same height as the buttons beside them |
| `status_bar_height` | 20 px | Status bar |
| `kbd_height` / `chip_height` / `badge_height` | 18 / 18 / 16 px | Key caps, chips, count badges |
| `strip_height` / `strip_item` / `strip_gap` / `strip_pill_max` | 34 / 28 / 6 / 220 px | The worktree strip's row, its pills and icon buttons, the room under it, and the widest a pill's branch gets (the label and state come on top) |

GPUI sets text at 1.618 × its size, so a 12.5 px label is about 20 px tall: a control gets its height from the token (`.h(...)`), not from vertical padding. A small text box (key cap, chip, badge, caption) sets a tight line, `Metrics::tight_line(size)` (1.3 ×), so it fits inside any control; size a one-line clipped box from `Metrics::line(size)`, never from a literal. No clickable control is under 22 px.

## Controls

The shared controls in [`crates/ui/src/widgets.rs`](../../crates/ui/src/widgets.rs) carry the scale, so a surface composes them instead of sizing its own:

| Widget | Size |
|---|---|
| `button` / `button_frame(kind, false)` | 30 px high, 12 px sideways, radius 9, 12.5 px text; `ButtonKind::{Raised, Primary, Quiet, Ghost}` |
| `compact_button` / `button_frame_sized(kind, ButtonSize::Compact)` | 24 px high, 10 px sideways, radius 8, 12 px text: a header's or the composer's controls |
| `small_button` / `button_frame(kind, true)` | 22 px high, 8 px sideways, radius 7, 12 px text |
| `icon_button(id, icon, small)` / `icon_button_sized(id, icon, size)` | 30 px square, 14 px icon; 24 px compact and 22 px inside a row, 13 px icon |
| `tab` / `tab_frame` | 30 px high, 11 px sideways, radius 9 |
| `field_frame` | 30 px high, 8 px sideways, radius 8, 12.5 px text, `ground` fill and a `border` hairline. Width at the call site: about 56 px for a number, 160 to 220 px for text |
| `switch` | 30 × 18 track, 14 px knob, in a 22 px high hit box |
| `segmented` / `segment` | 2 px track padding, 24 px segments with 12 px text, on one line |
| `chip` | 18 px high, 11.5 px text on a tight line, 6 px sideways |
| `badge` | 16 px high and at least as wide, 10 px bold text on its colour |
| `kbd` | 18 px high, 10.5 px mono text on a tight line, 5 px sideways, radius 5 |
| `pill(id, label, selected)` | 24 px high, radius 8, 12 px text, at most 240 px wide; the label ends in an ellipsis with the full text in a tooltip |
| `list_row` | 28 px high, 8 px sideways, 12.5 px text |
| `list_row_lg` | 32 px high, 10 px sideways, 13 px text |
| `row_label` / `truncated_label` | A row's (or control's) one-line text: an ellipsis when it has no room, the full text in a tooltip; `row_label` takes the row's room |
| `header_row` | 38 px high, 12 px sideways, a hairline under it |
| `menu_item` | 26 px high, 8 px sideways, inset 4 px in the menu |
| `section_label` | 11.5 px on a tight line, `text_subtle`, sentence case (never upper-cased) |
| `strip_row` / `strip_pill(id, shown)` / `strip_icon_button` / `strip_divider` | The worktree strip: a 34 px row, 6 px sideways, 2 px gaps, 13 px text; 28 px pills, 10 px sideways, fully rounded, at their natural width up to 220 px and never squashed, the shown one in `lit_sage` (the rail's lit tile: `ground` 28 % → 20 % towards `sage`) with semibold `text`; 28 px icon buttons in `text_subtle`; a 1 × 18 px `border` divider |

Every fixed-height control here is `flex_none` and `whitespace_nowrap`: in a scrolling list that overflows, a row keeps its height instead of shrinking to its text, and a long label never wraps over the next row. A row built by hand in a surface must do the same, or better, use these.
| `popover` | radius 12; tooltips pad 8 × 5 px |

## Surfaces

These are built in [`crates/ui/src/widgets.rs`](../../crates/ui/src/widgets.rs):
- **Panel:** `panel_raised` or `panel` fill, 14 px radius, soft drop shadow (`0 4 14`, 25% black in dark, 8% in light).
- **Raised control:** the `raised_top` → `raised_bottom` gradient, a `border_strong` hairline, an inner 1 px top highlight (7% white in dark, 90% in light), and a `0 1 3` drop shadow.
- **Inset field:** `panel_raised` fill, `border` hairline, inner shadow.

## Type

The UI font is **Inter** (400, 500, 600, 700) and the code font is **JetBrains Mono** (400, 500, 700 and italics). Both ship with the app under the SIL Open Font License 1.1 (`crates/ui/assets/fonts/`). The terminal also bundles **Symbols Nerd Font Mono** (MIT, `SymbolsNerdFont-MIT.txt`) for Powerline and icon glyphs (with a blank `m` and space added, because GPUI on Linux refuses a font without `m`), and draws box drawing, block elements and Powerline separators itself. An icon followed by a blank cell is drawn about a cell and a half wide across both cells, as Nerd Fonts look in other terminals; characters no bundled font has get a cell each from the system's fallback font. Its default font size is 14px (`terminal.font_size`). Icons are **Lucide** (ISC), bundled per icon in `crates/ui/assets/icons/`.

## Light appearance

![The empty workbench in the light appearance](screenshots/shell-light.png)

To regenerate the screenshots (these and the split ones in [workbench.md](workbench.md)), run `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored shell_screenshots`. This renders offscreen and needs a GPU. The test writes 2× PNGs named `coqo-shell[-split]-<appearance>.png`; the committed ones are downscaled to 1440×900 as `shell[-split]-<appearance>.png`.
