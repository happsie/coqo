# 63. Pull requests is a place of the window, not a tab of a workspace

- **Status:** Accepted
- **Date:** 2026-12-12
- **Issue:** #1231 (epic #1229)
- **Amends:** [0004](0004-workbench-layout.md) (the layout belongs to the workspace), [0039](0039-githost.md) (the inbox and PR view are tabs)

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

### Its layout is the user's

The place's layout is saved under the key `pull-requests` (`layout::PULL_REQUESTS_KEY`) in the UI's data dir, `layouts/pull-requests.json`, beside the no-workspace `default.json`. `DaemonLayoutStore` treats it as a local key, as it does the window's no-workspace key: the daemon's layout storage is the workspace's state document (`workspace/setState`, ADR 0004 and #140), and there is no user-level state route. Adding one would grow the protocol for a single document the daemon never reads; the UI data dir already holds the user's own UI state (the no-workspace layout, the pinned worktrees). It is saved with the workspace's layout (300 ms after a change, on window close and on quit) and loaded when the place comes onto a strip, so it survives a worktree switch and a UI restart. Whether the place was on the strip is not restored after a restart: the first click shows it with its tabs.

### How routing picks it

- **Into the place:** everything that opens the inbox or a PR view goes through `Shell::with_place`: the rail button and `inbox.show` (`ShowInbox`), `pr_view::OpenChangeRequest`, an inbox row, a pull request's alert (`AlertTarget::ChangeRequest`, before any workspace switch, since the alert is account-wide), and the Git pane's "Create pull request" result. `Shell::show_inbox` and `Shell::open_change_request` no longer touch the workspace's dock.
- **Out of the place:** anything of a worktree opens in the workspace's dock as before, and showing it there shows the workspace again. The dock now emits `DockEvent::TabShown` whenever a tab is opened or brought forward through its API (also one already in front); the shell answers it on the workspace's dock with `Workspaces::show_workspace`. So a chat a PR's walkthrough or review starts, a file from the palette, an alert of a chat, the agents overview or Settings all show the workspace, and the place never holds a chat or a file. Showing a sidebar pane, the rail's sidebar button, a click on the window's own project tile or its worktree pill do the same.
- **Another workspace:** `Workspaces::switch_to` and every open that makes another workspace current (Open worktree, Open project, clone, the rail, the strip, the list) show that workspace; the place stays on the strip (`Open`), one click away. A reopen of the same workspace after a reconnect keeps what the window showed.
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
- An agent's `editor/reveal` or a new chat tab while the user reads a pull request shows the workspace, as it would switch the tab in the workspace today.
