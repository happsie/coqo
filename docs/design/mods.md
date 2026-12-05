# Mod views

How a mod's view tree looks (ADR 0055, "The view tree"; issue #925). A mod sends a tree of 15 primitives and Coqo draws it natively, so it follows the theme, in both appearances, and a mod can't set a colour, a font or a size. The renderer is `crates/ui/src/modview/` (`ModView`); the types and the lenient parser are `crates/protocol/src/modview.rs`. Mods draw on the surface they are in (a side menu pane, a tab on `ground`), so none of the primitives paints a card of its own except `code`, `input`, `select` and `button`.

![Every primitive, dark](screenshots/mods-dark.png)
![Every primitive, light](screenshots/mods-light.png)

The root is a column with 10 px padding and an 8 px gap, in `text_md`, `text`, and it scrolls. The rules, as everywhere in the app:

- **One line, tooltip for the rest.** Headings, section titles, row titles, details, table cells, button labels and select values are one line with an ellipsis, and their full text is in the tooltip.
- **No key hints** in anything Coqo draws.
- **Strings are text.** Nothing is interpreted as markup except `markdown`. A string over 64 KiB is cut.
- **Tones** (`default`, `muted`, `ok`, `warn`, `error`, `info`) are `text`, `text_muted`, `sage`, `sand`, `rose` and `blue`. A badge's fill is `surface` mixed 16 % with the tone (`default` is `surface_strong`, `muted` is `surface` with `text_subtle`).
- **Icons** are named by their kebab-case Lucide name and drawn from `Icon`; a name Coqo doesn't bundle draws nothing, and the rest of the node still draws.

## Primitives

