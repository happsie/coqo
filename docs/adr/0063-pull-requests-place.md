# 63. Pull requests is a place of the window, not a tab of a workspace

- **Status:** Accepted
- **Date:** 2026-12-12
- **Issue:** #1231 (epic #1229)
- **Amends:** [0004](0004-workbench-layout.md) (the layout belongs to the workspace), [0039](0039-githost.md) (the inbox and PR view are tabs)
- **Supersedes:** board 5's list and view side by side as the PR view's default place (see "Its tabs")

## Context

Until now the rail's pull-request button opened the PR inbox as a tab in the dock of the workspace the window showed, and every PR view was one more tab there (ADR 0039). Pull requests are account-wide (any repository, cloned or not), so they got mixed with one worktree's files and chats, were saved in that worktree's layout, and vanished when the window switched worktree. Colleagues trying Coqo read this as tabs that disappear.

The worktree strip (#1230) now says which worktree the window shows. The maintainer decided (2026-12-12) that Pull requests becomes a place of its own on that strip, after the worktrees: the rail button stays (icon, count, lit while shown), and while it is shown the sidebar is not drawn and one dock fills the row.

## Decision

### What the window shows

A window shows its workspace, or the **Pull requests place**. `Workspaces` (the per-window model every piece of chrome already reads) keeps both: the current workspace, and `pull_requests: PullRequests`:

- `Closed`: not on the strip;
- `Open`: on the strip, the window shows its workspace;
- `Shown`: on the strip and shown.

The workspace stays current while the place is shown. Its dock is kept as it is (not saved and rebuilt), so going back is instant and nothing of the worktree is lost or reloaded. Agents, the editor context and the questions keep following that workspace.

### Who owns the place's dock

The `Shell` holds a second `Dock` for the place while it is on the window's strip (`Open` or `Shown`), and drops it (after saving) when the cross closes it. It is built like the workspace's dock: the window's controls at the end of its top-right strip (`corner_items`), splits, tab groups, drag and the palette as in any dock. Its empty state offers the inbox.

### Its tabs

A PR view opens as a tab in the inbox's tab group, after the tabs there, and in front: the Pull requests place's board (Strip-PR) draws Inbox and the PR tabs in one strip, and the maintainer asked that the place hold only their tabs. A new one goes into the group of the PR views already open (`pr_view::open`), so one the user moved elsewhere draws the next ones after it; with neither open, into the active group. This supersedes board 5's default of the view in a split to the right of the list (ADR 0039 and #106): there the inbox shared the worktree's dock and the split kept it beside the view; in a place of their own the inbox is one tab away. A split stays the user's choice, by dragging a tab or the split button, as in any dock, and is saved with the place's layout.

### Its layout is the user's

The place's layout is saved under the key `pull-requests` (`layout::PULL_REQUESTS_KEY`) in the UI's data dir, `layouts/pull-requests.json`, beside the no-workspace `default.json`. `DaemonLayoutStore` treats it as a local key, as it does the window's no-workspace key: the daemon's layout storage is the workspace's state document (`workspace/setState`, ADR 0004 and #140), and there is no user-level state route. Adding one would grow the protocol for a single document the daemon never reads; the UI data dir already holds the user's own UI state (the no-workspace layout, the pinned worktrees). It is saved with the workspace's layout (300 ms after a change, on window close and on quit), and at once when the place comes onto the strip, is shown, goes behind the workspace or is closed; it is loaded when the place comes onto a strip, so it survives a worktree switch and a UI restart.

The place is restored as a workspace is: the layout carries where the place stood (`WorkbenchLayout::place`, `open` or `shown`, absent when closed; a workspace's layout never has it, and a build without the field ignores it). A window that starts while no other has the place puts it back on its strip, and shows it if it was shown, with the keyboard in its dock. The workspace the window restores or reopens behind it (the last one, a reconnect, a folder given at start) doesn't take the window; one the user opens does (see "Another workspace"). A place closed at quit stays closed, and its tabs come back on the first click.

### How routing picks it

- **Into the place:** everything that opens the inbox or a PR view goes through `Shell::with_place`: the rail button and `inbox.show` (`ShowInbox`), `pr_view::OpenChangeRequest`, an inbox row, a pull request's alert (`AlertTarget::ChangeRequest`, before any workspace switch, since the alert is account-wide), and the Git pane's "Create pull request" result. `Shell::show_inbox` and `Shell::open_change_request` no longer touch the workspace's dock.
- **Out of the place, when the user asks:** anything of a worktree opens in the workspace's dock as before, and a tab the user shows there shows the workspace again. The dock emits `DockEvent::TabShown { tab, background }` whenever a tab is opened or brought forward through its API (also one already in front); the shell answers one with `background: false` on the workspace's dock with `Workspaces::show_workspace`. So a chat a PR's walkthrough or review starts, a file from the palette or a chat's tool row, an alert of a chat, a terminal, the agents overview or Settings all show the workspace, and the place never holds a chat or a file. Showing a sidebar pane, the rail's sidebar button, a click on the window's own project tile or its worktree pill do the same.
- **Never because of something the user did not do:** a tab shown in the background still opens in the workspace's dock, where the user finds it on going back, but the window stays on the PR the user reads and the keyboard stays in the place. The opener says which it is, where it is known, not the dock event: `Dock::set_background(true)` around the open marks what it shows `background: true`. Every path that opens or brings forward a tab in the workspace's dock was audited (2026-12-12); they are a click, a key, an action, a palette command or the async end of one (a chat the user started, a reopened chat, a terminal the user's chat hands off to), except one: an agent's `editor/reveal`, which `RevealHub` routes to `Shell::reveal`. That one is marked, and, while the place is shown, gives the keyboard back to where it was. Chats an agent or the daemon starts don't open tabs (they go to the sidebar's chat list), and a question an agent starts waiting for only shows its popover in a file tab already in front. A new path that opens tabs without the user marks itself the same way.
- **Another workspace:** a workspace the user opens (`Workspaces::switch_to` and `Workspaces::open_path`: Open worktree, Open project, clone, the rail, the strip, the list, the folder picker) shows that workspace once it opens; the place stays on the strip (`Open`), one click away. Any other workspace replacing the window's does too. The window's restore at start and a reopen of the same workspace after a reconnect keep what the window showed.
- **No workspace:** a window with no workspace can show the place; the strip then has "No workspace open", the divider and the item.

### Old layouts

A workspace layout saved before this change may hold inbox and PR view tabs. When one loads (a window opens or switches to the workspace, or the no-workspace layout loads), those tabs are taken out of it before the dock is built and handed to the place with `Dock::open_saved_tab`: built from their saved state, unless a tab with the same kind and key is open there already, which is kept instead. The place comes onto the strip (`Open`, not shown) if it was closed, and both layouts are saved, so nothing is shown twice and nothing is lost.

### Several windows

The place is in at most one window, as a workspace is. `Workspaces::window_with_pull_requests` finds the window that has it on its strip; opening it from another window (its rail button, an alert, a row of an inbox elsewhere) focuses that window and shows it there, and an old layout's tabs go to that window's place. This keeps one live copy of the user's layout, so two windows never save over each other's tabs, and it matches how the workbench already treats a workspace another window shows (docs/design/workbench.md, "Windows"). A second inbox in a second window would add nothing: it is the same account-wide list.

### The status bar

While the place is shown the items that describe the workspace (`branch`, `problems`, `intellisense`, `nav-source`) are left out, as in a window with no workspace; the rest (the shortcut suggestion, language servers' memory, the update, mod items) stay.

## Consequences

- A window's dock is no longer always the workspace's. `Shell::dock()` and `Shell::dock_of` stay the workspace's (where chats and files open); `Shell::place_dock` and `Shell::shown_dock` give the place's and the drawn one.
- The rail's pull-request button is lit while the place is shown (no longer while an inbox tab is in front); the daemon's faster inbox polling (`inbox/focus`) follows the inbox tab in front of a group of the place while it is shown.
- The inbox tab is titled **Inbox**: the strip item says "Pull requests".
- An agent's `editor/reveal` while the user reads a pull request opens its file in the workspace's dock and leaves the window on the pull request. Outside the place it opens and takes the keyboard as before.
- `WorkbenchLayout` has an optional `place` field; `DockEvent::TabShown` carries `background`.
