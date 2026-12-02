# 50. MCP servers and plugins in Settings: the user's own CLI, open chats, and a terminal for sign-in

- **Status:** Accepted
- **Date:** 2026-12-02
- **Issue:** #605 (spike). Builds on [ADR 0005](0005-claude-integration.md), [ADR 0029](0029-agent-question-tools.md) and the agent-neutrality rule in [`docs/design/chat.md`](../design/chat.md#agent-neutrality-604).

## Context

In Claude Code's terminal, `/mcp` and `/plugin` are interactive menus: a server's status, reconnect, authenticate, enable and disable; a plugin's install, enable and disable. The maintainer does not want these menus rebuilt in Coqo's chat. He wants a list of the agent's MCP servers and plugins in Settings, with buttons, and he wants to know whether MCP server sign-in (OAuth) can be handled.

The spike answers three questions:

1. What can Coqo learn about the agent's MCP servers and plugins, and their status, without reading `~/.claude`?
2. Can Coqo trigger reconnect, enable and disable, and an MCP server's sign-in? Who opens the browser, and where does the token land?
3. What does a generic (non-Claude) ACP agent offer?

The policy is fixed (PLAN §7.3, CLAUDE.md). Coqo never reads `~/.claude`, settings and credentials included. It never wraps or modifies `claude`, never handles a claude.ai login, and never proxies subscription traffic. Coqo installs no plugins of its own accord, and every action here happens only on the user's click. The token of an MCP server stays with Claude Code.

## What was examined

- **The adapter.** `@agentclientprotocol/claude-agent-acp` **0.113.0**, the version `coqo-agent-claude` pins (`ADAPTER_VERSION`). Its published `dist/` was unpacked from `npm pack`, and the modules read were `mcp-command.js`, `mcp-oauth.js`, `plugin-command.js`, `slash-commands.js`, `v1/acp-agent.js`, `v2/elicitation.js` and `new-session-meta.d.ts`.
- **The Agent SDK.** `@anthropic-ai/claude-agent-sdk` **0.3.331**, the adapter's pinned dependency. The files read were `sdk.d.ts` (the `Query` control API, `McpServerStatus`, the `system/init` message) and `sdk.mjs` (the control requests behind the methods).
- **ACP.** The `agent-client-protocol-schema` 1.22.0 crate that Coqo builds against (`v1/mcp.rs`, `v1/elicitation.rs`, the feature list, and `v2/client.rs`).
- **The CLI.** The user's own `claude` 2.1.334, unmodified, run only with read-only subcommands: `--help` of `mcp`, `mcp list`, `mcp get`, `mcp login`, `mcp logout`, `plugin`, `plugin list`, `plugin enable`, `plugin disable`, `plugin details` and `plugin marketplace`; then `claude mcp list`, `claude mcp get <name>`, `claude plugin list` and `claude plugin list --json`. Nothing was added, removed, installed, enabled, disabled or logged in.
- **A probe** ([`docs/spikes/605-mcp-settings/probe.mjs`](../spikes/605-mcp-settings/probe.mjs)). It starts the installed adapter exactly as Coqo does by default: `node <dir>/node_modules/.bin/claude-agent-acp`, with `CLAUDE_CODE_EXECUTABLE` set to the user's `claude` and the session markers removed. It opens one session that asks for the raw `system/init` message. Then it sends three local commands that run no model turn: `/mcp`, `/plugin list`, and `/mcp reconnect <server>`. A reconnect changes no configuration.

## Findings

### 1. What Coqo can learn, without reading `~/.claude`

**ACP itself carries nothing about the agent's own MCP servers or plugins.** In ACP v1 the client *gives* MCP servers (`session/new` `mcpServers`) and learns which transports the agent accepts (`agentCapabilities.mcpCapabilities`: `http`, `sse`, `acp`). The `v1/mcp.rs` module is the MCP-over-ACP transport, not a status. No method lists the agent's configured servers or plugins, and none reports their status. The unstable v2 adds skill commands (`unstable_agent_skills`), but no MCP or plugin listing.

**The Claude adapter serves `/mcp` and `/plugin` itself, as text.** This is the main surprise of the spike. Both commands already work in Coqo's chat as text commands; only the menus are missing.

- `/mcp` is in `available_commands_update` with the hint `[reconnect|enable|disable [<server>|all]]` (`MCP_AVAILABLE_COMMAND`). For a plain `/mcp`, the adapter replaces Claude Code's terminal text with Markdown built from the SDK's `query.mcpServerStatus()` (`formatMcpStatus`). It shows a summary line, then a group per status (*Failed*, *Needs authentication*, *Connecting*, *Connected*), each server's cleaned error and tool count, and the disabled servers on one line. Claude Code refuses reconnect, enable and disable in SDK mode ("aren't available in this session"), so the adapter runs them through the control API instead (`runMcpCommand`).
- `/plugin` (aliases `/plugins` and `/marketplace`) is served by the adapter alone and never reaches Claude Code (`plugin-command.js`). The adapter runs `claude plugin <list|install|uninstall|enable|disable|update|marketplace …> --json` with an allowlist of subcommands and flags, renders the result as Markdown, and after a change reloads *that* session's plugins (`query.reloadPlugins({refuseIfBusy: true})`).

