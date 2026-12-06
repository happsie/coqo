# 60. Codex integration: the Codex ACP adapter on the user's own `codex`

- **Status:** Accepted. A first run against a signed-in Codex is recorded under *What the real run found*; the list under *Unverified* still holds what it did not cover.
- **Date:** 2026-12-06
- **Issue:** #1089, epic #1088. Replaces the ACP half of the parked #59.

## Context

The maintainer asked for more agents, Codex first, working end to end like Claude (2026-12-06). PLAN §7.3 has always listed Codex CLI as an ACP agent, and ADR 0005 settled how an ACP agent that is somebody else's licensed tool runs in Coqo: an adapter Coqo installs on request, running the user's own unmodified CLI, signed in by the user in that CLI.

The questions here are which adapter, how it gets onto the machine, and where the lines are for OpenAI and ChatGPT logins.

## What we looked at

`codex` was not installed on the development machine, so nothing here comes from a run against Codex. It comes from the npm registry and from reading the adapter's published bundle (`dist/index.js` of 2.13.0), plus one trial install of the adapter (no Codex binary, no sign-in).

- **Two adapters exist.**
  - `@zed-industries/codex-acp` (0.16.0, Apache-2.0): a Rust binary that links Codex's crates, shipped as per-platform npm packages. **Deprecated** on npm: "replaced by `@agentclientprotocol/codex-acp`".
  - **`@agentclientprotocol/codex-acp`** (2.13.0 on 2026-12-05, Apache-2.0, repo `agentclientprotocol/codex-acp`): a Node program from the same organization as the Claude adapter. It starts **`codex app-server`** and translates between ACP and Codex's app-server protocol. It depends on `@agentclientprotocol/sdk` ~2.12.0 (the Claude adapter 0.113.0 uses 2.12.0 too) and on `@openai/codex` ^0.172.0.
- **Which Codex it runs:** `CODEX_PATH`, if set; otherwise the `@openai/codex` in its own `node_modules`, whose binary is an *optional* per-platform dependency of that package. With `CODEX_PATH` it spawns exactly that path with `app-server` as the only argument and its own environment.
- **Install:** `npm install --omit=optional @agentclientprotocol/codex-acp@2.13.0` gives 24 packages, 18 MB, **no Codex binary**, and `codex-acp --version` runs. Node: no `engines` field; its dependency `open` 11 needs Node 20.
- **Codex itself** (`@openai/codex`, 0.174.0) is Apache-2.0. The adapter is Apache-2.0. Nothing proprietary is installed, unlike the Claude Agent SDK (ADR 0005).
- **Auth, as the adapter does it:**
  - `initialize` advertises auth methods: `api-key`, `chat-gpt` (a browser login, hidden by `NO_BROWSER`), `chat-gpt-device-code` (only for a client that advertises URL elicitation) and `gateway` (only for a client that asks for it).
  - A login starts only when the client calls ACP `authenticate`, or when the adapter's environment has `DEFAULT_AUTH_REQUEST`. Otherwise a session request on a signed-out Codex fails with **`auth_required`**.
  - It pushes the identity Codex reports (`account/read` on the app-server) as `_auth/status_update`: kind (`account`, `api_key`, `gateway`, `none`), a label such as "ChatGPT Plus", and for a ChatGPT account the plan, email and workspace name.
  - Codex keeps its login in `~/.codex` (or `CODEX_HOME`). The adapter does not read it; the app-server does.
