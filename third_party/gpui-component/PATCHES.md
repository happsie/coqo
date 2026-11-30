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
