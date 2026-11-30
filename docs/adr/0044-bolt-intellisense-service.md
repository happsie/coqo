# 44. The ⚡ bolt: a daemon intellisense service over the LSP manager, switches per workspace, an agent wake policy, and an install seam

- **Status:** Accepted
- **Date:** 2026-11-29
- **Issue:** #48 (epic #39; PLAN §7.1.1). Builds on [ADR 0042](0042-lsp-client.md) (the LSP manager) and [ADR 0041](0041-jvm-mixed-navigation.md) (Java and Kotlin side by side). Design: board 1, [`docs/design/bolt.md`](../design/bolt.md).

## Context

ADR 0042 runs language servers only when something calls `lsp/start`. "The bolt decides" was left open. PLAN §7.1.1 asks for a switch per language, with its state and memory, a global default of off and a per-repository default, state kept per workspace, and a clean shutdown that keeps index caches. #48 also asks for a policy for agents: an agent's language tool may wake a sleeping server, if the user allows it. The maintainer added that switching on a language whose server is missing installs it (#452, built separately).

PLAN §7.1.1 had the service as part of an `lsp` mod. Mods are set aside for now (features are built in normal crates), so it is a daemon service.

## Decision

**A daemon service, `coqo.intellisense@1`** (`crates/coqod/src/intellisense.rs`), drives `LspManager::start` and `stop`. The protocol is `intellisense/*` (`coqo-protocol` `methods::intellisense`, daemon token only):
- `list{workspace}`
- `set{workspace, language, on}`
- `install{workspace, language}`
- the topic `changes{workspace}`, live only: list again.

**A language is one switch.** It covers the servers of the registry that share a first language id (`kotlin`). A language with several servers (PHP: phpactor, intelephense) runs the one the user picked (`intellisense.php.server`), installed or not (a pick never falls back, #515: it shows as missing), else the first one installed.

**Companions** (added with #49). A server with `companion_of: [<language>]` has no switch of its own, and the bolt doesn't list it. Examples are ESLint, Emmet and the HTML/CSS/JSON servers, which are companions of TypeScript.
- It starts with its language when it is installed. A missing companion is skipped, and the language runs without it.
- It stops when none of its languages is on or woken by an agent.
- **Mixed Java and Kotlin are two rows,** Java (JDT LS) and Kotlin (kotlin-lsp). This matches ADR 0041's two servers, with their separate memory, and board 1.
- The bolt lists the languages that have files in the workspace, counted by extension from the workspace's file index. It also lists any language that is on, awake or not installed.

**On or off.** The first match in this order wins:
1. the bolt's switch for the workspace, kept in the workspace's state (`intellisense.switches`), so it survives restarts;
2. `intellisense.<language>.enabled` in the workspace's `.coqo/settings.toml` (until #556 the switch was `intellisense.<language>`, which made the language's table a value, so `intellisense.<language>.server` could not be saved beside it: the old key is still read, and the next write moves it);
3. the same key in the user's `settings.toml`;
4. off.

The row says which one applied (`source`).
- The first `list` for a workspace starts what should be on. A settings change applies at once.
- The UI asks for its open workspaces. Servers therefore start when a workspace is shown, not when the daemon starts.

**State and memory.** A row's state is `sleeping · starting · indexing · ready`, plus `failed`, `missing` and `installing`, derived from the manager's instances (ADR 0042's `ServerState`).
- The live RSS comes from the supervisor.
- The estimate ("~1.1 GB when on") is the most memory the language took in this workspace before (`intellisense.peaks`). Until it has run there, a typical figure per server is shown instead.

**Off stops the server cleanly** (`shutdown`, `exit`; the manager's stop) and frees its memory. Index caches live in the servers' own cache folders, and Coqo never removes them. The daemon's shutdown stops every server the same way. Giving JDT LS a per-root `-data` folder, so that its index survives too, is a follow-up in the manager (#465).

**The agent policy** is the function `IntellisenseService::agent_access(workspace, path)`, plus `agent_access_language`. The agents' language tools (#451) call it before using a server.
- **The language is on:** the call is allowed (`On`).
- **It is off and `intellisense.agents_wake` is on** (the default, user-only): the server starts for the agent (`Woken`). Every allowed call renews its idle time. After `intellisense.agent_idle_minutes` (default 10) with no agent call, a sweep stops it, unless the user switched it on meanwhile.
- **Agents may not wake servers:** the call is refused with "intellisense is off for Kotlin in this workspace…".
- **The server is missing:** the call is refused (`NotInstalled`), and nothing is woken.

The bolt shows a woken server as "woken by an agent". The switch stays the user's.

**The install seam is a trait,** `ServerInstaller { can_install, install(def, progress) }`, kept by the service.
- `NoInstaller`, the default until #452, refuses with `UNSUPPORTED` and says what to do instead.
- `install` runs it, and the row shows `installing` with its progress.
- `set(on)` on a missing server installs it first when the installer can, then starts it.

#452 provides an installer and changes nothing else.

**The UI** (`crates/coqo/src/intellisense/`) follows `intellisense/changes`, and asks again every 4 s while a server runs, to keep the memory live. It draws:
- the top bar's button ("Intellisense · 1 of 3") and its popover;
- the status bar's summary ("⚡ Kotlin on", "Java · syntax only") and the servers' memory;
- the ⚡ on file tabs whose language runs.

## Consequences

- PLAN §7.1.1 now describes a daemon service, two JVM rows, and the agent policy.
- Settings gain an "Intellisense" section: the agent policy (user-only), and one switch per built-in language (repository-overridable).
- #451's tools get a single place to ask. #452 gets a seam that needs no protocol change.
- A workspace that is never listed starts no servers, even when its settings turn languages on. That is acceptable: the UI lists every workspace it shows, and agents' tools ask the service first.
