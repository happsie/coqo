# Settings

The Settings page (design board 8, issue #26, [ADR 0032](../adr/0032-settings.md)). It is a place of the window, not a tab (#1358, [ADR 0063](../adr/0063-pull-requests-place.md#agents-and-settings-are-places-too-1358)): it takes over the window as Pull requests does, the strip says "Settings", the rail's Settings button is lit, and a project on the rail goes back to the worktree. The code is in `crates/coqo/src/settings/`: `page.rs` is the page and `mod.rs` holds the values and the sync with the daemon. The daemon side is `crates/coqod/src/settings.rs`.

## Opening it

- "Open settings" in the palette (Preferences), or `Ctrl+,` (`Cmd+,` on macOS).
- A second open brings the existing tab forward.
- `OpenSettingsAt { section }` opens the tab at a section.
- The page never explains keys in its text.

## Layout

The structure is the one of v0.5.1 (#1215): only the sizes follow the thin scale, from the shared widgets in `crates/ui/src/widgets.rs` (`switch`, `segmented` and `segment`, `field_frame`, `field_frame_multiline`, `button_frame`, `menu_item`). The tab is filled with `ground`, with the window gap (`metrics.gap`) as padding and between its parts. It has two columns and shows **one section at a time**: the section list on the left picks it, the main column shows it.

**The section list** is a `panel` card 240 px wide by default (drag its edge, 160 to 420, saved as `ui.settings.nav_width`) and full height, with 10 × 8 px padding.

- "Settings" heads it: 13 px (`text_md`), semibold.
- Then one entry per section and page, about 28 px high (3 × 8 px padding, `text_sm`), radius `radius_control`. The chosen entry is `raised`, `text` and semibold; the others are flat, in `text_muted`. The list scrolls when the window is too short for it.
- One list, in the entries' own order: the sections by theirs (Appearance 10, Files 20, Questions and notes 25, Claude Code 30, Git 35, Updates 40, sections without an order after them by title), with the pages of their own placed among them by theirs (Themes is 12, Keyboard shortcuts is 900). There is no divider between sections and pages.
- The sections are exactly what the daemon's schema reports. Nothing is listed that the schema doesn't have.
- At the bottom, in `text_xs` and `text_subtle`: "Workspace overrides are stored in `.coqo/settings.toml`", with the path in mono. The Workspace segment's tooltip says it too.
- The first entry shows when the tab opens. The tab keeps the chosen entry while it is open; `OpenSettingsAt { section }` opens it at a section or page. A section is shown from its top (the main column scrolls back up when another entry is chosen).

**The main column** scrolls. From the top:

1. **Scope bar** (with a section; a page of its own has none). A segmented track (`panel` fill on the ground) with **User** and **Workspace · <name>**. The chosen segment is `raised`. The Workspace segment is dimmed while the window has no workspace. The edited file's path is at the right end of the bar, in mono `text_xs` `text_subtle`.
2. **Problem banner**, across the column, only while the edited file has problems that aren't shown on a row:
   - It is for file-level problems (not valid TOML, unreadable) and unknown keys.
   - Rose at 14 % on `surface`, a 35 % rose hairline, radius `radius_control`, 12 × 8 px padding.
   - One line per problem, "Line 7: `files.auto_reveel` is not a known setting".
   - For a broken file it adds, muted: "Coqo keeps using the values from before the error."
   - A failed write shows the same banner, "Couldn't save: …".
3. **The section card.** A `panel` card, 12 px padding, as wide as the column.
   - The title is `text_title` (14 px) semibold, with the description under it in `text_muted`. A section's **notice** (`SettingsSection::with_notice`, `SectionInfo.notice`; Claude Code and Codex say a change applies once the daemon restarts) is a `text_xs` `text_subtle` line under the description. On Alerts, where macOS keeps notification permission, the platform note follows in sand.
   - One row per field, 8 px vertical padding. On the left, the title in `text`, then the description in `text_sm` `text_muted`; the title column takes the row's width and is at least 220 px. The control is on the right; in a narrow column it goes under the title.
   - **Reset** (`text_xs`, `text_subtle`, with a tooltip) sits before the control when the edited file sets the value. It removes the key from the file.
   - In Workspace scope, a field the workspace doesn't set says "From your user settings". A user-only field (the theme) says "Only in your user settings" and has no control.
   - A problem with the row's key shows under it in `rose`.

## Controls by field kind

| Kind | Control |
|---|---|
| boolean | The shared `switch`. On: `sage` track, `ground` knob on the right. Off: `border_strong` track, `text_muted` knob on the left. |
| enum | The shared `segmented` choice on a `ground` track (board 8's "Mode"), on one line. Each value is a `segment`, labelled with the value capitalised (`on-save` → "On save"). |
| text | A multi-line field (`field_frame_multiline`; 4 to 12 rows, then it scrolls), always open, under the row's title and description, full width. Enter inserts a newline. It saves like the single-line fields, and keeps inner newlines. |
| string, integer, number, string list | A single-line `field_frame`, 260 px. It saves 0.7 s after the typing pauses, or on submit. A value that doesn't parse ("Enter a whole number.") shows under the row and isn't saved. Lists are comma-separated. |

The font family settings are a `field_frame`-styled button (260 px, a chevron icon) that opens a searchable list of the installed families (`menu_item` rows, monospaced first, **Show all fonts**).

The theme row (`appearance.theme`) is the exception: a raised `button_frame` with the theme's name and a chevron opens the [Themes page](themes.md), where themes are picked and made.

Every change applies at once (the theme switches live) and is written to the file through the daemon. The file keeps its comments and order.

The Chat section ("Where new chats open, and how the transcript reads.") has **New chats start in** first, a segmented `Chat` | `Terminal` (`chat.start_in`, `chat` by default), with its description in the row: with Terminal, a chat the user starts opens in its agent's own CLI when that CLI can start a conversation, and agents a chat starts and the chats Coqo starts itself stay in the chat ([chat.md](chat.md), "Continue in the terminal"; [ADR 0059](../adr/0059-cli-handoff.md)). **Hide tool calls** follows.

## Pages of their own

`settings::page::register_page(cx, CustomPage::new(id, title, order, build))` adds a page to the section list. `build` makes its view once per tab, and the same id replaces a page. The page fills the main column; there is no scope bar on it. The keyboard shortcuts page (`KEYBOARD_PAGE`) is registered this way by `settings/keybindings.rs`.

## Keyboard shortcuts page

Opened from the section list, by "Open keyboard shortcuts" in the palette (Preferences), or by `OpenSettingsAt { section: "keyboard" }`. The command has no default keys: `Ctrl/Cmd+K Ctrl/Cmd+S` is not free, because `Ctrl/Cmd+K` is bound on its own (the palette's search). A user can bind it on this page.

One `panel` card, from the top:

1. **Header.** "Keyboard shortcuts" (`text_title`, semibold) with a muted line under it ("Every command and the keys that run it. Changes are saved to your keybindings file."), and **Reset all** (a raised button) on the right while the file overrides anything. It asks first, in a rose bar: "Reset every shortcut to its default? Your own are removed." with **Reset all** (primary) and **Cancel**.
2. **Problem banner**, as on the other pages (rose on `surface`): a failed write ("Couldn't save: …", for instance when the file is not valid TOML, which is then left untouched) and what the registry reports (bad keys, unknown ids, keys bound twice in one context).
3. **Search** in a `field_frame`: "Search commands or keys". It matches the title, the category, the id and the keys as shown (`ctrl k`).
4. **The list**, every command of the registry (palette-hidden ones too), grouped by category under a `section_label` (sentence case), then by title. A row has 12 × 6 px padding, radius 10:
   - the title and, under it in mono `text_xs` `text_subtle`, the command id;
   - its keys, one `kbd` cap per key sequence (a chord shows as `Ctrl K Ctrl S`), or "Unbound";
   - where they come from: a **DEFAULT** tag (`surface_strong`) or a **YOURS** tag (sage at 25 % on `surface`), both 64 px wide so the tags line up;
   - **Reset** (`text_xs`, `text_subtle`) when the file sets the command, and **Change**, always visible, in a 150 px column at the right.
   - A row can also be selected from the keyboard (Tab or a click; it is tinted `surface`): Enter changes its keys, Backspace or Delete resets them.
5. The file's path, in mono `text_sm` `text_subtle`.

**Recording.** **Change** turns the row into a `panel_raised` card with a sage hairline, with the state label "Recording…" in sage and the keystrokes so far as caps. While it lasts, every keystroke is taken by the page before any binding or text field sees it (a GPUI keystroke interceptor), so nothing fires, chords included; a modifier alone is ignored. `Escape` on its own cancels. **Save** writes the keys; **Cancel** drops them. Change replaces all of the command's keys with the recorded sequence.

**Conflicts.** If another command in the same key context has the recorded keys, a rose bar in the row says "Ctrl K is already used by Search" with **Replace** (primary) and **Cancel**. Replace removes those keys from the other command (it keeps its other keys) and gives them to this one. Nothing is written before that choice. The same keys in different contexts are no conflict.

**The file.** `keybindings.toml` in `$COQO_CONFIG_DIR` is edited with `toml_edit`: only the entries changed are touched, and the file's comments, order and other entries stay. Keys are written in the file's syntax (`mod+k mod+s`, `mod` being `cmd` on macOS and `ctrl` elsewhere), a single sequence as a string and several as a list. Reset removes the command's entry; Reset all removes every entry. After each write the registry reads the file again (`registry::load_user_keys`), so the bindings apply at once.

## Language servers page

`settings/language_servers.rs` (#452, [ADR 0045](../adr/0045-language-server-installs.md)), after Intellisense and before Language server commands. One `panel` card with the header ("Language servers", and a muted line: turning a language on installs its server, Coqo's copies stay in its data folder, yours always win), then one row per server in board 8's provider-row style: a `panel_raised` card, radius `radius_panel`, 14 × 12 px padding.

- **Title line:** the server's name (semibold) and, under it in `text_xs` `text_muted`, its state: "Not installed", "Installing… 40%", "Installed 1.63.0 · managed by Coqo", or "Yours · on your PATH · /usr/bin/gopls" ("your setting" for `lsp.<id>.command`). On the right a tag: **MANAGED** (`surface_strong`) or **YOURS** (sage at 25 % on `surface`), as on the keyboard page.
- **Installing:** a 6 px progress bar (sage on `surface_strong`, radius 3) and the current step ("Downloading kotlin-server-271.3588.0.tar.gz") in `text_xs` `text_subtle`.
- **Confirm line**, before an install or an update, on `panel`, `text_sm` `text_muted`: what, from where and how big ("Install downloads kotlin-server-271.3588.0.tar.gz (358 MB) from https://download.jetbrains.com/…, checked against its pinned SHA-256"; npm and Go say "runs your npm/Go" and "about 45 MB").
- **Problems**, in the rose bar: a missing runtime instead of Install ("… needs a Java runtime 25 or newer; found 21 at /usr/bin/java …"), and why the last install failed.
- **Buttons**, in a row under the card's lines, every one visible: **Install** or **Update** (primary), **Cancel** while installing, **Roll back** when Coqo's copy is in use and an earlier one is kept, **Remove** when Coqo has copies (raised). Yours has no buttons.

## Code hosts page

`settings/code_hosts.rs` (#102, [ADR 0038](../adr/0038-code-host-sign-in.md)), after Skeleton. The header ("Code hosts", and a muted line: where your pull requests live, and that Coqo reads them with your own login, a token in your OS keychain or the GitHub CLI's), then one `panel_raised` card per host (radius `radius_panel`, 14 × 12 px padding):

- the host (semibold) and the provider tag, and under them in `text_xs` `text_subtle` where the token comes from and what `gh` says ("Token in Coqo's keychain · gh is logged in here"); on the right who is signed in ("Signed in as @ana", "Token not checked", "Not signed in"; sage at 25 % when signed in);
- the device-code card, the paste form (with its explanation of the token's scopes above the field), missing scopes, problems and errors while they apply;
- a row of buttons, every one visible: **Sign in** (primary while signed out), **Use gh's login**, **Paste token**, **Sign out**, **Remove** (an added host).

**Add host** and its form follow. The sign-in flow and where secrets are kept (the OS keychain) are untouched.

## About page

`settings/about.rs` (#479). The logo mark beside "Coqo 0.5.1" (`text_title`, semibold) and, under it in `text_muted`, the daemon's version ("Daemon 0.5.1", or "Daemon not connected"). A rose line under them says when the running daemon is an older build, then **Copy version info** on its own row.

## Mods page

`settings/mods.rs` (#929, [ADR 0055](../adr/0055-process-mods.md), board 8), after Language servers (order 40). A header ("Mods" with **Browse** and **Install mod** on the right), a muted intro line ("Mods add tabs, panes and tools to Coqo. They run as programs on your machine, so each one asks before it starts."), and a row with **Check for mod updates** (label and switch; the `mods.check_for_updates` setting; its description is the label's tooltip). **Install mod** (primary). Its menu is a `popup::dropdown` under the button: "From a git repository…" (the git install dialog, below) and "From a local folder (development)…" (the OS folder picker).

One card per mod, `panel_raised`, radius `radius_panel`, 14 × 12 px padding: name (semibold, muted while the mod is off), a **PROCESS** badge (`surface` mixed 16 % with `blue`), the version (`text_xs`, `text_subtle`), the switch and an overflow menu (`⋯`, the card's one place for actions: **Settings** when the mod declares any, Check now for a git mod, Roll back to…, Show log, Restart and Remove; `menu_item` rows). Under them, one line each: the description (`text_sm`, `text_muted`, tooltip), the permission chips, the source line (`text_xs`, `text_subtle`: `local, unpinned · ~/code/x`, or `github.com/acme/coqo-deploys · a1b2c3d · 30 Nov` for a pinned git mod, the year added when it isn't this one; a failed upstream check is in its tooltip), the upstream warning with **Review changes** / **Update…**, and the state when it isn't `running` or `off`: a spinner for `starting`, rose for `crashed` and `failed` with the reason, sand for `needs_consent` with **Review**, and **Needs setup** while a required setting of the mod's own has no value. Its settings open in a section under the card ([mods.md](mods.md), "A mod's own settings"). A manifest's problems are rose boxes (errors) or sand lines (warnings) under it. **Remove** is two steps: a row on the card ("Remove X?", "Also delete its data", Remove, Cancel); the data is kept unless ticked.

Chips, on the card and in the consent, install-from-git and update dialogs: what it can change first, in sand ("propose changes", "change workspace files", "stage and commit", "questions in your code", "alerts"), then what it can read in `surface_strong` ("workspace files", "git", "agent chats", "open files and selection", "keychain"), then what it says it uses ("network: host", "starts processes", "files: path"), quieter, and marked as declared in their tooltips. Every chip's tooltip says what it allows. The dialogs' group headings ("What runs", "Can change", …) are sentence-case `section_label`s.

**Browse** lists search results as rows on `surface` (radius `radius_control`) with **Open on GitHub** and **Install…** buttons.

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

Offscreen, from `settings::tests::settings_screenshots` (`#[ignore]`, needs a GPU), in dark and light, for Appearance and Claude Code: [`settings-dark.png`](screenshots/settings-dark.png), [`settings-light.png`](screenshots/settings-light.png), [`settings-claude-dark.png`](screenshots/settings-claude-dark.png), [`settings-claude-light.png`](screenshots/settings-claude-light.png); for Chat (#1233): [`settings-chat-dark.png`](screenshots/settings-chat-dark.png), [`settings-chat-light.png`](screenshots/settings-chat-light.png); and an Intellisense-like section (a three-value choice, a number, a long title) at the tab's size in a 1440 × 900 window (1098 × 758: [`settings-intellisense-dark.png`](screenshots/settings-intellisense-dark.png), [`settings-intellisense-light.png`](screenshots/settings-intellisense-light.png)) and in a 900 × 600 one (818 × 458: [`settings-small-dark.png`](screenshots/settings-small-dark.png), [`settings-small-light.png`](screenshots/settings-small-light.png)). The first six are at 1098 × 758 too.

The Language servers page, from `settings::language_servers::tests::language_servers_screenshots` (`#[ignore]`): [`language-servers-dark.png`](screenshots/language-servers-dark.png), [`language-servers-light.png`](screenshots/language-servers-light.png).

Keyboard shortcuts, with a recording row that has a conflict and a command with the user's own keys: [`keyboard-dark.png`](screenshots/keyboard-dark.png), [`keyboard-light.png`](screenshots/keyboard-light.png), from `settings::keybindings::tests::keybindings_screenshots` (`#[ignore]`, needs a GPU).

Code hosts, with a healthy host, a signed-out one and one with a missing scope: [`code-hosts-dark.png`](screenshots/code-hosts-dark.png), [`code-hosts-light.png`](screenshots/code-hosts-light.png), from `settings::code_hosts::tests::code_hosts_screenshots` (`#[ignore]`, needs a GPU).