The probe's output, with the adapter at 0.113.0 and `claude` at 2.1.334:

```
available_commands_update (72): … reload-plugins … mcp remote-control plugin
  /mcp: Show the MCP servers and their status, or reconnect, enable, or disable a server [reconnect|enable|disable [<server>|all]]
  /plugin: Manage Claude Code plugins and marketplaces [install|uninstall|enable|disable|update|list|marketplace …] …
_claude/sdkMessage system/init
  mcp_servers: [{"name":"claude.ai Claude Docs","status":"connected","source":"claudeai"}]
  plugins: [{"name":"cc-plugin-agents-md"}, …]
  plugin_errors: []
/mcp -> stopReason end_turn
  **MCP servers:** 1 (1 connected)
  **Connected**
  - `claude.ai Claude Docs`: 9 tools
/plugin list -> stopReason end_turn
  **Installed plugins**
  - `cc-plugin-agents-md@builtin` — vunknown, user scope, enabled
  - `cc-plugin-you-should-know@builtin` — vunknown, user scope, disabled
/mcp reconnect claude.ai Claude Docs -> stopReason end_turn
  - Reconnected `claude.ai Claude Docs`
  **MCP servers:** 1 (1 connected) …
```

`/mcp` and `/plugin list` each answered in under a second. They are local commands and ran no model turn. `/mcp` still goes through Claude Code, which keeps a local command's output in the session's history. `/plugin` does not.

**A structured status is available, but only as an adapter-specific extension.** The adapter forwards raw SDK messages as `_claude/sdkMessage` notifications when the session's `_meta.claudeCode.emitRawSDKMessages` asks for them. That field is `true` or a list of `{type, subtype}` filters (`new-session-meta.d.ts`, `shouldEmitRawMessage`). With the filter `[{type: "system", subtype: "init"}]`, Coqo receives Claude Code's `system/init`, which contains:

- `mcp_servers: [{name, status, source}]`, where `status` is one of `connected`, `failed`, `needs-auth`, `pending` or `disabled`, and `source` is one of `user`, `project`, `local`, `plugin`, `claudeai`, `managed` or `sdk` (an open set);
- `plugins: [{name, path, version?}]` (enabled and loaded only), with `plugin_errors` for plugins that failed to load;
- `slash_commands` and `terminal_slash_commands`.

In the probe, `system/init` came when the first prompt started, not at `session/new`, and again on a later turn. So it is the status *as of the chat's last turn*, not a change notification. A fresh chat reports nothing until its first turn. The init carries no error text and no tool list; only the SDK's `mcpServerStatus()` has those, and the adapter exposes that only as `/mcp`'s Markdown.

The adapter also tags its startup notices with `_meta.claudeCode.kind = "mcpServerStatus"`. Those notices cover only servers the *client* passed in `session/new`, which for Coqo is just `coqo-editor`. `crates/acp-host/src/convert.rs` already reads them for that.

**The CLI lists both, per workspace, as the user's own binary.**

- `claude plugin list --json` prints a JSON array: `{id, version, scope, enabled, displayName?, summary?, category?, hasUserConfig?, defaultEnabled?}`. It includes disabled plugins, which `system/init` does not.
- `claude mcp list` prints text only (`--json` is "unknown option" in 2.1.334): `"<name>: <url or command> - ✔ Connected"`. Its help says that unapproved `.mcp.json` servers show as "⏸ Pending approval" and are not connected to, and that approved servers are health-checked. The health check means starting each stdio server once and dialling each remote one. It took 3 s here for one remote server. The check is separate from any open chat's connections.
- `claude mcp get <name>` prints the scope and the status. An unknown name exits 1 and lists the configured servers.

`claude mcp list` resolves project and local scope from its working directory, so Coqo runs it in the workspace root. None of these commands needs Coqo to read a Claude Code file.

### 2. What Coqo can trigger

