# Command palette and keybindings

The command palette opens from the **Commands** button (an icon, not a search field) at the end of the dock's top-right tab strip (design board 1; there is no top bar, #1163). Every command, its keys and the user's `keybindings.toml` are covered here. The code is in `crates/coqo/src/commands/`, and the decisions are in [ADR 0023](../adr/0023-commands-and-keybindings.md).

![The default mode: every kind of result in sections](screenshots/palette-dark.png)

## Opening it

- **`Ctrl Shift P`** (`⌘⇧P` on macOS) opens it on the commands. The field starts with `>`.
- **`Ctrl K`** (`⌘K`) and a **click on the Commands button** open it in its default mode: [one mixed search](#the-default-mode-one-search-in-sections).
- **`Ctrl E`** (`⌘E`, also **Open recent…** in the palette) opens it in the [Recent mode](#recent-files-and-chats).
- **`Ctrl P`** (`⌘P`, Go to file) opens the default mode limited to files: the [file finder](#the-file-finder).
- Pressing the same key again closes it. Pressing the other one switches mode.
- **Esc** or a click outside closes it, and the focus goes back to where it was.

## Layout

- **Card:** a popover (`surface`, `border_strong` hairline, 14 px radius, deep shadow). It hangs 44 px below the top of the window's padding, 420 px wide at least, and above everything else in the window.
- **Placement:** the card is centred on the window, its top 44 px under the window's padding (below the tab strip), whichever group's strip holds the Commands button and however narrow it is.
- **Chips:** a row of mode chips at the top of the card, above the field: All, Files, Commands, Settings, Agents, Text (and Symbols once a provider registers). A click on one switches the mode and keeps the query. The lit chip follows the field, so typing a prefix lights its chip. They are controls, not key hints, and explain no keys. Go to file lights Files.
- **Field:** a search icon in `text_muted` and a one-line field at `text_md`, 14 px side padding, with a `border` hairline under it. The placeholder belongs to the default mode ("Search files by name (add :line to go to a line)").
- **Rows:** 10 px padding and a `radius_control` corner.
  - The category comes first in `text_subtle` ("Diff:"), then the title in `text`, with the matched characters semibold in `sage`.
  - At the right: "recently used" in `text_subtle` (`text_xs`) and the command's first key sequence as a key cap.
  - The selected row is `surface_selected`. A hovered row is `surface_strong`.
  - The list scrolls past 380 px and keeps the selection in view.
- **Empty:** "No command matches here" in `text_subtle`.
- **Problems:** if `keybindings.toml` has problems, a `sand` line says how many and points to the log.
- **No footer:** the palette shows no key hints (see the [README](README.md)). The keys still work.

## What it lists

- **Only what works where the focus was.** A command's key context (`DiffReview`, `FileEditor`, `Dock`, `ChatTab`) has to match the focus path, and something on that path has to handle the command's action. Diff commands appear in a diff, Save in a file tab, and the split and close commands when the focus is in the tab area.
- **File commands** (category File) act on the tree's selection with the focus in the tree, and on the tab's file from a file tab. From a tab, the Files pane comes up with the file revealed and the operation runs there: Rename names it in its row, Delete asks above the rows, New file and New folder name the new entry in the file's folder. Rename and Delete are a command each in the tree (with `F2` and `Delete`) and in a file tab (without keys: those keys edit text there).
- **Ranking:**
  - With an empty query, the recently used commands come first (the last 30, kept in `<data dir>/ui/recent-commands.json`), then the rest by category and title.
  - With a query, results are fuzzy matches on "Category: Title" (the chat composer's matcher, smart case), and recently used commands get a small bonus.
- **Keys:** `↑`/`↓` move (wrapping), `Enter` or a click runs the command, `Esc` closes. The field is a text field, so typing never fires a plain-key shortcut such as the diff's `j` (#266).

## Modes

The field's first character picks the provider (`commands::PaletteProvider`):

| Prefix | Mode (chip) | State |
|---|---|---|
| `>` | Commands | #25 |
| none | Default: every mode in sections (All); Files alone is the Files chip and Go to file | #162 |
| `#` | Settings | The settings schema and the Settings tab's pages |
| `&` | Agents | Open agent sessions |
| `~` | Recent | Recently opened files and chats; a chip, but no section of the mixed list |
| `%` | Text | One row that opens the Search pane with the query |
| `@` | Symbols | The workspace's definitions (#301) |

Nothing needs a prefix: the default mode searches every provider and the chips are filters.

A provider returns a `Task` of items, so a daemon query (`fs/find`) fits. It also gets the `PaletteScope` (window, previous focus, dock, workspace) to open what the user picks. `confirm_secondary` is `Ctrl/Cmd+Enter` (the same as Enter unless the mode has a second way):

```rust
commands::palette::register_provider(cx, Rc::new(FilesProvider::default())); // prefix ""
```

## The default mode: one search in sections

With no prefix the palette asks every provider and lists the answers in sections, each capped to a few rows (Files 6, Commands, Settings, Agents and Symbols 4–5). When there is more, the section ends with a **More files** (or commands, …) row that switches to that mode.

- **Section order:** best match first. A section ranks by how well its top row's title matches the query (the chat composer's matcher), so "settings" can put Commands or Settings above Files. Ties fall back to Files, Commands, Settings, Agents. **Text in files** is always last.
- **Files:** as in [the finder](#the-file-finder).
- **Commands:** the matching commands, as in `>`.
- **Settings** (`settings/palette.rs`): the Settings tab's sections and pages (Keyboard shortcuts), and every field of the schema, matched on its title, key and description. A row shows the setting's title and its section. Picking one opens the Settings tab at that section.
- **Agents** (`agents/palette.rs`): the open sessions from the agents overview's feed, matched on title, worktree folder or workspace name. A row starts with the status dot (working, waiting, error, idle) and says the state. Picking one opens or focuses its chat.
- **Text in files** (`search/mod.rs`): one row, `Search for "query" in files`, that opens the Search pane with the query.
- **Symbols** (`files/symbols.rs`, #301): the workspace's definitions from the daemon's symbol index (`symbols/search`, [ADR 0043](../adr/0043-workspace-symbol-index.md)), fuzzy-ranked, unsaved buffers included and, with the ⚡ bolt on, a language server's results merged in. A row leads with the kind's icon (Lucide: `box` for classes, structs and enums; `type` for interfaces, traits and type aliases; `square-function` for functions, methods and constructors; `braces` for modules; `variable` for fields, constants and variables), then the name with the matched letters in sage, then "in Container · path" in `text_subtle` (the root's name first in a multi-root workspace). Picking one opens the file with the cursor on the name; `Ctrl/Cmd+Enter` opens it in a split. An empty query lists nothing. While the index is first built, the mode asks again, like the finder.

![The symbol mode: "palprov" finds PaletteProvider first, with the kind icons and files](screenshots/symbols-dark.png)

![Typing "key": commands, settings and the text row](screenshots/palette-query-dark.png)

## Recent files and chats

`Ctrl E` (`⌘E`) opens the palette with `~` in the field (`crates/coqo/src/files/recent.rs`): the files and the chats of the window's workspace that were opened last, **most recent first**, in one list. A file's row is the finder's (its glyph, name, folder); a chat's leads with the chat icon, then its title, and its state at the right in `text_subtle`. Typing filters on the file's path or the chat's title (best match first, then most recent). **Enter** or a click opens the file in the editor (its tab is shown if it is open) or the chat's tab, and moves it to the top. A chat that has closed is not listed. Chats share the finder's list (`RecentFiles`, `<data dir>/ui/recent-files.json`, the last 100 across workspaces): every chat tab opened (from CHATS, the palette, an agent's link, a new chat) counts. Empty: "Nothing opened here yet".

## The file finder

![The finder with no query: a recently opened file first, then the files nearest the root](screenshots/finder-dark.png)

The palette's default mode finds a file by its path (`crates/coqo/src/files/finder.rs`). The daemon does the searching (`fs/find`): it keeps an index of the workspace's files that the ignore rules keep, built when the workspace opens and kept current from the watcher, and returns the best 60 matches with their matched positions. A 200k-file repository is ready 0.4–1.5 s after it opens, and answers in 2–23 ms.

- **Rows:** the file's glyph (the tree's, `files/glyph.rs`), then the file name in `text` with the matched characters semibold in `sage`, then its folder at `text_sm` in `text_subtle`. In a multi-root workspace the folder starts with the root's name (`api · src/handlers`; just `api` for a file at the root).
- **No query:** the workspace's recently opened files first, up to 20, labelled "recently opened", then the files nearest the roots. Every file tab opened counts (from the tree, the finder, an agent's link or a restored layout). The last 100 are kept in `<data dir>/ui/recent-files.json`, and they follow the tree's renames and deletes.
- **A query:** fuzzy over the whole path, smart case, whitespace ignored. Matches at the start of a folder or name, after `_ - .`, at camelCase humps, in runs and in the file name rank higher, and so does a query that is the file name or its stem. Shorter paths win ties. Recently opened files get a small bonus.
- **`path:line`** (`main.rs:42`, also `main.rs:42:7` for a column) puts the cursor on that line. The rows show the line after the name (`main.rs:42`).
- **Keys:** `Enter` opens the file in the active group, or shows its tab if it's open. **`Ctrl Enter`** (`⌘Enter`) opens it in a new group to the right (a second view if it's open already). `Esc` closes. The finder shows no footer.
- **Empty:** "No file matches", or "Open a folder to find its files" without a workspace. While the daemon is still building the index, the list waits for it.

![Typing "tree": matches in sage, folders in text_subtle](screenshots/finder-query-dark.png)

## Commands

Views register commands in their `init` with `commands::register`, in place of binding keys themselves:

```rust
commands::register(cx, [
    Command::new("diff.next_hunk", "Next change", "Diff", NextHunk)
        .key("j")
        .context("DiffReview"),
]);
```

| Id | Title | Default keys (Linux; `Cmd` replaces `Ctrl` on macOS) | Where |
|---|---|---|---|
| `command_palette.open` | (opens the palette on `>`) | `Ctrl Shift P` | anywhere |
| `command_palette.search` | (opens the default mode) | `Ctrl K` | anywhere |
| `files.find` | Go to file… | `Ctrl P` | anywhere |
| `files.recent` | Open recent… | `Ctrl E` | anywhere |
| `command_palette.reload_keybindings` | Reload keybindings | | anywhere |
| `workspace.open_folder` | Open folder… | `Ctrl O` | anywhere |
| `window.new` | New window | `Ctrl Alt N` | anywhere |
| `chat.new` | New chat | `Ctrl Shift N` | anywhere |
| `chat.cancel_turn` | Stop the agent | `Esc` | `ChatTab` |
| `agents.show` | Show agents | `Ctrl Shift A` | anywhere |
| `terminal.new` | New terminal | `Ctrl` + backtick (all platforms) | anywhere |
| `questions.next` / `questions.previous` | Next / Previous question | `F8` / `Shift F8` | anywhere |
| `questions.ask_about_code` | Ask an agent about the selection | `Ctrl Shift /`, `Ctrl ?` | `FileEditor` |
| `threads.add_review_comment` | Add review comment | `Ctrl Shift M` | `FileEditor` |
| `file.save` | Save | `Ctrl S` | `FileEditor` |
| `files.new_file` / `files.new_folder` | New file… / New folder… | | `FileTree`, `FileEditor` |
| `files.rename` / `files.delete` | Rename… / Delete… | `F2` / `Delete` (also `Cmd Backspace` on macOS) | `FileTree` |
| `files.rename_active` / `files.delete_active` | Rename… / Delete… (the tab's file) | | `FileEditor` |
| `files.copy_path` / `files.copy_relative_path` | Copy path / Copy relative path | | `FileTree`, `FileEditor` |
| `files.reveal` | Reveal in File Manager (Finder on macOS) | | `FileTree`, `FileEditor` |
| `files.reveal_in_tree` | Reveal active file in tree | | `FileEditor` |
| `files.toggle_auto_reveal` | Toggle auto-reveal active file in tree | | anywhere |
| `dock.split_right` / `dock.split_down` | Split right / down | `Ctrl \` / `Ctrl Alt \` | `Dock` |
| `dock.close_tab` / `dock.close_group` | Close tab / group | `Ctrl W` / `Ctrl Alt W` | `Dock` |
| `diff.next_hunk` / `diff.previous_hunk` | Next / Previous change | `J` / `K` | `DiffReview` |
| `diff.next_file` / `diff.previous_file` | Next / Previous file | `Shift J` / `Shift K` | `DiffReview` |
| `diff.toggle_viewed` | Mark file viewed | `V` | `DiffReview` |
| `diff.toggle_mode` | Toggle side by side / unified | `M` | `DiffReview` |
| `walkthrough.next_step` / `walkthrough.previous_step` | Next / Previous step | `N`, `→` / `P`, `←` | `WalkthroughPlayer` |
| `walkthrough.toggle_understood` | Mark step understood | `U` | `WalkthroughPlayer` |
| `walkthrough.toggle_diff` | Show the step in the editor or the diff | `D` | `WalkthroughPlayer` |

The Commands button's tooltip shows the current key, including the user's. The empty state and the Welcome tab show no keys.

## `keybindings.toml`

The file lives in the config directory: `~/.config/coqo/keybindings.toml` (`$XDG_CONFIG_HOME`), `~/Library/Application Support/Coqo/keybindings.toml` on macOS, or under `$COQO_CONFIG_DIR`. It maps command ids to keys and replaces each command's defaults:

```toml
"command_palette.open" = "mod+shift+p"   # one key sequence
"diff.next_hunk" = ["j", "down"]          # several
"terminal.new" = []                       # unbound
"file.save" = "mod+k mod+s"               # a chord
```

- **Key syntax:** the one in `keybindings.toml`. Use `+` inside a chord and a space between chords. The modifiers are `ctrl`, `alt` (`option`), `shift`, `cmd` (`super`) and `mod` (`cmd` on macOS, `ctrl` elsewhere). GPUI's `ctrl-shift-p` works too.
- **Contexts:** a command keeps its context. A rebound diff command still only works in a diff.
- **Loading:** the file is read when Coqo starts. **Reload keybindings** in the palette reads it again. It isn't watched.
- **Problems** are logged once each (`coqo: keybindings: …`) and counted in the palette. Coqo never stops for them, and the other entries still apply. They are:
  - bad TOML or values;
  - unknown modifiers;
  - ids no command has (checked once the daemon's commands are in);
  - conflicts: the same keys for two commands in the same context. The last one bound wins, and a user's binding is bound after the defaults.

## Light appearance

![The default mode in the light appearance](screenshots/palette-light.png)

![Sections in the light appearance](screenshots/palette-query-light.png)

![The file finder in the light appearance](screenshots/finder-light.png)

![File matches in the light appearance](screenshots/finder-query-light.png)

To regenerate the screenshots, run `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored palette_screenshots finder_screenshots`. It renders offscreen and needs a GPU. Then downscale the 2× `coqo-palette[-query]-<appearance>.png` and `coqo-finder[-query|-symbols]-<appearance>.png` to 1440×900 as `palette[-query]-<appearance>.png`, `finder[-query]-<appearance>.png` and `symbols-<appearance>.png`.
