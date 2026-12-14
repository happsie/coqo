# 67. The other ACP harnesses: OpenCode, Gemini CLI, Copilot CLI and more, as the user's own CLIs

- **Status:** Accepted. OpenCode ran for real (see *What was verified*); every other entry rests on the documents cited below.
- **Date:** 2026-12-14
- **Issue:** #1360. Related: #641 (the guide for any ACP agent), #642 (a default-agent setting).

## Context

The maintainer asked that Coqo handle most big agent harnesses that speak the Agent Client Protocol, OpenCode among them, beside Claude Code (ADR 0005) and Codex (ADR 0060). PLAN §7.3 named a crate `agent-acp` for "any ACP agent" from the start.

Claude Code and Codex need an adapter: an npm package that speaks ACP and runs the CLI. Many other harnesses now speak ACP themselves: the CLI has a flag or a subcommand that turns it into an ACP agent on stdio. For those Coqo needs no adapter and installs nothing. It only has to know the command.

## Evidence

Checked on 2026-12-14 against the ACP agent list (<https://agentclientprotocol.com/overview/agents>), the ACP registry (<https://github.com/agentclientprotocol/registry>, `registry.json` on its CDN) and each project's own documentation. "Registry" names the version the registry listed that day; none of the projects states a minimum version for ACP, except Kiro.

| Harness | Provider id | Runs as | Sign-in (the user, in a terminal) | Evidence |
|---|---|---|---|---|
| **OpenCode** | `opencode-acp` | `opencode acp` | `opencode auth login` | <https://opencode.ai/docs/cli/acp/>; registry 2.5.1 (MIT). Run for real here, version 1.18.30 |
| Gemini CLI | `gemini-acp` | `gemini --acp` | `gemini`, then choose a login | <https://geminicli.com/docs/cli/acp-mode/>; registry `@google/gemini-cli@0.73.0` with `--acp` (Apache-2.0) |
| GitHub Copilot CLI | `copilot-acp` | `copilot --acp --stdio` | `copilot`, then `/login` | <https://docs.github.com/en/copilot/reference/copilot-cli-reference/acp-server> (public preview); registry 1.0.125 |
| Cursor CLI | `cursor-acp` | `cursor-agent acp` | `cursor-agent login` | Registry 2026.12.10, args `["acp"]`. Cursor's own page (<https://cursor.com/docs/cli/acp>) redirected elsewhere on the day, so only the registry and a search snippet back it |
| Qwen Code | `qwen-acp` | `qwen --acp` | `qwen`, then choose a login | <https://qwenlm.github.io/qwen-code-docs/en/users/integration-zed/>; registry `@qwen-code/qwen-code@0.30.0` (Apache-2.0) |
| Goose | `goose-acp` | `goose acp` | `goose configure` | Registry 1.63.0, args `["acp"]`; <https://github.com/block/goose> (Apache-2.0) |
| Kiro CLI | `kiro-acp` | `kiro-cli acp` | `kiro-cli login` | <https://kiro.dev/docs/cli/acp/> (its login behaviour over ACP needs 2.37 or newer); registry 3.10.2 |
| Auggie (Augment) | `auggie-acp` | `auggie --acp` | `auggie login` | <https://docs.augmentcode.com/cli/acp>; registry 0.37.0 |
| Mistral Vibe | `vibe-acp` | `vibe-acp` | `vibe` | <https://docs.mistral.ai/vibe/code/use-vibe-in-other-ides>; registry 3.2.1 (Apache-2.0) |
| Kimi Code | `kimi-acp` | `kimi acp` | `kimi`, then `/login` | <https://moonshotai.github.io/kimi-code/en/reference/kimi-acp.html>; registry `@moonshot-ai/kimi-code@2.10.0` (MIT) |

Left out, and why:

- **Amp:** no native ACP. Only a community adapter (`amp-acp`) exists, and Coqo installs adapters only for the agents it has an ADR for.
- **OpenHands:** its ACP mode is marked experimental, and the CLI is no longer actively maintained (its docs).
- **Docker Agent (`docker agent serve acp <agent.yaml>`):** it needs an agent file of the user's, so it is not one command a catalogue can name. The custom agent covers it.
- **The long tail in the registry** (Cline, Codebuddy, Junie, Factory Droid, Devin, Kilo, Grok Build, Qoder, Poolside, Hermes and others): each may well work, but their sign-in and launch details were not confirmed from their own docs. The custom agent covers any of them; an entry can join the catalogue once its evidence is recorded here.

## Decision

1. **A new crate, `crates/agent-acp` (`coqo-agent-acp`, provider `coqo.acp`),** with a small built-in catalogue: per harness its provider id, display name, the executable to find on `PATH`, its ACP arguments, how to install it (text only), its sign-in command and a sentence on how to sign in, and its plan mode where checked. Each entry is a `HarnessProvider` over the existing `AcpProvider`: permissions, `fs/*`, `terminal/*`, the `coqo-editor` MCP server in `session/new`, plans, tool calls, diffs, modes and config options all come from the ACP host unchanged, read in plain ACP (`AcpStandard`, no adapter hooks).
2. **The user's own CLI, unmodified.** Coqo runs the executable it found with the documented arguments, in the daemon's environment (the user's login `PATH`, #505), and sets nothing else. It installs no harness and no adapter, never wraps the binary, never proxies its traffic.
3. **No login in Coqo, for every harness (PLAN §7.3, ADR 0060):** no login or OAuth flow, **never ACP `authenticate`**, and no reading of any harness's config or credential directories (`~/.config/opencode`, `~/.local/share/opencode`, `~/.gemini`, `~/.copilot`, `~/.cursor`, `~/.kiro`, `~/.vibe` and the rest). The ACP host already advertises neither `auth.terminal` nor URL elicitation, so harnesses that would offer an in-client login (OpenCode's `--login`, Kiro's terminal auth, Kimi's `login` method) don't. A harness that is signed out answers `auth_required`; the chat then shows its sign-in sentence and a button that opens its own sign-in command in a terminal tab (`ProviderActionRun::Terminal`). For Mistral Vibe that command is `vibe`, found beside `vibe-acp`.
4. **Listed whether installed or not.** Every catalogue harness is in `agents/providers`, after Claude and Codex. One that isn't found is not available, with the message "X isn't installed: `x` wasn't found on PATH. Install it (…), sign in there, then start a new chat." and no buttons. Detection is a `PATH` lookup on each listing, so a harness installed later shows up without a restart. The user-only setting `acp.harnesses` ("List the other ACP agents", on by default) turns the whole catalogue off for someone who wants only Claude and Codex in the menu; tests that run an in-process daemon turn it off too, so a harness installed on the developer's machine never becomes a test's default agent.
5. **Per-agent settings only for installed harnesses.** `register_provider_with(…, settings: false)` lists a provider without its "effort for new chats" and "auto-compact at" settings. A harness that is found when the daemon starts gets them; one installed later gets them after the next restart. Settings does not fill with rows for agents the user doesn't have.
6. **Missing capabilities degrade, as the host already does.** No `session/resume` and no `session/load`: once the agent has connected the provider reports `resume: false`, and a chat it can't take back after a restart fails with "the agent can't resume sessions" instead of hanging. No images: reported as `images: false` (#745). No modes: the chat has none. No `systemPrompt`: nothing is sent. MCP servers are passed over stdio, which every ACP agent must take.
7. **Roles:** OpenCode's `plan` (a value of its `mode` config option, seen in a real `session/new`) is its plan mode. No other harness names a plan mode, an asking mode or a cheap model: those features fall back safely until someone checks them against the real CLI.
8. **A user-defined agent**, because it is cheap on top of the catalogue: the user-only settings `acp.custom.name`, `acp.custom.command` (a full path or a name on `PATH`) and `acp.custom.args` (split on spaces, no quoting), section "Other ACP agents". With a command set, the daemon lists one more provider, `custom-acp`, built the same way; its sign-in button opens the command itself. Read at daemon startup, like `codex.command`. More than one custom agent is #1361.

## What was verified

- **Real OpenCode 1.18.30** on the development machine, never signed in by Coqo and with nothing of its config read: `initialize` advertised `loadSession`, `session/resume`, `close`, `fork`, `list`, MCP over HTTP and SSE, images and embedded context, and one auth method, "Run `opencode auth login` in the terminal". `session/new` answered with config options `model` and `mode` (`build`, `plan`), and an `available_commands_update` followed. The same `session/new` through Coqo's ACP host runs as the ignored test `a_real_harness_starts_a_session` (`COQO_REAL_HARNESS=opencode-acp`). No prompt was sent, so no model ran.
- **Everything else** runs against the scripted fake agent: detection on a fake `PATH`, the launch arguments of every entry, a full turn with the `coqo-editor` MCP server injected and no `authenticate`, `auth_required` and the sign-in terminal, and an agent with only what ACP requires (`FAKE_ACP_MINIMAL=1`).

## Unverified

- Gemini CLI, Copilot CLI, Cursor CLI, Qwen Code, Goose, Kiro CLI, Auggie, Mistral Vibe and Kimi Code were not installed here; their entries rest on the sources above.
- Whether the older `--experimental-acp` flag of Gemini CLI and Qwen Code still works. Coqo uses `--acp`; an older CLI exits, and the chat shows that the agent process exited.
- Whether Gemini CLI starts a session for a client that never calls `authenticate`, with a cached login. If not, it answers `auth_required` and the chat shows the sign-in text; Coqo will not call `authenticate` to get around it.
- Sign-in commands marked "then choose a login" or "then `/login`" were taken from the projects' general docs, not their ACP pages.

## Consequences

- Up to ten more rows in the composer's agent menu, each one line, the not-installed ones dimmed with the install hint in the tooltip (`docs/design/declutter.md`).
- A new harness is one catalogue entry plus its evidence in this ADR.
- Continuing a harness's chat in its own CLI (ADR 0059) is not offered; each would need its own resume command. Not in scope.
- #641 (the guide for any ACP agent) and #642 (the default agent) apply to these providers unchanged: they are ordinary ACP providers with ordinary ids.
