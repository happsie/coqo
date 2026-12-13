---
title: Find
description: Jump to a file, command, setting or text with the palette, the file finder and Search.
---

Use the palette to reach anything by name. Use Search to find text inside files.

## Command palette

Press `Ctrl K` or click the **Commands** button at the end of the tab strip. One field searches files, commands, settings, agents and symbols.

The chips at the top filter the results. A prefix in the field does the same:

| Prefix | Searches |
|---|---|
| `>` | Commands |
| `#` | Settings |
| `&` | Agent sessions |
| `~` | Recent files and chats |
| `%` | Text in files |
| `@` | Symbols |

`Ctrl Shift P` opens it on commands. `Ctrl E` opens recent files and chats.

## File finder

`Ctrl P` searches files by path. Type part of a name.

- Add a line number to jump there: `main.rs:42`.
- `Enter` opens the file. `Ctrl Enter` opens it in a new group on the right.
- With nothing typed, recently opened files come first.

## Search in files

`Ctrl Shift F` opens the Search pane. A selected line of text becomes the query.

- The toggles next to the field are `Aa` (match case), `ab` (whole word) and `.*` (regular expression).
- **Files to include** and **Files to exclude** take comma-separated globs.
- Click a match to open it. `F4` and `Shift F4` go to the next and previous match.

To replace, type the replacement in the second field. Use **Replace all**, or the button on a file or a match. **Replace all** asks first.
