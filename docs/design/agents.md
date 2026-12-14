# Agents overview and welcome back

This doc covers one place to see every agent session in every workspace, and the summary of what happened while the UI was away (PLAN §7.9, design board 6, issues #79 and #265). The UI side is in `crates/coqo/src/agents/`: `view.rs` is the tab, `away.rs` is the welcome back, and `mod.rs` holds the order and the row texts. The sessions come from `AgentActivity` (`sessions/list` + `sessions/changes`, every workspace, resumable). Session states are described in [ADR 0015](../adr/0015-agent-state-and-status.md).

![The agents overview under a welcome back banner, dark](screenshots/agents-dark.png)

## Opening it

- **Rail button:** a 42 px button with a four-squares icon, above the bell. It is lit (the sage gradient of the current workspace's button) while the window shows the overview. The overview is a place of the window, not a tab (#1358, [ADR 0063](../adr/0063-pull-requests-place.md#agents-and-settings-are-places-too-1358)): it takes over the window as Pull requests does, the strip says "Agents", and a project on the rail goes back to the worktree. Its tooltip reads "Agents overview" with the shortcut.
- **`Ctrl Shift A`** (`Cmd Shift A` on macOS) does the same as the rail button.
- The overview is a tab of kind `agents`, keyed `agents`, so a window has at most one. If one is already open, showing the overview brings that tab forward instead of opening another. The tab is restored with the layout.

## The overview

- **Header:** board 6's header row (`header_row`, 16 px sideways, a hairline under it): "Agents" (14 px, semibold), the facts in 11.5 px `text_subtle` (truncated when the tab is narrow), and the **filter** at the right end. The facts read "coqod up 3 days · 5 sessions · 3 workspaces · 2.1 GB incl. language servers". The uptime and the memory come from `daemon/status`, which is fetched again every 30 s. The memory (`memory.rssBytes`) is the resident memory of `coqod` and every process it started: language servers, agents, terminals and process mods. On Linux it is read from `/proc/<pid>/stat`, and on macOS from `ps`. It reads "640 MB" below 1 GB and "2.1 GB" above. When the platform can't tell, it is left out.
- **Centred list (#1304):** the rows are one column at most 960 px wide (the chat's reading column), centred under the full-width header row, so on a wide window a row's left and right parts stay close. The list scrolls over the tab's whole width.
- **Filter:** the shared segmented control (`segmented` on `ground`, 24 px segments) in the header row: **All**, **Needs you**, **Working**, **Done**. Needs you and Working carry their count when they have any ("Needs you 2", "Working 4"), as on board 6. Every state is in exactly one of the last three: Needs you is needs input, needs permission, blocked and error (a failed turn needs a look); Working is working; Done is done and idle. A session that doesn't match but has a child that does stays listed, dimmed, as that child's context. With no match the list says "No agents match this filter." The choice is view state only: it isn't saved, and resets when the tab is opened.
- **Order:** board 6's order, top to bottom:
  1. What **needs you**: `needs_input`, `needs_permission` and `blocked`. The one that has waited longest comes first.
  2. **Errors.**
  3. **Working.**
  4. **Done**, then **idle**.

  Within groups 2–4 the most recent comes first. There are no group headers, because the badges already tell the groups apart. Closed sessions aren't listed.
- **Row:** one tall line (`list_row_lg`: 32 px, 13 px text, 10 px sideways, 9 px gaps) that never shrinks in a long list, in this order: a state dot (`sand` needs you, `rose` error, `blue` working, `sage` done, `text_subtle` idle), the title (semibold, at most 40 % of the row, then an ellipsis), the workspace in 11.5 px `text_subtle`, the **state word** as a chip in the dot's colour when the agent needs the user or failed ("Needs input", "Permission", "Blocked", "Error"; #1212 brought it back from the tooltip), the detail (a question, "Wants to run" and the command in mono, the error, "Walkthrough ready · 6 steps", or the status line with progress), the meta on the right (the provider and age: "Claude Code · waiting 18m"), and the actions. A working, done or idle agent has its dot only. Rows that need you (and error rows) are tinted `sand` or `rose` with a hairline; the others sit on the panel and lift on hover. The state's name, the full detail and "1 open question" are also in the row's tooltip. A child under a parent keeps the nesting guide.
- **Actions**, board 6's primary action for each state:
  - **Answer** (a small 22 px button tinted `sand`) opens the waiting question in its file with the popover focused, using the same path as F8.
  - **Allow once** (primary) and **Deny** answer the waiting permission request (`sessions/respondPermission`). The request is fetched with `sessions/get` when the session starts to need permission.
  - **Walkthrough** (raised) on a done session that published a walkthrough. It opens the session's newest walkthrough in the player at the first unread step (#100). The overview follows each workspace's walkthroughs (`walkthroughs/list` + `walkthroughs/changes`), so the button shows up as soon as one is published.
  - There is no Watch or Open chat button: a click on the row (or Enter on the selected row) opens the chat tab, which is what both did.
  - Two 22 px icon buttons show when the row is hovered or selected: **Stop** ■ cancels the running turn (`sessions/cancel`) and **Close** ✕ closes the session (`sessions/close`).
- **Teams** (#993, [home.md](home.md)): a session's children are listed right under it, indented 16 px with a `surface_strong` hairline guide down their left, whatever their own state. A child whose parent is closed is listed on its own, in its group, and its right side adds "· Started by *<parent>*" (the parent's title as last seen). There is no collapsed form yet.
- **Clicking a row** opens its chat.
- **Keyboard:** ↑ and ↓ select a row, which gets a `blue` hairline. Enter takes the row's next step: it answers the question if one is waiting, opens a done session's walkthrough, and otherwise opens the chat.
- **Other workspaces:** a session from another workspace first switches the window to that workspace. If another window already shows it, that window is focused instead. Opening a session also marks its alerts read.
- **Empty state:** "No agent sessions yet." followed by the new-chat shortcut.

## Welcome back

![The same, light](screenshots/agents-light.png)

- **When it appears:** when the UI attaches to `coqod` (at start, or on a reconnect) after being away for more than 10 minutes (`AWAY_AFTER`). It also appears when the UI stayed attached while the machine slept. It doesn't appear after a quick reconnect, or when nothing happened.
- **How "away" is measured:** the UI writes the time to `ui/presence.json` in its data directory every minute while attached (the heartbeat), and again when it quits. The gap between that time and the next attach is how long it was away.
- **After sleep:** timers don't run while the machine sleeps, so the first heartbeat after waking comes late by the wall clock. A heartbeat more than `AWAY_AFTER` after the previous one counts as an absence from that previous one. This covers, for example, a laptop that sleeps with a local socket open.
- **What it counts:** the summary is built from `sessions/list`, `alerts/list` and `agents/changedSince` at that moment:
  - every session that needs you or is working now;
  - sessions that finished or failed while the UI was away;
  - the files agents changed while the UI was away, each file counted once. This comes from the daemon's per-file change records (#286): a file counts when its latest agent change is from that time on;
  - alerts raised while the UI was away that are still unread.
- **Where it shows:** a banner at the top of the main column, above the tabs, in every window, until it is dismissed. Board 6 puts it in the same place.
- **Banner layout:** 18 px radius, a sage-tinted corner that fades into `panel_raised` at 135°, and the history icon in `sage`. Its contents:
  - **Title:** "Welcome back. Your agents kept working while Coqo was closed." After a reconnect it reads "…was disconnected." After sleep it reads "…while you were away." (board 6 labels the banner "While you were away").
  - **Sentence:** "In the last 2 h 14 m the daemon ran 5 sessions: 1 finished, 1 is waiting on your answer, 1 needs permission, 1 is still working and 1 hit an error. 12 files changed. 3 alerts are unread." The files part is left out when there are none.
  - **Chips:** up to four sessions, each with its state dot, title and workspace. Clicking a chip opens that session.
  - **Alerts link:** "3 unread alerts" opens the alert center.
  - **Buttons:** **Go to the first one** (primary) opens the session that needs you most and hides the banner. **Dismiss** only hides the banner.

## Children nested under their parent

A session that started others has its children listed under it, or folded into one line "3 agents started by *<parent>*" (see [home.md](home.md#in-the-agents-overview)).

![The agents overview with nested children, dark](screenshots/agents-nested-dark.png)

![The same, light](screenshots/agents-nested-light.png)
