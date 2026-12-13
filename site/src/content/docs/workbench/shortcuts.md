---
title: Shortcuts
description: The default keyboard shortcuts, and how to change them.
---

On macOS, `Cmd` replaces `Ctrl`, except where noted.

## Default shortcuts

| Command | Keys |
|---|---|
| Show all commands | `Ctrl Shift P` |
| Search (palette) | `Ctrl K` |
| Go to file… | `Ctrl P` |
| Open recent… | `Ctrl E` |
| Find in files | `Ctrl Shift F` |
| Next match / Previous match | `F4` / `Shift F4` |
| Open folder… | `Ctrl O` |
| New window | `Ctrl Alt N` |
| Switch to project 1 to 9 | `Ctrl 1` to `Ctrl 9` |
| Open settings | `Ctrl ,` |
| New chat | `Ctrl Shift N` |
| Stop the agent | `Esc` (in a chat) |
| Rename chat | `F2` (in a chat) |
| Show agents | `Ctrl Shift A` |
| New terminal | `` Ctrl ` `` |
| Split right / Split down | `Ctrl \` / `Ctrl Alt \` |
| Close tab / Close group | `Ctrl W` / `Ctrl Alt W` |
| Save | `Ctrl S` |
| Rename… / Delete… (Files pane) | `F2` / `Delete` |
| Undo / redo file operation (Files pane) | `Ctrl Z` / `Ctrl Shift Z` |
| Next question / Previous question | `F8` / `Shift F8` |
| Ask an agent about the selection | `Ctrl Shift /` |
| Add review comment | `Ctrl Shift M` |
| Go to definition | `F12` |
| Find references | `Shift F12` |
| Peek definition | `Alt F12` |
| Go to implementations | `Ctrl F12` (`Cmd F12` on macOS) |
| Navigate back / forward | `Ctrl Alt -` / `Ctrl Shift -` (back is `Ctrl -` on macOS) |
| Go to last edit location | `Ctrl Shift Backspace` |
| Toggle match case, whole word, regex (Search) | `Alt C`, `Alt W`, `Alt R` |
| Next change / Previous change (diff) | `J` / `K` |
| Next file / Previous file (diff) | `Shift J` / `Shift K` |
| Mark file viewed (diff) | `V` |
| Toggle side by side / unified (diff) | `M` |

## Change a shortcut

1. Open **Settings** and choose **Keyboard shortcuts**. Or run **Open keyboard shortcuts** in the palette.
2. Find the command. The search matches titles and keys.
3. Click **Change** and press the new keys.
4. Click **Save**.

If another command in the same place uses the keys, Coqo says so. Choose **Replace** or **Cancel**.

**Reset** puts one command back to its default. **Reset all** clears every change.

Your changes are saved in `keybindings.toml` in Coqo's config folder. You can edit it by hand:

```toml
"terminal.new" = "mod+shift+t"
"diff.next_hunk" = ["j", "down"]
```

Run **Reload keybindings** in the palette after editing the file by hand.
