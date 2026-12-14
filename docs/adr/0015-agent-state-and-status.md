# 15. Agent state and the agent's status (`set_status`)

- **Status:** Accepted
- **Date:** 2026-11-27
- **Issue:** #75 (builds on ADR 0012 and 0014)

## Context

PLAN §7.9 lists the agent states (`idle · working · needs_input · needs_permission · blocked · error · done`) and wants them shown the same in the rail, the tabs and the agents overview, and fed to alerts (#76, #79). The session manager (`coqo-agents`, #53) already set states, but the transitions were spread over the manager, and the agent had no way to say what it was doing. PLAN §7.4 names a `set_status` tool for that. Open points:

1. One explicit state machine: which event moves which state where.
2. What `set_status` takes, how its words relate to the state, and how long they last.
3. Where the tool runs: ADR 0014 said a feature that is a mod in the daemon registers its tools through `register_mcp_tool`, and listed status among them.
4. How the status reaches clients without breaking older ones.

## Decision

**One pure state machine** (`crates/agents/src/state.rs`): `next(current, event)` takes the state, its reason and the agent's status, and an event (turn started, permission asked, permissions settled, cancel requested, a reported state, a status set, turn ended, provider failed, closed), and returns the new triple. The manager turns everything that happens into an event and applies it in one place, which records a `state` transcript update when the state or its reason changes and saves the session info (a `sessions/changes` event) when anything changes. The module's table is the reference; the main rules:

- A turn start is `working`; a normal turn end is `done`, unless the agent waits (`needs_input`, `blocked`), which stays; a cancel is `idle`; a failed or interrupted turn and a provider that fails to start are `error` with the reason.
- `needs_permission` is only the manager's. While a permission request waits, nothing the agent reports or sets changes the state except `error`: the turn is stuck on the user's answer. Once every request is settled (or the turn is being cancelled) it is `working` again.
- A provider's or a daemon feature's report of `idle` or `done` during a turn means `working` (the turn's end decides). `needs_input`, `blocked` and `error` apply with their reason.

**Work outside a turn** (#1354, added 2026-12-14). A harness can go on after it answered the prompt. Claude Code does when a background task it started ends (a command, a subagent, a monitor): it wakes the model with the task's notification and runs a model cycle no prompt asked for. The Claude adapter tells a client that is not JetBrains AIR nothing about such a cycle (ACP v1 has no session state); its output simply arrives with no prompt open. Before this, the session stayed `done` beside the agent's live status ("Building step 2 of 4"), and its lights went out while it worked. Now the manager reads the signals the adapter does send:

- **Start:** with no turn running, the model's reasoning, a tool call it starts (not one reported already finished), or a permission it asks for make the session `working`, as a report with `running` set. Plain message text and plan updates do not: the adapter's notices (an MCP server that failed to start, a mode fallback) come as message text between turns, and its task list can change from hooks.
- **End:** a usage report with a cost. The adapter sends the cost only with a cycle's result, its last update (the usage it reports while the model streams, or after a compaction, has none). The cycle then ends as a turn that ended normally: `done`, unless the agent waits, and the status kept only if it claimed `blocked` or `done`.
- While such work runs, a status or report counts as during a turn. The daemon's busy guard is held, `sessions/cancel` cancels it and makes the session `idle` (the chat's Stop button still shows only during a prompt turn), a prompt takes it over, and closing the session or stopping the daemon ends it as for a turn. `running` in `sessions/get` still means a prompt turn.
- **Limit:** if the harness never sends the cycle's result (it crashed), the session stays `working` until the next prompt, Stop, close, or daemon restart. No timer guesses.

`SessionInfo` gains `state_since` (when the state last changed, for "waiting 18m") and `status`.

**The status** is `AgentStatus { text, state?, progress?, turn?, updatedAt }`: one line (whitespace collapsed, cut at 120 characters with `…`), the state the agent claimed (`working`, `blocked` or `done`), optional `{current, total}` progress (`total` ≥ 1, `current` capped at it), the turn it was set in and when. Through the state machine:

- No state: only the text changes.
- `working`: during a turn (or work outside one), clears an earlier `blocked` or `needs_input` (back to `working`); between turns it changes nothing (an agent outside a turn is not working, and must not hold the daemon's busy guard).
- `blocked`: the session is `blocked` with the status as its reason. This is the agent's "I need you" that is not a question.
- `done`: during a turn, `working` (the turn's end makes it `done`); between turns, `done`. The status is then the outcome.
- A turn start clears the status. A turn end clears it unless the agent claimed `blocked` or `done`, which stays as the outcome until the next turn; a cancel or failure clears it.
- Setting the same status again changes nothing and sends nothing.

`needs_input` is not something `set_status` claims: questions (#73) report it while one waits, through `SessionManager::report_state`, so that an answer clears it.

**`set_status` is a core bridge tool**, over a new method `sessions/setStatus { session, status, state?, progress? }` that returns the session's info. Session tokens may call it for their own session only (`Access::session`), so it joins the session-token allowlist with a cross-session probe. Not a mod tool, as ADR 0014 expected, because the state lives in the session manager, which `coqod` wires directly and which is not a mod: a mod would need a back door to the manager, while the bridge already knows its session and the route policy already binds a token to it. It answers at once, so it needs no progress.

**Status changes travel as session info**, on `sessions/changes` and in `sessions/list` and `sessions/get`, not as transcript updates: an agent may report progress often, and a new `SessionUpdate` variant would fail to parse in an older UI. A state change the status causes is still a `state` update in the transcript. Both new `SessionInfo` fields are optional and skipped when absent, so the protocol change is additive. The store keeps them in two new columns (global migration 5: `status` as JSON, `state_since`).

**UI.** The chat's session panel opens with a status card (the state as a pill in its status colour, the status line or why it waits, a progress bar); the CHATS rows show the status line under the title; the rail's tooltip lists the workspace's busy sessions with theirs. Colours stay as before: sand needs you, rose error, blue working, sage done.

## Consequences

- **For alerts (#76) and the agents overview (#79):** key off `SessionInfo.state` from `sessions/changes`. `needs_permission`, `needs_input` and `blocked` need the user (`AgentState::needs_attention` also counts `error`); a change into one of them, or into `error` or `done`, is an alert. `state_reason` says why (for `blocked` it is the agent's status line), `status` is the line to show, `state_since` how long it has been so.
- The agent can raise a `blocked` alert at will; that is the point, and it is limited to its own session.
- The status line is the agent's words, shown as text only; the UI never renders it as markdown or links.
- A UI from before this change ignores the new fields; a daemon from before it answers `sessions/setStatus` with `METHOD_NOT_FOUND`, which the tool shows the agent as an error.
- Migration 5 is append-only; a later global migration must take version 6 (anchored questions took it, ADR 0016; the acceptance criteria 7, ADR 0017).
