# The ⚡ bolt

The bolt sets which languages' servers run (issue #48, [ADR 0044](../adr/0044-bolt-intellisense-service.md), board 1). The UI is in `crates/coqo/src/intellisense/`, and the daemon side is `crates/coqod/src/intellisense.rs`.

![The bolt's popover, dark](screenshots/bolt-dark.png)
![The same, light](screenshots/bolt-light.png)

## Top-bar button

The button sits at the start of the top bar's end group, before `coqod`. It is only a 15 px Zap icon, with no text and no badge. Its tooltip (and accessible label) carries the words: "Language intelligence: Kotlin on, Java and Go off".

The button has two styles:
- **Lit** when a language runs: a `ground` fill mixed 16 % with `bolt`, a hairline mixed 32 %, a `bolt` icon, and a 3 px glow of 10 % `bolt`.
- **Calm** otherwise: the raised control, with a `text_muted` icon.

When the workspace has no language with a server, the tooltip says why.

## Popover

The popover opens under the button, aligned to its right edge. It is 360 px wide on `surface`, with the panel radius (16 px), 16 px padding and 12 px between blocks. A click outside closes it. It shows, from the top:

- **Header:** "Language intelligence" (14 px, semibold), then one line in `text_muted` that syntax highlighting is always on.
- **One row per language,** with 6 px between rows. A row has a 12 px radius and 10 × 12 px padding. Its fill is `surface_selected` when the language runs and `surface_strong` when it doesn't. Each row has:
  - **A 28 px glyph tile** (8 px radius) with the file glyph's letter in its accent: `K` lavender, `J` peach, `Go` blue. The tile is `surface` mixed 18 % with that accent.
  - **The name** (semibold, truncated), then **one short state word** in `text_xs`, `text_subtle`, never wrapped: `ready`, `sleeping`, `starting`, `indexing 40%`, `installing 40%`, `missing`, or `stopped` (in `rose`). A row is one line, 44 px tall.
  - **A switch:** a 42 × 24 track. When on, the track is `bolt` and the knob is `ground`, on the right. When off, the track is `border_strong` and the knob is `text_muted`, on the left.
  - **An Install button instead of the switch** when the server is missing: a raised button, which reads "Installing…" while the install runs.
  - **A Docs button instead**, the same raised button, for a server the user brings under their own license (JetBrains' IntelliJ server): it opens the server's own docs. Never Install.
  - **A tooltip on the whole row** holds everything else, one item per line: `server · state · memory · woken by an agent`, what Install fetches, why Coqo can't install it, "Needs …" text, and the server's own words about what keeps it from working. None of it is on the row.
- **The agent policy:** a 14 px checkbox (sage when checked) and "Let agents wake a sleeping server for a tool call (sleeps again after 10 min idle)" in `text_muted`. It writes `intellisense.agents_wake` to the user's settings.

Java and Kotlin are two rows. With JetBrains' IntelliJ server, both name it and show its one process's state and memory, and it runs while either is on (ADR 0047). The status bar counts its memory once. Without it, each row runs its own free server, with its own memory (ADR 0041).

## Status bar

- **Start of the bar** (after the problems): "⚡ Kotlin on" in `bolt`, then "Java, Go · syntax only" in the bar's muted text. When nothing runs, the bar says "Syntax only". A click opens the popover.
- **End of the bar** (after the agents): "1.4 GB language servers", shown only while a server runs.

## File tabs

A file tab whose language runs has an 11 px Zap in `bolt` after its name, before the dirty dot.

## Regenerating the screenshots

```sh
COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored bolt_screenshots
```

The test needs a GPU. Downscale its 2× PNGs to 1440 × 900 and save them as `screenshots/bolt-<appearance>.png`.