| Action | How | Needs an open chat | Notes |
|---|---|---|---|
| MCP reconnect | `/mcp reconnect <name>` sent to the chat; the adapter calls `query.reconnectMcpServer` | yes | It acts on that chat's own Claude Code process. Each chat has its own connections. No CLI equivalent exists, since a new chat connects anew. |
| MCP enable / disable | `/mcp enable\|disable <name>`; the adapter calls `query.toggleMcpServer` | yes | `claude mcp` has no enable or disable subcommand in 2.1.334. Whether the choice outlives the chat is up to Claude Code. The spike did not toggle, because a toggle writes the user's configuration. |
| MCP sign-in | `claude mcp login <name>` in a Coqo terminal tab | no | "Authenticate with an MCP server (HTTP, SSE, or claude.ai connector)". Claude Code opens the browser and runs the callback listener. `--no-browser` prints the URL and asks for the redirect URL to be pasted back. |
| MCP sign-out | `claude mcp logout <name>` | no | "Clear stored OAuth credentials for an MCP server". |
| Plugin enable / disable | `claude plugin enable\|disable <id> --json` | no | The command prints one result line `{outcome, message, alreadyInGoalState?, failureCode?}`. Open chats keep their plugins until they restart. `/plugin enable <id>` in a chat would also reload that chat only. |

**Sign-in, in detail.** The SDK has a hidden `query.mcpAuthenticate(serverName)`, which Claude Code answers with `{requiresUserAction, authUrl}`. Claude Code then keeps a localhost callback listener open itself. The adapter bridges that to an ACP **URL-mode elicitation** (`elicitation/create` with `mode: "url"`, `mcp-oauth.js`). The client only has to open the URL. The browser then returns the code straight to Claude Code's listener, and the adapter polls `mcpServerStatus()` until the server is `connected`.

The bridge has two limits:

- It runs only for servers the **client** passed in `session/new`, at session start and after a `/mcp reconnect` of such a server (`startMcpAuthentication`, the `afterDelivery` of `localCommandMarkdown`). The user's own servers (user, project or local scope, claude.ai connectors, plugin servers) never get it. Coqo passes only its stdio `coqo-editor` server, which needs no OAuth.
- It runs only if the client advertises `elicitation.url`. Coqo does not ([ADR 0029](0029-agent-question-tools.md)).

So for the servers users actually sign in to, the working path is the CLI. **Coqo opens a terminal tab running the user's own `claude mcp login <name>` in the workspace.** Claude Code opens the browser, receives the redirect on its own localhost listener, exchanges the code and stores the token in its own credential store. Its documentation names that store as the macOS Keychain, and a credentials file in its configuration directory on Linux and Windows. Coqo sees only the terminal's output: no URL it acts on, no code, no token. That matches what Coqo already does for the agent's own login: `ProviderStatus.sign_in` is a `ProviderActionRun::Terminal` that opens `claude` for `/login`.

After a successful login, open chats still hold the server as `needs-auth` until they reconnect, so the reconnect button follows the sign-in.

### 3. What a generic ACP agent offers

Nothing structured. A generic agent may advertise an `/mcp`-like command in `available_commands`, but its name and output are its own, and the neutral crates must not decide by a slash-command name (chat.md). It may ask the user to open a page through URL-mode elicitation, which is the MCP-standard way for a server to ask for a sign-in. That is a per-request card, not a list, and Coqo does not advertise it yet. Anything else (`_meta`, `_`-prefixed methods) is agent-specific by definition.

So the Settings list exists only for providers that implement it. For every other agent, Settings shows the provider row and the line "This agent doesn't report its MCP servers or plugins."

## Decision

**Go.** Coqo adds a Settings page that lists the agent's MCP servers and plugins with buttons. The data and every action come from the user's own Claude Code: its CLI, and the adapter's commands in open chats. All Claude knowledge lives in `crates/agent-claude`, behind a neutral protocol shape.

