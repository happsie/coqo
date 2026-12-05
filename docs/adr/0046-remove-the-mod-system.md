# 46. Remove the mod system

- **Status:** Accepted; partly superseded by [0055](0055-process-mods.md) (the "no extension point" decision: process mods are back as an extension point for third parties; features stay ordinary crates)
- **Date:** 2026-11-29
- **Issue:** #485. Supersedes [ADR 0033](0033-mods-from-github.md). Amends [ADR 0014](0014-editor-tools-and-mod-tools.md), [0018](0018-git-mod-and-protocol.md), [0023](0023-commands-and-keybindings.md), [0025](0025-search-mod.md) and [0032](0032-settings.md) where they describe mod packaging, mod commands and tools, or mod settings.

## Context

PLAN v1 made "everything is a mod": a public mod API, WASM and process hosts, a manifest, content mods, installs from GitHub, and a boundary check that kept built-in mods off kernel internals. The maintainer decided on 2026-11-29: "mod system will be removed. We are far beyond that now."

What happened since:

- No third-party mod was ever written. The only mod apart from the built-ins was the `hello` sample.
- The two hosts, `crates/mod-host-wasm` and `crates/mod-host-proc`, stayed empty stubs.
- Every real feature moved into normal crates (`coqo-lsp-client`, `coqo-syntax`, `coqo-symbols`, the daemon's services, the UI). Only git and search were still under `mods/`.
- The mod boundary check and the "everything is a mod" API cost indirection (a separate API crate every feature had to go through, a CI job, a fixture) and had no user.

## Decision

Coqo has no mod system. There are no third-party mods, no WASM or process hosts, no manifest for users, no marketplace, no install from GitHub and no mod boundary. Features are ordinary crates that depend on the kernel directly.

Claude Code plugins, skills and marketplaces are unchanged. They belong to the agent harness, not to Coqo ([ADR 0033](0033-mods-from-github.md) said the same for plugins).

### What moved where

| Before | After |
|---|---|
| `mods/git` (`coqo-mod-git`) | `crates/git` (`coqo-git`). Behaviour and the `git/*` methods are unchanged |
| `mods/search` (`coqo-mod-search`) | `crates/search` (`coqo-search`). The `search/*` methods are unchanged |
| `crates/mod-api` (`coqo-mod-api`) | Folded into `crates/kernel` (`coqo-kernel`): the service trait, contribution points, contribution value types, ids, the alerts service and errors are kernel modules (`coqo_kernel::contrib`, `coqo_kernel::points`, ...) |

### What was deleted

| Deleted | Note |
|---|---|
| `mods/hello` | The sample mod. Its command `hello.greet` and status item disappear from the app. The tests that used it load the same code as the fixture `coqo_kernel::testing::hello` |
| `crates/mod-host-proc`, `crates/mod-host-wasm` | Empty stubs |
| `scripts/check-mod-boundary.sh`, `scripts/test-check-mod-boundary.sh`, `fixtures/mod-boundary` | The boundary check and its self-test |
| `docs/mods/manifest.md` | The mod manifest reference |
| `sdk/` | A placeholder README for mod SDKs |
| `docs/spikes/s10-mods-from-github` | The install-from-GitHub prototype. Git history keeps it |

### CI

The job formerly named "cargo-deny and mod boundary" is now "cargo-deny". The mod boundary steps are gone. CLAUDE.md drops the mod boundary hard rule and the API-boundary check from the definition of done.

### What stays, on purpose

To keep this change mechanical, the kernel still has the in-process registration lifecycle that the built-in features (git, search, syntax, the Claude provider, workbench settings) use: a `Mod` trait, `ModContext`, `ModManager` and a small TOML manifest each built-in carries. It is internal plumbing, not an extension point. Replacing it with direct registration is a follow-up issue (#490).

## Consequences

- Four crates fewer, and one CI job less to explain.
- The commands, settings sections, MCP tools and alerts that features contribute still go through the kernel registries, so the palette, the settings page and `coqod mcp` work as before.
- A user can no longer add a command or a status item by dropping in a mod. Extending an agent is done with Claude Code plugins and skills.
- If an extension point is wanted later, it gets its own ADR, designed against real use.
- ADRs 0014, 0018, 0023, 0025 and 0032 keep their text as a record. Where they speak of mods, read "built-in features".
- PLAN §5 and §6 now describe the kernel and the built-in features. The M2 milestone, and the spikes S7 and S10, are dropped.

## Amendment (#490): direct registration

**Status:** Accepted, 2026-11-29.

The in-process lifecycle kept under "What stays, on purpose" is gone. Each built-in feature now registers directly at daemon startup:

- **A plain function per feature.** `coqo_git::register(&registries, GitOptions)`, `coqo_search::register(&registries)`, `coqo_agent_claude::register(&registries, ClaudeOptions)` and `coqod::settings::workbench::register(&registries)`. `coqod::builtins::register` calls them in order; a failure is logged and the daemon carries on without that feature, as an activation failure did before.
- **`coqo_kernel::Registries`** holds the service registry and the contribution registry, with the kernel's points declared. `Registries::registrar(provider)` returns a `Registrar`, which records which feature (`coqo.git`, `coqo.claude`, …) provides a service or makes a contribution. It has `provide`, `consume`, `declare`, `contribute`, `register_settings` and the matching withdrawals.
- **Removed:** the `Mod` trait, `ModContext`, `ModManager`, `BuiltinMods`, the guard and host, the manifest and every `coqo.mod.toml`, `API_VERSION` and the `semver` and `toml` kernel dependencies. `ModError` is now `KernelError`. Services have no provider kind: the latest registration wins and a withdrawal restores the one before.
- **Points kept:** only the ones something still reads: `settings`, `settings_sections`, `agent_providers` and `alert_sources`. The commands, keybindings, menus, views, status items, languages, LSP servers, debug adapters, MCP tools, slash commands, context providers and themes points had no consumer and were removed with their types. No built-in contributes an alert source yet. The engine still lists and accepts contributed ones, through `coqo.alerts@1`.
- **`commands/*` removed.** `commands/list` and `commands/run` served only the commands mods contributed. After #485 nothing contributed any, so the palette showed none. The routes, their protocol types, the codes 1901 and 1902 (not reused), and the UI's daemon-command provider are gone. The palette lists the UI's own commands as before.
- **MCP tools.** `McpToolService` holds only the daemon's built-in tools (`add_builtin`), the `lsp_*` tools of #451. The mod-tool half, with its name mangling and contribution watcher, is gone. `mcp/tools` and `mcp/call` are unchanged on the wire.
- **The `hello` fixture** (`coqo_kernel::testing::hello`) is deleted. Its tests covered the mod lifecycle and `commands/*`.

Protocol method names, settings ids and alert source ids are unchanged, except for the removed `commands/*`.
