# Alerts

The bell, the alert center and the toast (PLAN §7.9, design board 6, issue #76). The UI side is in `crates/coqo/src/alerts/` (`AlertCenter` follows `alerts/list` + `alerts/changes` with `Resumable`) and the rail's bell in `crates/coqo/src/shell/rail.rs`; the engine is in the daemon, `crates/coqod/src/alerts/` ([ADR 0019](../adr/0019-alert-engine.md)).

![The alert center open over the workbench, with a toast for a question, dark](screenshots/alerts-dark.png)

## What raises an alert

Agent sessions, one standing alert per session: a permission request, a question, blocked (all **needs you**, sand), a failed turn (**error**, rose) and a finished turn (**done**, sage). The alert goes away by itself (resolved: read, kept as history until dismissed) when the session moves on, and comes back as news when it needs you again. Other features raise their own through `coqo.alerts@1`. Alerts are kept by the daemon, so the ones raised while the UI was closed are there when it opens.

## Bell

- A 42 px rail button with the bell icon, at the bottom of the rail above settings. Tooltip: "Alerts · 3 unread".
- **Badge:** the unread count in the shared count badge (16 px, 10 px bold on a tight line, a 1 px `ground` ring) at the top right, coloured by the most urgent unread alert: `sand` needs you, else `rose` error, else `blue` info, else `sage` done. Board 6 draws an 8 px dot there; Coqo shows the count, since the bell sums every workspace and the number is the point.
- The bell sits on `surface` while the center is open (and on hover). A click toggles the center; a click outside closes it.

## Alert center

- A popover anchored to the bell, 340 px wide, at most 520 px of list, on `panel_raised` with the popover's radius and shadow.
- **Header:** "Alerts" (14 px, semibold) and a **Do not disturb** switch on the right (the shared 30 × 18 switch; the knob turns `sage` when on). Do not disturb keeps recording alerts but shows no toasts (and, with #77, no desktop notifications); it is stored in the daemon.
- **Grouped by workspace** (the workspace's name in capitals, semibold, `text_subtle`), groups ordered by their newest alert; alerts without a workspace are grouped under "Other". Board 6 groups by time ("TODAY"); a center that spans workspaces reads better grouped by where you'd go.
- **Row:** two short lines that never shrink in a long list. The first: an 8 px dot in the kind's colour, the title (truncated), the mod marker and mod name when a mod raised it, and the age ("now", "4m", "2h", "3d", plus " · resolved") in `text_subtle`. The second, in 11.5 px `text_subtle`: **what it is about**, the chat's title (from the alert's session) and the alert's own detail when it says more ("Partial refunds · Which cache should it use?"). 0.6.0 had moved it to the tooltip; #1212 brought it back, since an alert can't be triaged without it. The whole alert is the row's tooltip. Unread rows sit on `surface` with a medium-weight title; read and resolved ones on the popover. Hover lifts the row to `surface_selected` and shows a 22 px ✕ that dismisses it. A click opens the target.
- **Click** opens the alert's target and marks it read: the chat tab of the session, or the file at the question's line. An alert from another workspace first switches the window there (or focuses the window that shows it).
- **Dismiss all** at the bottom right (a small ghost button); "Nothing needs you right now." when the list is empty.

## Toast

![The same, light](screenshots/alerts-light.png)

- Only for a **needs you** alert as it arrives: not in do-not-disturb, not while the window is in the background, and not when that session's chat is already on screen.
- Bottom right of the window, 340 px, on the popover surface: a header line with the bell in the kind's colour, "Coqo · checkout-service" and "now" (`text_xs`, `text_muted`); the title in semibold; up to two lines of body in `text_muted`; **Open** and **Later** buttons side by side. A click anywhere but **Later** opens the alert; it hides by itself after 6 s and stays in the center.

## Marking read

Opening an alert marks it read. A chat tab that is visible in a focused window marks its session's alerts read, so a turn you watched finish never counts as unread.

## OS notifications

The UI sends one for a new alert (not information) while no Coqo window has the focus, when **System notifications** and the alert's kind are on and do-not-disturb is off (`crates/coqo/src/alerts/notify.rs`). Linux sends through the desktop's notification service; macOS through `UNUserNotificationCenter` (GPUI), which only works from inside `Coqo.app` (bundle id `dev.coqo.Coqo`) and asks for permission with the first one.

**Finding out why none show (#1299).** Every step is logged to the UI log, `~/Library/Application Support/Coqo/ui/coqo.log` on macOS (`$XDG_DATA_HOME/coqo/ui/coqo.log` on Linux), under `coqo::notify`: at start, the binary, the bundle macOS takes it for and the app's notification settings (authorization, alerts, list, style, with what they mean); per alert, whether it notifies and why not (window focused, setting off, do-not-disturb); each notification posted and removed. GPUI's own messages, such as a refused authorization or a failed delivery, land there too. `coqo --test-notification` sends one notification step by step and prints each result: the bundle, the settings before, the permission request's answer, the settings after, and whether macOS accepted the notification:

```sh
~/Applications/Coqo.app/Contents/MacOS/coqo --test-notification
```
