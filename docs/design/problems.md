# Problems in the code

How a file tab shows what the language servers say (#498). The Problems tab and the status bar count (#50) list the same diagnostics; this is where they are in the code.

![Squiggles, gutter marks and the hover card, dark](screenshots/problems-dark.png)

## Squiggles and marks

- **Squiggle:** a 1 px wavy underline under the diagnostic's range. Errors are `rose`, warnings `sand`, information and hints `text_subtle`. An empty range (a missing `;`) is underlined on the character next to it.
- **Gutter mark:** a bar in the gutter strip (the one change highlights use) on each line with a diagnostic, in the colour of the line's worst one.
- **Scrollbar:** errors and warnings also mark the right lane of the scrollbar track.

The squiggles move with the text as it is edited, until the server sends new diagnostics. A set the server sent for an older revision is skipped.

## Hover card

When the pointer rests on a squiggle or a symbol, a card opens under it (above it near the bottom of the editor). It uses the popover surface (`widgets::popover`), up to 520 × 320 px, scrolling past that:

1. Each diagnostic there: a dot in its colour, the message in `text`, then the severity, source and code in `text_subtle` at `text_xs`, separated by `·`.
2. The server's quick fixes, the preferred one first: a `sage` wrench and the title, a row that highlights on hover. A click applies it.
3. A hairline, then the server's hover (types and docs) as Markdown, in `text_muted`.

Only diagnostics show while the file's language is off (⚡); docs and fixes come from the language server. The card closes when the pointer leaves the symbol and the card, and on any edit. **Next problem** and **Previous problem** in the palette move the cursor to the next diagnostic (wrapping around) and open its card, so the fixes are reachable without the mouse.

![Squiggles, gutter marks and the hover card, light](screenshots/problems-light.png)

To regenerate the screenshots, run `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored problems_screenshots` (needs a GPU).

## Format on save

Format on save (`editor.format_on_save`) formats with the file's own indentation: its `.editorconfig` (`indent_style`, `indent_size`, `tab_width`), else what its text already uses (tabs, or the most common step of its space indents), else `editor.tab_size` and `editor.insert_spaces`.

Organize imports on save (`editor.organize_imports_on_save`, off by default, #487) runs first: the server's `source.organizeImports` (goimports through gopls, TypeScript's), when it has one. Either can be on alone.
