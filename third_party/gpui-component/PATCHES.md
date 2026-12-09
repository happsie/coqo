# Coqo patches to gpui-component

This directory is **gpui-component 0.11.0** from crates.io, the crate that holds the diff body
(`DiffState`, re-exported by gpui-kit). It is wired into the build with `[patch.crates-io]` in
the root `Cargo.toml`, so the exact `gpui-component = "0.11.0"` that `gpui-kit = "=0.11.0"` pulls
in is this copy. It sits beside `third_party/gpui-base`, which is vendored the same way.

- **Upstream:** <https://github.com/longbridge/gpui-kit>, `crates/component`, commit
  `e97fe438129c5e4ccab504f2e6fafd9a4e396bba` (from `.cargo_vcs_info.json`).
- **Licence:** Apache-2.0, unchanged ([`LICENSE-APACHE`](LICENSE-APACHE)). The modified file
  carries "Coqo patch" comments, as Apache-2.0 section 4(b) asks.
- **Removed from the package:** only `Cargo.lock` (unused for a dependency) and cargo's
  `.cargo-ok` marker.

The vendored crate is not a workspace member (`exclude = ["third_party"]`), so Coqo's lints,
`clippy -D warnings` and `cargo test --workspace` don't run on it.

## The patch (#245)

`DiffState::set_files` resets the scroll position and every opened fold, and neither is readable
from outside the crate. The diff view (`crates/coqo/src/diff`) refreshes the shown file when an
agent edits it or a hunk is staged, and the reader must not lose their place. Four additive
methods on `DiffState` in `src/diff/state.rs` (one block, marked "Coqo patch (#245)"):

- `top_line() -> Option<DiffLinePosition>`: the source line at the top of the viewport.
- `expanded_lines() -> Vec<(DiffLinePosition, DiffLinePosition)>`: the unchanged runs the reader
  opened, as their first and last source line.
- `expand_lines(first, last, cx)`: open the run between two source lines of one file.
- `reveal_line_in_place(position, cx) -> bool`: scroll to a line without opening the fold that
  hides it (`scroll_to_line` opens it).

Nothing else changed. A new upstream release takes this block again; if upstream ever exposes the
viewport and the folds, the patch and this directory go away.

## The second patch (#529)

A walkthrough step's lines must read as a range over the diff's add and remove tints, which a
background alone cannot do. Two additive changes, marked "Coqo patch (#529)":

- `src/diff/decoration.rs`: `DiffAccent { color, top, bottom }`, `DiffDecoration::with_accent` and
  `accent()`. Not set, a decoration is drawn as before.
- `src/diff/mod.rs`: `DiffAccent` is exported, and the decoration overlay of a row draws a 3px bar
  at the row's left edge and a 1px outline (right edge always, top edge on `top`, bottom edge on
  `bottom`) above the decoration's background. The overlay is `absolute inset_0` over the row, so a
  soft-wrapped row is covered whole. The caller draws one decoration per row and says which rows
  open and close the box.

## The third patch (#851)

The skeleton review counts an element as seen once every changed line of it has been on screen
for about a second (ADR 0035 Decision 9, ADR 0054), and it draws the change in this diff body. The
body's viewport is not readable from outside the crate. One additive method on `DiffState` in
`src/diff/state.rs`, next to the #245 block and marked "Coqo patch (#851)":

- `visible_lines() -> Vec<DiffLinePosition>`: the source lines of the rows inside the viewport, as
  of the last layout (both sides of a row that shows both; headers, folds and notices left out).
  It walks the list from `logical_scroll_top()` with `bounds_for_item(ix)` against
  `viewport_bounds()`, which both `ListState`s (gpui-pre and gpui-fast) have.

The same review puts cards under a file's header (a comment on the whole file), in a body whose
header bar is hidden (Coqo draws its own). There the cards took the width of the horizontally
scrolled strip, wider than the viewport when a line is long, and their buttons fell outside it. One
change in `src/diff/mod.rs`, `render_file_header`, marked "Coqo patch (#851)": without the header
bar, the file's cards take the viewport's width and cancel the strip's offset, as they already do
inside the bar.

## The fourth patch (#1163)

Coqo's text fields wrap a `Textarea` in a frame of their own that sets the field's padding (the thin
scale, `docs/design/declutter.md`). A multi-line editor took its padding from its `Size` (10 × 8 px
at `Medium`) on top of that frame, so every field was about 18 px taller and 20 px wider inset than
its frame asked for. One additive builder, `editor_padding(Edges<Pixels>)`, on `Input`
(`src/input/input.rs`) and `Textarea` (`src/input/textarea.rs`), marked "Coqo patch (#1163)": when
set, a multi-line editor is padded by it instead of by its size. Nothing changes when it isn't set.
