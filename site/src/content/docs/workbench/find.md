---
title: Find
description: The command palette, the file finder and search in files.
---

The palette reaches files, commands, settings, agents and symbols by name. The Search pane finds text inside files.

## Command palette

Press `Ctrl K`, or click the **Commands** icon at the right end of the tab strip. One field searches everything.

The chips at the top filter the results. A prefix in the field does the same:

| Prefix | Searches |
|---|---|
| `>` | Commands |
| `#` | Settings |
| `&` | Agents |
| `~` | Recent files and chats |
| `%` | Text in files |
| `@` | Symbols |

`Ctrl Shift P` opens the palette on commands. `Ctrl E` opens it on recent files and chats.

## File finder

`Ctrl P` finds files by path. Type part of a name.

- Add a line number to go there: `main.rs:42`.
- `Enter` opens the file. `Ctrl Enter` opens it in a split to the right.
- With nothing typed, recently opened files come first.

## Search in files

`Ctrl Shift F` opens the Search pane. Selected text in the editor becomes the query.

- The toggles by the field are `Aa` (match case), `ab` (whole word) and `.*` (regular expression).
- **Filters** shows **Files to include** and **Files to exclude**. They take globs or folders, separated by commas.
- Click a match to open it. `F4` and `Shift F4` open the next and previous match.

![The Search pane with a query, the Aa, ab and .* toggles, the Replace field, Filters, and matches grouped by file](../../../assets/workbench/search.png)

To replace, type the replacement in the second field. Use **Replace all**, or the replace button on a file or a match. **Replace all** asks first.
