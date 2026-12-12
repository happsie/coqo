# 59. A chat continues in the agent's own CLI, and comes back

- **Status:** Accepted
- **Date:** 2026-12-06
- **Issue:** #1081; the first turn and where new chats start: #1233 (2026-12-12)

## Context

The maintainer asked for one click inside a chat that moves the session to the agent's own CLI, with the same conversation, and a way back. Some tools offer this.

Two front ends can't share one live Claude Code session:

- The chat runs Claude Code headless, through the ACP adapter (ADR 0005).
- The CLI is an interactive TUI that streams nothing to anyone else.

Two processes on one session both append to its transcript, and the conversation forks. Mirroring a TUI by tailing Claude Code's transcript file under `~/.claude` would depend on an undocumented format. It would also lose the chat's permission and question cards, which come from ACP callbacks. So this is a **handoff**: one process owns the session at a time.

Terminal mode as planned in ADR 0005 (#57, closed in the 2026-12-06 backlog cleanup) was a separate kind of session. This feature reuses its findings instead: `claude --resume <id>` restores an adapter session, `--mcp-config` carries Coqo's MCP servers, and the user answers the folder-trust dialog in the tab.

## Decision

### coqod does the move, between turns

`sessions/openInTerminal` runs on the daemon's session manager (`crates/agents/src/manager/handoff.rs`). In one step, under the session's start lock, it:

1. refuses while a turn runs or a permission or question waits (`SESSION_BUSY`), so the move only happens between turns;
2. asks the provider for its CLI (`AgentProvider::cli_command`). Nothing in the manager, the protocol or the chat is specific to one agent. For ACP agents the ACP host answers: a provider sets `AcpOptions::cli` (a `CliLauncher` that turns the agent's session id into a command), and the host then offers the `terminal` capability and builds the command (#1095). A provider that sets none keeps its sessions in the chat. Claude returns the user's own `claude --resume <session>` from `PATH`, plus the documented flags `--mcp-config` (Coqo's servers, with a fresh single-use `coqo-editor` ticket, as the adapter already puts on argv), `--plugin-dir` (Coqo's plugin) and `--append-system-prompt` (Coqo's guide). It runs without the Claude Code session markers of the daemon's environment;
3. marks the session as in the terminal, so prompts and resumes fail with `SESSION_IN_TERMINAL`;
4. closes the chat's ACP session, so the adapter lets go of it;
5. starts the CLI in a daemon terminal (`CliTerminals`, implemented by coqod's terminals) in the session's folder, records `handoff {to: terminal}` and sets `SessionInfo.terminal`.

The session returns when the CLI exits, or on `sessions/backToChat`. That call closes the terminal and waits up to 5 s for the process to exit, so the CLI's last writes are in before the history is read. The mark and `SessionInfo.terminal` live only in memory: a restarted daemon has no terminals, so its sessions are all in the chat.

### A chat with no turn starts its conversation in the CLI (#1233)

A chat that has no conversation yet has nothing for `--resume`. "No conversation" means no turn, no history imported from a CLI, and no trip to the CLI waiting to be imported (`SessionState::has_history`). Then the manager asks the provider for a CLI that **starts** one: `CliRequest::provider_session` is `None`. The provider chooses the new conversation's id and returns it in `CliCommand::session`. From then on that id is the session's provider session (whatever ACP session the chat had is closed, as in any handoff), and `import_after` is `*` (`FROM_START`), so the return imports all of it.

- A provider says it can do this with the `terminal_start` capability. For an ACP agent, its `CliLauncher` answers `starts_new()`; a plain function launcher can't. A provider without it keeps today's behaviour: the move is refused (`UNSUPPORTED`), and the chat's icon stays dimmed until the agent has answered.
- On the way back, the resume passes `HistoryImport::All`: the ACP host loads the session (`session/load`) and forwards its whole replay. The chat then knows the conversation: the cursor of the last message, or an unknown cursor (`""`) if the agent's messages have no ids, so a later trip resumes it and imports what comes after.
- If the CLI was left before anything was said there, it started no conversation, and the agent's load fails (Claude's adapter answers "Resource not found"). That isn't an error: the chat records "Back in the chat" with nothing imported, and its next message starts a new session. Another failure (the agent didn't start) keeps the import for the next prompt, as for a resumed session.
- Nothing in the manager, the protocol or the chat is specific to one agent.

What each provider does:

| Provider | Continue (has a turn) | Start (no turn yet) |
|---|---|---|
| Claude Code | `claude --resume <session>` | `claude --session-id <uuid>`, a v4 UUID Coqo makes. Claude Code's documented flag ("Use a specific session ID for the conversation (must be a valid UUID)"); the adapter's `session/load` takes the same id. |
| Codex | none: Codex has no CLI handoff yet (ADR 0060, "Not for Codex (yet)"), so it has no icon | none. Its CLI (`codex --help`, `codex resume --help`) has no flag for a caller-chosen session id, so Coqo couldn't know which conversation it started without reading `~/.codex`, which ADR 0060 rules out. When Codex gets the handoff, it continues only, and ignores the setting below. |

Both start with the same flags as a resume: `--mcp-config` (Coqo's servers, with a fresh single-use ticket), `--plugin-dir` and `--append-system-prompt`.

### New chats can start in the terminal (#1233)

The user setting **New chats start in** (`chat.start_in`: `chat`, the default, or `terminal`), in the Chat section of Settings. With `terminal`, a chat the user starts (the **+** next to CHATS, New chat, the palette: `chat::new_chat`) is moved to its agent's CLI as soon as it exists, if its provider has `terminal_start`. It is the same state as a first-turn handoff: the terminal tab, the bar in place of the composer, **Back to chat**. A provider without `terminal_start` starts in the chat. Nothing else reads the setting: an orchestrator's child agents (created by coqod), sessions Coqo starts itself (walkthrough generation, questions, review), a chat started from another chat and a chat whose provider is switched all stay in the chat. The setting is the UI's; the daemon only gets the `sessions/openInTerminal` call.

### Bringing back what the CLI added

Coqo keeps its own transcript and normally drops an agent's replayed history (ADR 0026). After a trip to the CLI, the replay holds turns that Coqo doesn't have. The position that separates the two is an ACP `messageId`: the adapter stamps the Anthropic message id on every agent chunk, live and in replays alike.

- The ACP host remembers the last message id it delivered for each session (`ProviderSession::history_cursor`). The manager stores it in `agent_sessions.history_cursor` when each turn ends (migration 28).
- The handoff stores that id in `agent_sessions.import_after`. A second trip before the import keeps the first id.
- The next resume, which starts in the background as soon as the session returns, passes `ResumeRequest::import_after`. The ACP host then uses `session/load`, even if the agent has `session/resume`, and forwards only what comes after that message. It skips the message's own chunks and the tool calls that go with it, and starts forwarding at the first chunk of a different message. Edits are not announced, as in any replay.
- The transcript gets the imported turns, then `handoff {to: chat}`. If the message isn't in the replay, or Coqo never learned an id, it records `handoff {to: not_imported, reason}` instead of guessing. The agent still has the turns either way.

### In the chat

A small ghost terminal icon (no box, a background on hover) in the composer's row ("Continue in the terminal") is shown for providers with the `terminal` capability. It is dimmed, with the reason in its tooltip, while a turn runs, a permission request waits or the terminal is opening, and, before the agent has answered, for a provider without `terminal_start` and for a chat started from another chat: its context goes with its first prompt, which a CLI conversation started earlier would never see (#1242). A click opens the terminal tab. While the session is in the terminal, a bar stands in for the composer: "This chat continues in the terminal.", **Show terminal** and **Back to chat**. Coming back closes the terminal tab. The transcript has a line for each move ("Continued in the terminal", "Back in the chat").

## Consequences

- Claude policy (PLAN §7.3) holds: the binary is the user's, unmodified, run with its own documented flags. Coqo reads nothing under `~/.claude`, and the user answers Claude Code's dialogs (folder trust included) in the tab.
- Skeleton mode `always` and Coqo's permission rules don't reach the CLI. The TUI asks for permissions in its own way. This is the same limit terminal mode had (PLAN §7.11).
- Imported tool calls are stamped with the time of the import, not the time they ran.
- The import needs the agent to stamp ACP `messageId` on its chunks. An agent that doesn't stamp them still moves to its CLI and back, but the chat reports `not_imported` instead of showing the CLI's turns.
- A subagent's messages carry ids too. If the last id Coqo saw was one the replay doesn't contain, the import reports `not_imported` rather than guessing.
- Verified against the real `claude`: `claude --resume <the chat's ACP session id>`, run in the chat's folder, opens the chat's conversation.
- Verified against the real `claude` 2.1.346 and the pinned adapter (#1233): `claude --session-id <uuid>` (with `--mcp-config`, `--append-system-prompt`) starts the TUI on a new conversation in the chat's folder (the folder-trust dialog first, in a new folder); a conversation started with `claude -p --session-id <uuid> "…"` is loaded by the adapter's `session/load` with that id, replaying the user's and Claude's messages with their `messageId`s; and `session/load` of an id the CLI never used fails with "Resource not found".
- A first-turn trip needs the agent's `session/load` to know the CLI's id. An agent whose CLI can start a conversation but whose ACP side can't load it would lose it; such a provider must not claim `terminal_start`.
