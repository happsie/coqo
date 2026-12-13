---
title: Shortcuts
description: Default keyboard shortcuts, and how to change them.
---

On macOS, `Cmd` replaces `Ctrl` and `Alt` is `Option`, except where the table says otherwise.

## Default shortcuts

| Command | Keys |
|---|---|
| Search (palette) | `Ctrl K` |
| Show all commands | `Ctrl Shift P` |
| Go to file… | `Ctrl P` |
| Open recent… | `Ctrl E` |
| Find in files | `Ctrl Shift F` |
| Next match / Previous match | `F4` / `Shift F4` |
| Toggle match case, whole word, regular expression (Search) | `Alt C`, `Alt W`, `Alt R` |
| Open folder… | `Ctrl O` |
| New window | `Ctrl Alt N` |
| Quit (macOS) | `Cmd Q` |
| Switch to project 1 to 9 | `Ctrl 1` to `Ctrl 9` |
| Open settings | `Ctrl ,` |
| New chat | `Ctrl Shift N` |
| Stop the agent (in a chat) | `Esc` |
| Rename chat (in a chat) | `F2` |
| Show agents | `Ctrl Shift A` |
| New terminal | `` Ctrl ` `` (also `Ctrl` on macOS) |
| Split right / Split down | `Ctrl \` / `Ctrl Alt \` |
| Close tab / Close group | `Ctrl W` / `Ctrl Alt W` |
| Save | `Ctrl S` |
| Rename… (Files pane) | `F2` |
| Delete… (Files pane) | `Delete` (also `Cmd Backspace` on macOS) |
| Undo file operation (Files pane) | `Ctrl Z` |
| Redo file operation (Files pane) | `Ctrl Shift Z` or `Ctrl Y` (`Cmd Shift Z` on macOS) |
| Next question / Previous question | `F8` / `Shift F8` |
| Ask about the selection | `Ctrl Shift /` or `Ctrl ?` |
| Add review comment | `Ctrl Shift M` |
| Go to definition | `F12` |
| Find references | `Shift F12` |
| Peek definition | `Alt F12` |
| Go to implementations | `Ctrl F12` |
| Navigate back | `Ctrl Alt -` (`Ctrl -` on macOS) |
| Navigate forward | `Ctrl Shift -` (also `Ctrl` on macOS) |
| Go to last edit location | `Ctrl Shift Backspace` |
| Next change / Previous change (diff) | `J` / `K` |
| Next file / Previous file (diff) | `Shift J` / `Shift K` |
| Mark file viewed (diff) | `V` |
| Toggle side by side / unified (diff) | `M` |
| Next step / Previous step (walkthrough) | `N` or `Right` / `P` or `Left` |
| Mark step understood (walkthrough) | `U` |
| Show the step in the editor or the diff (walkthrough) | `D` |

## Change a shortcut

1. Open **Settings** and choose **Keyboard shortcuts**. Or run **Open keyboard shortcuts** in the palette.
2. Find the command. The search matches titles and keys.
3. Click **Change** and press the new keys.
4. Click **Save**.

If another command uses the keys, Coqo says which. Choose **Replace** or **Cancel**.

**Reset** puts one command back to its default. **Reset all** clears every change.

Your changes are saved in `keybindings.toml` in Coqo's config folder. It maps command ids to keys. `mod` is `Cmd` on macOS and `Ctrl` elsewhere. An empty list unbinds a command.

```toml
"terminal.new" = "mod+shift+t"
"diff.next_hunk" = ["j", "down"]
```

After editing the file by hand, run **Reload keybindings** in the palette.
