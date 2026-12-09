# Design notes

The visual language and the per-surface descriptions live in this folder. PLAN §14 explains how they relate to the design board.

## Rules

- **Compact layout.** [declutter.md](declutter.md) is the rule set for every surface: one header row, one-line rows, explanations in tooltips, hairlines instead of nested cards, and nothing removed. Read it before any UI change.
- **No key hints in UI text.** Nothing on screen says which keys to press: no "Enter to send", "Esc to close", "Alt-click: …" or `↑↓` legends in footers, placeholders, tooltips, banners, notes or empty states, and no key caps beside an instruction. Keyboard discoverability is a separate feature: the status bar's shortcut suggestion (`workbench.md`).
  - **Allowed:** the key column of the command palette and the keybindings editor, which show bindings as data, and an accelerator on a control, such as the top bar's search or a menu item.
  - **Not affected:** the bindings themselves. Keys still work as before; they are just not explained in the UI.
  - A note whose message is still needed keeps its sentence and drops the key: "Save the file first: review comments are pinned to the saved file."
  - A guard test (`crates/coqo/src/no_key_hints.rs`) fails when a known hint phrase appears in a source string literal.

## Logo

The logo and app icon (the **checkpoint** mark, issue #484) live in [`assets/brand/`](../../assets/brand/README.md), with their colours, rules and the script that renders the icon sets. In the app, `coqo_ui::widgets::logo_mark` draws the mark in the theme's `text` and `sage`: Settings → About opens with it at 44 px. The mark never animates.
