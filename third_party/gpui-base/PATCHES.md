# Coqo patches to gpui-base

This directory is **gpui-base 0.11.0** from crates.io, the crate that holds gpui-component's
editing engine (`EditorState` is `gpui_base::input::EditorState`, re-exported by gpui-component
and gpui-kit). It is wired into the build with `[patch.crates-io]` in the root `Cargo.toml`, so
the exact `gpui-base = "0.11.0"` that `gpui-kit = "=0.11.0"` pulls in is this copy. Why Coqo
patches it, instead of using public APIs, is in [ADR 0008](../../docs/adr/0008-editor-remote-edits-patch.md).

- **Upstream:** <https://github.com/longbridge/gpui-kit>, `crates/base`, commit
  `e97fe438129c5e4ccab504f2e6fafd9a4e396bba` (from `.cargo_vcs_info.json`).
- **Package:** `gpui-base-0.11.0.crate`, sha256
  `604d277dd339c63d13a3016d22a84622cc7511fdfd8e88573c0709088ede3500`.
- **Licence:** Apache-2.0, unchanged ([`LICENSE-APACHE`](LICENSE-APACHE)). Modified files carry a
  "Coqo patch" comment, as Apache-2.0 §4(b) asks.
- **Removed from the package:** only `Cargo.lock` (unused for a dependency, and it would show up
  as a second lockfile in dependency scanners) and cargo's `.cargo-ok` marker.

The vendored crate is not a workspace member (`exclude = ["third_party"]`), so Coqo's lints,
`clippy -D warnings` and `cargo test --workspace` don't run on it.

## The patch

Nine changes. The first five are additive; 6, 7, 8 and 9 edit a few upstream lines, marked "Coqo patch".
A new release takes the three new files and their `mod` lines, then the edits of 6, 7 and 8.

1. **New file `src/input/base/remote_edits.rs`.** An extra `impl<M: InputModeKind>
   InputBaseState<M>` block with three public methods:
   - `apply_remote_edits(&mut self, edits: &[(Range<usize>, String)], window, cx)`: apply edits
     made by someone else (UTF-8 byte ranges, pre-edit coordinates, disjoint). It runs the text
     change through the same `replace_text_in_ranges` path as a local multi-cursor edit, so folds,
     decorations, diagnostics, search and highlighting update exactly as for a local edit, with
     these differences:
     - undo recording and event emission are switched off for the call (`undo_manager.set_ignoring`
       and `emit_events`, the same switches `set_value` uses), so nothing enters the undo history
       and no `InputEditsEvent` or `InputEvent::Change` is emitted;
     - the undo history is then cleared, because its entries hold absolute offsets that can't be
       rebased through someone else's edit (Coqo replaces this history with its own per-side undo);
     - every selection is mapped through the edits (a cursor, or a selection start, at an insert
       point stays left of the inserted text; a selection end sticks right; a position inside
       replaced text collapses to the replacement's start, or for a selection end its end), instead
       of collapsing to one cursor per edit;
     - `last_selected_range` is moved with the active selection, so the next frame doesn't scroll
       the view to follow a cursor the user didn't move;
     - it works on read-only and disabled inputs, like other programmatic edits;
     - an IME composition in progress is committed first (as `unmark_text` does).
   - `selected_ranges(&self) -> Vec<Range<usize>>`: every selection, the active one first. Upstream
     only exposes the active one.
   - `is_composing(&self) -> bool`: whether IME text is marked.
   - A unit test for the offset mapping, for an upstream PR. The package's own test suite doesn't
     build outside the upstream repository (it includes files from it), so in Coqo the patch is
     covered by the `coqo-ui` editor tests (`crates/ui/src/editor/tests.rs`).
2. **`src/input/mod.rs`:** one `mod remote_edits;` declaration (with a `#[path]` attribute, like its
   neighbours) after `mod rope_ext;`.
3. **New file `src/input/base/overlay_geometry.rs`** (issue #74, the question markers and the
   popover anchored to code): another `impl<M: InputModeKind> InputBaseState<M>` block with two
   read-only methods, for views drawn over the editor:
   - `gutter_width(&self) -> Option<Pixels>`: the last layout's `line_number_width` (decoration
     strip, line numbers, fold icons and the gap before the text). Upstream doesn't expose it, and
     it depends on the digit count, folding and decorations.
   - `line_top(&self, line) -> Option<Pixels>`: the top of a buffer line relative to
     `text_bounds()`, through the display map (so folds count), at the scroll offset the next frame
     lays out with (`deferred_scroll_y_f64`, else the effective one), so an overlay doesn't lag a
     scroll by a frame. `None` before the first layout or while the line is folded away.
4. **`src/input/mod.rs`:** one `mod overlay_geometry;` declaration (with a `#[path]` attribute)
   after `mod remote_edits;`.

