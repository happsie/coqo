# Code navigation

This page covers code navigation (PLAN §7.1, #451): go to definition, declaration, type definition and implementation, peek, find references, the type and call hierarchies, the outline from a language server, the read-only documents a jump can land in, and back/forward.

- **Code:** `crates/coqo/src/codenav/` (navigator, picker, references tab, read-only tab, history, fallback seam), `crates/coqo/src/files/editor/nav.rs` (the file tab's part) and `crates/ui/src/editor/navigation.rs` (Ctrl/Cmd+click).
- **Data:** the daemon's `lsp/*` routes (#47, ADR 0042). Positions are a line plus a UTF-8 byte column, and every request carries the buffer revision it was made at.
- **Board:** no board has navigation. It follows board 1's language: the command palette's popover for the picker, the Search pane's rows for references (`docs/design/search.md`), and the blame tab's header for read-only documents.

![The implementations picker, mixing Kotlin and Java](screenshots/navigation-picker-dark.png)

## Asking

- **Ctrl+click** (Cmd+click on macOS) on an identifier goes to its definition. While the modifier is held, the identifier under the pointer is underlined in `blue` (the `link_text` highlight). The underline comes from the text alone, so moving the pointer never asks a server: the request goes out on the click.
- **The right-click menu** has Go to Definition, Go to Type Definition, Go to Implementations, Peek Definition, Find References, Show Type Hierarchy and Show Call Hierarchy, after the clipboard's items.
- **The palette** has every command under "Navigate": the four go-tos, Peek definition, Find references, the two hierarchies, Navigate back, Navigate forward and Go to last edit location. Its `@` mode (#301) finds symbols across the workspace, with the running language servers' workspace symbols merged in.
- **Keys** (rebindable in the keyboard shortcuts page): F12 definition, Alt+F12 peek, Ctrl+F12 (Cmd+F12) implementations, Shift+F12 references; back Ctrl+Alt+- (Ctrl+- on macOS), forward Ctrl+Shift+-, last edit Ctrl+Shift+Backspace (Cmd+Shift+Backspace). No hint text names them in the UI.

## Answers

- **One target** opens at once, with the target's name selected and scrolled into view.
- **Several targets** open the picker: a `popover` card, 600 px wide, centred 56 px below the top of the window.
  - Header: "Implementations of total" in `text` semibold at `text_sm`, "best guess" (or "approximate") in `sand` when the symbol index ranked its answers by name, the source chip (see [Saying which answered](#saying-which-answered)), and the count in `text_subtle`.
  - Rows, 44 px, radius 10: the file glyph, the file name in `text`, its folder (or a class's jar) in `text_subtle` at `text_xs`, a lock for read-only targets, a language chip, and the 1-based line. Under it, the target's line in mono `text_xs`, `text_muted`, without its indent.
  - The language chip is the language's accent at 14% behind its name: Kotlin `lavender`, Java `peach`, TypeScript `blue`. Mixed Java and Kotlin results show side by side (ADR 0041); a `.class` counts as Java.
  - The selected row is `surface_selected`; hover is `surface_strong`. Up/Down move, Enter opens, Escape closes and returns the focus to the editor.
- **References** open a tab, "References to total", built like the Search pane's results: a section label "3 REFERENCES IN 2 FILES" ("· approximate" in `sand` after it when the symbol index answered, then the source chip), file rows (chevron, glyph, name, folder, language chip, count pill) that fold, and reference rows indented 26 px with the line in mono and the symbol on `sand` 28%, the line number on the right. Workspace files come first, then documents outside it. A click opens the reference.
- **Nothing found:** a notice, never nothing (#516):
  - "No definition found";
  - "No definition found. <what the server says>" when the language's server runs but said what keeps it from working (its bolt row reads "problem" in `rose`; "The Gradle import of the project failed…", "rust-analyzer: Failed to load workspaces.");
  - "Could not find the definition: <server>: <its error>" when the server failed or timed out and the symbol index found nothing either. The error reads cleanly (#694): without "the server failed:", without its JSON-RPC code, and with `file:` URIs as paths relative to their root.
  - When the language's bolt row has a reason (a project that doesn't load, a file its build tags leave out), it comes first: "No definition found. <the row's reason> (<server>: <its error>)".

## Peek

![Peek, under the line it was asked from](screenshots/navigation-peek-light.png)

Peek shows a definition without leaving the file: a `popover` card, 720 px wide, 4 px under the cursor's line (kept 16 px inside the window).

- Header: the file glyph, name (`text` semibold), folder in `text_subtle`, a lock for read-only targets, the language chip, the source chip, "Open" in `blue`, and a close button; a `border` hairline under it.
- The code: 12 lines from 3 above the target, mono `text_xs` in `text_muted`, line numbers in `text_subtle` right-aligned in 32 px; the target line on `sand` 18% in `text`.
- Several targets add a 200 px list on the right (`file:line`), the selected one on `surface_selected`.
- Up/Down switch targets, Enter opens (a jump, so back returns), Escape closes and returns the focus to the editor.

## Hierarchies

![The type hierarchy](screenshots/navigation-hierarchy-dark.png)

"Show Type Hierarchy" and "Show Call Hierarchy" open a tab, "Type hierarchy of PriceRules" or "Calls of total":

- A two-way switch on the right of the title: Subtypes / Supertypes, or Callers / Callees. The selected side is `surface_selected` and semibold; switching starts again from the symbol.
- A tree of 26 px rows indented 16 px per level: a chevron, the name (the symbol itself semibold), its detail in `text_subtle`, "2 calls" in a pill for a call, the language chip, and `File.kt:12` in `text_subtle`. A click opens the symbol.
- It expands lazily: a node's children are asked for only when it opens, with "…" in the chevron's place meanwhile. The symbol opens one level by itself.
- If the server restarted since (its handles are gone): "The language server restarted since this was asked." with Refresh in `blue`. Without a running server: "Intellisense is off for Kotlin" and the bolt link.

## Outline

With the file's language on and its server Ready, the language server's document symbols replace the parsed outline and breadcrumbs (#194) for the text they were made of. They are asked for when the file opens, when the server becomes Ready, and 300 ms after typing pauses; until the answer, and when the server fails, the parsed ones show.

## Read-only documents

A target outside the workspace opens in a read-only tab, with a lock on the tab label and a header like the blame tab's (`panel_raised`, radius 16): the file name, then one line in `text_muted`:

- **External** (a JDK's sources, a dependency checked out elsewhere): "Read-only · outside the workspace · /path".
- **Virtual** (a class in a jar, decompiled sources): the server's text, fetched with `lsp/virtualDocument`. "Decompiled · from guava-33.jar" for `jdt://`, "Read-only · from lib.jar" for `jar:`. A document the server cannot show says so in place of the text.

Ctrl/Cmd+click works inside a read-only document as in a file (#949): the server that showed it answers (`lsp/navigateOutside`), so a jump goes on from the JDK into another class, or from std's `Vec` into `RawVec`. The symbol index doesn't answer there. When the server finds nothing, the notice says so.

The text can be selected, searched and copied, not changed.

## Speed

- Nothing shows for the first 100 ms of a request, so a warm server's answer never flashes anything.
- A slower request shows a quiet chip in the overlay's place: "Finding definition…", `surface` with a `border` hairline, `text_muted` at `text_xs`.
- A newer request supersedes an older one in the daemon (`LSP_CANCELLED`), and an answer to a request the user has moved on from is dropped.

## Which source answers

[ADR 0049](../adr/0049-language-servers-defaults-and-layering.md) §3, #620 (`codenav::source`):

- **The language server, when it is Ready.** The file's server is enabled in the ⚡ bolt and its bolt row is *Ready*.
- **A server that runs but isn't Ready is asked first** (ADR 0056). Starting, asleep or loading the project (`indexing`): its answer wins when it finds something within 3 s. rust-analyzer answers long before it is Ready, and JDT LS and kotlin-lsp answer about the files they have read during an import.
- **The symbol index otherwise.** Off, not installed or crashed: the index (#301, #574, `symbols/definitionAt` and `symbols/referencesAt`) answers at once. A loading server that found nothing or was slower than 3 s: the index answers then.
- **A request the Ready server fails** (an error, or nothing because it could not load the project) falls back to the index for that request. The server's error stays with the answer and shows in the source chip's tooltip. When the index finds nothing either, the notice says what failed, as before.
- The index finds definitions and references by name, scope and imports in the workspace. It knows no types: type definitions, implementations and the hierarchies need the server.
- The outline asks the server only once it is Ready, and keeps the parsed outline until then and when the server fails. The palette's `@` symbols merge in only Ready servers' workspace symbols, so the index's list never waits for a loading server.

### Saying which answered

![The references tab and peek, answered by the symbol index](screenshots/navigation-peek-dark.png)

Every answer carries a small source chip, with the details in its tooltip:

- **Language server:** a ⚡ and the server's id (`kotlin-lsp`, `jdtls`) in `bolt` on `bolt` 14%. Tooltip: "Definitions from the language server, kotlin-lsp", and any server that failed its part.
- **Symbol index:** a tree icon and "index" in `text_muted` on `surface_strong`. Tooltip: "Definitions from the symbol index. The Kotlin server is still loading the project", and the Ready server's error when it failed the request.
- The chip is `text_label` (11 px), radius 6, 6 × 1 px padding, one line, like the language chip. It sits in the picker's header before the count, in the peek's header before Open, and after the references tab's section label.
- **After a jump** (one answer, no list to put it on), the status bar shows the same chip for the window's last answer, after the ⚡ summary, until the next request.

## Nothing to answer with

- **Off, not installed or crashed:** "Intellisense is off for Kotlin" ("The Kotlin server is not installed", "The Kotlin server stopped working"), with ": a best guess", ": these results are approximate" or ": it is defined outside the workspace" when the index answered so. A ⚡ in `bolt`, a "Turn on intellisense" link in `bolt` that opens the bolt's popover, and a close button. It goes away after 8 seconds.
- **Starting or loading the project:** "No definition found yet. The Kotlin server is still loading the project" ("is starting"), or "The Kotlin server is still loading the project: a best guess" when the index answered so. A definition the index resolved opens with no notice: its chip says the index answered.

## History

- Every jump records where it left from. Back returns there; forward goes to where back left. A new jump after going back drops the forward places. Two places on the same line of the same document count as one.
- The history is the window's, across files, tabs and read-only documents. It keeps 100 places each way.
- "Go to last edit location" returns to where the user last typed, and is itself a jump (back undoes it).

## Agents

Agents navigate with the same servers through the `coqo-editor` tools `lsp_definition`, `lsp_references`, `lsp_implementations`, `lsp_type_hierarchy`, `lsp_call_hierarchy` and `lsp_workspace_symbols` (ADR 0014's amendment). Each result is `file:line` and the line. They follow the bolt's agent policy (#48): a sleeping language is woken for the agent only when "Let agents wake a sleeping server" is on, and sleeps again after the agents' idle time; otherwise the tool answers "intellisense is off for Kotlin…" as text. A workspace-wide symbol query wakes nothing.