1. **A neutral shape.** The protocol gets `agents/tools` (params: provider and workspace). It returns optional lists of MCP servers and plugins, or `null` when the provider doesn't report them.
   - An MCP row has an id, a name, a source label, a neutral state (`connected`, `failed`, `needsSignIn`, `connecting`, `disabled`, `pendingApproval`, or `other` with the agent's text), an optional error line, and its actions.
   - A plugin row has an id, a display name, a summary, an enabled flag, a scope label, and its actions.
   - Actions are `ProviderAction`s. `Daemon` actions run through `agents/runAction` with a row target. `Terminal` actions open a terminal tab. A new `ChatCommand { text }` kind sends `text` as a prompt to the workspace's open sessions of that provider.

   `crates/agents`, `crates/protocol` and `crates/coqo` decide nothing by a Claude name. The provider supplies every label and every sentence.
2. **Claude's plugins.** `agent-claude` runs `claude plugin list --json` in the workspace, only when the page is shown or refreshed. **Enable** and **Disable** are `Daemon` actions running `claude plugin enable|disable <id> --json` and reading its result line. The row then says the change applies to new chats. Settings offers no install, uninstall or marketplace actions: Coqo installs nothing, and the user can still type `/plugin install` in a chat, which the adapter serves.
3. **Claude's MCP servers.** `agent-claude` runs `claude mcp list` in the workspace, only when the page is shown or refreshed, never on a timer. A tolerant parser reads it: an unknown status keeps Claude's own words as `other`. It overlays each open chat's state from `system/init`, which it asks for with `emitRawSDKMessages: [{type: "system", subtype: "init"}]` in its session `_meta` and reads in `ClaudeExtensions`. The actions are:
   - **Sign in** (a server that needs it): `Terminal { claude, ["mcp", "login", <name>] }` in the workspace.
   - **Sign out**: `Terminal { claude, ["mcp", "logout", <name>] }`.
   - **Reconnect** (a server not connected in an open chat, and after a sign-in): `ChatCommand { "/mcp reconnect <name>" }`, sent only to the open Claude chats where that server isn't connected.
   - **Enable** and **Disable**: `ChatCommand { "/mcp enable|disable <name>" }`, offered only while the workspace has an open Claude chat, because there is no CLI equivalent.

   The chat shows a command sent from Settings as one compact row with the adapter's result, not as a user bubble.
4. **URL-mode elicitation stays off** ([ADR 0029](0029-agent-question-tools.md) unchanged). For Claude it would cover only servers that Coqo itself passes, and it needs no Coqo server today. It is the neutral path for other agents once one needs it. If Coqo turns it on, the client shows the URL and opens it only on the user's click, and the token never passes through Coqo.

**Fallback.** Suppose Claude Code changes the `claude mcp list` text, or a provider can't run the CLI.
- The MCP list falls back to the open chats' `system/init` (name, state, source), and the page says it shows open chats only.
- If neither source is available, the page shows the provider's `/mcp` and `/plugin` as chat commands, which already work, and offers the **Sign in** terminal, which needs no list.

If the adapter later exposes structured MCP status or control (an ACP extension method), `agent-claude` switches to it with no change to the protocol or the UI.

## Consequences

- No Claude Code file is read. The CLI runs only as the user's own binary, in the workspace, on a user action or a page view.
- `claude mcp list` health-checks every approved server on each run, which starts stdio servers briefly. It is run on page view and Refresh, never polled.
- Reconnect, enable and disable act per chat, because each chat is its own Claude Code process. That is why they go to the open chats, and why a closed workspace has nothing to reconnect.
- `/mcp` commands sent from Settings leave a small local-command entry in that chat's Claude history. `/plugin` would leave none, but Settings runs the CLI directly instead.
- Terminal mode (the official TUI) keeps Claude Code's own `/mcp` and `/plugin` menus. The Settings page shows the CLI's lists there too.
- Generic ACP agents get an honest empty state, and no Claude name reaches the neutral crates.

## As built (#674)

The neutral shape follows the decision, with these details:

- `agents/tools` returns `{mcpServers?, plugins?, note?}`; a provider whose `AgentProvider::tools` returns `None` (the default) gets both lists omitted. The provider gets the workspace's id, its roots, and its open sessions of that provider whose agent is running (`WorkspaceContext`).
- Wire names follow the protocol's convention for tagged enums: an MCP state is `{"kind": "needs_sign_in"}` (also `connected`, `failed`, `connecting`, `disabled`, `pending_approval`, and `other` with `text`), and the new action kind is `{"kind": "chat_command", "text", "sessions"?}`.
- Rows have an optional `detail` line from the provider, for "in 2 open chats" (#677) or "Applies to new chats" (#675).
- `ChatCommand.sessions` is optional: absent means every open chat of the provider in the workspace, and an empty list means none, so a narrowed list that comes out empty never widens to all.
- A chat command runs through its own method, `agents/chatCommand {provider, workspace, text, sessions?}`, which returns the sessions it was sent to and the ones it skipped (a turn running there). "Open" means not closed and with its agent running: a chat whose agent isn't running starts anew when it is next prompted, so a reconnect has nothing to do there.
- `agents/runAction` takes `target` and `workspace`; the provider gets them as an `ActionRequest` and checks both against what it offered.
- A turn from Settings is a `user_message` with `from: "settings"`. It goes to the agent verbatim (no prompt notes, no earlier-chat context), doesn't title the chat, isn't what `sessions/retry` sends, and when it ends normally the session's state, reason and status go back to what they were before it, so a reconnect doesn't make a blocked chat look done.

## Follow-up issues

Filed under epic #52 (M4):

- #674: the neutral `agents/tools` shape, row actions, and `ChatCommand`.
- #675: Claude's plugin list, with enable and disable through the CLI.
- #676: Claude's MCP list (`claude mcp list`), with Sign in and Sign out in a terminal.
- #677: reconnect, enable and disable through open chats, and the per-chat state from `system/init`.
- #678: the Settings page.

#674 blocks the other four, and #676 blocks #677.
