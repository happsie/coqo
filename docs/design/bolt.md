# The ⚡ bolt

The bolt sets which languages' servers run (issue #48, [ADR 0044](../adr/0044-bolt-intellisense-service.md), board 1). The UI is in `crates/coqo/src/intellisense/`, and the daemon side is `crates/coqod/src/intellisense.rs`.

![The bolt's popover, dark](screenshots/bolt-dark.png)
![The same, light](screenshots/bolt-light.png)

## Top-bar button

The button sits among the window's controls at the end of the dock's top-right tab strip, after the search and before `coqod` (there is no top bar, #1163). It is only a 15 px Zap icon, with no text and no badge. Its tooltip (and accessible label) carries the words: "Language intelligence: Kotlin on, Java and Go off".

The button has two styles:
- **Lit** when a language runs: a `ground` fill mixed 16 % with `bolt`, a hairline mixed 32 %, a `bolt` icon, and a 3 px glow of 10 % `bolt`.
- **Calm** otherwise: the raised control, with a `text_muted` icon.

When the workspace has no language with a server, the tooltip says why.

## Popover

The popover opens under the button, aligned to its right edge. It is 360 px wide on `surface`, with the panel radius (16 px), 16 px padding and 12 px between blocks. A click outside closes it. It shows, from the top:

- **Header:** "Language intelligence" (14 px, semibold), then one line in `text_muted` that syntax highlighting is always on.
- **One row per language,** with 6 px between rows. A row has a 12 px radius and 8 × 12 px padding. Its fill is `surface_selected` when the language runs and `surface_strong` when it doesn't. Each row has:
  - **A 28 px glyph tile** (8 px radius) with the file glyph's letter in its accent: `K` lavender, `J` peach, `Go` blue. The tile is `surface` mixed 18 % with that accent.
  - **The name** (semibold, truncated), then **one short state word** in `text_xs`, `text_subtle`, never wrapped: `ready`, `sleeping`, `starting`, `indexing 40%`, `installing 40%`, `missing`, or `stopped` (in `rose`). A row is one line, 44 px tall.
  - **A switch:** a 42 × 24 track. When on, the track is `bolt` and the knob is `ground`, on the right. When off, the track is `border_strong` and the knob is `text_muted`, on the left.
  - **An Install button instead of the switch** when the server is missing: a raised button, which reads "Installing…" while the install runs.
  - **A Docs button instead**, the same raised button, for a server the user brings under their own license (JetBrains' IntelliJ server): it opens the server's own docs. Never Install.
  - **A tooltip on the whole row** holds everything else, one item per line: `server · state · memory · woken by an agent`, what Install fetches, why Coqo can't install it, "Needs …" text, and the server's own words about what keeps it from working. None of it is on the row.
- **The agent policy:** a 14 px checkbox (sage when checked) and "Let agents wake a sleeping server for a tool call (sleeps again after 10 min idle)" in `text_muted`. It writes `intellisense.agents_wake` to the user's settings.

A row runs one of its language's alternatives ([ADR 0049](../adr/0049-language-servers-defaults-and-layering.md)), and its tooltip names the one that runs. With `intellisense.<language>.server` on *Automatic*, that is the first one installed, and with none installed the row offers to install the first one Coqo can install. A server picked in Settings runs alone: when it isn't installed, the row is `missing` and its tooltip says that the pick isn't installed and that nothing else runs in its place.

Java and Kotlin are two rows, and each runs its free server by default: JDT LS and kotlin-lsp, each with its own memory (ADR 0041). JetBrains' IntelliJ server is the opt-in: it runs only for a row that picks it in Settings, never under *Automatic*, even when it is the only one found. When both rows pick it, both name it and show its one process's state and memory, and it runs while either is on (ADR 0047). The status bar then counts its memory once.

## Status bar

- **Start of the bar** (after the problems): only what runs and what needs the user (#1164). "⚡ Kotlin on" in `bolt` (a starting or indexing server counts as on), then, in `rose`, the languages switched on whose server failed, is not installed or is being installed ("Java failed, Go not installed"). Off and syntax-only languages are not in the bar: the tooltip lists everything, a line each ("⚡ Kotlin on", the ones that need the user, "Java, Go · syntax only"). With nothing on and nothing to fix, the item is the bolt icon alone (12 px, muted), its tooltip "Syntax only". A click opens the popover.
- **End of the bar** (after the agents): a chip icon and "1.4 GB" ("1.4 GB language servers" in the tooltip), shown only while a server runs.

## File tabs

A file tab whose language runs has an 11 px Zap in `bolt` after its name, before the dirty dot.

## Regenerating the screenshots

```sh
COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored bolt_screenshots
```

The test needs a GPU. Downscale its 2× PNGs to 1440 × 900 and save them as `screenshots/bolt-<appearance>.png`.