| Primitive | Looks like |
|---|---|
| `stack` | A column (`vertical`, the default) or a row (`horizontal`, children centred on the cross axis). `gap` is 0, 4 or 8 px (`none`, `small`, `normal`). Full width, no padding. |
| `section` | A header like the sidebar's groups: a 26 px row with a chevron (`chevron-down` open, `chevron-right` folded, `text_subtle`), the title in capitals, `text_label`, semibold, `text_subtle`, and the section's `actions` (buttons) at the right. Hover is a `surface` row. Clicking the header folds it; `collapsed` is the first state. The body is indented 4 px with an 8 px gap. |
| `heading` | Level 1: 16 px semibold `text`. Level 2: 14 px. Level 3: `text_sm`, semibold, `text_muted`. |
| `text` | `text_md`, in its tone, wrapping. `mono` is the mono font at `text_sm`. |
| `markdown` | `coqo_ui::text::markdown_document`. Images are replaced by their alt text before drawing (a mod's Markdown never loads from the network); a clicked link becomes an `open_url` action, and only `https://` and `http://` ones do. |
| `code` | A `surface` block, radius 9, 10 × 8 px padding, mono at `text_sm`, no wrapping. With a `language` Coqo knows (its id or an extension), the editor's syntax colours. |
| `badge` | A pill: 7 × 1 px padding, `text_label`, medium, at most 160 px, in its tone. |
| `progress` | With a `value` (0 to 1, clamped), a 6 px bar: `surface_strong` track, `sage` fill. Without one, a `sand` spinner. The `label` is on the left, up to half the width, in `text_muted`. |
| `list` | Rows with a 1 px gap. With none, the `empty` text, centred, `text_subtle`. |
| `row` | 26 px, radius 9, 8 px left padding plus 13 px per level (the file tree's rows), `text_sm`. From the left: a 12 px chevron place (rows with `children` have the chevron; their siblings keep the place), the status (an 8 px dot in `ok` sage, `warn` sand, `error` rose, `info` blue, or a `sand` spinner for `running`), the icon (14 px, `text_subtle`), the title (`text`, takes the room), the detail (`text_xs`, `text_subtle`, up to 40 %), the badges, and the `actions`, which show while the row is hovered. A row with `onClick` or `children` is clickable and gets a `surface` hover; clicking toggles `children` and performs `onClick`. The tooltip is the title, the detail and the `description`, a line each. |
| `table` | A header row (`text_label`, semibold, `text_subtle`, capitals, a `border` hairline under it) when a column has a `title`, then 26 px rows with equal-width columns, cells aligned `start`, `center` or `end`. A cell is one line of text or a badge. A row with `onClick` has the row hover. |
| `empty` | Centred in the room it has, 24 px padding: the icon at 28 px in `text_subtle`, the title semibold, the text in `text_sm` `text_muted`, and the action button 6 px below. |
| `button` | The settings page's button: 10 px radius, 12 × 4 px padding, `text_sm`, one line. `secondary` is `raised`, `primary` is the sage `primary` with `primary_text`, `danger` is `raised` with `rose` text and a 50 % `rose` border. An icon sits before the label. `disabled` is half opacity and does nothing. |
| `input` | A `ground` field, 1 px `border`, radius 9, 10 px side padding, `text_sm`, full width. A single-line field is 32 px tall, the height of a `select`, so the two line up in a horizontal `stack`; it sends a `submit` on Enter. `multiline` is 3 to 8 rows and Enter adds a line. `secret` shows dots (`SecretInput`) and sends no `change` of its own. |
| `select` | The same field, 32 px tall, with a `chevron-down`, showing the chosen option's label. It opens a `popup::dropdown` under it, 26 px rows with a sage check on the chosen one, closing on a click outside, and sends a `change` when the choice changes. With no `value` the first option is chosen. |

## States the window keeps

Typed text by input `id` (replaced only when a render's `value` differs from the previous render's), a select's choice (the same way), expanded rows by `key` (the title when a row has none), folded sections by `title`. State for a key a render doesn't mention is dropped.

## Parts Coqo skips

![A rough tree: a folded section, a disabled button and the footer, dark](screenshots/mods-states-dark.png)
![The same, light](screenshots/mods-states-light.png)

Inputs and an open select, dark and light:

![Inputs and an open select, dark](screenshots/mods-select-dark.png)
![Inputs and an open select, light](screenshots/mods-select-light.png)

A node with an unknown `type`, or a field of the wrong type, isn't drawn; its siblings are. The view ends with a muted footer, `text_xs` `text_subtle`: "Coqo skipped 2 parts of this view", with each part's JSON pointer and reason in its tooltip (the first 20) and in the log. A button whose action has an unknown `type` is drawn disabled, with the reason in its tooltip. Limits are checked again: 5,000 nodes and 32 levels (the rest are skipped, with one reason). A table's rows and cells, a row's badges and a select's options count as nodes; a table draws at most 32 columns, a row 8 badges, a select 200 options. A list or a table with more than 120 rows builds only the rows in view (#1022).

## In the workbench

Issue #930. A mod's views are `ModSurface`s (`crates/coqo/src/mods/surface.rs`): a pane in the side menu (`mod:<id>:<pane>`, after Coqo's own panes) or a tab (kind `mod`). Each shows the window's workspace and draws the `ModView` above, on the surface it is in. The tab's title is the latest the mod rendered, or the manifest's; its icon is the manifest's when Coqo has it, otherwise `box`. A rendered title that is over 40 characters, has a line break or a bidi or invisible character, or starts with `Coqo:` (or a look-alike) isn't shown: the manifest's is (#1023).

**The mod marker** (#1023): above every mod view, in every state, one line with the alert center's `Mod` chip (1 px `border_strong`, radius 4, 5 px side padding, `text_xs` `text_muted`) and the mod's name (`text_xs`, `text_subtle`, cut with an ellipsis), 10 px from the sides and 8 px from the top; its tooltip is "Drawn by the mod <id>, not by Coqo". Coqo draws it outside the mod's tree, so a view can't hide it or draw a form that passes for Coqo's own. The same marker is on a proposal's alert in the alert center and its toast, and starts a status item's tooltip as text: "Mod · <name>".

![A proposal's alert with the mod marker in the alert center and its toast, light](screenshots/alerts-mod-light.png)
![The same, dark](screenshots/alerts-mod-dark.png)

![A mod's pane in the side menu and its tab, dark](screenshots/mods-pane-and-tab-dark.png)
![The same, light](screenshots/mods-pane-and-tab-light.png)

When the view isn't drawn, the surface shows its state, centred, one line each, with the full text in a tooltip:

| State | Shows |
|---|---|
| no workspace | "Open a folder to see this view" |
| loading | A `sand` spinner |
| off | "Notes is turned off" and **Open Mods settings** |
| missing | "The mod me.notes isn't installed" and **Open Mods settings** |
| crashed or stopped | A `rose` alert icon, "Notes stopped: <first line of the reason>", the rest folded under a `text_xs` toggle, "Last N lines of its log" (mono, on `surface`), then **Restart** (primary) and **Show log** |
| failed | A `rose` alert icon, the reason's first line ("Notes can't start" without one) and **Open Mods settings** |
| needs consent | A `sand` shield, the reason ("Notes needs your agreement again" without one) and **Open Mods settings** |
| Coqo can't reach it | "Coqo can't show this view: <why>" |

![A crashed mod's tab, unfolded, dark](screenshots/mods-crashed-dark.png)
![The same, light](screenshots/mods-crashed-light.png)

**Open Mods settings** (and a mod's `open_settings` action) opens Settings → Mods scrolled to the mod's card. A failed `view/event` (the mod isn't running, didn't answer in time, or answered an error) is one muted line at the foot of the view, never a dialog. An action Coqo refuses (a path outside the workspace, a URL that isn't http or https, another mod's tab or command) does nothing; it is logged and said in the workbench's notice line, "Notes: …".

The log tab (`mod-log`, "Notes log", `file-text`) is the mod's log, mono at `text_sm` on `ground`: 20 px lines, the source (`coqo`, `stderr`, `stdout`, `mod`) in a 48 px `text_subtle` column, errors in `rose`, warnings in `sand`, Coqo's own lines in `text_muted`, debug in `text_subtle`. It keeps the last 2,000 lines and stays at the bottom unless scrolled up. **Show log** and **Restart** are also in the ⋯ menu of the mod's card in Settings → Mods.

### Status items

Issue #934. A mod's status item (`mod:<id>:<item>`, at `100 + order`, after Coqo's own items at its end of the status bar) is drawn like Coqo's own: one line at the status bar's `text_xs`, an optional 12 px icon (the manifest's icon names; an unknown one draws none), the text at most 260 px wide and cut with an ellipsis, the tooltip (or the whole text) on hover. The tone colours the text and the icon: `ok` sage, `warn` sand, `error` rose, `info` blue, `muted` `text_subtle`; `default` keeps the status bar's `text_muted`. An item with an `onClick` has a pointer cursor and turns `text` on hover. The tooltip says whose it is first (#1023): "Mod · <name>", then the mod's tooltip (or the whole text), then, for an `open_url` click, "Opens <url>". A view's button or row whose click is an `open_url` has the same last line in its tooltip. An item the mod hasn't set draws nothing. Issue #1000: a mod can set an item for one workspace; a window shows its own workspace's value when there is one (else the global one), so two windows can show different text, and a workspace's `""` hides the item in its windows only.

![A mod's status items at both ends of the status bar, dark](screenshots/mods-status-items-dark.png)
![The same, light](screenshots/mods-status-items-light.png)

## Proposed edits

Issue #939. An edit a mod proposes (`edits.propose`) opens in a `mod-proposal` tab (`crates/coqo/src/mods/proposal.rs`, icon `file-pen`): the shared diff view, old side the file as it is now, new side the proposal ("working tree → proposal"), titled "<Mod name>: <title>", with **Reject** (raised) and **Accept** (primary) at the right of the header card. A file that changed since the proposal has a `sand` "changed" badge in the file list, and the summary counts them. Nothing is written until **Accept**.

![A proposal in review, dark](screenshots/mods-proposal-review-dark.png)
![The same, light](screenshots/mods-proposal-review-light.png)

Once resolved, the tab shows a centred closed state instead of the diff: the title (semibold), an icon, one line (full text in a tooltip) and, for a stale one, the files that changed (mono, `text_xs`, on `surface`).

| State | Icon | Line |
|---|---|---|
| accepted | `check`, `sage` | "Accepted. Its change to 2 files is written." |
| rejected | `x`, `text_subtle` | "Rejected. Nothing was written." |
| stale | `circle-alert`, `sand` | "Nothing was written: a file changed since the proposal." and the files |
| withdrawn | `undo`, `text_subtle` | "Tickets withdrew it. Nothing was written." |
| gone | `circle-alert`, `text_subtle` | "This proposal is gone: Coqo restarted since it was made." |

![A stale proposal, dark](screenshots/mods-proposal-stale-dark.png)
![The same, light](screenshots/mods-proposal-stale-light.png)

## The consent dialog

Settings → Mods shows it on install (from a local folder), on the first switch-on and from **Review** (`needs_consent`) (#929; the page itself is in [settings.md](settings.md)). A popup card, 560 px wide, over a 45 % black scrim that swallows the mouse; it scrolls when taller than the window.

- Title "Turn on <name>?", then the id and version and the source line (`text_xs`, `text_subtle`).
- **It runs**: the command verbatim in the mono font on `ground` (an argument that is empty or has a space or a quote is quoted, with `\` and `"` escaped inside; a control, bidi or invisible character, which the manifest refuses, would show as `\u{202e}`), then "in <folder>"; below it the sentence "Runs as you. It can read and change your files and use the network like any program you start. Coqo only limits what it asks Coqo for."
- **It can change**: the write permissions as sand chips, then one line each ("alerts: Raise alerts in Coqo and in system notifications."). The group is left out when there are none.
- **It can read**: neutral chips ("Nothing from Coqo." when none).
- **It says it uses**: network hosts, programs and files, as declared chips.
- **It asks you for**: the mod's own settings by title, a secret marked "(kept in your keychain)" (#944). Left out when it has none.
- **It adds**: tabs, side menu panes, commands, status items, and each **tool for agents** by name and description.
- **Cancel** and **Turn on** (primary). Turn on sends the hash the dialog showed (`mods/enable`, or `mods/install` with `enable`). If the manifest changed since (`MOD_CONSENT_MISMATCH`) the dialog loads again and says so in a rose box; any other failure is shown there too.

![The consent dialog, dark](screenshots/mods-settings-consent-dark.png)
![The consent dialog, light](screenshots/mods-settings-consent-light.png)

## A mod's own settings

A mod's declared settings (#944, ADR 0055 "Mod settings") open under its card, from the overflow menu's **Settings** or the card's **Needs setup** row, one mod at a time. The code is `crates/coqo/src/settings/mods_settings.rs`.

- **Needs setup**: while a required setting has no value, a row on the card with a sand `circle-alert`, "Needs setup" in `text_sm` sand (the missing titles in its tooltip) and **Set up** (primary), which opens the section. Gone once they are all set.
- **The section**: a `panel` block, radius 10, 14 × 6 px padding, inside the card under its other rows. A "SETTINGS" label (`text_label`, semibold, `text_subtle`) with **Done** at the right, then one row per setting as on the settings page: the title (`text`) with a sand "Required" (`text_xs`) while it is missing, the description in `text_sm` `text_muted`, and the control at the right, with **Reset** (`text_xs`, `text_subtle`) when a value with a default is set.
- **Controls**: the settings page's switch (boolean), segmented choice (select, options capitalised), and 260 px `ground` text field (string, number), whose placeholder is the manifest's `placeholder` or "Default: 25". The text is saved on Enter or when the typing pauses; empty goes back to the default. A refused value keeps the text and shows the daemon's reason under the row, `text_xs` rose.
- **Secret**: "Not set" (`text_subtle`) with **Set…** (primary), or a sage check and "Set" (`text_muted`, tooltip "Kept in your keychain") with **Replace…** and **Remove**. Set… and Replace… swap in a 220 px masked field ("Paste it here", focused) with **Save** and **Cancel**; the field empties itself as it sends. The value is never shown.

![A Jira-like mod's settings with the host and token set, dark](screenshots/mods-own-settings-dark.png)
![The same, light](screenshots/mods-own-settings-light.png)

## The update dialog

**Update…** on a card that is behind upstream (after **Review changes**) and **Roll back to a1b2c3d** in the card's `⋯` menu open it (#933). The same popup card as the consent dialog, 580 px wide, scrolling when taller than the window.

- Title "Update <name>?" or "Roll back <name>?", then the commit on `ground`: "To 9f8e7d6 · 4 Dec · <subject>" (the full SHA and subject in its tooltip), and under it "from a1b2c3d · 0.3.0 → 0.4.0 · 12 commits on main" (`text_xs`, `text_subtle`). "Same repository as when you installed it." when github.com confirmed it.
- Warnings in sand with an alert icon: a moved tag, rewritten history, a commit that isn't a step forward, a repository GitHub didn't confirm.
- **What it runs and may do**: one row per change, tinted by its sign: `+` (sage), `−` (rose, muted text), `~` (sand) in mono, then what it is (Runs, Permission, Network, Starts, Files, Tool for agents) and the item; a write permission's name is sand. "Unchanged: the same command, permissions and tools you agreed to." when nothing changed.
- **Tabs, panes, commands and settings**: the same rows for what it adds and drops, a setting by its title.
- **What you agree to**, only when consent is needed: the consent dialog's command, folder, sentence and chips for the new manifest.
- **Review changes** (or the range and **Copy**) on the left; **Cancel** and the primary **Update**, **Update and agree**, **Roll back** or **Roll back and agree** on the right. A manifest with errors shows them in a rose box and has no primary button.

![The update dialog with a permission change, dark](screenshots/mods-update-consent-dark.png)
![The update dialog with a permission change, light](screenshots/mods-update-consent-light.png)
![The update dialog without consent changes, dark](screenshots/mods-update-dark.png)
![The update dialog without consent changes, light](screenshots/mods-update-light.png)

## Browse

Settings → Mods → **Browse** (#936; the page is in [settings.md](settings.md)) lists GitHub repositories with the topic `coqo-mods`, found through the daemon. It replaces the mod cards in the page until **Close**.

- A search field ("Search mods on GitHub", 400 ms after the last keystroke), and **Close**.
- One muted line above the results, always: "Mods are made by their authors. Coqo doesn't review them. Look at the code before you install one."
- One compact row per repository on `surface`: the name in semibold, an **Archived** badge (sand), **Installed · a1b2c3d** (green), the description cut to one line, `★ 1.2k`, "pushed 3 days ago" (`text_xs`, `text_subtle`), **Open on GitHub** and **Install…** (primary). The row's tooltip has the description whole, the stars and the default branch.
- **More** under the last row while there are more.
- GitHub's search limit is a rose box, not an error: "GitHub's search limit was reached. Try again in 40 s." and, when no GitHub account is signed in, "Signing in to GitHub in Code hosts raises the limit." Empty: "No repositories with the coqo-mods topic match." A failed search shows its reason in a rose box.

![Browse, dark](screenshots/mods-browse-dark.png)
![Browse, light](screenshots/mods-browse-light.png)
![Browse rate limited, dark](screenshots/mods-browse-limit-dark.png)
![Browse rate limited, light](screenshots/mods-browse-limit-light.png)