5. **New file `src/input/base/syntax_state.rs`** (issue #194, outline and breadcrumbs from
   `coqo-syntax`) and **`src/input/mod.rs`**: one `mod syntax_state;` declaration after
   `mod overlay_geometry;`. One read-only method, `document_revision(&self) -> u64`: the counter
   upstream already bumps on every text change, so `coqo_ui::editor::CodeEditor` re-parses its
   `coqo-syntax` document only when the text changed (and not on a cursor blink).
   Issue #195 (folding by `coqo-syntax`'s fold queries) adds to the same file:
   `use_external_folds(bool, cx)`, `set_external_fold_candidates(Vec<FoldRange>, cx)` and
   `folded_start_lines()`.
6. **`src/input/base/state.rs`** (#195): a field `external_folds` (default `false`). While it is
   set, `apply_highlighter_fold_candidates`, `update_fold_candidates` and
   `update_fold_candidates_incremental` do nothing, so the highlighter's generic fold ranges
   (every multi-line named node) don't replace the owner's.
7. **`src/input/editor/display_map/fold_map.rs`** (#195): `set_candidates` gives a fold that stays
   (same start line) its candidate's new end line and marks the projection for a rebuild, instead
   of keeping the old end.

8. **Cmd/Ctrl+click without moving** (#785). Upstream follows a modifier click only when a
   modifier-held mouse move armed the link (`hover_definition`), so resting the pointer on a word,
   pressing the modifier and clicking was a plain click: the cursor moved and nothing else happened.
   - `src/input/editor/lsp/definitions.rs`: `handle_click_hover_definition` asks the definition
     provider at the click when the hover hasn't armed that word (`click_definition_unarmed`), and
     follows its first answer. It handles the click (the cursor stays) only on a word character;
     elsewhere it falls through to a plain click, as before.
   - `src/input/base/state.rs`: the `on_modifiers_changed` listener arms the link at the pointer
     when the secondary modifier goes down over the text (the underline shows without moving), and
     drops it when the modifier goes up.
   - `src/input/base/kind.rs` and `src/input/editor/mod.rs`: a new mode hook,
     `clear_hover_definition`, that drops only the link and keeps a hover popover open.

9. **Cmd/Ctrl+click on a word's last letter** (#964). The pointer on the right half of a character
   maps to the offset after it, so a click on a word's last letter arrived at the `(`, space or line
   end that follows: the armed link's range (end exclusive) missed it, the unarmed check saw no
   word character, and the click did nothing.
   - `src/input/editor/lsp/definitions.rs`: `handle_click_hover_definition` maps the click onto
     the word character just before it (`word_char_at`) before both checks; off any word it is a
     plain click, as before.

10. **A Cmd/Ctrl+click starts no drag** (#1036). `on_mouse_down` set `selecting` before asking the
    mode's `on_click`, and left it set when the click was taken as a navigation click: pointer
    movement before the release then selected from the caret to the pointer.
    - `src/input/base/state.rs`: `on_mouse_down` clears `selecting` when `on_click` took the click.

9. **Copy on select (#1148).** The new file `src/copy_on_select.rs` (a `CopyOnSelect` global, `copy_on_select_enabled` and
   `copy_selection_to_clipboard`, re-exported from `lib.rs`; the host sets the global) and hooks that call it when a
   selection settles, writing the clipboard (and the primary selection on Linux) and never an empty text:
   - `src/input/base/element.rs`: the window mouse-up handler copies a left-button gesture that was selecting.
   - `src/input/base/state.rs`: `copy_selection_on_settle` (code editors only, `M::CODE_EDITOR`; text fields are left out
     so select-then-paste-over keeps working), called from `select_all_cursors_to_with_affinity` (keyboard selections) and
     `select_all`.
   - `src/text_selection.rs`: the window selection's mouse-up handler copies what a finished gesture selected (chat text and
     diff text), after the state update, because a copy callback may read the state.

Coqo code reaches these only through `coqo_ui::editor::CodeEditor`.

## Upgrading gpui-kit

When `gpui-kit` moves past 0.11.0:

1. Check whether upstream gained an equivalent API. If it did, delete this directory and the
   `[patch.crates-io]` entry, and port `coqo_ui::editor` to it.
2. Otherwise replace this directory with the new `gpui-base` package (same version `gpui-kit`
   pins), copy `remote_edits.rs`, `overlay_geometry.rs`, `syntax_state.rs` and `copy_on_select.rs` back, re-add the `mod` lines,
   update the commit, checksum and version above, and fix any renamed internals
   (`replace_text_in_ranges`, `selections`, `undo_manager`, `emit_events`, `last_selected_range`,
   `ime_marked_range`, `last_layout.line_number_width`, `display_map`, `deferred_scroll_y_f64`,
   `effective_scroll_y_f64`).
3. Run `cargo tree -i gpui-base` to confirm the patch is used (cargo warns and ignores a patch whose
   version no longer matches), then the `coqo-ui` editor tests and `cargo deny check`.
