# Settings

The Settings tab (design board 8, issue #26, [ADR 0032](../adr/0032-settings.md)). The code is in `crates/coqo/src/settings/`: `page.rs` is the tab and `mod.rs` holds the values and the sync with the daemon. The daemon side is `crates/coqod/src/settings.rs`.

## Opening it

- "Open settings" in the palette (Preferences), or `Ctrl+,` (`Cmd+,` on macOS).
- A second open brings the existing tab forward.
- `OpenSettingsAt { section }` opens the tab at a section.
- The page never explains keys in its text.

## Layout

The tab is filled with `ground`, with the window gap (`metrics.gap`) as padding and between its parts. It shows **one section at a time** ([declutter.md](declutter.md), "Settings"): the section list on the left picks it, the main column shows it.

**The section list** is a `panel` card 240 px wide by default (drag its edge, 160 to 420, saved as `ui.settings.nav_width`) and full height, with 10 × 8 px padding.

- "Settings" heads it: 13 px (`text_md`), semibold.
- Then one entry per schema section, about 28 px high (3 × 8 px padding, `text_sm` 12.5 px), radius `radius_control`. Clicking one shows that section. The chosen entry is `raised`, `text` and semibold; the others are flat, in `text_muted`.
- A 1 px `border` divider, then the **pages of their own** (Themes, Code hosts, Language servers, Mods, Keyboard shortcuts, About, and any registered through `register_page`), by their order. Clicking one shows that page in place of the section; it is highlighted while shown.
- The sections are exactly what the daemon's schema reports, in its order (Appearance 10, Files 20, Questions and notes 25, Claude Code 30, Git 35, Updates 40, sections without an order after them by title). Nothing is listed that the schema doesn't have.
- The first entry shows when the tab opens. The tab keeps the chosen entry while it is open; `OpenSettingsAt { section }` opens it at a section or page. A section is shown from its top.

**The main column** has a fixed header row and, under it, the section (it scrolls when it is taller than the tab).

1. **Header row** (shown with a section; a page of its own has none), one wrapping row:
   - the **scope bar**, a segmented track (`panel` fill on the ground, radius 8, 2 px inset, segments about 22 px) with **User** and **Workspace · <name>**; the chosen segment is `raised`; Workspace is dimmed while the window has no workspace, and its tooltip says "Workspace overrides are stored in .coqo/settings.toml";
   - **file-level problems**, in a rose banner: "Couldn't save: …", and the edited file's problems that aren't shown on a row (not valid TOML, unreadable, unknown keys: "Line 7: `files.auto_reveel` is not a known setting"). A broken file adds, muted, "Coqo keeps using the values from before the error." (Rose at 14 % on `surface`, a 35 % rose hairline, radius `radius_control`, 5 × 10 px padding.)
   - the edited file's **path**, mono `text_xs` `text_subtle`. It is text: opening the file from the page needs a way to open a file outside the workspace's roots, which the app doesn't have yet.
2. **The section**, in one `panel` with 12 px padding that spans the main column. Its rows' block is as wide as the panel, **at most 720 px, from the left**, so a title and its control at the right edge of the block stay readable together on a wide tab.
3. **Its header**: the title (13 px, semibold) over a 1 px `border` hairline. Its description is the title's tooltip. A section's **notice** (`SettingsSection::with_notice`, `SectionInfo.notice`; Claude Code and Codex say a change applies once the daemon restarts) stays on screen beside the title as a `text_xs` `text_subtle` note, and wraps when it goes to a line of its own. On Alerts, where macOS keeps notification permission, the platform note stays under the title, in sand.
4. **One line per setting**, 28 px (8 px padding sideways, `text_sm` 12.5 px): the title on the left, whole and on one line (the description is its tooltip), and the control at the right of the block. A text field takes what the row has left, 160 to 200 px. Only when the title and the control at its least don't fit side by side (a long server name in a 900 px window) does the control go under the title, at the right; neither is ever cut.
   - A **reset** icon (undo, 22 px, `text_subtle`) sits before the control when the edited file sets the value, with a tooltip. It removes the key from the file.
   - In Workspace scope, a field the workspace doesn't set says "From your user settings" under its title. A user-only field (the theme) says "Only in your user settings" and has no control. Those are the only rows with a second line.
   - A problem with the row's key shows under it in `rose`.

## Controls by field kind

| Kind | Control |
|---|---|
| boolean | Switch, 30 × 18, radius 9, a 14 px knob. On: `sage` track, `ground` knob on the right. Off: `border_strong` track, `text_muted` knob on the left. |
| enum | Segmented choice on a `ground` track (2 px inset, radius 8; segments about 22 px, 2 × 9 px padding, radius 6, `text_sm`). Each value is a segment, labelled with the value capitalised (`on-save` → "On save"). It stays on one line ("Automatic / Jdtls / Intellij server" doesn't wrap). |
| text | Folded to an **Edit** button on the row (it reads **Done** while open). Opening it shows the multi-line field (4 to 12 rows, then it scrolls) under the row, full width, `ground` fill, radius `radius_control`. Enter inserts a newline. It saves like the single-line fields, and keeps inner newlines. While folded, a sage "Edited" mark before the button says the text isn't the default (or the edited file sets it). A parse problem opens it. |
| string, integer, number, string list | A single-line field, 26 px high, `ground` fill, radius `radius_control`: 160 to 200 px for text and lists, 56 px for a number. It saves 0.7 s after the typing pauses, or on submit. A value that doesn't parse ("Enter a whole number.") shows under the row and isn't saved. Lists are comma-separated. |

The theme row (`appearance.theme`) is the exception: a raised button with the theme's name and a `›` opens the [Themes page](themes.md), where themes are picked and made.

Every change applies at once (the theme switches live) and is written to the file through the daemon. The file keeps its comments and order.

## Pages of their own

`settings::page::register_page(cx, CustomPage::new(id, title, order, build))` adds a page to the section list. `build` makes its view once per tab, and the same id replaces a page. The page fills the main column; there is no scope bar on it. The keyboard shortcuts page (`KEYBOARD_PAGE`) is registered this way by `settings/keybindings.rs`.

## Keyboard shortcuts page

Opened from the section list, by "Open keyboard shortcuts" in the palette (Preferences), or by `OpenSettingsAt { section: "keyboard" }`. The command has no default keys: `Ctrl/Cmd+K Ctrl/Cmd+S` is not free, because `Ctrl/Cmd+K` is bound on its own (the palette's search). A user can bind it on this page.

One `panel` card, 18 px padding, from the top:

1. **Header.** "Keyboard shortcuts" (16 px semibold; the line about the keybindings file is its tooltip), and **Reset all** (a raised button) on the right while the file overrides anything. It asks first, in a rose bar: "Reset every shortcut to its default? Your own are removed." with **Reset all** (primary) and **Cancel**.
2. **Problem banner**, as on the other pages (rose on `surface`): a failed write ("Couldn't save: …", for instance when the file is not valid TOML, which is then left untouched) and what the registry reports (bad keys, unknown ids, keys bound twice in one context).
3. **Search** on a `ground` field: "Search commands or keys". It matches the title, the category, the id and the keys as shown (`ctrl k`).
4. **The list**, every command of the registry (palette-hidden ones too), grouped by category under a `section_label`, then by title. One line per command (12 × 4 px padding, radius 10):
   - the title; the command id is in its tooltip (the search still matches it);
   - its keys, one `kbd` cap per key sequence (a chord shows as `Ctrl K Ctrl S`), or "Unbound";
   - where they come from: a **DEFAULT** tag (`surface_strong`) or a **YOURS** tag (sage at 25 % on `surface`), both 68 px wide so the tags line up;
   - **Reset** (`text_xs`, `text_subtle`) when the file sets the command, and **Change**. They show while the pointer is on the row and while the row is selected from the keyboard (Tab or a click selects a row; Enter changes it, Backspace or Delete resets it). Save and Cancel while recording are always visible.
5. The file's path, in mono `text_sm` `text_subtle`.

**Recording.** **Change** turns the row into a `panel_raised` card with a sage hairline, with the state label "Recording…" in sage and the keystrokes so far as caps. While it lasts, every keystroke is taken by the page before any binding or text field sees it (a GPUI keystroke interceptor), so nothing fires, chords included; a modifier alone is ignored. `Escape` on its own cancels. **Save** writes the keys; **Cancel** drops them. Change replaces all of the command's keys with the recorded sequence.

**Conflicts.** If another command in the same key context has the recorded keys, a rose bar in the row says "Ctrl K is already used by Search" with **Replace** (primary) and **Cancel**. Replace removes those keys from the other command (it keeps its other keys) and gives them to this one. Nothing is written before that choice. The same keys in different contexts are no conflict.

**The file.** `keybindings.toml` in `$COQO_CONFIG_DIR` is edited with `toml_edit`: only the entries changed are touched, and the file's comments, order and other entries stay. Keys are written in the file's syntax (`mod+k mod+s`, `mod` being `cmd` on macOS and `ctrl` elsewhere), a single sequence as a string and several as a list. Reset removes the command's entry; Reset all removes every entry. After each write the registry reads the file again (`registry::load_user_keys`), so the bindings apply at once.

## Language servers page

`settings/language_servers.rs` (#452, [ADR 0045](../adr/0045-language-server-installs.md)), after Intellisense and before Language server commands. One `panel` card with the header ("Language servers"; its tooltip says that turning a language on installs its server, that Coqo's copies stay in its data folder and that yours always win), then one `panel_raised` row per server (radius 16, 16 × 8 px padding), one line while nothing needs the user.

- **The line:** the server's name (semibold), its state in `text_xs` `text_muted` (cut with an ellipsis, whole in its tooltip): "Not installed", "Installing… 40%", "Installed 1.63.0 · managed by Coqo", or "Yours · on your PATH · /usr/bin/gopls" ("your setting" for `lsp.<id>.command`), a tag **MANAGED** (`surface_strong`) or **YOURS** (sage at 25 % on `surface`), as on the keyboard page, and its buttons (below).
- **Installing:** a 6 px progress bar (sage on `surface_strong`, radius 3) and the current step ("Downloading kotlin-server-271.3588.0.tar.gz") in `text_xs` `text_subtle`.
- **Confirm line**, before an install or an update, on `panel`, `text_sm` `text_muted`: what, from where and how big ("Install downloads kotlin-server-271.3588.0.tar.gz (358 MB) from https://download.jetbrains.com/…, checked against its pinned SHA-256"; npm and Go say "runs your npm/Go" and "about 45 MB").
- **Problems**, in the rose bar: a missing runtime instead of Install ("… needs a Java runtime 25 or newer; found 21 at /usr/bin/java …"), and why the last install failed.
- **Buttons**, on the line: **Install** or **Update** (primary), **Cancel** while installing, **Roll back** when Coqo's copy is in use and an earlier one is kept, **Remove** when Coqo has copies (raised). Two are buttons; when more than two apply, the rest are in a `⋯` menu (`popup::dropdown`, Remove in rose). Yours has no buttons. The confirm line, the progress bar, the note about which copy runs, the "needs / looked in" box and problems are extra lines under it only while they apply; Install is never without its confirm line.

## Code hosts page

`settings/code_hosts.rs` (#102, [ADR 0038](../adr/0038-code-host-sign-in.md)), after Skeleton. The header ("Code hosts"; its tooltip says where your pull requests live and that Coqo reads them with your own login) and one `panel_raised` row per host, one line: the host (semibold), the provider tag, who is signed in ("Signed in as @ana", "Token not checked", "Not signed in"; sage at 25 % when signed in) and, on the right, its main action as a button (what the state calls for: **Sign in**, else **Use gh's login**, else **Paste token** when signed out; **Paste token** when a token has a problem such as missing scopes) and a `⋯` menu with the other actions (**Sign in**, **Use gh's login**, **Paste token**, **Sign out** and **Remove** in rose; a floating `popup::dropdown`). A signed-in, healthy host has only the `⋯`. Where the token comes from and what `gh` says ("Token in Coqo's keychain · gh is logged in here") is the tooltip of the host and of the account tag. The device-code card, the paste form (its explanation of the token's scopes is the field's tooltip), missing scopes, problems and errors are extra lines only while they apply. **Add host** and its form are unchanged. The sign-in flow and where secrets are kept (the OS keychain) are untouched.

## About page

`settings/about.rs` (#479). One row: the logo mark, "Coqo 0.5.1" (its tooltip is the daemon's version, "Daemon 0.5.1") and **Copy version info** on the right. A rose line under it says when the running daemon is an older build.

## Mods page

`settings/mods.rs` (#929, [ADR 0055](../adr/0055-process-mods.md), board 8), after Language servers (order 40). A header row ("Mods"; the intro sentence is its tooltip) with **Check for mod updates** (label and switch; the `mods.check_for_updates` setting; its description is the label's tooltip), **Browse** and **Install mod**; the row wraps in a narrow tab. **Install mod** (primary). Its menu is a `popup::dropdown` under the button: "From a git repository…" (the git install dialog, below) and "From a local folder (development)…" (the OS folder picker). **Browse** is left out until #936.

One card per mod, `panel_raised`, radius 14, 16 × 8 px padding, one line: name (semibold, muted while the mod is off; its tooltip is the description and the source line `text_xs`, `text_subtle`: `local, unpinned · ~/code/x`, or `github.com/acme/coqo-deploys · a1b2c3d · 30 Nov` for a pinned git mod, the year added when it isn't this one), a **PROCESS** badge (`surface` mixed 16 % with `blue`), the version (`text_xs`, `text_subtle`), then on the right one **permissions chip** ("4 permissions"; sand when the mod can change something, `surface_strong` otherwise; its tooltip lists every permission with what it allows, under "Can change", "Can read" and "Declared by the mod"), the switch and an overflow menu (`⋯`, the card's one place for actions: **Settings** when the mod declares any, Remove, and Show log and Restart from #930). A second line only for the upstream warning with **Review changes** / **Update…**, and the state when it isn't `running` or `off`: a spinner for `starting`, rose for `crashed` and `failed` with the reason, sand for `needs_consent` with **Review**, and **Needs setup** while a required setting of the mod's own has no value. Its settings open in a section under the card ([mods.md](mods.md), "A mod's own settings"). A manifest's problems are rose boxes (errors) or sand lines (warnings) under it. **Remove** is two steps: a row on the card ("Remove X?", "Also delete its data", Remove, Cancel); the data is kept unless ticked.

The consent dialog, the install-from-git dialog and the update dialog still show every permission as a chip with its line. The chips there: what it can change first, in sand ("propose changes", "change workspace files", "stage and commit", "questions in your code", "alerts"), then what it can read in `surface_strong` ("workspace files", "git", "agent chats", "open files and selection", "keychain"), then what it says it uses ("network: host", "starts processes", "files: path"), quieter, and marked as declared in their tooltips. Every chip's tooltip says what it allows.

The page follows `mods/changes`. The switch turns a mod off with `mods/disable`; on, it sends the consent hash straight away when the user agreed to this very manifest (`granted`), and opens the consent dialog when not. A broken lock shows in a rose box above the list.

![The Mods page, dark](screenshots/mods-settings-dark.png)
![The Mods page, light](screenshots/mods-settings-light.png)

**From a git repository** (#931) opens a popup card like the consent dialog (560 px, over the 45 % scrim): "Install from a git repository", one muted line ("Coqo fetches it with your git and pins one commit…"), then the fields on `ground` with a `border` hairline, radius 9, each with a `text_xs` muted label above: **Repository** (full width; `owner/repo[@ref][#folder]`, a github.com URL including `…/tree/<ref>/<folder>`, or any git URL), and side by side **Branch, tag or commit** and **Folder**, both optional and winning over what the repository field says. **Check** (primary) and **Cancel**; Enter in any field checks, Escape closes. While it fetches, a sand spinner and "Fetching…" sit left of the buttons. A source that doesn't parse, a fetch that fails, or a commit that isn't a mod (no `coqo-mod.toml` there, errors in it, a symlink, over the caps) is said in a rose box in the card, which stays open.

A good Check closes it and opens the consent dialog for that commit: the title is "Install <name>?", and a `ground` row under it says **Commit** (muted) and `a1b2c3d · 30 Nov · <subject>` (one line, the full id and subject in the tooltip). The rest is #929's content unchanged, with "in <folder>" naming the store folder it will run from. The buttons are **Cancel**, **Install** (raised: installs it off) and **Install and turn on** (primary: sends the hash shown). Both install the commit shown, even if the branch moved since.

![Install from a git repository, dark](screenshots/mods-settings-git-dark.png)
![Install from a git repository, light](screenshots/mods-settings-git-light.png)
![The consent dialog of a git install, dark](screenshots/mods-settings-git-consent-dark.png)
![The consent dialog of a git install, light](screenshots/mods-settings-git-consent-light.png)

## Screenshots

Offscreen, from `settings::tests::settings_screenshots` (`#[ignore]`, needs a GPU), in dark and light, for Appearance and Claude Code: [`settings-dark.png`](screenshots/settings-dark.png), [`settings-light.png`](screenshots/settings-light.png), [`settings-claude-dark.png`](screenshots/settings-claude-dark.png), [`settings-claude-light.png`](screenshots/settings-claude-light.png); and an Intellisense-like section (a three-value choice, a number, a long title) at the tab's size in a 1440 × 900 window (1098 × 758: [`settings-intellisense-dark.png`](screenshots/settings-intellisense-dark.png), [`settings-intellisense-light.png`](screenshots/settings-intellisense-light.png)) and in a 900 × 600 one (818 × 458: [`settings-small-dark.png`](screenshots/settings-small-dark.png), [`settings-small-light.png`](screenshots/settings-small-light.png)). The first four are at 1098 × 758 too.

The Language servers page, from `settings::language_servers::tests::language_servers_screenshots` (`#[ignore]`): [`language-servers-dark.png`](screenshots/language-servers-dark.png), [`language-servers-light.png`](screenshots/language-servers-light.png).

Keyboard shortcuts, with a recording row that has a conflict and a command with the user's own keys: [`keyboard-dark.png`](screenshots/keyboard-dark.png), [`keyboard-light.png`](screenshots/keyboard-light.png), from `settings::keybindings::tests::keybindings_screenshots` (`#[ignore]`, needs a GPU).

Code hosts, with a healthy host, a signed-out one and one with a missing scope and its `⋯` menu open: [`code-hosts-dark.png`](screenshots/code-hosts-dark.png), [`code-hosts-light.png`](screenshots/code-hosts-light.png), from `settings::code_hosts::tests::code_hosts_screenshots` (`#[ignore]`, needs a GPU).