- **Session shape (ACP v1):** `loadSession`, `session/resume`, `list`, `close`, `fork`, `systemPrompt`, config options (model, reasoning effort, fast mode, mode), MCP servers over stdio and HTTP.
- **Modes:** `read-only` ("Requires approval to edit files and access the internet"), `workspace-write`, `agent` ("Auto review", the default) and `agent-full-access`, plus the user's own Codex permission profiles.
- **Tool calls:** shell commands with the same display-terminal `_meta` as the Claude adapter (`terminal_info`, `terminal_output_delta`, `terminal_exit`); file changes as diffs; an MCP tool call as `<server>: <tool>` with `_meta.is_mcp_tool_call` and `rawInput: {server, tool, arguments}` (#1090 reads these).
- **Its other switches** (environment): `CODEX_CONFIG` (JSON merged into the session's Codex config), `MODEL_PROVIDER`, `INITIAL_AGENT_MODE`, `APP_SERVER_LOGS`.

## Decision

1. **Adapter:** `@agentclientprotocol/codex-acp`, pinned exactly (`coqo_agent_codex::ADAPTER_VERSION`, 2.13.0). Not the deprecated Zed one. Not a client of `codex app-server` of Coqo's own: that would be a second protocol to keep up with, for what the adapter already does.
2. **The user's own Codex.** Coqo finds `codex` on the daemon's `PATH`, or takes the user-only setting `codex.command` (a full path), resolves symlinks, and hands it to the adapter as `CODEX_PATH`. Coqo never downloads, bundles, modifies or wraps Codex, and never runs it itself except as the sign-in terminal the user opens.
3. **Install on request, as ADR 0005 does.** The provider's action "Install Codex ACP adapter (npm)" runs `npm install --prefix <data dir>/codex-acp --omit=optional --save-exact … @agentclientprotocol/codex-acp@<pinned>`. Nothing is installed before the user asks, and `--omit=optional` keeps the adapter's own copy of Codex off the machine. This is an agent adapter, not a language server, so ADR 0045's managed installs don't apply; like the Claude adapter it needs the user's Node.js (20 or newer here) and npm.
4. **No login in Coqo. The rules of PLAN §7.3, for Codex:**
   - Coqo implements no OpenAI or ChatGPT login or OAuth flow, and **never calls ACP `authenticate`**. The ACP host advertises neither `auth.terminal` nor URL elicitation, so the adapter's device-code method is not even offered.
   - Coqo never reads `~/.codex` or `CODEX_HOME`: not `auth.json`, not the config, not the sessions.
   - Coqo never proxies Codex's traffic and sets no gateway.
   - A signed-out Codex fails the session with `AUTH_REQUIRED`. The chat says so and offers the provider's sign-in action: a terminal tab running the user's own `codex login`.
   - **The adapter's switches are not inherited** from the daemon's environment: `DEFAULT_AUTH_REQUEST` (it would make the adapter sign in by itself), `CODEX_PATH` (set again by Coqo), `CODEX_CONFIG`, `MODEL_PROVIDER`, `INITIAL_AGENT_MODE` and `APP_SERVER_LOGS`. The user's `CODEX_HOME`, `OPENAI_API_KEY` and `CODEX_API_KEY` pass through untouched: they are the user's configuration of their own Codex, and Coqo neither reads nor sets them.
   - Of the auth status, Coqo keeps kind, label and plan, as for Claude; the email and the workspace name are dropped in the ACP host.
5. **A provider crate of its own:** `crates/agent-codex` (`coqo-agent-codex`, provider id `codex-acp`, shown as "Codex"), the twin of `coqo-agent-claude`: detect, launch, the install action, the status in the user's words, and the roles. Only this crate knows Codex (docs/design/chat.md, "Agent neutrality"). What both adapters need from Node.js and npm lives once, in `coqo_acp_host::npm`, and `coqo-agent-claude` uses it too (#1093).
6. **Roles (#640):** `read-only` is both the planning mode (skeleton mode `always`) and the mode that asks before every change (commit drafts). No cheap model is named, since Codex's model ids depend on the user's plan; a draft runs at the lowest effort.
7. **Not for Codex (yet):** terminal mode (the `codex` TUI in a daemon PTY), Coqo's Claude Code plugin and its skills, and the guide appended to the system prompt. Codex gets Coqo's tools with the `coqo-editor` server's MCP instructions; the guide and the walkthrough prompt for any agent are #641.

## Consequences

- A second built-in provider. The chat's agent dropdown and the settings page list it whether or not Codex is installed; the status says what is missing.
- Two adapters to keep pinned and to upgrade deliberately. Both release often.
- **The adapter and the user's Codex can drift apart.** The adapter is built against `@openai/codex` ^0.172.0 and speaks Codex's app-server protocol, which is not frozen. A much older or newer `codex` on the user's machine may fail in ways only a run shows. If that turns out to bite, the status should compare `codex --version` with what the pinned adapter supports.
- `codex.command` is user-only: a project's settings can never choose the binary Coqo runs.

## What the real run found (#1092, #1106)

The gated check (`crates/coqod/tests/it/real_codex.rs`) ran on 2026-12-06 against **codex-cli 0.174.0** with **`@agentclientprotocol/codex-acp` 2.13.0**, signed in with ChatGPT Free, on main `09b54c3e`. 14 of 15 checks passed.

- **Codex writes files through its shell.** Asked to create `hello.txt` with one line, it used no edit tool. Behind a permission prompt it ran `printf '%s\n' 'hello from codex 7341' > hello.txt`: an `execute` tool call with no diff. The file was right (`edit` passed) and `diff` failed. This is Codex's usual way (`printf`, `sed -i`, `apply_patch` through the shell), so Coqo now diffs the work tree around every command call and attaches the changes to the call ([ADR 0061](0061-command-diffs.md), #1106).
- The other 14 checks passed.
- **Run again with ADR 0061** (same versions, the project a git repository): every check passed. This time Codex wrote the file with `cat > hello.txt <<'EOF' …`, again an `execute` call behind a permission prompt, and `diff` passed on that call.

## Unverified until a real run (#1092)

- That `session/new` on a signed-out Codex fails with `auth_required` (read in the source, not seen).
- The auth status the adapter pushes, and that the ACP host's reading of the Claude adapter's `_auth/status_update` fits it.
- Resume after a daemon restart (`session/resume`), and that Codex keeps the session on disk for it.
- That Codex connects to the `coqo-editor` MCP server from `session/new.mcpServers` and reads its instructions.
- Whether Codex writes files itself (expected, as Claude Code does) or through `fs/write_text_file`.
- Permission prompts in each mode, and plan updates.
- OpenAI's terms for third-party apps that drive Codex with a ChatGPT login. Codex and the adapter are open source, and other editors ship this adapter; Coqo takes the stricter line above regardless. **Re-check before release**, with Claude's (#129).
