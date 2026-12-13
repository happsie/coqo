# 14. Editor MCP tools: core tools, editor context, and tools from mods

- **Status:** Accepted (amended by #215: editor-only tools; by #451: lsp_* navigation tools; by #205: the workspace symbol index); amended by [0046](0046-remove-the-mod-system.md) (no mod system); amended by [0065](0065-no-acceptance-criteria.md): no acceptance criteria (`set_acceptance_criteria`, `criteria_refs` removed)
- **Date:** 2026-11-27
- **Issue:** #70, #215 (builds on ADR 0012)

## Context

ADR 0012 gave every agent session a `coqo-editor` MCP server (`coqod mcp`) with a tool registry and two tools. PLAN §7.4 wants the registry filled: tools that show the agent what the user sees (`editor_context`), that show the user a place (`editor_reveal`), real IDE intelligence (`lsp_*`), and tools that mods contribute, so that "a new mod automatically gives agents new editor powers". Open points:

1. Where the user's editor state (open tabs, selections, visible lines) lives, since it exists only in the UI, and the bridge must work with no UI attached.
2. How a mod's tool reaches the bridge, what agents call it, and who checks its arguments.
3. Which tools are core (in the bridge) and which come from mods, so later work (#73 questions, #75 status) knows where to put its tools.
4. Which tools should exist at all. The first cut (#70) also had `workspace_info`, `read_file`, `list_files`, `find_files` and `file_outline`. Claude Code already has Read, Glob, Grep and LSP for that, and with ACP its Read goes through Coqo's `fs/read_text_file` and sees unsaved buffers (#54). Every tool's definition costs context tokens on every turn, and two tools for the same job make the model choose (#215).

## Decision

**Editor-only tools (#215).** A `coqo-editor` tool exists only for what no harness already offers:

- the editor's **live state**: what the user is looking at (`editor_context`) and showing them a place (`editor_reveal`);
- the **user**: questions and notes pinned to code (`ask_question`, `await_answer`, `annotate`) and the agent's status (`set_status`);
- **Coqo's own features**: acceptance criteria (`set_acceptance_criteria`, #96), walkthroughs (`publish_walkthrough`, #97), replies to a review the user sent (`reply_to_review`, #95, [ADR 0022](0022-review-threads.md)), a pull request review's findings as drafts the user accepts, edits or discards (`propose_review_comments`, #110, [ADR 0039](0039-githost.md#ai-review-drafts-110)), the live trace (M9) and the like;
- **Coqo's own runs**: the user's run configurations, one managed run per worktree with its own port, which the user sees in the Run tab (`run_list`, `run_start`, `run_stop`, `run_logs`, `run_wait_ready`; [ADR 0066](0066-run-configurations.md), #1320). The harness can start a process; it can't start that one.
- **Coqo's own index**: the workspace symbol index of [ADR 0043](0043-workspace-symbol-index.md), kept warm in the daemon with unsaved buffers over it (`find_symbol`, `find_references_approx`, #205), and the change map built on it (`map_symbols`, [ADR 0052](0052-change-map.md)'s amendment, #1258).

Generic code tools (reading, listing or searching files, outlines, LSP navigation and diagnostics) are left to the harness: Claude Code's own Read, Glob, Grep and LSP, or the native loop's. So `workspace_info`, `read_file`, `list_files`, `find_files` and `file_outline` were removed, and `lsp_*` (#204) is not planned. The workspace's roots and the session id that `workspace_info` gave are part of `editor_context`'s result.

**The symbol index is the exception (#205, 2026-11-29).** A workspace-wide definition search is something the harness does with a Grep and several Reads per question; Coqo already keeps the index for the palette (#301), across every root, with the user's unsaved edits, and with the ⚡ bolt off. `find_symbol` answers from it in one call (name or fuzzy pattern, kinds, a path glob, a limit; absolute paths, 1-based lines, the container path), and `find_references_approx` returns an identifier's references by name and scope, labelled approximate in its name, its description and its result, because it has no types (ADR 0043 says what it gets wrong). The guide tells agents to use the `lsp_*` tools when intellisense is on, and `find_symbol` before grepping otherwise. Both are read-only and need `symbols/search` and `symbols/referencesAt` to take a session token for its own workspace; `symbols/definitionAt` stays the editor's. The `lsp_*` tools of the #451 amendment below are the precise answer when a server runs; these two work with every bolt off. The same rule holds for tools mods contribute (`docs/mods/manifest.md`): a mod tool wraps something only that mod knows or does (`maven_test` runs Maven with the mod's settings), never a second way to read or search code.

**Every description says when to use the tool**, not only what it does ("Call it first when the user says \"this\", \"here\" or \"the selection\""), and the server's MCP `instructions` say in one paragraph what Coqo is, that file work stays with the agent's own tools, and when to reach for each core tool. Both land in the model's context, so they stay short.

**Core tools run in the bridge**, over daemon methods on the session-scoped connection (ADR 0012), so the route policy covers them:

| Tool | Daemon methods | Read-only |
|---|---|---|
| `editor_context` (also the workspace's roots and the session id) | `workspace/get`, `editor/getContext` | yes |
| `editor_reveal` | `workspace/get`, `editor/reveal` | no |
| `set_status` ([ADR 0015](0015-agent-state-and-status.md)) | `sessions/setStatus` | no |
| `ask_question`, `await_answer`, `annotate` ([ADR 0016](0016-anchored-questions.md)) | `questions/create`, `questions/watch` | `await_answer` only |
| `set_acceptance_criteria` ([ADR 0017](0017-acceptance-criteria.md)) | `sessions/setCriteria` | no |

Lines and columns in tool arguments and results are **1-based**, as editors and `cat -n` show them; the protocol stays 0-based. A tool that names a file takes a path relative to a root or absolute inside one (also through a symlink: the bridge matches it with symlinks resolved on both sides, and a file that does not exist yet through its nearest existing folder, #218; the daemon's path checks still decide what it may touch), and results give absolute paths, which Claude Code's own tools use. There is no read or write tool: agents read and edit files with their own tools, and Coqo sees those edits through the ACP file system and the watcher.

**Editor context lives in the daemon, published by the UI.** Each UI window sends `editor/context` (a notification, daemon token only) for the workspace it shows: its file tabs in order, the active one, each tab's selections (0-based line and character, the selected text up to 16 KiB) and visible lines, and whether it has focus. It publishes on tab, selection, scroll, focus and workspace changes, at most every 120 ms, only when something changed, and again after a reconnect; it sends `context: null` when it closes or switches workspace. The daemon keeps the latest per connection and window and drops a window when its connection closes. `editor/getContext` (session-callable for its own workspace) returns the windows, focused first. With no UI, the list is empty and `editor_context` says so.

**Reveals go through a daemon topic.** `editor/reveal` (session-callable for its own workspace) checks that the path is a file in the workspace and publishes a `RevealEvent` (with the asking session) on `editor/reveals`, a live topic only the daemon token may follow. The UI follows it once per connection and gives each request to the active window if it shows the workspace, else the first window that does; that window opens or activates the file's tab and selects the range (clamped to the text), which scrolls it into view. The result's `delivered` says whether any window shows the workspace, so the agent knows whether anyone saw it.

**Mods contribute tools in the daemon.** `coqo-mod-api` has the point `mcp_tools` (the `McpTool` definition: name, title, description, input schema, read-only) and a new point `mcp_tool_handlers` (`Arc<dyn McpToolHandler>`, keyed by tool name), registered together by `ModContext::register_mcp_tool`. A handler gets an `McpToolCall { workspace, session, arguments }` and returns an `McpToolOutput { text, structured }` or a `ModError`, which the agent sees as a failed result. A tool declared only in the manifest activates its mod on its first call (`mcp_tool:<name>`, like commands). WASM and process hosts (#33, #34) register a forwarding handler, as for commands.

The daemon serves them as `mcp/tools` (session-callable for its own workspace), `mcp/call` (for its own workspace **and** session, which the handler is told) and `mcp/toolsChanged` (a live topic; the daemon compares the tool list on every contribution change and publishes only real changes). The bridge lists them before it answers the agent's first `tools/list`, registers a proxy per tool, and re-lists on every change; each change is one registry update and one `notifications/tools/list_changed`.

**Names.** A built-in mod's tool keeps its own name, so PLAN §7.4's names (`maven_test`, `ask_question`) hold. An installed mod's tool is prefixed with its mod id, dots as `_` (`acme.maven`'s `maven_test` is `acme_maven_maven_test`), so it cannot shadow a built-in, a core tool or another mod's tool. Names over 64 characters are cut and end in a hash. A mod tool never replaces a core tool of the same name; it is skipped with a warning.

**Arguments are checked against the schema before any tool runs**, in the bridge for every tool and again in the daemon for mod tools. The validator is a small one in `coqo-mcp` (`schema::validate`), no new dependency: `type`, `enum`, `const`, `properties`, `required`, `additionalProperties`, `items`, length, size and numeric bounds, `allOf`/`anyOf`/`oneOf`/`not`. Keywords it does not know (`$ref`, `pattern`, `format`) are ignored, so a schema is at worst checked less strictly, never wrongly refused. A mismatch is a tool error (`isError`, "invalid arguments: `line` must be at least 1"), which MCP clients show the model so it can correct the call.

**Where new tools go.** A tool that only needs session-callable daemon state is a bridge core tool in `crates/mcp/src/tools` (add its daemon route to `SESSION_ROUTES` and `probes()` in `crates/coqod/src/routes/tests.rs`). A tool owned by a feature that is a mod in the daemon (maven, trace; questions #73 and status #75 turned out core tools, see ADR 0015 and 0016) registers through `register_mcp_tool` from that mod, which needs no new route. Either way it must pass the editor-only rule above. A tool that blocks (`ask_question`) can be either; as a bridge tool it gets MCP progress through `ToolContext::progress`, which `mcp/call` does not carry yet.

**Agent guidance and measuring it (#216).** Tool descriptions and the MCP `instructions` alone left Claude reaching for its own tools, and Claude Code may defer MCP tool schemas behind its tool search, so the model sees little more than names. Three parts:

- **An operating guide in the system prompt.** For Claude, a short versioned guide (`crates/agent-claude/guide.md`) is appended to Claude Code's system prompt through ACP `systemPrompt` (append, never override; ADR 0005, as built #216). It opens with two trigger rules for the calls the evals showed Claude skipping (set_acceptance_criteria and set_status before a multi-step task; ask_question, not a chat question or its own pick, when a choice is the user's; v3, #238), then has one bullet per core tool (v4 adds `reply_to_review`, #95; v7 `propose_review_comments`, #110; v8 `find_symbol` and `find_references_approx`, #205) saying when to use it. It costs context on every turn, so it stays near 250 words. A new core tool adds one bullet, and the guide's test checks every name in `CORE_TOOLS` is mentioned. Since a deferred tool shows only its name until it is loaded, the descriptions of `set_status` and `ask_question` and the MCP `instructions` also lead with their trigger.
- **Tool-use stats.** The daemon counts each session's tool calls by name from the ACP stream: the adapter names the tool in `_meta.claudeCode.toolName`, which the ACP host passes on as `ToolCall.name`. Calls count once per tool-call id and never from replays. `coqo-agents` groups them: `coqo` (a core tool of `coqo-editor`, the list `coqo_protocol::methods::mcp::CORE_TOOLS`, which `coqo-mcp` checks against its registry), `mod` (another `coqo-editor` tool), `mcp` (another server's) and `agent` (the agent's own, such as `Read`). They are on `SessionInfo.toolUse` (additive), saved with the session, shown in the chat's session panel ("Coqo tools: set_status 5 · ask_question 2") and, later, the trace view.
- **Evals.** `cargo run -p coqo-evals` runs a handful of scenarios against the user's real Claude Code and checks the stats ([docs/evals.md](../evals.md)). Manual only: it spends real usage.

## Consequences

- Agents see seven core tools plus every active mod's tools, all scoped by the route policy. A UI is optional: only `editor_context` and `editor_reveal` need one, and both say when there is none.
- Agents use their own tools for code. The session routes the removed tools used (`fs/list`, `fs/read`, `buffer/open`, `syntax/outline`, `buffer/close`) stay open to session tokens, since they are scoped like the rest and other session clients may use them; closing any is its own change.
- The session-token allowlist grows by five routes: `editor/getContext`, `editor/reveal`, `mcp/tools`, `mcp/call`, `mcp/toolsChanged`.
- The UI publishes a little traffic on every selection change, throttled to 120 ms; nothing when idle.
- There are no `lsp_*` tools (#204, not planned) and no symbol search: Claude Code's LSP and Grep cover them. ⚡ Bolt (#48) still feeds the editor. Both are amended since: symbol search by #205 (above), `lsp_*` by #451 (below).
- WASM mods (#33) can contribute tools once their host forwards `mcp_tool_handlers`; nothing else changes.
- Mod tool calls get no MCP progress or cancellation yet; a long mod tool should be a bridge tool or wait for a follow-up that streams progress over `mcp/call`.
- `editor_context` reports visible rows, which equal buffer lines while file tabs do not soft-wrap.

## Amendment (#451): `lsp_*` navigation tools

The maintainer wants Claude to navigate code the way the user does, through the language servers the editor runs (cross-language navigation, such as Java to Kotlin, is something Claude's own tools cannot do). So the "no `lsp_*` tools" decision above is reversed for six read-only tools: `lsp_definition`, `lsp_references`, `lsp_implementations`, `lsp_type_hierarchy`, `lsp_call_hierarchy` and `lsp_workspace_symbols`. Each result is `file:line` and the line, with a JSON twin.

They are **daemon built-in tools**, not bridge core tools or mod tools: the `lsp/*` routes take the daemon token only, so `mcp/tools` and `mcp/call` (session scoped) also list and run tools implemented in the daemon (`DaemonTool`, `McpToolService::add_builtin`, `crates/coqod/src/lsp_tools.rs`). A built-in wins over a mod tool of the same name, and its arguments are checked against its schema like any tool's.

They are **gated by the ⚡ bolt's agent policy** (#48), asked before every request (`IntellisenseService::agent_access`). A language that is on answers. A sleeping one is woken for the agent only when the user lets agents wake servers (`intellisense.agents_wake`), and sleeps again after the agents' idle time. Otherwise, or with no running server, the tools answer as a normal result that intellisense is off, so the agent falls back to its own search. A workspace-wide symbol query wakes nothing. The operating guide names the tools in one bullet (v8).
