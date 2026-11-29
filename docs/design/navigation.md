# Code navigation

This page covers code navigation (PLAN §7.1, #451): go to definition, declaration, type definition and implementation, find references, the read-only documents a jump can land in, and back/forward.

- **Code:** `crates/coqo/src/codenav/` (navigator, picker, references tab, read-only tab, history, fallback seam), `crates/coqo/src/files/editor/nav.rs` (the file tab's part) and `crates/ui/src/editor/navigation.rs` (Ctrl/Cmd+click).
- **Data:** the daemon's `lsp/*` routes (#47, ADR 0042). Positions are a line plus a UTF-8 byte column, and every request carries the buffer revision it was made at.
- **Board:** no board has navigation. It follows board 1's language: the command palette's popover for the picker, the Search pane's rows for references (`docs/design/search.md`), and the blame tab's header for read-only documents.

![The implementations picker, mixing Kotlin and Java](screenshots/navigation-picker-dark.png)

## Asking

- **Ctrl+click** (Cmd+click on macOS) on an identifier goes to its definition. While the modifier is held, the identifier under the pointer is underlined in `blue` (the `link_text` highlight). The underline comes from the text alone, so moving the pointer never asks a server: the request goes out on the click.
- **The right-click menu** has Go to Definition, Go to Type Definition, Go to Implementations and Find References, after the clipboard's items.
- **The palette** has every command under "Navigate": the four go-tos, Find references, Navigate back, Navigate forward and Go to last edit location.
- **Keys** (rebindable in the keyboard shortcuts page): F12 definition, Ctrl+F12 (Cmd+F12) implementations, Shift+F12 references; back Ctrl+Alt+- (Ctrl+- on macOS), forward Ctrl+Shift+-, last edit Ctrl+Shift+Backspace (Cmd+Shift+Backspace). No hint text names them in the UI.

## Answers

- **One target** opens at once, with the target's name selected and scrolled into view.
- **Several targets** open the picker: a `popover` card, 600 px wide, centred 56 px below the top of the window.
  - Header: "Implementations of total" in `text` semibold at `text_sm`, the count in `text_subtle`, and "approximate" in `sand` when the fallback answered.
  - Rows, 44 px, radius 10: the file glyph, the file name in `text`, its folder (or a class's jar) in `text_subtle` at `text_xs`, a lock for read-only targets, a language chip, and the 1-based line. Under it, the target's line in mono `text_xs`, `text_muted`, without its indent.
  - The language chip is the language's accent at 14% behind its name: Kotlin `lavender`, Java `peach`, TypeScript `blue`. Mixed Java and Kotlin results show side by side (ADR 0041); a `.class` counts as Java.
  - The selected row is `surface_selected`; hover is `surface_strong`. Up/Down move, Enter opens, Escape closes and returns the focus to the editor.
- **References** open a tab, "References to total", built like the Search pane's results: a section label "3 REFERENCES IN 2 FILES", file rows (chevron, glyph, name, folder, language chip, count pill) that fold, and reference rows indented 26 px with the line in mono and the symbol on `sand` 28%, the line number on the right. Workspace files come first, then documents outside it. A click opens the reference.
- **Nothing found:** a notice, "No definition found".

## Read-only documents

A target outside the workspace opens in a read-only tab, with a lock on the tab label and a header like the blame tab's (`panel_raised`, radius 16): the file name, then one line in `text_muted`:

- **External** (a JDK's sources, a dependency checked out elsewhere): "Read-only · outside the workspace · /path".
- **Virtual** (a class in a jar, decompiled sources): the server's text, fetched with `lsp/virtualDocument`. "Decompiled · from guava-33.jar" for `jdt://`, "Read-only · from lib.jar" for `jar:`. A document the server cannot show says so in place of the text.

The text can be selected, searched and copied, not changed.

## Speed

- Nothing shows for the first 100 ms of a request, so a warm server's answer never flashes anything.
- A slower request shows a quiet chip in the overlay's place: "Finding definition…", `surface` with a `border` hairline, `text_muted` at `text_xs`.
- A newer request supersedes an older one in the daemon (`LSP_CANCELLED`), and an answer to a request the user has moved on from is dropped.

## Without a server

Language servers start only from the ⚡ bolt (#48). When the file's server is not running (`LSP_NOT_RUNNING`), or there is none:

- The fallback answers if it can: the tree-sitter symbol index (#301) finds definitions and references by name in the workspace. Its picker and references tab say "approximate" in `sand`.
- A notice says "Intellisense is off for Kotlin" (": these results are approximate" when the fallback answered), with a ⚡ in `bolt`, a "Turn on intellisense" link in `bolt` that opens the bolt's popover, and a close button. It goes away after 8 seconds.

## History

- Every jump records where it left from. Back returns there; forward goes to where back left. A new jump after going back drops the forward places. Two places on the same line of the same document count as one.
- The history is the window's, across files, tabs and read-only documents. It keeps 100 places each way.
- "Go to last edit location" returns to where the user last typed, and is itself a jump (back undoes it).

## Agents

Agents navigate with the same servers through the `coqo-editor` tools `lsp_definition`, `lsp_references`, `lsp_implementations`, `lsp_type_hierarchy`, `lsp_call_hierarchy` and `lsp_workspace_symbols` (ADR 0014's amendment). Each result is `file:line` and the line. They follow the bolt's agent policy (#48): a sleeping language is woken for the agent only when "Let agents wake a sleeping server" is on, and sleeps again after the agents' idle time; otherwise the tool answers "intellisense is off for Kotlin…" as text. A workspace-wide symbol query wakes nothing.
