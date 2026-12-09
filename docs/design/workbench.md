# Workbench layout

How the workbench window (design board 1) is arranged and how code adds to it. The engine is `coqo_ui::dock` ([ADR 0004](../adr/0004-workbench-layout.md)); the window is `crates/coqo/src/shell.rs`.

![Tab groups split right and down](screenshots/shell-split-dark.png)

## Regions

- **Top bar** (slim, 32 px, [declutter.md](declutter.md)): "No workspace open" (`text_subtle`) when the window has no workspace (the sidebar's header names a workspace otherwise), then the `TopBarStart` slot, the command search (26 px; a click or `Ctrl K` opens the command palette under it, see [palette.md](palette.md)), and the `TopBarEnd` slot: the bolt (a 26 px icon button) and the `coqod` control. Connected, `coqod` is a sage dot with a halo and nothing else, "coqod · connected" in its tooltip; a click opens a menu (a `coqo_ui::popup::popup`) with **Restart coqod** and **Stop coqod**. Every other state keeps its pill and words: a grey dot and "coqod · connecting", a rose dot, "coqod · not connected" and **Retry**, a grey dot, "coqod · stopped" and **Start coqod** after **Stop coqod**.
- **Workspace rail:** 44 px. One 36 px tile per project (a repository with all its worktrees, or a folder in no repository) with its initials or the icon it was given, in its colour if it has one (the window's own lit in sage, or in its colour), then the dashed **+** that opens a folder. See [Workspace rail](#workspace-rail) below.
- **Sidebar header:** two rows. The first, 28 px and full width, names the workspace: the worktree switcher in a git repository (see [Worktree switcher](#worktree-switcher) below), **Home** in the Home window, or a folder's icon and name for a folder in no repository; the sidebar's close cross ends it. The pane tab strip is the row under it (it never shares the first row: mods add panes).
- **Sidebar panel:** `panel_raised`, 250 px by default (wider, up to 340 px, when the tab strip needs it to show every one of Coqo's own tabs whole: titles are measured), 180 to 520 px by dragging the gap to its right. A width the user dragged to is kept as it is. **Pane tabs are icons** (#1164): Files (folder), Search, Questions (the gutter's diamond) and Git (branch), each with its title in a tooltip the Git tab with its `sand` count of changed files, and the Questions tab with its `sand` count of open questions: the agents' and mods' questions still open in the window's workspace (`WorkspaceQuestions::open_count`; notes and the user's own threads are not counted), live as they are asked, answered or dismissed, and none at zero. One colour: the pane marks a blocking question with words, not a colour. A pane registered without an icon (`SidebarPane::with_icon`; a mod's) shows its title. Titles never shorten: the panes that do not fit the strip (mod panes first, from the end; the active pane always keeps its tab) move into a **More** dropdown at its end, which floats over the content, each item with its full title in a tooltip, and widening the sidebar brings them back out (#1012). The CHATS list of the workspace's agent sessions stays at the bottom ([chat.md](chat.md)): one 28 px line per chat (state dot, title, and on the right its progress, "2 of 5", or the state that needs the user, "blocked", or the agent's status cut short), the title and the whole status line in the row's tooltip; × on hover and on the open chat's row, double-click renames. It takes the height its rows need until its top edge is dragged (at least 60 px, leaving the pane above 160 px); then it keeps that height, scrolls inside it, and the height is saved with the layout.
- **Main tab area (the dock):** tab groups in splits. Each group is its own floating `panel` with a tab strip and a split button; groups are 10 px (`gap`) apart.
- **Status bar:** the `StatusBarStart` and `StatusBarEnd` slots, 20 px high whatever they hold. Items are short (#1164): the branch with its ahead and behind counts; problems as a dot and the count ("3 problems" in the tooltip), the dot alone for none; language servers' memory as a chip icon and the size ("1.4 GB language servers" in the tooltip). The git menu and the update popover open from their items as before. **Shortcut suggestion** (`commands::hint`, first in `StatusBarEnd`): after a click on something whose command has keys, the command's title and its first keys in a key cap (`surface_strong` ground, `text`, the mono font), for 10 seconds or until the next one. A shortcut, or a palette row picked with Enter, suggests nothing. It is the title and the keys as data, not an instruction, and `appearance.suggest_shortcuts` (on by default) turns it off. It took the place of the agents count; the rail's Agents button opens the overview. A click handler reports what it ran with `hint::clicked(id, …)` or `hint::dispatched(&action, …)`; the palette does it for every command picked with the mouse.

## Behaviour

- **Split:** the split button (right; shift-click for down), `Ctrl \` (right) and `Ctrl Alt \` (down) duplicate the active tab into a new group beside it. An empty group splits off a Welcome tab.
- **Drag a tab:** onto another tab to insert before it, onto a tab strip to append, onto the middle of a group to move into it, or onto a group's outer quarter to split off a new group on that side. A blue overlay (`blue` at 10% with a 45% border) previews where it lands.
- **Resize:** drag the gap between two groups. Each group keeps at least 160 px.
- **Other drag edges (#1149):** every resizable panel uses one strip, `coqo_ui::resize::edge`, with the resize cursor, and clamps and saves its width through `crates/coqo/src/resize.rs` (`PanelSize`: in the workspace state, saved 300 ms after the drag settles). Panels with one: the sidebar and the CHATS section (the layout), the dock splits, the diff view's files list (140 to 640 px), the chat's session panel (220 to 720 px), the skeleton review's side panel (160 to 560 px), the walkthrough's steps column (160 to 560 px) and Settings' section list (160 to 420 px). The rail, top bar, status bar, tab strips and popup menus stay fixed.
- **Close:** the × on a hovered tab, middle-click, `Ctrl W` for the tab and `Ctrl Alt W` for the group. An emptied group closes and its split collapses; the last group stays and shows the empty state.
- **Restore:** the layout (sidebar width and pane, splits, sizes, tabs and their saved state) is saved 300 ms after a change, when the window closes and on quit. It belongs to the workspace: the daemon keeps it in the workspace's state (`ui.layout`), and it comes back when any window opens that workspace, also after a UI restart. While `coqod` is unreachable it is written to `$XDG_DATA_HOME/coqo/ui/layouts/<workspace id>.json` instead (`~/Library/Application Support/Coqo/ui/layouts/` on macOS; `COQO_DATA_DIR` overrides the base) and moved into the daemon on the next save after reattaching. A window with no workspace keeps its layout in `default.json`; the first workspace it opens that has no layout of its own takes it over (this is how layouts from before #140 are imported, once).

On macOS, `Cmd` replaces `Ctrl`.

## Groups of tabs

Tabs of one tab group (a pane) can be grouped by hand, as in a browser. The UI calls them **groups**; the code calls them clusters (the data in `crates/ui/src/dock/tree/cluster.rs`, view in `dock/view/clusters.rs`) because *tab group* already means the pane.

![A strip with three groups: Dock (blue, open), PR (rose, open) and an unnamed sand group collapsed to a chip with its tab count](screenshots/tab-groups-dark.png)

- **Chip:** a 26 px pill before the group's tabs: a 10 px dot in the group's colour and the name, if it has one. Fill is the colour at 20%, hairline 55%, text `text`; it brightens to 32% on hover. A collapsed group shows only the chip, with the number of tabs after the name in `text_subtle`.
- **Tabs carry the colour:** every tab of a group has a 2 px rounded underline in the colour, inset 10 px from each side and 1 px above the tab's edge. The selected tab keeps its raised look.
- **Colours** are six theme tokens that read on both panels (`Palette::cluster`): blue, green, sand, peach, rose, lavender. A new group takes the first colour its tab group doesn't use yet.
- **Make one:** right-click a tab. **Add to new group** makes a group of that tab and asks for a name (empty is fine, Esc skips). **Add to group** lists the tab group's other groups (dot and name; an unnamed one reads "Sand group"); the tab joins at the end of that group's run. **Remove from group** puts the tab back after the group's run.
- **Chip:** click collapses or expands. Right-click opens its menu: **Rename...**, a row of the six colours (the current one ringed), **Ungroup** (keeps every tab open) and **Close group** (rose, closes its tabs).
- **Drag:** a tab dropped between two tabs of a group (or on one of them) joins it. Dropped on the chip it joins at the end, also while collapsed. Dropped on an ungrouped tab, in the empty part of the strip or in another tab group it leaves. Activating a tab hidden in a collapsed group expands it; collapsing the group that holds the displayed tab shows its neighbour.
- **Restore:** groups are part of the saved layout (`clusters` in a tab group, `cluster` on a tab; older layouts load without them), including collapsed state.

![The group's menu: rename, colours, ungroup, close](screenshots/tab-groups-chip-menu-dark.png)

![A tab's menu with Add to group open](screenshots/tab-groups-tab-menu-dark.png)

In the light appearance:

![Groups in the light appearance](screenshots/tab-groups-light.png)

## Workspaces and the daemon

The UI attaches to `coqod` on start (`crates/coqo/src/daemon.rs`), spawning it if needed, and reconnects once by itself when the connection drops (then the pill's **Retry**).

**Restart and Stop (#599).** Both send `daemon/shutdown`, which refuses while agents or terminals are busy and lists them; the menu then says what will end ("Restarting will end what is running: …") and offers **Cancel** or **Restart anyway** / **Stop anyway** (`force`). Restart: the connection closes and the UI's one automatic reconnect spawns a new `coqod`; layouts, workspaces and open tabs resync as after any reattach. Stop: the UI does not reconnect, and every window's pill reads "coqod · stopped" with **Start coqod**, which starts a daemon and attaches. Windows of one UI share the connection, so all show it. Another UI process attached to the same daemon sees a plain connection drop and reconnects by itself, which starts a daemon again. `coqo <folder>`, the rail's **+** and `Ctrl O` open a folder with `workspace/open`; `coqo` alone reopens the most recently opened workspace (`crates/coqo/src/workspace.rs`). The Files pane and file tabs are described in [files.md](files.md), chat tabs and the CHATS list in [chat.md](chat.md).

**Attach and reattach (PLAN §4.3).** The rail follows every workspace with a snapshot (`workspace/list`, with its `seq`) and a `workspace/events` subscription from that `seq`. After a daemon restart or a dropped connection it resubscribes from the last `seq` it saw, so what changed meanwhile (a rename, a workspace opened by another client) is replayed exactly once; if the daemon can't resume from there (`RESUME_GAP`), it takes a fresh snapshot. Each window then reopens its workspace, re-fetches its state, and the Files pane lists again (`fs/changes` is live-only); the dock and its tabs stay as they are. `crates/coqo/src/resume.rs` (`Resumable`) does the snapshot + resume for any topic: chat sessions (`sessions/get` + `sessions/updates`) and buffers use it the same way.

**Windows.** **New Window** (`Ctrl Alt N`, `Cmd Alt N` on macOS) opens another workbench window. Windows share one daemon connection; each has its own workspace, dock and Files pane, and every rail shows changes from any window or client as they happen. A workspace is shown in at most one window: opening or switching to one that another window shows focuses that window. Switching a window to another workspace saves the current layout and shows the other workspace's (or the default). Closing the last window quits the UI; `coqod` keeps running under its idle policy.

## Workspace rail

Boards 1 and 6; `crates/coqo/src/shell/rail.rs`.

![The rail with four projects: checkout-service (three worktrees, two waiting and one working), one working, one done, one failed](screenshots/rail-dark.png)

- **Three parts, and sizes (#1163):** the rail is 44 px wide, with 8 px gaps. The top is fixed: Home and its hairline. The middle is the project list (the project tiles, 36 px, radius 11): it takes the height the rail has left and **scrolls inside the rail** when the projects do not fit (wheel and trackpad, no scrollbar). A soft fade (`ground` to clear, 18 px) marks each edge where the list is cut, so it is clear there is more. The bottom is fixed and always whole, in this order: the dashed **+** (a 36 px tile, pinned under the list: it follows the last project while they all fit, and stays put when they scroll, so opening a folder is always one click), then the sidebar, pull-request, agents, bell and settings buttons (30 px, radius 9). The list's scroll area reaches 4 px past the rail on each side and keeps 6 px above and below its tiles, so badges and dots over a tile's corner (badges 15 px, dots 10 px) are never cut.
![Twenty projects in a window 600 px high: the list scrolls, a rose dot on the top fade for a failed project above, a sand dot on the bottom one for a waiting project below; the buttons under the list stay whole](screenshots/rail-many-dark.png)

- **Scrolled list:** the lit project is scrolled into view when the window switches to it (also at start-up, and for `Ctrl/Cmd+1..9`); a scroll by hand is left alone until the lit project changes. Dragging a button near the list's top or bottom edge (28 px) scrolls it. A project out of view that waits for the user or failed cannot show its badge, so the fade at the edge it is past carries a 7 px dot instead: `sand` if any project past that edge waits, else `rose` if one failed. Context menus, the rename card, the colour and icon picker and the tooltips float over the list, so a partly scrolled button still opens them beside it.
- **Home:** above the projects, apart from them by a hairline, a house button shows the Home workspace (the orchestrator chats). It is not a project: not in `Ctrl/Cmd+1..9`, not draggable, no context menu. See [home.md](home.md).

![The Home window: the house button lit, the sidebar headed Home](screenshots/rail-home-dark.png)

- **Projects ([ADR 0028](../adr/0028-worktrees-and-projects.md)):** one button per repository, however many worktrees of it have a workspace; worktrees are grouped by the repository's git common directory (`WorkspaceInfo.project`), so ones made outside Coqo join too. A folder in no repository is a project of its own. The button is named after the main worktree's workspace (so renaming it renames the button), else the repository's folder.
- **Order:** every project, in the order its first workspace was added, so a button and its `Ctrl/Cmd+1..9` stay put while you switch (most-recently-opened order would reshuffle the rail on every switch). A new project goes at the bottom, next to **+**.
- **Drag to reorder** (#193): drag a button up or down. While it is held, the buttons move aside to show where it will land, the button stays there at 35% opacity, and a copy follows the pointer. Dropping it off the rail changes nothing. On a drop the rail moves at once, and `workspace/reorder` stores the order in the daemon (`WorkspaceInfo.railPosition`). Every window's rail and `Ctrl/Cmd+1..9` follow it through `workspace/events`, and it survives restarts. Projects that were never dragged, such as a newly added one, come after the dragged ones, in the order they were added.
- **Button:** the initials of the name (`checkout-service` → `CS`), bold 13 px, in a 36 px tile with an 11 px radius. The window's own workspace has the sage-tinted gradient (`ground` mixed 28 % → 20 % towards `sage`, a 42 % hairline); the others have the `surface_selected` → `surface` gradient. Hovering shows the name and its key, then up to five of the project's busy sessions, across all its worktrees (not idle; waiting ones first, then failed, working and done), each with its status dot, title and the agent's status line (or why it waits) in `text_muted`.
- **Badges** add up every agent session in every worktree of the project (`sessions/list` + `sessions/changes` across all workspaces, `crates/coqo/src/activity.rs`), so background workspaces stay live. Top right: a `sand` count of sessions waiting for you (a question, a permission request, or blocked), else a `rose` **!** when one failed. Bottom right: a pulsing `blue` dot while an agent works, else a `sage` dot when one finished its turn.
- **Switch:** a click or `Ctrl/Cmd+1..9` shows the project's most recently opened worktree in this window (a click on the window's own project does nothing; switch worktrees in the sidebar): the layout of the one you leave is saved and the other's comes back (see Restore above). Agents keep running in the daemon. A workspace another window shows focuses that window instead.
- **Sidebar** (bottom of the rail, above the pull-request button): the `files` icon opens the sidebar when its cross closed it, and closes it when it is open (tooltip "Show sidebar" / "Hide sidebar"; the icon is in `text` while the sidebar is closed).
- **Bell** (bottom of the rail, above settings): the alert center, with an unread count in the colour of the most urgent unread alert. See [alerts.md](alerts.md).
- **Colour and icon** (#1150): a project's button can take a colour and an icon. The colour tints it: unlit, the gradient goes 16 % → 10 % towards the colour with a 40 % hairline and the initials or icon in `text` mixed 70 % towards it; lit (the window's project), it is filled 42 % → 32 % and ringed 85 % in the colour instead of sage, with the glyph in `text`, so the window's own still stands out. On a coloured button the badges get a 2 px ring of `ground`, so a `sand` badge stays apart from a sand button; the drag copy shows the colour and icon too. The icon (a bundled Lucide icon, 18 px) replaces the initials. There are no emoji: GPUI draws text with swash, which can't draw COLRv1 colour fonts, the only colour emoji font on current Fedora and other Linux systems, so an emoji came out blank there. The colours are the tab groups' six (`blue`, `green`, `sand`, `peach`, `rose`, `lavender`; `Palette::cluster`), so they read in every theme. The daemon keeps both on the main worktree's workspace, as the name (`workspace/setAppearance`, `WorkspaceInfo.color` and `.icon`, the colour's name and the icon's Lucide name; a name this build doesn't bundle draws the initials); a project without one (a bare repository) keeps them on each of its worktrees' workspaces. Every window's rail follows through `workspace/events`, and they survive restarts. Home's button never changes.
- **Colour and icon picker:** **Colour and icon…** in the context menu opens a floating card beside the button (it keeps inside the window): `COLOUR`, a row of 22 px swatches (*default*, an outlined grey dot, then the six; the current one ringed in `text`, the name in a tooltip); `ICON`, a grid of 28 px tiles eight to a row, the initials (*none*) first, then 39 icons that suit a project (`Icon::PROJECT`: rocket, zap, sparkles, star, heart, flame, leaf, coffee, brain, globe, cloud, server, database, cpu, terminal, code, braces, file-code, box, puzzle, bug, flask, wrench, git-branch, book, graduation cap, briefcase, cart, phone, gamepad, music, camera, image, palette, message, lock, anchor, house, grid; the current one raised, the name in a tooltip). A pick applies at once and the card stays open; a click outside closes it.

![The colour and icon picker open on a sand project, beside a lit lavender project with a rocket](screenshots/rail-look-dark.png)
- **Context menu** (right-click): **Open in new window** (the most recent worktree; disabled while a window shows it), **Rename…** (the main worktree's workspace, or the folder's; Enter renames for every client, Esc cancels), **Colour and icon…** (above), **Reveal folder** (the main worktree, else the first root, in the platform's file manager), and **Remove from list** (`workspace/remove` for every workspace of the project: the daemon forgets them and their daemon-side data, such as their layouts, but never touches a folder; a window showing one is left with no workspace).

![The rail's context menu](screenshots/rail-menu-dark.png)

## Worktree switcher

Boards 1 and 6's visual language (the boards predate it); `crates/coqo/src/worktrees.rs`, [ADR 0028](../adr/0028-worktrees-and-projects.md). Each worktree of a repository is its own workspace (files, chats, terminals, git state); the switcher moves the window between them, and agents in the others keep running.

![The worktree switcher open on checkout-service's four worktrees, the last a subagent's that the main worktree's chat is working in](screenshots/worktrees-dark.png)

- **Header:** one 28 px raised button across the sidebar's first row: the branch icon, the project's name (semibold), the window's branch (`text_muted`) and, when the folder says something else, the folder (`text_subtle`, at most 120 px), and a chevron. The tooltip has them whole. In a narrow sidebar the branch gets the room (#1164): the project's name gives way first (it shrinks, and drops out of the button when less than 60 px of it would show beside the whole branch and folder; the branch then takes `text`), then the folder, and the branch is cut last. The rail names the project anyway. A wide sidebar shows all three whole.
- **List** (a click on the button, or **Switch worktree** in the palette): `git/worktrees`, so worktrees made with `git worktree add` outside Coqo are there. The rows show as soon as `git worktree list` answers; the change counts fill in after (the counts shown before stay until then), and a switch to another worktree of the same repository keeps the list, so the next open shows it at once. Each row: a sage check on the window's own, the folder (and `main worktree` on the main one), the branch (or `detached at …`), what the worktree's agents do (a `sand` dot for waiting, `rose` failed, `blue` working, `sage` done, as the rail), the changed-file count in a `sand` pill, and a trash button (not on the main worktree, whose row has a tooltip saying it is the main checkout). A locked worktree (Claude Code locks its agents') shows a `text_subtle` lock icon before the trash, with a tooltip "Locked: <reason>"; its trash opens the sand confirmation card with "This worktree is locked: <reason>. An agent may still be using it." ("…is using it right now." when the pid in the reason is alive), **Keep it** and a rose **Remove anyway** (which unlocks, then removes; uncommitted changes still stop it). A click switches the window to that worktree's workspace, opening one on its folder the first time. The popover is 320 px wide. The rows scroll inside the card (at most 360 px, less in a short window), so a long list never leaves the window, and "New worktree…" stays below them. **Order** (#549): pinned worktrees first, then the rest by when their workspace was last opened (every open or switch sets it), ties in the order `git worktree list` gave. A pin icon on each row (`text_subtle`, `blue` when pinned, tooltip "Pin to the top" / "Unpin") pins it; the pins are kept per user in `pinned-worktrees.json` in the UI's data dir.
- **Live** (#359): a worktree made, removed or pruned outside Coqo (an agent's `git worktree add`, Claude Code's `.claude/worktrees/agent-…` for its subagents, another tool) appears in or leaves the open list within about a second, with no reload (`git/changes` reports `worktrees`). Nothing opens and nothing takes focus: it is a row, and a click opens it like any other.
- **Work from another chat** (#359): when a chat's tool calls touch files in another worktree of the project (a subagent of it working in `.claude/worktrees/agent-…`), that row gets a third line, `text_xs` in `text_muted`: a state dot (`blue` working, `sand` waiting, `rose` failed) and "Claude working · from <chat title>", truncated. It goes when the chat's turn ends, or after 30 s without a touch there. No session is made for it: the work is that chat's, so the project's rail button already counts it.
- **New worktree…** (or **New worktree** in the palette): a branch name and a base (the current branch, filled in); `Enter` or **Create** runs `git/addWorktree` (`git worktree add`, in `<repo>-worktrees/<branch>` beside the repository; an existing branch is checked out as it is) and switches the window to the new workspace. git's refusals (a branch checked out elsewhere) show under the list in `rose`.
- **Remove** (the trash): `git/removeWorktree`, never with `--force`. Uncommitted changes stop it with a `sand` warning that says to commit or stash first (and no way round it); commits no other branch has ask for **Remove anyway** (the branch stays, so they are kept). Removing the window's own worktree shows the main one. The workspaces on a removed worktree are forgotten.

## Small windows

Panels stack and scroll, they never paint over each other (#548). A column of cards (the chat's session panel: status, plan, acceptance criteria, walkthroughs, changes, rules) keeps each card at its own height and scrolls as a whole when the tab is shorter; the walkthrough player's nav keeps at least 120 px for the steps and scrolls with the criteria below them. A fixed-width side panel (the skeleton's outline 300 px, the player's nav 320 px, the diff's file list 280 px) gives way in a narrow tab down to 140 to 160 px, so the main content keeps some width. A new panel follows the same rule: no `absolute` positioning for a card in a flow, `min_w_0` on a flex child that holds text, `flex_none` plus a scrolling parent for a card that must not shrink. `walkthrough::tests` renders the session panel and the player at 900x600 and 700x500 and asserts the cards do not overlap or leave the window.

**Folding (#769).** Side panels and tall headers fold away so the code gets the room (`coqo_ui::collapse`):

- **What folds, and when it folds on its own:**
  - The workbench sidebar, in a window narrower than 1100 px. Folded, it is gone and the dock takes its room; the rail's sidebar button (`files` icon, above the pull-request button) opens it again.
  - The diff's file list (diff review and the PR's Files tab), in a view narrower than 760 px.
  - The walkthrough player's step list, in a view narrower than 760 px.
  - The PR view's header, in a tab narrower than 640 px or lower than 620 px. Folded, it is one line: title, state chip, tabs.
  - The walkthrough header, in a tab narrower than 640 px or lower than 480 px. Folded, it is one line: title and progress.
- **The buttons:** the workbench sidebar closes with a flat 22 px cross (`x`, tooltip "Hide sidebar") in its top-right corner, at the end of the header's first row (or at the end of the tab strip when no workspace is open), and the rail's sidebar button opens and closes it. Another side panel folds with the `panel-left-close` button at the right of its title row and unfolds from its slim strip. A header folds with a chevron at its right end. All of these are flat 26 px icon buttons with a tooltip.
- **The user's choice holds** while the room stays on the same side of the threshold. Once the window crosses it, the panel adapts again.
- **Screenshot:** [`pr-view-folded-dark.png`](screenshots/pr-view-folded-dark.png) shows the PR view in a 740x560 tab, with the header and the file list folded (`pr_view_screenshots`).
- **What is remembered:** the sidebar's choice is saved with the layout (`collapsed` in `SidebarLayout`). Showing a pane (Search, a commit draft) unfolds it. The palette's **Toggle sidebar** (`workbench.toggle_sidebar`, no default key) folds and unfolds it.

## Transient popups

Every transient popup (the command palette and file finder, the rail's menus and alert center, the worktree switcher, the status bar's git menu, the update popover, the tree's context menu, the breadcrumb dropdown, the inbox's filter menu, the code-navigation picker and peek, the composer's menus) closes on a mouse-down outside it and when its window loses focus. The outside click is not swallowed: the popup closes in GPUI's capture phase (`on_mouse_down_out` on its card), so the clicked element still gets the click and the focus (a click on a file in the tree closes the search and selects the file). Clicking the control that opened a popup closes it and does not open it again. `Esc` keeps working, and typed but unsubmitted text is dropped, as with `Esc`. The window's focus loss goes through one hook, `coqo_ui::dismiss`: the workbench calls `window_deactivated`, and each popup's owner registers its close with `on_window_deactivated` when it is built. A new popup uses both. Not popups, so they stay open on an outside click: an editor's find and replace bar and every dock or panel the user opened.

Every popup card is built with `coqo_ui::popup::popup(id, cx)`: it is at most the window's height (less an 8 px edge gap; `.max_h(popup::room(used, cx))` narrows it to the room under or over what it hangs from), it scrolls vertically when its content is taller, and it occludes the mouse, so the wheel over it never scrolls what is behind. `coqo_ui::open_window` tracks each window's size for this. In-code cards (questions, walkthrough steps, hover) are not popups: they make room in the editor instead (#524).

## Adding to the workbench

**A tab kind** (editor, chat, diff, …): implement `TabItem` on the view, register a builder so saved tabs come back, and open tabs through the `Dock`.

```rust
impl TabItem for EditorTab {
    fn kind(&self) -> SharedString { "file".into() }
    fn title(&self, cx: &App) -> SharedString { self.file_name() }
    fn key(&self, cx: &App) -> Option<SharedString> { Some(self.path_string()) } // de-duplicates
    fn save(&self, cx: &App) -> serde_json::Value { json!({ "path": self.path }) }
    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> { Some(self.focus.clone()) }
}

register_tab_kind(cx, "file", |state, window, cx| {
    let path = state.get("path")?.as_str()?;
    Some(AnyTab::new(cx.new(|cx| EditorTab::open(path, window, cx))))
});

dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(editor), window, cx));
```

`open_tab_at(tab, TabTarget::Split { group, edge }, …)` opens beside a group, and `TabItem::render_label` replaces the default icon and title (for a file-type letter, or a "needs input" badge). `TabItem::on_close` runs when the user closes the tab or its group, never when the window or app closes, so a tab that owns something outside the UI (a terminal, see [terminal.md](terminal.md)) can end it there and keep it across restarts.

**A sidebar pane** (file tree, git): register a `SidebarPane`. Its builder gets the window's dock, to open tabs.

```rust
SidebarPanes::register(cx, SidebarPane::new("files", "Files", 0, |dock, window, cx| {
    cx.new(|cx| FileTree::new(dock, window, cx)).into()
}));
```

`SidebarPane::with_icon(Icon::…)` shows an icon on the tab in place of its title, which moves to the tooltip; without one the tab shows its title. `SidebarPane::with_badge(|window, cx| …)` adds a badge after the tab's icon or title (the Git tab's count of changed files). It runs on every render of the shell and brings its own leading space. For a badge that updates by itself, return the element of a view kept per window that observes its data.

**A top bar or status bar item:** `Slots::register(cx, Slot::StatusBarStart, "git.branch", 0, |window, cx| …)`. Registering the same id again replaces the item, so a feature replaces the built-in placeholders (`bolt`, `daemon-status`, `problems`, `agents`). The git module registers the status bar's `branch` ([git.md](git.md)).

## Light appearance

![Split tab groups in the light appearance](screenshots/shell-split-light.png)

![The workspace rail in the light appearance](screenshots/rail-light.png)
