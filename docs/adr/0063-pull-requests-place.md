# 63. Pull requests is a place of the window, not a tab of a workspace

- **Status:** Accepted
- **Date:** 2026-12-12
- **Issue:** #1231 (epic #1229); Agents and Settings joined as places in #1358
- **Amends:** [0004](0004-workbench-layout.md) (the layout belongs to the workspace), [0039](0039-githost.md) (the inbox and PR view are tabs)
- **Supersedes:** board 5's list and view side by side as the PR view's default place (see "Its tabs")

## Context

Until now the rail's pull-request button opened the PR inbox as a tab in the dock of the workspace the window showed, and every PR view was one more tab there (ADR 0039). Pull requests are account-wide (any repository, cloned or not), so they got mixed with one worktree's files and chats, were saved in that worktree's layout, and vanished when the window switched worktree. Colleagues trying Coqo read this as tabs that disappear.

The worktree strip (#1230) now says which worktree the window shows. The maintainer decided (2026-12-12) that Pull requests becomes a place of its own. A first version put it on the strip as an item after a project's worktrees, with a close cross. The maintainer then decided the same day that it takes over the window the way Home does (ADR 0057) instead, and that its rail button moves up to Home as its pair.

## Decision

### What the window shows

A window shows its workspace, or the **Pull requests place**. `Workspaces` (the per-window model every piece of chrome already reads) keeps both: the current workspace, and `pull_requests: bool`, whether the window shows the place.

The workspace stays current while the place is shown. Its dock is kept as it is (not saved and rebuilt), so going back is instant and nothing of the worktree is lost or reloaded. Agents, the editor context and the questions keep following that workspace.

### It takes over the window, as Home does

While the place is shown:

- **The strip** says only **Pull requests**: the pull-request glyph, the name and the count of review requests (a `sand` badge, as the rail's button), in the place where Home's row says "Home". It has no project name, worktree pills, chevron, plus or cross.
- **The rail** lights the pull-request button and no project tile, as it lights Home and nothing else while the window shows Home.
- **The sidebar** is not drawn, and the place's dock fills the row.

While a worktree is shown, the strip has no Pull requests item at all.

### The rail's top

The pull-request button is in the rail's fixed top: Home, then Pull requests, then the hairline over the scrolling project list. It has Home's size and shape (a 30 px tile, a 16 px glyph), so the two read as a pair. Like Home, it is not a project: it has no `Ctrl/Cmd+1..9`, no drag and no project menu. The fixed bottom keeps the sidebar button, Agents, the bell and Settings.

### Who owns the place's dock

The `Shell` holds a second `Dock` for the place while the window shows it. It saves the dock and drops it when the window leaves, and rebuilds it from the saved layout when the place is shown again. It is built like the workspace's dock: the window's controls at the end of its top-right strip (`corner_items`), splits, tab groups, drag and the palette as in any dock. Its empty state offers the inbox.

Keeping it while hidden was weighed against the one-window rule. A hidden dock in one window would either save over the layout another window shows, or make that other window jump forward with nothing on it saying it holds the place.

### Its tabs

A PR view opens as a tab in the inbox's tab group, after the tabs there, and in front. The Pull requests place's board (Strip-PR) draws Inbox and the PR tabs in one strip, and the maintainer asked that the place hold only their tabs. A new one goes into the group of the PR views already open (`pr_view::open`), so one the user moved elsewhere draws the next ones after it; with neither open, into the active group.

This supersedes board 5's default of the view in a split to the right of the list (ADR 0039 and #106). There the inbox shared the worktree's dock, and the split kept it beside the view. In a place of their own the inbox is one tab away. A split stays the user's choice, by dragging a tab or the split button, as in any dock, and is saved with the place's layout.

### Its layout is the user's

The place's layout is saved under the key `pull-requests` (`layout::PULL_REQUESTS_KEY`) in the UI's data dir, as `layouts/pull-requests.json`, beside the no-workspace `default.json`. `DaemonLayoutStore` treats it as a local key, as it does the window's no-workspace key. The daemon's layout storage is the workspace's state document (`workspace/setState`, ADR 0004 and #140), and it has no user-level state route. Adding one would grow the protocol for a single document the daemon never reads, and the UI data dir already holds the user's own UI state (the no-workspace layout, the pinned worktrees).

The layout is saved:

- with the workspace's layout: 300 ms after a change, on window close and on quit;
- at once when the place is shown or left.

It is loaded whenever the place is shown, so it survives a worktree switch and a UI restart.

The place is restored as a workspace is. The layout carries whether the window showed the place (`WorkbenchLayout::place_shown`; a workspace's layout never sets it, and a build without the field ignores it). A window that starts while no other shows the place shows it again if it was shown, with the keyboard in its dock.

The workspace the window restores or reopens behind it doesn't take the window: the last one or a reopen after a reconnect. One the user opens does, and a folder given at start (`coqo <folder>`) is one (see "Going back to a project"). There is no "on the strip but not shown" state to restore. Not shown at quit, the window starts on its workspace, and the place's tabs come back on the first click.

### How routing picks it

- **Into the place:** everything that opens the inbox or a PR view goes through `Shell::with_place`:
  - the rail button and `inbox.show` (`ShowInbox`);
  - `pr_view::OpenChangeRequest` and an inbox row;
  - a pull request's alert (`AlertTarget::ChangeRequest`), handled before any workspace switch, since the alert is account-wide;
  - the Git pane's "Create pull request" result.

  `Shell::show_inbox` and `Shell::open_change_request` no longer touch the workspace's dock.
- **Out of the place, when the user asks:** anything of a worktree opens in the workspace's dock as before, and a tab the user shows there shows the workspace again.
  - The dock emits `DockEvent::TabShown { tab, background }` whenever a tab is opened or brought forward through its API, also one already in front. The shell answers one with `background: false` on the workspace's dock with `Workspaces::show_workspace`.
  - So all of these show the workspace: a chat a PR's walkthrough or review starts, a file from the palette or a chat's tool row, an alert of a chat, a terminal, the agents overview, Settings. The place never holds a chat or a file.
  - The rail's sidebar button and a sidebar pane do the same: they go back to the window's workspace, with the sidebar open.
- **Never because of something the user did not do:** a tab shown in the background still opens in the workspace's dock, where the user finds it on going back. The window stays on the PR the user reads, and the keyboard stays in the place.
  - The opener says which kind of open it is, not the dock event: `Dock::set_background(true)` around the open marks what it shows `background: true`.
  - Every path that opens or brings forward a tab in the workspace's dock was audited (2026-12-12). All of them are a click, a key, an action, a palette command, or the async end of one (a chat the user started, a reopened chat, a terminal the user's chat hands off to), with one exception.
  - The exception is an agent's `editor/reveal`, which `RevealHub` routes to `Shell::reveal`. That one is marked, and while the place is shown it gives the keyboard back to where it was.
  - Chats an agent or the daemon starts don't open tabs (they go to the sidebar's chat list). A question an agent starts waiting for only shows its popover in a file tab already in front.
  - A new path that opens tabs without the user must mark itself the same way.
- **Going back to a project:** as leaving Home does.
  - A click on any project's rail tile, `Ctrl/Cmd+1..9`, the Home button and the palette's switch commands leave the place, and show that project's most recently opened worktree (or Home). This includes the project the window had: the rule that a click on the window's own project does nothing doesn't apply while no project is shown.
  - A workspace the user opens (`Workspaces::switch_to` and `Workspaces::open_path`: Open worktree, Open project, clone, the folder picker) shows that workspace once it opens. Any other workspace replacing the window's does too.
  - The window's restore at start and a reopen of the same workspace after a reconnect keep what the window showed.

### Old layouts

A workspace layout saved before this change may hold inbox and PR view tabs. When one loads (a window opens or switches to the workspace, or the no-workspace layout loads), those tabs are taken out of it before the dock is built. They are added to the place with `Dock::open_saved_tab`, which builds them from their saved state unless a tab with the same kind and key is open there already; that one is kept instead.

If a window shows the place, they go into its dock. Otherwise they go into the saved layout, through a dock made for that and dropped, which doesn't show the place. Both layouts are saved, so nothing is shown twice and nothing is lost.

### Several windows

The place is in at most one window, as a workspace is. `Workspaces::window_with_pull_requests` finds the window that shows it. Opening it from another window (its rail button, an alert, a row of an inbox elsewhere) focuses that window and acts there, and an old layout's tabs go to that window's place.

This keeps one live copy of the user's layout, so two windows never save over each other's tabs. It matches how the workbench already treats a workspace another window shows (docs/design/workbench.md, "Windows"). A second inbox in a second window would add nothing: it is the same account-wide list.

### The status bar

While the place is shown, the items that describe the workspace (`branch`, `problems`, `intellisense`, `nav-source`) are left out, as in a window with no workspace. The rest stay: the shortcut suggestion, language servers' memory, the update, mod items.

### Agents and Settings are places too (#1358)

The maintainer asked (dogfood, 2026-12-14) that the agents overview and Settings stop opening "in a random worktree": each opened as a tab in whatever worktree the window showed, was saved in that worktree's layout, and mixed account-wide things with one worktree's files and chats, as the inbox did before this ADR. Each now opens in its own view with no tabs.

- **The model.** `Workspaces` keeps one `place: Option<WindowPlace>` (`PullRequests`, `Agents`, `Settings`) in place of `pull_requests: bool`. `shows_pull_requests` stays, `shows_place` is any of them. Everything above that said "while Pull requests is shown" about the strip, the rail, the sidebar, the status bar and the way back holds for all three: the strip names the place (the four-squares glyph and **Agents**, the gear and **Settings**), the rail lights the place's button (the Agents and Settings buttons at the bottom, as the pull-request button) and no project, the sidebar is not drawn, the workspace's status items are left out, and a project on the rail, `Ctrl/Cmd+1..9`, Home, the palette's switch commands, the sidebar button, a sidebar pane or a tab the user opens in the workspace's dock (an agent's chat, a question's file, a walkthrough) shows the worktree again.
- **No tabs.** The place is one panel that fills the row, as a lone tab group would: a header row with the place's name and the window's controls (the Commands button and the top bar's slot items, as at the end of the dock's top-right strip), then the view. There is no tab strip, no split and no plus.
- **One per window, not one at a time.** Unlike Pull requests, Agents and Settings have no layout and nothing saved, so two windows can each show their own. The shell builds the view the first time the window shows the place and keeps it while the window shows something else, so it comes back as the user left it (the Settings page and its scroll, the overview's filter). The pending edits of a Settings field still save on their pause.
- **Not saved, not restored.** Neither is written into any layout. A window starts on its workspace (or Pull requests); the place comes back with its rail button or key.
- **Routing.** Everything that showed the tab shows the place: the rail buttons, `agents.show` and `settings.open` with their keys, the palette's Settings rows, `OpenSettingsAt` (deep links to a page: Code hosts from the inbox and a PR view, Keyboard shortcuts, Themes, About, a mod's `open_settings`). `Shell::show_agents` and `Shell::show_settings(section)` are the entry points.
- **Old layouts.** A layout saved while they were tabs holds tabs of kind `agents` and `settings`. They are dropped when the layout loads (`shell::take_place_tabs`), with no migration: they carried no state.

## Consequences

- **The window's dock:** it is no longer always the workspace's. `Shell::dock()` and `Shell::dock_of` stay the workspace's (where chats and files open); `Shell::place_dock` gives the place's, while shown, and `Shell::shown_dock` the one drawn.
- **The rail's pull-request button:** it moved from the core buttons at the bottom to under Home. It is lit while the place is shown, no longer while an inbox tab is in front. The daemon's faster inbox polling (`inbox/focus`) follows the inbox tab in front of a group of the place while it is shown.
- **The inbox tab** is titled **Inbox**; the strip says "Pull requests".
- **A PR view shown again is rebuilt** from its saved state, so it reads its data again, after the window left the place.
- **An agent's `editor/reveal`:** while the user reads a pull request, it opens its file in the workspace's dock and leaves the window on the pull request. Outside the place it opens and takes the keyboard as before.
- **New fields:** `WorkbenchLayout` has an optional `place_shown` field, and `DockEvent::TabShown` carries `background`.
- **Agents and Settings (#1358):** `AgentsView` and `SettingsPage` are views, no longer tab items, and their tab kinds are no longer registered. `Shell::agents_view` and `Shell::settings_view` give them once shown; `Shell::agents_shown` and `Shell::settings_shown` say whether the window shows them.
