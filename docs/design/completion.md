# Completion and signature help

This page covers the editor's completion menu and signature help (#504), built on the language servers the daemon runs (#47, ADR 0042) and the syntax layer's word completion (#196, ADR 0011).

- **Code:** `crates/ui/src/editor/completion.rs` (the menu, signature help and the snippet walk), `crates/ui/src/editor/snippet.rs` (LSP snippets), `crates/ui/src/editor/words.rs` (words), and `crates/coqo/src/files/editor/assist.rs` (the file tab's `lsp/completion`, `lsp/resolveCompletion` and `lsp/signatureHelp`).
- **Board:** no board has completion. It follows board 1's popover (`widgets::popover`), the symbol icons of the palette's `@` mode, and the code font of the editor.

![The completion menu: server items, then words](screenshots/completion-dark.png)

## Where items come from

- **The language server**, while the file's language is on (the ⚡ bolt). Nothing here starts a server. A file whose server isn't running gets words only, with no notice: typing is not a request for intellisense.
- **Words:** the identifiers of the buffer (its symbol names first) and of the other open editors, from two typed characters on. They are offered with the bolt on or off.
- **One list:** the server's items first, then the words under a `WORDS` section label. A word the server also offers is listed once, as the server's item.

## When it opens

- Typing a word character starts a completion at the word's start, and asks the server at once.
- Typing any other punctuation asks the server with that character as the trigger. The daemon asks only servers that list it as a trigger character, so `.` opens member completion where the server says so, and `(` or `;` ask nobody.
- Typing on in the same word filters the list the editor already has, synchronously: the menu never waits for a keystroke and never flickers. Only a list the server marked incomplete is asked again. While the new answer is on its way, the old list stays, filtered.
- A newer request supersedes an older one: the editor drops it, and the daemon sends the server `$/cancelRequest`.
- Ctrl+Space (the palette's "Trigger suggestions") opens it without typing.
- It closes on Escape, a space or a line break, a click elsewhere, moving the cursor, or the editor losing the keyboard.

## The menu

- A `popover` card under the word, its labels lined up with the word's first character. It flips above the line when there is no room below. At most 10 rows show; the selection scrolls them.
- Rows, 24 px, radius 8: the kind's icon, the label in the code font at `text_sm` (`text` when selected, else `text_muted`; struck through when deprecated), and the detail (a signature or type) in `text_subtle` at `text_xs`, right-aligned and truncated.
- The characters the typed text matched are `blue` and semibold.
- Icons, by kind: functions and methods `SquareFunction` in `blue`; classes, structs and enums `Box` in `peach`; interfaces and type parameters `Type` in `lavender`; fields, variables and constants `Variable` in `sage`; modules `Braces` in `text_muted`; keywords and snippets `Braces` in `sand`; words and text `FileText` in `text_subtle`.
- The selected row is `surface_selected`; hover is `surface_strong`.
- **Documentation:** beside the menu, a second `popover` card, 340 px wide, up to 260 px tall (it scrolls): the detail in the code font, then the documentation (Markdown rendered). The selected item is resolved for it (`lsp/resolveCompletion`) as soon as it is selected.
- **Keys:** Up and Down (wrapping), Page Up and Page Down, Enter or Tab to accept, Escape to close. A click accepts a row. No hint text names them.

## Accepting

- The item's text replaces the word (or the server's range), together with its additional edits, such as an auto-import at the top of the file. They are one undo step, of their own: undo takes back the name and its import, and leaves what was typed.
- An item not yet resolved is resolved first (its auto-import comes in the same step), waiting at most 300 ms.
- **Snippets** (`beta(${1:x}, ${2:y})$0`) are inserted as the text their placeholders show. The first placeholder is selected, every placeholder is framed in `blue` at 60%, and Tab and Shift+Tab walk them. The walk ends at the last one, on Escape, or when the cursor leaves the placeholder being edited.

## Signature help

![Signature help with the active parameter](screenshots/signature-dark.png)

- Opens when `(` or `,` is typed in a file whose server runs, and follows every edit while it shows (each request superseding the last).
- A `popover` card above the cursor, or under its line when the window has no room above (it never covers the line being typed).
- The signature in the code font at `text_sm`, the active parameter in `blue`, semibold and underlined; "1/2" in `text_subtle` when there are overloads. Under it, the active parameter's documentation, then the signature's.
- Closes when the server has none for the position, when the cursor moves before the call, or on Escape.

## Light appearance

![The completion menu, light](screenshots/completion-light.png)

![Signature help, light](screenshots/signature-light.png)

To regenerate the screenshots, run `COQO_SHOT_DIR=<dir> cargo test -p coqo-ui --features test-support -- --ignored completion_screenshots`. This renders offscreen and needs a GPU.
