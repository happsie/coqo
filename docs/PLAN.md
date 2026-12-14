# Coqo: Product & Technical Plan

> Status: **DRAFT v2 for approval** · 2026-11-26
> v2 changes: Rust-native architecture, background daemon (`coqod`), open source (Apache-2.0), GitHub auth and name confirmed.
> After approval: design mocks (§14), then GitHub milestones and issues (§12).

> Terms used here and in issues (bolt, rail, dock, in-code card, skeleton, drift guard, ...) are defined in the [glossary](glossary.md).

---

## 1. Vision

**Agents write the code. Humans keep the knowledge.**

Teams that work 100% agentically ship faster, but over time they lose their grip on *what* got built and *why*. Coqo is an open-source desktop editor for macOS and Linux that treats the agent as the main author. Every feature is designed so the person who owns the code still understands it:

| Problem in agentic teams | Coqo answer |
|---|---|
| The plan is prose in chat, and the structure gets decided without you | **Skeleton** (Coqo's plan mode): the agent proposes the change as a map with steps on Coqo's code graph, you answer its decisions, give feedback and approve it, and the result is checked against it |
| Agent questions arrive as plain text with no code context | **Anchored questions**: the question is pinned to the exact lines it is about |
| "It's done": a 40-file diff nobody really reads | **Code walkthroughs**: changes in a logical order, with reasoning and risks |
| Review feedback gets typed into chat by hand | **Native diff with comment threads** that go straight back to the agent |
| PR review is a separate context switch | **PR Inbox** using the same diff and walkthrough tools |
| Several agents in several repos | **Multiple workspaces** in one window, plus an **alert center** for agents waiting on you |
| Closing the editor kills the agent | **Background daemon**: agents keep working while the UI is closed, and the UI reattaches when reopened |
| "Tests pass", but what actually ran? | **Live trace**: DAP probes record real values while the agent tests its change, and you can replay them later |

### Principles
1. **A small kernel.** The core is a small kernel with typed service and contribution registries. The editor, file tree, chat, git, and language support are built-in features that register with it. There is no mod system ([ADR 0046](adr/0046-remove-the-mod-system.md)).
2. **Chat sits next to code as an equal.** A chat session is a tab like a file. It can be split, docked, and kept around.
3. **Any provider, within the rules.** Claude comes first, then OpenAI and any OpenAI-compatible or ACP agent. Coqo never handles Claude subscription credentials (§7.3).
4. **Anchor everything to code.** Questions, skeleton steps, walkthrough steps, review comments, and trace values all use one anchor model.
5. **The UI can go away; the work goes on.** Agents, language servers, and traces live in the daemon, not in the window.
6. **Local-first and private.** No telemetry by default. Secrets go in the OS keychain. Trace data stays on the machine.
7. **Calm by default ("zen").** Floating rounded panels with breathing room, raised (tactile) buttons, and a relaxed, warm, low-contrast-but-accessible palette. Attention colours appear only when something actually needs you.
8. **Lean by default.** Full language intelligence is opt-in per language with the ⚡ **bolt** (§7.1.1). Syntax highlighting is always on.
9. **Care over speed.** Coqo is for engineers who care while going fast. The moments where a person reads, decides and understands (a skeleton review, a walkthrough, a review thread) are the product, not friction to minimise. They are designed so that approving means having understood, and are never reduced to a rubber stamp.
10. **Native speed.** GPU-rendered UI. Budgets: keystroke-to-paint under 8 ms (120 fps), cold UI start under 500 ms with the daemon running, a 100k-line file opens in under 200 ms, under 150 MB RAM for the UI.

---

## 2. Scope

**Platforms:** macOS (arm64 + x64) and Linux (x64 + arm64; Wayland + X11). Windows is not in v1, but nothing in the design should rule it out (GPUI supports Windows).
**Licence:** **Apache-2.0**, open source from day one.
**Native language support (built in):** Java, Kotlin, mixed Java+Kotlin, TypeScript, JavaScript, React (JSX/TSX), HTML, CSS, JSON, YAML, Markdown.
**Build systems:** Maven, first-class (multi-module, `mvnw`, surefire/failsafe). Gradle can come later; Gradle projects already get full Java and Kotlin language support, mixed ones included ([ADR 0058](adr/0058-mixed-gradle.md)).

**Not in v1:** Windows, real-time collaboration, remote/SSH development (the daemon design makes it possible later, §4.4), VS Code extension compatibility.

---

## 3. Technology decision

### 3.1 Recommendation: Rust end-to-end, with a GPUI native UI and a Rust daemon

| Layer | Choice | Notes |
|---|---|---|
| UI framework | **GPUI** (Zed's GPU-accelerated UI framework, Apache-2.0) | Metal on macOS, Vulkan/Blade on Linux. Built and used for exactly this kind of editor. |
| Component library | **gpui-component** (Longbridge, Apache-2.0), consumed through the `gpui-kit` umbrella crate | 60+ widgets: dock layout, virtualized list/table, markdown, **code editor (rope + tree-sitter, LSP diagnostics/completion/hover, stable at 200k lines)**, side-by-side diff. Spike S4 chose its editor, extended by Coqo ([ADR 0002](adr/0002-ui-editor-component.md)). |
| Async runtime | tokio (daemon), GPUI executor (UI) | |
| Text | rope (from gpui-component or `ropey`) + **tree-sitter** (highlighting, structure, re-anchoring, probe planning) | |
| Buffer sync UI↔daemon | Replicated buffers: operation log or CRDT (`yrs` is the candidate) | Spike S6 |
| LSP / DAP | own clients on `lsp-types` / DAP schema types | |
| MCP | **`rmcp`** (official Rust MCP SDK) | |
| ACP | **`agent-client-protocol`** crate (official) | |
| Storage | SQLite (`rusqlite`) + JSON files | |
| Git | `gix` (gitoxide) for fast reads (status, diff, log); `git` CLI for writes (commit, rebase, worktree) and for blame, histories and log search, to match `git` exactly ([ADR 0040](adr/0040-blame-and-history.md)) | |
| Terminal | `alacritty_terminal` + `portable-pty` | Same approach as Zed |
| Search / watch | ripgrep crates (`grep`, `ignore`), `notify` | |
| GitHub | `octocrab` + GraphQL | |
| Secrets / notifications | `keyring` (Keychain / Secret Service), `notify-rust` / macOS UserNotifications | |
| Packaging | `cargo-bundle` / `cargo-packager`: notarized `.app`/`.dmg`, AppImage + `.deb` + `.rpm` + Flatpak | |

**Licence hygiene:** GPUI and gpui-component are Apache-2.0. Most of Zed's *other* crates (`editor`, `project`, `language`, …) are **GPL-3.0 and must not be used**. CI runs `cargo-deny` to enforce this.

### 3.2 Why Rust over Electron

| | Full Rust (GPUI + Rust daemon) **(recommended)** | Rust daemon + Electron UI | All TypeScript (Electron) |
|---|---|---|---|
| Typing latency / scroll | Native GPU, Zed-class | DOM, VS Code-class | DOM, VS Code-class |
| UI memory | ~100–150 MB | ~400–600 MB | ~400–600 MB |
| Daemon footprint (runs all day) | ~20–50 MB, single static binary | ~20–50 MB | Node ~80–150 MB |
| Time to first dogfood | Slowest: more UI to build (diff view, popovers) | Medium | Fastest |
| Team skills | Rust required for core | Rust + TS | TS only |

Honest notes:
- Electron is not *slow* for editing (VS Code proves that), but it will never feel like Zed and it costs memory. JDT LS and kotlin-lsp use 1–3 GB on their own, so every saved MB counts on dev laptops running several workspaces.
- Not having the Claude Agent SDK in Rust is **not** a problem: Claude is integrated through ACP (the Claude Agent ACP adapter is built on that SDK) or the terminal mode. Both are separate processes anyway (§7.3).
- The **daemon protocol is the real boundary**. If the GPUI UI turns out too slow to build, an Electron or web UI can be plugged onto the same daemon later without touching agents, LSP, or trace. That makes the Rust bet reversible on the UI side.
- GPUI is pre-1.0. We get it as the `gpui-pre` crates.io snapshots of Zed's GPUI that gpui-component builds against, pinned exactly through `gpui-kit` ([ADR 0002](adr/0002-ui-editor-component.md)). We upgrade deliberately and keep our widgets behind our own `coqo-ui` facade. One crate of that stack, `gpui-base` (the editing engine), is vendored with a small additive patch for remote edits ([ADR 0008](adr/0008-editor-remote-edits-patch.md)), so each upgrade re-vendors it.

### 3.3 Alternatives rejected
- **Fork Zed:** GPL editor crates, and permanent rebasing.
- **Fork Code-OSS:** a huge workbench that is hard to reshape around chat, plus permanent rebasing.
- **Tauri:** WebKitGTK on Linux is inconsistent for heavy editor UIs, so it gets neither native speed nor Electron's consistency.

---

## 4. Architecture

### 4.1 Overview

```
 ┌──────────────── coqo (UI client, GPUI) ────────────────┐   ┌─ coqo (2nd window / CLI) ─┐
 │ workbench · editor · diff · chat · trace explorer       │   │  attaches to same daemon   │
 │ local buffer replicas                                   │   └─────────────┬──────────────┘
 └───────────────────────────┬─────────────────────────────┘                 │
                             │  Coqo Protocol (unix socket, 0600 + peer-cred check)
 ┌───────────────────────────┴──────────── coqod (daemon) ─────────────────────────────────┐
 │ Kernel: registries · event log · storage · secrets                                       │
 │ Per workspace: buffers (authoritative) · fs watch · git · LSP clients · DAP/trace ·      │
 │                agent sessions · GitHub poller · alert engine · MCP endpoint              │
 └──┬──────────┬───────────┬────────────┬──────────────┬─────────────────┬─────────────────┘
    │ stdio    │           │            │              │
  jdtls   kotlin-lsp     vtsls    java-debug/      claude-agent-acp,
                                  js-debug         codex, gemini …
                                                        │ stdio MCP
                                                   coqod mcp ──► daemon socket
```

### 4.2 What runs where

| Daemon `coqod` (survives UI close) | UI `coqo` (can come and go) |
|---|---|
| Workspaces and their state | Windows, layout, focus, themes |
| **Agent sessions** (agent processes are daemon children) | Chat rendering, input |
| Authoritative buffers, file watching, saving | Local buffer replicas (typing is instant locally), editor rendering |
| **LSP servers**: stay warm, so JDT LS indexing survives UI restarts | Completion, hover, and diagnostics *display* |
| Git, worktrees, GitHub polling | Diff and PR views |
| MCP endpoint for agents (`coqod mcp`) | Popovers for questions and walkthroughs |
| DAP sessions, trace capture, `traces.db` | Trace explorer, inline values |
| Alert engine + OS notifications | Alert center, badges |
| Feature logic (git, search, syntax, agents, alerts, …) | Rendering, views and decorations |
| Mod processes, their permission gate, the mod store ([ADR 0055](adr/0055-process-mods.md)) | Mod views rendered natively from view trees, mod tabs, panes, commands and status items |

### 4.3 Daemon lifecycle
- **Start:** the UI connects to `coqod.sock` (`$XDG_RUNTIME_DIR/coqo/` on Linux, `~/Library/Application Support/Coqo/run/` on macOS). If no daemon is running, it spawns one detached (`setsid`). Both sides handshake on protocol version and build. You can also enable *start at login* (systemd `--user` unit or launchd agent).
- **UI closed:** agents keep running. Blocking questions, permission prompts, and "agent finished" become **OS notifications sent by the daemon**. Clicking one launches the UI straight to that question. On macOS the daemon ships as a helper inside the `.app` bundle so notifications work.
- **Reattach:** the UI asks for a snapshot (workspaces, sessions, open questions, alerts, buffer state), then subscribes to the **event log** from the last sequence number it saw. Unsaved edits and chat history are all there.
- **Several clients:** more than one window, plus the `coqo` CLI (`coqo status`, `coqo agents`, `coqo open <ws>`), can attach at the same time.
- **Idle policy:** with no UI attached and no busy agent or trace, language servers shut down after N minutes (default 30) and the daemon exits after M minutes (default 60). There is an "always on" setting. Socket, lock, spawn and idle details are in [ADR 0007](adr/0007-daemon-lifecycle.md).
- **Updates:** a new UI with an older daemon keeps working if the protocol is compatible. Otherwise it offers to restart the daemon once agents are idle. Sessions resume after a restart through ACP `session/load` or Claude Code session resume, where supported. The daemon checks GitHub Releases, verifies them with minisign against a compiled-in key and swaps the install; the UI relaunches, and the daemon restarts once no agent turn runs, rolling back once if the new daemon does not start ([ADR 0031](adr/0031-in-app-updater.md), #349).
- **Crash safety:** agents run in their own process groups, and the event log and transcripts are persisted to SQLite. After a daemon crash the supervisor restarts it and resumes sessions where the agent supports that.
- **Sessions the agent can't resume** are marked ended ("Can't resume"), never silently restarted behind their transcript. "Start a new chat with this context" carries the old transcript into a new session, and forks work the same way, from a chosen prompt. Retry sends the last prompt again, and closed chats reopen from the CHATS history ([ADR 0026](adr/0026-session-resume-and-forks.md)).

### 4.4 Coqo Protocol
- JSON-RPC 2.0 with length-prefixed frames over the Unix socket. MessagePack encoding is negotiable for hot paths (buffer ops, trace streams). Supports request/response, notifications, and **subscriptions** with sequence numbers.
- Versioned, documented schema (`protocol/`). The Rust types in `crates/protocol` are the source of truth. A JSON Schema and a TypeScript client stub are generated from them for tooling and possible future UIs ([ADR 0003](adr/0003-coqo-protocol-v0.md)).
- The handshake (`coqo/hello`: protocol version + build) is frozen across versions. Equal major versions are compatible, and an incompatible one is reported as a clear error, never a hang. Subscriptions resume from the last seen sequence number, or fail with a resume-gap error that tells the client to re-snapshot.
- **Buffers** replicate as a daemon-authoritative op-log: UI replicas apply their own edits immediately and send ranged edits (`buffer/edit`, UTF-8 byte offsets) against a buffer revision; the daemon publishes every accepted change on the `buffer/changes` topic, with the buffer revision as its sequence number, and agents edit at head. See [ADR 0006](adr/0006-buffer-replication.md) for the messages, undo and anchors, and [ADR 0010](adr/0010-replicated-buffers.md) for replica ids, disk merges, saving and the journal.
- Because the protocol is transport-agnostic, running `coqod` on a remote machine over SSH later is straightforward. That gives remote development without changing the UI.

---

## 5. Kernel and built-in features

Coqo had a mod system, with WASM, process and content mods, a manifest and a mod marketplace. It never had a third-party mod, and every real feature had moved into a normal crate, so it was removed ([ADR 0046](adr/0046-remove-the-mod-system.md), which supersedes [ADR 0033](adr/0033-mods-from-github.md)). Built-in features are ordinary crates, with no mod API and no mod boundary between them and the kernel.

**Mods are back, as an extension point for third parties only ([ADR 0055](adr/0055-process-mods.md)).** A mod is a program in any language that `coqod` supervises and talks JSON-RPC to over stdio. It draws by sending a declarative *view tree* that Coqo renders natively, and contributes tabs, sidebar panes, palette commands, status items and MCP tools through the same registries the built-in features use. It may call an allowlist of protocol methods, reads and writes (propose edits, write files in the workspace's roots, stage and commit, questions, alerts), each gated by a permission the user granted. Mods are installed from a git repository pinned to a commit and never updated by Coqo itself (Settings shows how many commits behind they are, links the compare view, and updates only after review), or run from a local folder for development. Settings → Mods can browse GitHub repositories with the topic `coqo-mods`; that is discovery only, Coqo doesn't review mods. They don't change the editor surface or any core feature.

`crates/kernel` (`coqo-kernel`) keeps the registries that built-in features register with:

- **Services:** typed, versioned services (`coqo.git@1`, `coqo.intellisense@1`, `coqo.annotations@1`, `coqo.agents@1`, …) that one feature provides and another consumes (`coqo_kernel::Service`, `coqo_kernel::ServiceRegistry`).
- **Contribution points:** the settings schema (sections and typed fields, [ADR 0032](adr/0032-settings.md)), agent providers and alert sources (`coqo_kernel::points`). Commands and keybindings live in the UI's command registry ([ADR 0023](adr/0023-commands-and-keybindings.md)); the daemon's MCP tools live in its tool service, and agents get them through `coqod mcp` ([ADR 0014](adr/0014-editor-tools-and-mod-tools.md)).
- **Alerts service and errors:** the shared alert source API and the kernel error types.

Built-in features register once at daemon startup with a plain function each, such as `coqo_git::register(&registries, options)`, called from `coqod::builtins`. A `Registrar` names the feature that provides a service or makes a contribution. There is no lifecycle, manifest or version check ([ADR 0046](adr/0046-remove-the-mod-system.md#amendment-490-direct-registration)).

Skills, slash commands and agent plugins belong to the agent harness (Claude Code plugins), not to Coqo.

---

## 6. Built-in features catalog

| Feature | Responsibility |
|---|---|
| `workbench` | Layout/docking, tab groups, command palette, keybindings, settings UI, themes |
| `editor` | Code editor: multi-cursor, splits, folding, sticky scroll, minimap (optional), vim mode (optional) |
| `files` | File tree, fuzzy finder, file operations |
| `search` (`crates/search`, `coqo-search`) | Project search/replace ([ADR 0025](adr/0025-search-mod.md)); symbol search is a daemon service for now ([ADR 0043](adr/0043-workspace-symbol-index.md)) |
| `terminal` | Integrated terminal tabs (daemon-owned PTYs, in `coqod` and `coqo`, see [ADR 0009](adr/0009-daemon-terminals.md)) |
| `lsp` | Generic LSP client (diagnostics, completion, hover, nav, rename, code actions, inlay hints, semantic tokens, formatting) + ⚡ bolt lifecycle (`coqo.intellisense@1`) |
| `syntax` | tree-sitter highlighting, folding, outline, symbol tags, which are always on (§7.1.1) |
| `lang-web` | TS/JS/React (vtsls), ESLint, Prettier, HTML/CSS/JSON servers, Emmet |
| `lang-java` | Eclipse JDT LS (Maven import via m2e) |
| `lang-kotlin` | JetBrains `kotlin-lsp` |
| `jvm-mixed` | Mixed Java+Kotlin: per-language routing, navigation stitched across the two servers, Kotlin classes on JDT LS's classpath, compile-on-save to keep diagnostics clean (§7.2, [ADR 0041](adr/0041-jvm-mixed-navigation.md)) |
| `maven` | Module tree, goals, run configs, test explorer, dependency tree, agent tools |
| `git` (`crates/git`, `coqo-git`) | Status, hunk staging, commit, branches, **worktrees**, stash, blame, log |
| `diff` | Shared diff component + comment threads |
| `agents` | Chat UI, AgentProvider API, sessions, @-mentions, permission prompts |
| `agent-claude` | Claude: ACP (your own Claude Code login), terminal mode, API key, Bedrock/Vertex |
| `agent-codex` (`crates/agent-codex`) | Codex CLI: ACP, your own `codex` and login ([ADR 0060](adr/0060-codex-integration.md)) |
| `agent-openai` | OpenAI API (native loop) |
| `agent-acp` (`crates/agent-acp`) | The harnesses that speak ACP themselves (OpenCode, Gemini CLI, Copilot CLI, Cursor CLI, …) and one user-defined ACP agent, each the user's own CLI ([ADR 0067](adr/0067-acp-harnesses.md)) |
| `agent-native` | Coqo's own agent loop for API-key providers (Anthropic, OpenAI, OpenAI-compatible, Ollama, OpenRouter) |
| `mcp` | MCP client + server manager UI (native loop) |
| `editor-mcp` | `coqod mcp` endpoint + MCP tool registry (§7.4) |
| `annotations` | Anchor engine + anchored questions (§7.5) |
| `walkthrough` | Walkthrough schema, skill, coverage guard, player (§7.6) |
| `skeleton` | Skeleton proposals, the skeleton review, the contract and the drift guard (§7.11) |
| `workspaces` | Workspace rail, worktree workspaces (§7.9) |
| `alerts` | Alert engine, center, badges, OS notifications (§7.9) |
| `github` | PR inbox and review (§7.8) |
| `trace` / `dap` / `dap-jvm` / `dap-js` | Live trace + interactive debugging. `dap-jvm` wraps kotlin-lsp DAP / java-debug / `coqo-jvm-probe` (§7.10) |
| `mods` | Process mods for third parties: the host in `coqod`, the view-tree renderer, `ModTab`/`ModPane`, Settings → Mods, pinned installs from git ([ADR 0055](adr/0055-process-mods.md)) |

---

## 7. Feature design

### 7.1 Editor core (Zed-level editing)
Multi-cursor and column selection, split panes, tab groups, fuzzy file and symbol finder, project search, outline and breadcrumbs, go to definition / references / implementation, rename, code actions, format on save, inlay hints, diagnostics panel, semantic highlighting, indent and bracket guides, folding, sticky scroll, optional vim mode, terminal, tasks/run configurations ([ADR 0066](adr/0066-run-configurations.md): `.coqo/run.toml`, runs in `coqod` per worktree with a port each, a Run tab and a ▶ Run button on the worktree strip; [design](design/run.md)), and a large-file mode. The starting point is gpui-component's code editor, extended by Coqo where it falls short (anchored popovers, inline ghost values; see [ADR 0002](adr/0002-ui-editor-component.md)).

**Language servers** ([ADR 0042](adr/0042-lsp-client.md)): the daemon's `coqo-lsp-client` runs one instance per (server, project root) and mirrors every open buffer into it with incremental sync. A request goes to every enabled server whose file pattern matches, and the answers are merged. So a mixed Java and Kotlin project has JDT LS and kotlin-lsp side by side. Navigation is complete (definition, declaration, type definition, implementation, references, document and workspace symbols, type and call hierarchies). Go to definition on a symbol's own declaration (a Ctrl/Cmd+click on it) shows its usages instead, as IntelliJ does: the only one opens at once, several are listed to pick from, a line once (#1036); go to declaration there does the same, and a server with no declaration for a place is asked for its definition (#1074). Its results are `workspace`, read-only `external` (library sources, `rust-src`) or `virtual` targets (`jdt://`, `jar:` classes, fetched with `lsp/virtualDocument`, and carrying the class's binary name for cross-language stitching). Rename, code actions and formatting apply through the buffers. A crashed server restarts with backoff and gets the live text back.

**Installing servers** ([ADR 0045](adr/0045-language-server-installs.md)): turning a language on is all it takes. When its server isn't found, Coqo installs it under `<data>/language-servers/<id>/<version>/`, never system-wide, never on `PATH`, never with sudo. A release download is pinned in the registry with the upstream's SHA-256 and checked before it is unpacked (JDT LS, kotlin-lsp, phpactor, rust-analyzer). An npm server runs through the user's own npm with `--ignore-scripts` (vtsls), and gopls through the user's own `go install`. What a server needs to run and to import the project is installed the same way when the user has no qualifying copy (#687): *managed runtimes* under `<data>/runtimes/<name>/<version>/`, pinned per platform and SHA-256 verified, shared between servers and removed after 30 days unused. Java and Kotlin get a JDK 25 for JDT LS, the JDKs a Gradle build's toolchain pins (passed to Gradle) and Maven, and a Gradle wrapper that is an official release's is trusted; an unknown wrapper asks once, with one click on the bolt row. Other runtimes (Node, Go, PHP) are detected and a missing one is named, until #688 installs them too. Settings → Language servers says what an install fetches, from where and how big, shows each server's state (Not installed, Installing… with progress, the version and whether it is Coqo's or yours), and offers Update when a newer Coqo pins a newer version, Roll back to the version kept, and Remove. A server the user installed always wins, unless it says its build has expired: then Coqo skips it for its own copy, and says so (#817).

**Live agent edits:** agent edits arrive in open buffers live, as tracked changes, even in files with unsaved user edits. ACP agents that write through the client (`fs/write_text_file`, served by the daemon) go straight into the replicated buffer. Claude Code writes files itself, so for Claude the daemon takes the diff from the ACP tool call (it arrives before the write) and reconciles open buffers through a workspace file watcher ([ADR 0005](adr/0005-claude-integration.md)). A file an agent changes through a shell command (Codex's usual way) has no such diff, so the daemon compares the git work tree before and after each command's tool call and adds the changed files to the call as diffs; they show and are reviewed like any edit ([ADR 0061](adr/0061-command-diffs.md)).

### 7.1.1 ⚡ Bolt: on-demand language intelligence
A JVM language server alone can use 1–3 GB, and often you only want to read code or watch an agent work. Coqo therefore splits language support into two layers:

| Layer | Always on? | Provided by | Features |
|---|---|---|---|
| **Syntax** | ✅ always | tree-sitter via `coqo-syntax`, in the UI and the daemon (`syntax/*`), no server process ([ADR 0011](adr/0011-syntax-layer.md)) | Highlighting, folding, bracket matching, indentation, outline/breadcrumbs, tree-sitter workspace symbol search and approximate definition/references ([ADR 0043](adr/0043-workspace-symbol-index.md)), word completion, and anchors/walkthrough/trace structure |
| **Intellisense** | ⚡ opt-in per language | LSP servers in the daemon | Semantic completion, go to definition/references, rename, diagnostics, code actions, inlay hints, formatting |

- **The bolt button** in the top bar shows how many languages have intellisense on ("1 of 3"). Its popover lists each language in the workspace with its server, its state (`sleeping · starting · indexing · ready`), live memory use, and a switch. The status bar shows the same state in short form, and a tab shows a small ⚡ badge when its language has intellisense on. Java and Kotlin are two languages with a switch each, run by JDT LS and kotlin-lsp ([ADR 0041](adr/0041-jvm-mixed-navigation.md), [ADR 0049](adr/0049-language-servers-defaults-and-layering.md)). A user who picks JetBrains' IntelliJ server gets one process per project root for both, which stays up while either is on ([ADR 0047](adr/0047-intellij-server-for-jvm.md)). The design is in [`docs/design/bolt.md`](design/bolt.md).
- **Several servers per language** ([ADR 0049](adr/0049-language-servers-defaults-and-layering.md)): a language lists its servers in order. **Alternatives** do the same job, and one runs: the first one installed, unless the user picks one explicitly in the bolt or Settings (`intellisense.<language>.server`). A pick never silently falls back: a missing pick shows as missing. An alternative can run only when picked (the IntelliJ server). **Additions** run beside whichever alternative runs and start and stop with the language (ESLint beside vtsls), optionally only in a project with a marker file or config (Ruff only with `ruff.toml` or `[tool.ruff]` in `pyproject.toml`). Server definitions are Rust, one module per language under `coqo_lsp_client::lang`.
- **Which layer answers** ([ADR 0049](adr/0049-language-servers-defaults-and-layering.md), [ADR 0056](adr/0056-ask-a-loading-server-first.md)): when a server for the file is enabled and *Ready*, it answers navigation and hover. A server that is starting or loading the project is asked first too, and its answer wins when it finds something within 3 s. When it is off, missing or crashed, finds nothing, or fails a request, the symbol index's resolver and tree-sitter answer ([ADR 0043](adr/0043-workspace-symbol-index.md)). The UI says which source answered. The language server is primary when it runs; the index is the base that is always on.
- **Per-workspace memory:** bolt state is saved per workspace and language. There is a global default (off, `intellisense.<language>.enabled` in the user's settings, beside the server choice `intellisense.<language>.server`; the former `intellisense.<language>` is still read and moved on the next write, #556) and a per-repo default in `.coqo/settings.toml`. The workspace's switch wins over both.
- **Agents and the bolt:** an agent's language tool asks the bolt first (`agent_access`). A language that is on is served. One that is off is started for the agent when the user allows it ("Let agents wake a sleeping server", on by default), and sleeps again after `intellisense.agent_idle_minutes` (10) without an agent call. Otherwise the tool says "intellisense is off for <language>". Whatever the bolt, agents also get Coqo's own symbol index: `find_symbol` and `find_references_approx` (approximate, labelled so; [ADR 0043](adr/0043-workspace-symbol-index.md), #205).
- **Missing servers:** a language whose server is not installed shows "Not installed" and **Install**. Switching it on installs it first, through the service's `ServerInstaller` seam ([ADR 0045](adr/0045-language-server-installs.md)). A server the user brings under their own license is never installed: when the user picks JetBrains' IntelliJ server and it isn't found, the row says "Needs JetBrains' IntelliJ server (your license)", with a link to its docs ([ADR 0047](adr/0047-intellij-server-for-jvm.md)).
- **Workspace symbols:** the daemon keeps a tree-sitter index of the definitions in every code file of an open workspace, following the watcher and unsaved buffers and saved across restarts. It serves the palette's `@` mode and, whenever the file's server isn't Ready, go to definition and references (a best guess or approximate answer is labelled as such). With the bolt on, a server's `workspace/symbol` results merge into the same search through a provider seam ([ADR 0043](adr/0043-workspace-symbol-index.md)).
- **Sleep, not kill:** turning the bolt off shuts the server down cleanly. Where the server supports it, its index cache is kept on disk, so turning it back on later is fast.
- Implemented as the daemon's `coqo.intellisense@1` service (`intellisense/*`, [ADR 0044](adr/0044-bolt-intellisense-service.md)) over the LSP manager ([ADR 0042](adr/0042-lsp-client.md)), so language servers only declare themselves in the registry and don't manage their lifecycle.

### 7.2 Languages, JVM, and Maven
- **TS/JS/React/HTML/CSS:** vtsls, ESLint LSP, Prettier, html/css/json servers, Emmet. Tree-sitter grammars handle highlighting. vtsls uses the project's own TypeScript from `node_modules`, and formatting uses the project's own Prettier when it has one (#49). ESLint, Emmet and the HTML/CSS/JSON servers are *companions* of TypeScript: they run when the bolt is on for TypeScript and have no switch of their own ([ADR 0044](adr/0044-bolt-intellisense-service.md)).
- **PHP:** Phpactor (MIT) by default, installed as a pinned `.phar` (needs the user's PHP 8), or Intelephense when the user has it installed (never downloaded: proprietary). They are alternatives (§7.1.1): the first installed runs, and `intellisense.php.server` picks one explicitly. Roots are Composer's (the outermost `composer.json`); the project's `vendor/bin/php-cs-fixer` formats when it has one (#448).
- **Go:** gopls (#449): on `PATH`, else Coqo's managed `go install`. A file's root is the outermost `go.work` above it, else its `go.mod`. gofumpt, staticcheck and build flags are settings (`lsp.gopls.*`); formatting is gopls's gofmt.
- **Rust:** rust-analyzer (#453): the user's own (on `PATH`, or the rustup component), else Coqo's managed copy of the official release. Roots follow Cargo workspaces and `rust-project.json`. Check on save runs `cargo check` or `clippy`, in a target dir of Coqo's own, so it never fights the user's `cargo build`. Each language's servers are a module of `coqo_lsp_client::lang` ([ADR 0042](adr/0042-lsp-client.md), "Language integrations").
- **Java, Kotlin and mixed projects: JDT LS and kotlin-lsp, for everyone** (decided 2026-12-01, [ADR 0049](adr/0049-language-servers-defaults-and-layering.md), superseding the 2026-11-29 "JetBrains only in v1"). Both install on demand from pinned releases ([ADR 0045](adr/0045-language-server-installs.md)), and no experimental setting is needed (`intellisense.jvm_free_servers` is gone, #619).
  - **Java:** JDT LS with Maven import (m2e), plus the java-debug plugin bundle that is also used for trace (§7.10). JDT LS 1.63 runs on Java 25, which can differ from the project's JDK: Coqo finds one and passes the JDKs it finds as the project's runtimes. Each project keeps its own JDT LS workspace under Coqo's data folder, so turning Java off and on doesn't import it again. JDT LS never deletes other compilers' classes (#81, ADR 0042 "Language integrations").
  - **Kotlin:** JetBrains `kotlin-lsp`. According to the Kotlin docs it supports JVM Gradle and **Maven** projects.
- **Opt-in: JetBrains' "Java and Kotlin by IntelliJ IDEA" server** (#460, [ADR 0047](adr/0047-intellij-server-for-jvm.md)). It is an alternative for Java and Kotlin that runs only when the user picks it, never automatically. One headless IntelliJ (`intellij-server --stdio`) serves `.java`, `.kt` and `.kts` with IntelliJ's own navigation across the two, as one process per project root with its own system folder under Coqo's data folder. The project's JDK comes from Coqo's JDK discovery. The server is ready when its import reports it has finished.
  - **The user's own, licensed install.** The server is commercial (an IntelliJ IDEA Ultimate subscription), and the rule is as hard as §7.3's for Claude. Coqo launches only the user's own unmodified install, and never downloads, bundles or redistributes it. It never accepts the EULA, starts a trial, or handles license keys, license servers or JetBrains sign-in, and never passes `--eula`, `--license-key` or `--license-server`. The user sets it up in JetBrains' own flow.
  - **Finding it:** `lsp.intellij-server.command`, then `PATH`, then the user's VS Code extension (`JetBrains.intellij-server`, in VS Code, Cursor, VSCodium or Windsurf) and JetBrains Toolbox. Only the folder names are listed; Coqo reads nothing in the editors' settings or in JetBrains' config. When it isn't found, the bolt says "Needs JetBrains' IntelliJ server (your license)" with a link to its docs. When it isn't activated, the bolt shows what the server says, with "Activate it in JetBrains' own flow".
  - Measured with S1's 36 cases on the maintainer's licensed machine (`crates/lsp-client/tests/intellij.rs`, docs/testing.md).
- **Mixed Java+Kotlin.** Both languages live in the same Maven or Gradle project (Gradle: [ADR 0058](adr/0058-mixed-gradle.md), an init script for JDT LS's import instead of `.classpath` entries, and the glue compiling with `gradlew`), each gets full editing support, and the project compiles and runs. **Code navigation crosses the boundary** (changed 2026-11-29, [ADR 0041](adr/0041-jvm-mixed-navigation.md)): go to definition, references, implementations, and type and call hierarchy work from Java into Kotlin and from Kotlin into Java, as one experience (#451). The IntelliJ server, when picked, does this itself. The default path, JDT LS and kotlin-lsp, needs the following (#83); until it lands, the symbol index's resolver already crosses between the two languages ([ADR 0043](adr/0043-workspace-symbol-index.md)):
  - Routing: `.java` files go to JDT LS and `.kt` files go to kotlin-lsp. Both servers attach to the same Maven project. kotlin-lsp answers nothing anchored in a `.java` file, and JDT LS doesn't see Kotlin on its own, so `jvm-mixed` **stitches** the two:
    - a JDT LS result in a Kotlin class file is mapped to the `.kt` source through the class file's `SourceFile` attribute and the declaration in that file (#83);
    - a Java name that JDT LS can't resolve yet (a Kotlin declaration not compiled yet) is matched by kotlin-lsp's symbols and confirmed by its references;
    - references, callers and implementations in the other language are found by text, and each hit's own server confirms it;
    - the results of the two servers are merged.
  - Build: the standard mixed setup, where `kotlin-maven-plugin` compiles first (both `src/main/kotlin` and `src/main/java` as source dirs, execution id `kotlin-compile`, which kotlin-lsp's Maven import recognises), followed by `maven-compiler-plugin`. The `maven` feature includes a **mixed-project doctor** that checks the plugin ordering, the source dirs, and that the IDE metadata JDT LS writes (`.project`, `.classpath`, `.settings/`) is ignored, and offers a fix.
  - No conflicts, and no false errors. As shipped, JDT LS never reads Kotlin classes. Its build also deletes the Kotlin compiler's output from `target/classes`, which then breaks an incremental `mvn compile` (spike S1). `jvm-mixed` therefore:
    - turns the scrub off (`cleanOutputFolder=ignore`);
    - copies the Kotlin output into `target/coqo-kotlin-classes/`, which it adds to each module's `.classpath` as a library;
    - on a `.kt` save, compiles the module's Kotlin (`mvn -o -fn -Dmaven.main.skip=true compile -pl <m> -am`; JDT LS compiles the Java), copies the classes and notifies JDT LS. Java diagnostics were clean about 3 s after the save on the fixture in the spike, and 16 s through Coqo on a loaded machine (#83, ADR 0041); #717 brings it back to S1's time.
    - m2e's "plugin execution not covered by lifecycle configuration" notes on the `pom.xml` stay for now: they are information, not errors.
  - **Spike S1** ([ADR 0041](adr/0041-jvm-mixed-navigation.md)) measured this on `fixtures/checkout-service`. It passed 36/36 navigation cases, against 14/36 for kotlin-lsp alone and 15/36 for plain routing. Warm definition took 6 ms p50 and 62 ms p95, and the two servers used about 2.2 GB.
- Language servers live in the **daemon**, so the JVM servers **stay indexed across UI restarts**.
- **Testing language servers** ([ADR 0049](adr/0049-language-servers-defaults-and-layering.md)): no CI job installs a language server. CI tests the logic with the scripted mock server, and the real-server tests in `crates/lsp-client/tests` skip when the server is missing. A PR that changes a language checks it against the real server, locally and in the running app, and lists each check with the server's version. The maintainer's manual test is the acceptance gate.
- **Maven:** detects `pom.xml`/`mvnw`, shows a module tree with goals and plugins, handles run configs, parses surefire/failsafe reports into a test explorer, and shows the dependency tree. Agent tools: `maven_run`, `maven_test`, `maven_modules`.

### 7.3 Agent chat (first-class)

**Placement:** a chat session is a **full tab in the main tab area, exactly like a file**. It is not a side panel. It opens full width by default, with the conversation in a centred reading column and a **session panel** inside the tab showing the agent's status and, once there is something in them, its plan, walkthroughs and skeleton (a card with nothing in it is not shown, ADR 0065); the changed files (with a "Review diff" link) and open questions are on the summary row above it. Like any tab it can be split, moved or dragged next to a file. The sidebar lists the workspace's chats so you can switch between them quickly. Each workspace can have several sessions, and they live in the daemon, so they keep running when the UI closes.

**AgentProvider kinds.** All of them render in the same chat UI:

| Kind | How | Examples |
|---|---|---|
| **ACP agent** | The daemon runs the agent as an ACP client. It renders messages, plans, tool calls, and diffs, answers permission requests, serves `fs/*` and `terminal/*`, and **injects the `coqo-editor` MCP server** in `session/new.mcpServers`. | **Claude** (`@agentclientprotocol/claude-agent-acp`, built on the Claude Agent SDK; Coqo installs it from npm and points it at your installed `claude` with `CLAUDE_CODE_EXECUTABLE`, [ADR 0005](adr/0005-claude-integration.md)), **Codex CLI** (`@agentclientprotocol/codex-acp`, installed from npm and pointed at your installed `codex` with `CODEX_PATH`, [ADR 0060](adr/0060-codex-integration.md)), and the harnesses that speak ACP themselves, run as your own CLI with no adapter: **OpenCode** (`opencode acp`), Gemini CLI, GitHub Copilot CLI, Cursor CLI, Qwen Code, Goose, Kiro CLI, Auggie, Mistral Vibe, Kimi Code, plus any ACP agent you name in settings ([ADR 0067](adr/0067-acp-harnesses.md)) |
| **Terminal agent** | The official, unmodified `claude` CLI runs interactively in a Coqo terminal tab (the PTY is owned by the daemon, so it survives UI close), launched with `--mcp-config <coqo>`. You get the CLI's own UI, and **all Coqo editor features still work through MCP**. | Claude Code TUI |
| **Native loop** | Coqo's own Rust agent loop over provider HTTP APIs, with an API key, Coqo tools, MCP servers (`rmcp`), and skills | Anthropic API, OpenAI API, OpenRouter, Ollama, Bedrock, Vertex |

A chat moves between the two Claude kinds between turns: **Continue in the terminal** hands the session to `claude --resume <id>` in a daemon terminal (one writer at a time), and **Back to chat** returns it with what the CLI added ([ADR 0059](adr/0059-cli-handoff.md)). A chat with no turn yet starts its conversation there instead (`claude --session-id <uuid>`, an id Coqo chose), and Back to chat brings all of it in. The setting **New chats start in** (`Chat` or `Terminal`) opens the chats the user starts straight in the terminal; agents' children and the sessions Coqo starts itself stay in the chat (#1233).

**Claude authentication, within Anthropic policy.** Per [Anthropic's legal & compliance page](https://code.claude.com/docs/en/legal-and-compliance): third-party developers may not offer Claude.ai login in their own apps, may not route requests through Free/Pro/Max credentials on behalf of users, and may not collect, store, or intermediate Claude.ai credentials or tokens. An end user is not prevented from "signing in to the unmodified Claude Code binary with their own Claude subscription".

| Mode | Auth | Billing |
|---|---|---|
| **Claude Code (your login)** via ACP | You run `claude` → `/login` yourself in the official binary. Coqo only spawns it and **never** sees, reads, or stores tokens. | Claude plan. ⚠️ Anthropic announced (May 2026) that ACP, `claude -p`, and SDK usage would move to a separate monthly **"Agent SDK credit"**. Anthropic paused that on June 15, 2026: Agent SDK, `claude -p` and third-party app usage still draw from subscription limits. Since Oct 7, 2026, Max/Ultra/Team plans also include monthly API credits, used only by an API key from the linked Console org. The billing source comes from ACP `auth/status`, and the UI shows which pool applies. **Re-check before release (#129).** A setting can stop plan logins over ACP (the adapter's `--hide-claude-auth`) and send those users to terminal mode, in case Anthropic rules that out. |
| **Claude Code terminal** | Same: the unmodified CLI, interactive | Normal first-party Claude Code usage of your plan |
| **Claude API key** | Console key in the OS keychain | API pay-as-you-go |
| **Bedrock / Vertex / Foundry** | Cloud credentials | Cloud billing |

Hard rules, documented in `agent-claude` and in CONTRIBUTING: no claude.ai OAuth flow in Coqo, no reading of `~/.claude` credential files, no patching or wrapping of the `claude` binary, and no proxying of subscription traffic. Because Coqo is open source and public, the project should confirm this integration model with Anthropic before the 1.0 release. The same stance applies to other licensed tools Coqo launches, such as JetBrains' IntelliJ server (§7.2, [ADR 0047](adr/0047-intellij-server-for-jvm.md)): only the user's own unmodified install, signed in and activated by the user in the vendor's own flow.

**Codex, by the same rules** ([ADR 0060](adr/0060-codex-integration.md)). Coqo launches the user's own, unmodified `codex` through the Codex ACP adapter, and the user signs in there (`codex login`). Coqo implements no OpenAI or ChatGPT login or OAuth flow, never calls ACP `authenticate`, never reads `~/.codex` (`auth.json` and the rest), never proxies Codex's traffic, and never modifies or wraps the binary. The adapter is installed only when the user asks, without a Codex of its own, and its own switches (`DEFAULT_AUTH_REQUEST` above all) are never inherited from the daemon's environment. A signed-out Codex shows as "needs you to sign in", with a button that opens `codex login` in a terminal.

**Every other ACP harness, by the same rules** ([ADR 0067](adr/0067-acp-harnesses.md)). Coqo finds the user's own CLI on `PATH` and runs it, unmodified and unwrapped, with its documented ACP arguments. It installs no harness and no adapter, implements no login or OAuth flow, never calls ACP `authenticate`, never reads a harness's config or credential directories (`~/.config/opencode`, `~/.gemini`, `~/.copilot`, `~/.cursor`, …) and never proxies its traffic. A harness that isn't installed is listed with what to install; a signed-out one shows its own sign-in command, with a button that opens it in a terminal.

**Skills, MCP, plugins:**
- ACP and terminal modes: Claude Code loads the user's own skills, plugins, and MCP servers (`~/.claude`, project `.claude/`, `.mcp.json`) natively. Coqo surfaces them: a slash-command and skill palette (ACP `available_commands`), MCP status, and plugin list.
- Native loop: an Agent Skills loader (`SKILL.md` + frontmatter, progressive disclosure), an MCP client (stdio + streamable HTTP) that reads `.mcp.json`, and slash commands.
- Built-in features contribute editor MCP tools for every provider. Skills and plugins belong to the harness.
- The agent's own question tools work in the chat: Claude Code's `AskUserQuestion` and MCP servers' forms (ACP form elicitation, which Coqo advertises), and plan approval (`ExitPlanMode`, a permission request). They show as a question card or a permission card, and the answer goes back through the request that asked, with the question text and labels unchanged ([ADR 0029](adr/0029-agent-question-tools.md)).

**Chat UX:** streaming markdown, collapsible tool calls, inline diffs with accept/reject, the agent's plan/todo view, @-mentions (files, symbols, selection, diagnostics, git diff, terminal output, PR), drag code into chat, provider and model picker per session, a usage/billing-source indicator, stop/retry/fork, and permission prompts that also raise alerts (§7.9).

### 7.4 Editor MCP
- An agent launches `coqod mcp --workspace <id> --session <id>` (the same binary in a stdio MCP server mode). It connects to the daemon socket with a one-time session token from its environment, and that token's scope routes calls to the right workspace and agent session ([ADR 0012](adr/0012-editor-mcp-bridge.md)). **This works whether or not a UI is open.**
- **Tools are registered by built-in features** in the daemon's tool service (`McpToolService::add_builtin`), so a new feature gives agents new editor powers. The bridge lists them over `mcp/*`, and the daemon checks every call's arguments against the tool's schema. The UI publishes each window's editor context to the daemon, and reveals reach it over a daemon topic ([ADR 0014](adr/0014-editor-tools-and-mod-tools.md)).

- **Editor-only tools.** A tool exists only for what no harness already offers: the editor's live state, the user (questions, notes, status), and Coqo's own features (walkthroughs, skeletons, trace, the workspace symbol index). Reading, listing and searching files, outlines and LSP navigation are left to the agent's own tools (Claude Code's Read, Glob, Grep, LSP); each tool definition costs context on every turn. Every description says when to use the tool, and the server's MCP instructions say when to reach for each ([ADR 0014](adr/0014-editor-tools-and-mod-tools.md)).
- **Agent guidance (#216).** Claude sessions also get a short, versioned Coqo operating guide appended to Claude Code's system prompt (ACP `systemPrompt`, append mode; setting `claude.guide`). The daemon counts each session's tool calls by tool and group (Coqo core, mod, other MCP, the agent's own) on `SessionInfo.toolUse`, shown in the session panel, and `cargo run -p coqo-evals` measures tool use against the real Claude Code ([docs/evals.md](evals.md)).

| Tool | Purpose |
|---|---|
| `editor_context` | What the user is looking at: active file, selections, cursors, visible lines, open tabs (when the UI is attached), plus the workspace's roots and the session id |
| `editor_reveal` | Show the user code: open a file and select a range |
| `ask_question` | **Anchored question** (§7.5). Blocks until answered (with progress), or returns an id when `wait: false` |
| `await_answer` | Waits for an async question |
| `annotate` | Non-blocking anchored info or warning note ([ADR 0016](adr/0016-anchored-questions.md)) |
| `set_status` | A short status line, optional progress, and `working \| blocked \| done`, which feeds alerts (`needs_input` comes from questions; [ADR 0015](adr/0015-agent-state-and-status.md)) |
| `propose_skeleton` | Proposes the change's skeleton before it is written and returns at once; the agent ends its turn, and the review's outcome comes as its next prompt (§7.11). Read-only to the harness (`readOnlyHint`, `openWorldHint: false`), so it runs in plan mode, where it is the plan's approval ([ADR 0035](adr/0035-skeleton-plan-mode.md), [ADR 0036](adr/0036-skeletons.md)); not offered when `skeleton.mode` is `never` |
| `publish_walkthrough` | Publishes a walkthrough (§7.6); not offered when `walkthrough.mode` is `never` ([ADR 0062](adr/0062-walkthrough-mode.md)) |
| `reply_to_review` | Replies in a review thread the user sent (§7.7), optionally resolving it ([ADR 0022](adr/0022-review-threads.md)) |
| `find_symbol` | Where definitions are in the whole workspace, by fuzzy name, kind and path glob, from Coqo's symbol index (unsaved edits included, bolt off); absolute path, 1-based line and container ([ADR 0043](adr/0043-workspace-symbol-index.md)) |
| `find_references_approx` | An identifier's references by name and scope, without types, labelled approximate |
| `map_symbols` | The change map of the existing symbols the agent names (file and name): their callers and callees, each `certain` or `likely`, what was left out, and names that are unknown or ambiguous, with the candidates ([ADR 0052](adr/0052-change-map.md), #1258) |
| `run_list` / `run_start` / `run_stop` / `run_logs` / `run_wait_ready` | The user's run configurations in the caller's worktree: start and stop a run (its own port), read its output, wait until it is ready; never a repository file the user has not trusted ([ADR 0066](adr/0066-run-configurations.md), #1320) |
| `request_review` | Asks the user to review the diff |
| `trace_launch` / `trace_plan` / `scenario_begin` / `scenario_end` / `trace_query` | Live trace (§7.10) |
| `maven_run` / `maven_test` | Build and test |

Blocking calls send MCP progress notifications so they don't time out. Agents with hard tool timeouts can use async mode instead (`wait: false`, then `await_answer`). Questions asked while the UI is closed are queued and trigger an OS notification.

### 7.5 Anchored questions
- **Anchor model** (`coqo-anchors` crate, shared by questions, walkthroughs, comments, and trace):
  `{ path, range: {start:{line,col,offset}, end:{line,col,offset}}, text_hash, text, prefix, suffix, context_before[3], context_after[3], symbol, rev }` (`symbol`: the enclosing tree-sitter symbol's path and kind).
  **Re-anchoring** after edits first maps the range exactly through the buffer's changes when they are known. After a gap (disk change, restart) it tries, in order: the exact range, a search for the snippet, a whitespace-insensitive match, a fuzzy match (line diff + tree-sitter symbol identity), and finally an `orphaned` state shown with its original snippet. The status is `exact`, `moved`, `fuzzy` (with a confidence) or `orphaned`, and a weak or ambiguous match is orphaned rather than guessed. See [ADR 0013](adr/0013-anchors.md).
- **UI:** a gutter marker plus range highlight and a **popover** anchored to the code, with the question (markdown), quick-answer option buttons, a free-text reply, an "open in chat" link, and the asking agent and session. One question can have several anchors ("these two places disagree"). A questions panel lists everything open in the workspace. `F8` / `Shift+F8` jump to the next/previous question.
- **Kinds:** `decision` (options), `clarification` (free text), `confirmation` (yes/no), `info` (acknowledge).
- **Answer flow:** the answer returns as the MCP tool result *and* appears in the chat transcript as a structured message linked to the anchor. Unanswered blocking questions raise alerts.
- **Skills' own questions** (`AskUserQuestion`, MCP elicitations, permission options) are pinned to code the same way when they name a place. Their answer goes back through the original request, unchanged. References like `file:line` in an agent's message become dismissible gutter notes ([ADR 0030](adr/0030-skill-questions-in-code.md)).
- **Store and anchors service:** questions and notes live in `coqo.db` with their anchors (as asked, and as last rebased); the daemon resolves them against the open buffer through its changes, or by fingerprint after a gap, and publishes moves on `questions/changes`. While a session has an open question its state is `needs_input` ([ADR 0016](adr/0016-anchored-questions.md)).

### 7.6 Code walkthrough
- **Schema** (`protocol/schema/walkthrough.schema.json`, generated from the Rust types and exposed to agents as the MCP resource `coqo://schemas/walkthrough.json`; the agent leaves out `id`, `created_by` and `created_at`, which Coqo fills in, and gets every problem of a bad walkthrough at once with its JSON path, [ADR 0020](adr/0020-walkthroughs.md)):
  ```
  Walkthrough { id, title, summary, scope: {kind: worktree|commits|pr, base, head},
                steps[], trivial_hunks[], created_by, created_at }
  Step { id, title, kind: entry_point|flow|data_model|logic|edge_case|test|config|migration,
         anchors[], what (markdown), why (reasoning), risks[{severity: low|med|high, text}],
         depends_on[] }
  ```
- **Generation:** a `coqo-walkthrough` skill. It tells the agent to order the steps the way a reader would follow the code (entry point → flow → data → edge cases → tests), to cover every hunk or list it as trivial, and to finish with `publish_walkthrough`. For Claude it ships in Coqo's own Claude Code plugin (`integrations/claude-code/coqo-plugin`, with the command `/coqo:walkthrough`), which Coqo writes to its data directory and loads into each of its Claude sessions through the ACP adapter; nothing is installed into the user's Claude Code configuration ([ADR 0005](adr/0005-claude-integration.md), *As built (#98)*). The native-loop form follows the skills loader (#62).
- **Coverage guard:** Coqo computes the diff itself and checks that every changed hunk is covered by a step or explicitly listed as trivial. Uncovered hunks are flagged, so nothing slips past the reader: the walkthrough is still published, but the agent's tool result leads with each uncovered hunk so it can explain them and publish again (which replaces the walkthrough in place, keeping the reader's progress on unchanged steps), and the reader sees a banner listing them (a draft with `require_coverage` is refused instead; overlap rules in [ADR 0020](adr/0020-walkthroughs.md)).
- **Player:** a step list with progress. Each step opens its anchor in the editor or diff view with a popover showing what, why, and risks. Navigate with next/prev. Mark a step "understood" or "question". A question on a step goes to the agent as an anchored message.
- **When** (`walkthrough.mode`, [ADR 0062](adr/0062-walkthrough-mode.md): a global default, a per-repo default in `.coqo/settings.toml`, and a per-session choice in the composer's Session menu, as for `skeleton.mode`): `always`: every change gets a walkthrough; when a turn ends normally with files changed since the session's last walkthrough, Coqo sends the agent one reminder, at most once per prompt of the user's, and blocks nothing. `auto` (default): the agent decides, following the guide. `never`: `publish_walkthrough` is not offered.
- **Where walkthroughs are stored** (open decision §13.1):
  - *Local (default):* in the daemon's data (`coqo.db`, keyed by workspace, [ADR 0020](adr/0020-walkthroughs.md)). Private to you; you can replay a walkthrough for as long as it exists.
  - *Committed (opt-in per repo):* written to `.coqo/walkthroughs/<id>.json` in the repo for the user to commit with the feature (Coqo never commits; opted in with the workspace state `walkthroughs.storage = "committed"` until `settings.toml` exists). Teammates, PR reviewers, and future readers can replay the agent's explanation in Coqo, so it becomes living documentation of why the code looks the way it does.
  - *Attached to the PR (opt-in):* with the workspace state `walkthroughs.storage = "pr"`, a walkthrough of a change request is also posted as **one** collapsible PR comment per walkthrough id (a `<details>` markdown rendering with links to the files at the head commit, plus the `Walkthrough` as JSON behind a `<!-- coqo-walkthrough:v1 id=… -->` marker), updated in place when published again. Posting is visible to everyone, so nothing is posted without the opt-in, the first post in a workspace asks in the page, and the player says where it went ("Attached to PR #123 · View comment"). Coqo's PR walkthrough player reads such a comment back (validated like a published walkthrough, anchors checked against the PR's worktree) and offers "Play walkthrough" ([ADR 0020](adr/0020-walkthroughs.md#attached-to-the-pr-234), #234).
- **PR walkthroughs** (#109, [ADR 0020](adr/0020-walkthroughs.md#pr-walkthroughs-109)): generated in the PR's local worktree with scope `pr` from the host's merge base to the head commit, so the coverage guard checks exactly the PR's diff. A walkthrough published there is linked to its change request and head commit; one committed in the PR's `.coqo/walkthroughs/`, or attached to it as a comment, is found through the host without a checkout.

### 7.7 Git and native diff
- **Git:** status (with git's rename detection and `.gitattributes`), hunk/line staging, discarding files, hunks or lines (it always asks first, and untracked files go to the trash so they can be undone), commit (with an agent-drafted message), branches, worktrees, stash, blame, log/graph ([ADR 0018](adr/0018-git-mod-and-protocol.md)). Blame is a column in the file tab that follows the buffer, with a card per commit and a commit view in the shared diff; a file's history follows renames, a line range's history comes from `git log -L`, and the log graph has a search by message, author or path ([ADR 0040](adr/0040-blame-and-history.md)). Fetch, pull and push run the user's own `git` without ever prompting, so their credential helpers and SSH agent apply and Coqo never handles a credential. Pull is fast-forward only unless `git.pull_mode` says rebase or merge, a diverged branch offers both once, push never forces, and URLs' userinfo is redacted from everything shown or logged. Auto-fetch (`git.auto_fetch_minutes`) is off by default ([ADR 0034](adr/0034-fetch-pull-push.md)).
- **Diff view** (shared with PR review): side-by-side and unified, word-level highlights, collapsed unchanged regions, a file tree with a "viewed" checkbox per file, keyboard navigation, and walkthrough overlay mode. Any diff source can feed it, and other views add gutter markers, line slots and tints to it ([ADR 0021](adr/0021-diff-view.md)).
- **Comment threads → agent:** select lines and comment. Comments build up as a *pending review*, and "Send to agent" sends the batch as one structured message (comments plus anchors plus diff context) to the session that made the change (by default; the user can pick another chat or a new one, and a chat mid-turn is refused). Agent replies land in the threads through the `reply_to_review` tool, and threads can be resolved. The thread model is shared with GitHub (§7.8); only the backend differs. Threads are pinned to a file version by anchor and re-resolved as the files change ([ADR 0022](adr/0022-review-threads.md)). A change request's threads are the same threads with the `host` backend, kept in the change request's own scope rather than a workspace, anchored by the host (side and lines; outdated is an orphaned anchor), with the host as the record: writes go to the host first, and the store keeps the host's ids (#257, [ADR 0039](adr/0039-githost.md#review-threads-on-the-host-257)).

### 7.8 PR Inbox (GitHub)
- **Auth** (`coqo-host-auth`, [ADR 0038](adr/0038-code-host-sign-in.md)): a `TokenSource` keyed by (provider, host). The token comes from Coqo's keychain (`githost:<provider>:<host>`), else from `gh auth token --hostname <host>` when the GitHub CLI is installed and logged in, else the host is signed out until the user signs in with the GitHub OAuth device flow (the Coqo OAuth app, #425) or pastes a personal access token, which is checked first. Minimum scopes are `repo` and `read:org`. Signing out forgets only Coqo's token, never gh's login. GitHub Enterprise hosts are supported. **Settings → Code hosts** lists every host with its login and where its token comes from.
- **Inbox:** review requested (you or your team), assigned, authored, and mentioned, across **every signed-in account** (provider and host), including repositories that are not cloned. Matching a pull request to a local clone is a separate, optional step by normalised git remote; a row offers **Open worktree**, **Open project** or **Clone owner/repo…** (`git/clone` with the user's own git, then it opens as a workspace) ([design](design/pr-inbox.md)). Shows CI status, unread/updated tracking, filters, and saved searches. Polling is done by the **daemon**, so "review requested" alerts arrive even with the UI closed. It uses batched GraphQL searches (all sections in one request, nothing per row), conditional REST requests (ETags) where REST is used, and rate-limit tracking with backoff ([ADR 0039](adr/0039-githost.md)).
- **Poller and alerts** (`inbox/*` in the daemon, #104, [ADR 0039](adr/0039-githost.md#the-inbox-poller-104)): each signed-in account is polled every `inbox.poll_interval_s` (default 60 s; a third of that while the inbox is on screen, five times that when the daemon is idle). A poll is one batched search for every section, one more per further page of a long section, and one batched details request for the rows whose `updated_at` or head commit changed. It waits for a rate limit's reset and keeps a twentieth of the quota for the PR view. The last snapshot per account is kept in `coqo.db`, so the inbox shows at once after a restart. Rows are deduplicated across sections, carry an unread flag (`inbox/markRead`) and their local match (the workspaces with a clone, by normalised remote, and the worktree on the head branch). Alerts (review requested, CI failing on your PR, approved or changes requested, new comments and reviews) fire only for changes after an account's first sync, once each, and open the PR (`AlertTarget::ChangeRequest`).
- **PR view:** description and conversation, files changed in the shared diff, existing threads mapped onto lines, a pending review, submitting **Approve / Request changes / Comment**, reply and resolve, and suggestion blocks. The read-only view (#106) is a tab per pull request, opened from an inbox row or alert as a tab beside the inbox's, in the **Pull requests place** (#1231, [ADR 0063](adr/0063-pull-requests-place.md)): a place of the window that takes it over as Home does, not a tab in a workspace's dock. Its rail button sits under Home. While it is shown the strip says only "Pull requests", no project is lit, the sidebar is not drawn and its own dock (Inbox and one tab per PR view, its layout the user's) fills the row; shown at quit, it is shown again after a restart. A project on the rail, or what a PR starts in a worktree (Open worktree, Open project, a walkthrough or review session), switches the window to that worktree. Only the user takes the window out of it: what opens without them (an agent's reveal) waits in the worktree's dock. It reads from the host through the daemon's `prs/*` routes, one file at a time as it is shown, with no worktree and no branch change ([ADR 0039](adr/0039-githost.md#the-pr-view-106), [design](design/pr-inbox.md#the-pr-view)). Its threads go through the unified thread model (#257): `prs/threads` imports them into the thread store (stable ids across restarts, kept in step by the poller), `prs/createThread` starts one, and `threads/*` replies, edits, deletes, resolves and reopens them. **Every comment goes into the user's pending review on the host; nothing is posted before they submit it.** Only resolving and reopening take effect at once ([ADR 0039](adr/0039-githost.md#review-threads-on-the-host-257)). **Your review** (#107, [ADR 0039](adr/0039-githost.md#the-review-107), [design](design/pr-inbox.md#your-review-107)): reply, a new thread from the diff's `+` or a selection, a comment on the file, "Suggest a change" (pre-filled with the head's lines, written as the host's suggestion block), and editing or deleting your pending comments, all in the pending review; Resolve and Unresolve say they apply at once. The footer counts the pending comments ("nothing is posted until you submit"), picks Comment / Approve / Request changes (only Comment on your own PR), takes an optional summary, and posts it all with **Submit to GitHub** (`prs/submitReview`), never on its own; Discard asks in the page first (`prs/discardReview`). After a submit the threads, the header and the inbox row are read again.
- **Opening a PR** (#755, [ADR 0039](adr/0039-githost.md#opening-a-change-request-755)): from the branch a workspace root is on, `prs/target` says which host repository it goes to (the push remote's, with the signed-in account for its host), the base (the remote's default branch unless chosen), the merge base, whether the remote has `HEAD`, and an open PR already there for the branch; `prs/create` opens it with a title and description once the branch is pushed. Forks come later.
- **Local worktree per PR, on demand** (#108, [ADR 0039](adr/0039-githost.md#local-worktrees-108)): never created automatically (the maintainer may have 100+ PRs). Opening and reviewing a PR use the host API only. "Check out locally" (`prs/checkout`), and the features that need the code (walkthrough, review drafts, tests, an agent), fetch the PR head through the user's own `git` and make one worktree per PR under the daemon's data folder, on `pr/<n>-<slug>`, registered as a workspace "#<n> <title>". It needs a local clone (else "Clone owner/repo…"). `prs/localState` is `none`, `ready`, `behind` or `dirty`; `prs/updateWorktree` fast-forwards and is refused while there is work in it. A merged or closed PR's clean, unlocked worktree is removed after `inbox.worktree_grace_h` (default 24); a dirty one is kept and flagged.
- **AI assist:** a PR walkthrough (same player as §7.6; #109: the Walkthrough tab and "Open walkthrough" play the PR's walkthrough, stored in Coqo or committed in the PR, or "Generate a walkthrough" checks the PR out and asks the user's own agent there with the coqo-walkthrough skill; "n of m hunks covered" is for the PR's diff, and a walkthrough made for an older head says so and still plays). **Nothing is posted to GitHub automatically.** An AI review (a user-chosen review skill whose findings come back as drafts the user accepts, edits or discards, #110, ADR 0039 *AI review drafts*) was built and then **removed for now** (#614): the setup was too loose and the tab did not fit Coqo; git history keeps it for a redesign.
- Sits behind the provider-neutral `GitHost` trait (`coqo-githost`: concept names, opaque ids, `Capabilities`, provider extras in `provider_data`), so GitLab, Bitbucket or Gitea can be added later. It becomes the `coqo.githost@1` service once typed services exist (#32) ([ADR 0039](adr/0039-githost.md)).

### 7.9 Multiple workspaces and alerts
- **Workspace rail:** a vertical strip at the far left with **Home** at the top, then one icon per **project**: a repository, with every one of its worktrees, or a folder in no repository. Switch projects with `Cmd/Ctrl+1..9`. A project's icon sums the alerts and running agents of all its worktrees. All workspaces live in the daemon, and background workspaces keep their agents running ([ADR 0028](adr/0028-worktrees-and-projects.md)).
- **Worktrees:** each worktree of a repository is its own workspace (files, chats, terminals, git state), so agents can work on several tasks at once without touching each other's files. A **worktree strip** over the sidebar and the dock names the project and shows its worktrees that have a workspace, the window's own lit (#1230); its chevron opens the **worktree switcher**, which lists every worktree (made in Coqo or not) with its branch, change count and agent state; it adds one (**New worktree…**: a branch and a base, by default the current branch, in `<repo>-worktrees/<branch>` beside the repository) and removes one (it warns about uncommitted or unpushed work and never forces, and never removes the main worktree). Palette: "Switch worktree", "New worktree". The daemon runs `git worktree` through the git crate (`git/worktrees`, `git/addWorktree`, `git/removeWorktree`). Worktrees made outside Coqo (an agent's `git worktree add`, Claude Code's subagent worktrees) appear in the list live, without opening anything, and a row shows "Claude working · from <chat>" while a chat's tool calls work in that worktree (#359).
- **Home** ([ADR 0057](adr/0057-home-orchestrator.md)): a Home button at the top of the rail opens the Home workspace, a folder workspace (`home.folder`, by default `<data dir>/home`) that is never a project. Its chats are **orchestrators** across every project: editor-MCP tools list projects and worktrees, make and remove worktrees (never forcing), start real Coqo sessions in them with a prompt (after a card in the parent chat, at most `agents.max_children` at a time), read their state, and send them follow-ups. Children record their parent, show everywhere a session shows, and their questions and skeleton reviews go to the user in the child's worktree, never to the parent. The daemon wakes the parent with a short note when a child is done or waiting; the parent's session panel lists its team, and a row jumps to the child. When the user asks, the parent pushes and merges children's branches with its own `git` and `gh` (a settled child only, never forcing). Project chats get the same tools within their own project.
- **Agent states:** `idle · working · needs_input · needs_permission · blocked · error · done`, derived from provider events by one state machine (also while the agent works on with no prompt open, after a background task of its own ended), with the agent's own status line (`set_status`) on top and `state_since` for how long it has waited ([ADR 0015](adr/0015-agent-state-and-status.md)).
- **Alert sources:** permission requests, `ask_question`, the agent's own questions (ADR 0029), `set_status`, a finished turn, agent errors, review requested, CI failed, trace run finished.
- **Alert engine** (in the daemon, [ADR 0019](adr/0019-alert-engine.md)): one alert per source and key (an agent session has at most one standing alert), resolved by itself when the condition clears, kept in `coqo.db`; `alerts/*` methods and the resumable `alerts/changes` topic for the UI, and the `coqo.alerts@1` service for other features' alert sources.
- **UI:** badges on the rail and tabs, an **Agents overview** showing all sessions across workspaces (a place of the window with no tabs, like Pull requests, [ADR 0063](adr/0063-pull-requests-place.md#agents-and-settings-are-places-too-1358)) with their state and how long they have waited (plus a "welcome back" summary after the UI was away, [design](design/agents.md)), a notification center, and OS notifications (the daemon sends them, and clicking one opens or focuses the UI at the exact question). Includes do-not-disturb and per-source settings. The CLI shows the same data: `coqo agents`.

### 7.10 Live trace (DAP)

**Idea:** while the agent tests the feature for real, Coqo places **non-blocking snapshot probes** on the newly written code and records the actual values flowing through it. You replay each scenario afterwards as a walkthrough with real data. The whole thing runs in the daemon, so the agent can run trace sessions while the UI is closed.

**Flow:**
1. **Probe planning** (`trace_plan`, which you can also edit): diff `base..HEAD`, map the changed hunks to their enclosing functions with tree-sitter and LSP symbols, then place probes at **function entry** (arguments), **each return/throw site** (locals plus the return expression), and **branch lines inside changed hunks**. Caps apply: maximum probes, a per-probe hit limit, and sampling. The probe planner is a contribution point.
2. **Launch/attach** (`trace_launch`): Coqo starts the app with debugging enabled (for example `mvn spring-boot:run` with JDWP, `node --inspect`, or Chrome for React) and attaches the DAP adapter, or it attaches to a dev process it launched earlier. A run configuration's debug mode ([ADR 0066](adr/0066-run-configurations.md), later) launches the same way, so a service the user runs from the Run button can be debugged and traced without a second setup.
3. **Scenarios:** the agent calls `scenario_begin({name})`, runs the scenario (HTTP calls, Playwright, a test class), then calls `scenario_end({result, evidence})`.
4. **Capture**, with the strategy chosen per probe:
   - **Logpoints** (DAP `logMessage`, supported by java-debug and js-debug): *never suspend*. The template encodes the chosen expressions as a tagged payload, parsed from `output` events. Cheap, but limited to `toString`/expression values.
   - **Snapshot breakpoints:** thread-only suspend → `stackTrace`/`scopes`/`variables` to depth N → immediate `continue`. Full locals and object graphs, at a cost of a few milliseconds per hit.
   - **Adaptive:** a probe that starts as a snapshot drops to a logpoint, or stops capturing, if its hit rate goes above a threshold.
5. **Correlation:** v1 tags hits to scenarios by time window and thread. v2 propagates a scenario id (`X-Coqo-Scenario` header) and reads it in probe expressions from the MDC (JVM) or AsyncLocalStorage (Node).
6. **Storage:** SQLite `traces.db` per workspace, with the tables `runs`, `scenarios`, `probes`, and `hits` (ts, thread, probe, stack summary, values with depth and size limits). **Redaction rules** (password/token/secret/authorization/PII patterns, user-extensible) run *before* anything is written. A retention policy cleans up old data.
7. **Trace explorer UI:** runs → scenarios (name, pass/fail) → hit timeline. **Trace walkthrough:** step through hits in execution order while the editor jumps to each line, shows **inline ghost values**, and opens a popover with the full variable tree. You can compare two scenarios and filter by probe.
8. **Agent self-verification:** `trace_query` lets the agent check that a branch actually ran with the expected values and attach that as evidence to the scenario's result.

**Adapters:**
- **JVM (Java + Kotlin).** Key constraint: **a JVM accepts only one JDWP debugger connection**. In a mixed project, *one* adapter must therefore handle probes in both `.java` and `.kt` files. The candidates, in order:
  1. **kotlin-lsp's built-in DAP server.** JetBrains' kotlin-lsp now ships a DAP server, started through the LSP command `workspace/executeCommand` → `start_debug_server`, which returns a TCP port for the DAP client to connect to. Recent releases cover attach to a running JVM, `launch.json`-style JVM launch, line breakpoints, stepping, threads, stack frames, variables, expression evaluation, coroutine async stack traces, and thread dumps. It is built on the IntelliJ debugger, so it is the best candidate for handling Kotlin *and* Java sources. **Open questions for spike S2:** are DAP logpoints (`logMessage`) and conditions supported (they are documented for JetBrains' sibling "Java and Kotlin by IntelliJ IDEA" extension, not for kotlin-lsp itself); is the suspend policy thread-only or all-threads; do breakpoints in `.java` files resolve; is it stable for Maven-launched apps. It was introduced as experimental and kotlin-lsp is still Alpha and partly closed-source, so Coqo has to tolerate API changes. A known quirk: it returns `source.path` as a `file://` URI even when the client asks for `pathFormat: "path"`.
  2. **microsoft/java-debug** (the JDT LS plugin): mature logpoints, conditions, and hit counts for Java. Whether it resolves breakpoints in `.kt` files is unproven. Good choice for Java-only projects.
  3. **`coqo-jvm-probe`** (fallback, and possibly the long-term answer for tracing): a small DAP-speaking adapter built on JDI/JDWP and designed for non-blocking capture. Probes use `SUSPEND_EVENT_THREAD`, so only the hitting thread pauses. Classes are resolved through `ClassPrepareRequest` with source-name filters plus `locationsOfLine`, which works for both Java and Kotlin because both emit standard line tables. Method-exit events give exact return values. It works without either language server.
  - **Strategy:** `dap-jvm` hides all three behind one `TraceAdapter` interface and picks one per project (pure Kotlin → kotlin-lsp DAP, pure Java → java-debug, mixed → whichever S2 proves handles both, otherwise `coqo-jvm-probe`). The same adapter also powers normal interactive debugging in Coqo.
  - If an adapter has no logpoints, every probe uses the snapshot strategy (thread-only suspend → read → continue). That requires a thread-only suspend policy. If S2 shows an adapter suspends all threads, it is used for interactive debugging only, and tracing goes through `coqo-jvm-probe`.
- **Node / TS / React:** vscode-js-debug (DAP; Node plus Chrome via CDP, source maps, logpoints).

**Safety:** dev runs only, a clear "tracing active" indicator, and no attaching to processes Coqo didn't launch unless the user explicitly allows it.

### 7.11 Skeleton (Coqo's plan mode)

**Idea:** before the agent writes a change, it proposes the change's **skeleton**: a **map with steps** on Coqo's own code graph, with no proposed code ([ADR 0064](adr/0064-skeleton-map.md)). The map is the change map's ([ADR 0052](adr/0052-change-map.md)): the code that calls the change on the left, the change in the middle grouped by file, what it calls on the right. Coqo computes what exists, deterministically, from the symbol index; the agent adds only what is new. Each box opens into numbered steps in plain words. The user reads the shape, answers the decisions, comments on, edits or removes steps, and approves. The agent then writes the code, and Coqo checks the result against the map. This is Coqo's plan mode. A plan in chat is prose that gets skimmed; a skeleton is the structure itself, and a user who chose the boxes, the calls and the order of the steps still knows them afterwards. It also catches a wrong direction before forty files exist.

The skeleton has had three earlier forms (stubs and flows, ADR 0035/0036; text steps, 0051; code with pseudo-code, 0054). Each was dropped for a reason ADR 0064 records: the map keeps the structure that text steps lacked, and drops the per-file code that made 0054 hard to review. The map replaces them outright, with no switch-on step and no setting: a revision an older Coqo stored loads with no boxes, can't be approved, and can only be sent back for a map.

**What the agent proposes** ([ADR 0064](adr/0064-skeleton-map.md)):
- **Touched boxes:** the existing symbols the change touches, by path and name, each with a one-line note, a signature if it changes, or marked removed. Coqo finds each one in the index and computes its callers and callees (certain or likely) with the map from named symbols (#1258). The agent has the same graph as an editor-MCP tool, so it plans from what the user will see. The index is the base; where a language server is ready, its call hierarchy is merged in, and every computed link says its source (#1264). The proposal keeps the graph it was validated against; if the graph changes later, the review says so and offers a refresh.
- **New boxes:** a function, method, type, field or constant the change adds, with its file, container, kind and **signature** (the only code in a skeleton), and for a new type its members as a list.
- **Steps:** what a box will do, in order, one line each. A step that is a call names its link; the others are just steps. More than seven steps at one level are grouped into named **parts**; branches nest (6, 6.1, 6.2), numbered through the whole function. **Failure cases** name their step, and the **data** read and written is listed.
- **Links:** planned (the agent's, blue) and removed (a call the change removes, rose dotted), beside Coqo's computed certain (solid grey) and likely (dashed grey) links.
- **Decisions** at the step where they arise: real choices only (a product rule, data the agent can't know, a public name, a trade-off).
- **Ids** for every box, part, step, link and decision, kept across revisions: feedback, "what changed in r2", the drift report and the walkthrough's `skeleton_refs` hang on them. Box, link and decision ids are unique across the skeleton; part, step and failure ids within their box, so a reference to a step names its box (`b1/s2`).

**`propose_skeleton` accepts only that form and refuses what doesn't hold**, every problem at once with its JSON path and a message the agent can act on: a touched symbol the index doesn't know (with the nearest names), a planned link that ends at nothing, a step marked as a call with no link or a planned link no step names, more than seven steps at one level without parts, a new box named like an existing symbol in its container, a revision that leaves part of the user's feedback unanswered. Nothing is stored until it holds.

**Approval means understanding** (principle 9):
- **Every decision is answered first.** Approve stays disabled until each decision has an answer, chosen or in the user's own words. That is the only gate: no box has to be seen or opened (the maintainer, 2026-12-12). There is no "approve all" and no default answer.
- **The structure is in front of the user.** The map shows the whole change at once, its callers and calls with how sure Coqo is of each, and what the agent added in its own colour. A box opens beside the map, or takes the tab (Focus).
- **Feedback is on the step, part, box or link:** comment, edit the words, or remove. It waits and goes to the agent in one send-back. The next revision marks what changed and how each note was handled (done, done differently, declined).
- **Questions in place:** the user can ask about a step without sending the skeleton back (a user thread, §7.5). Approving with notes pending sends them with the approval.
- **The agent cannot shortcut it.** The agent never approves its own skeleton, and there is no auto-approve rule for skeletons (§9). "To save time" is never a reason for the agent to skip one.
- **It is checked afterwards.** The drift check and the walkthrough show how the approved map was built and where it drifted.

**Nothing is written, before or at approval.** Approving records the approved revision, with the user's edits, removals, answers and notes, as the contract, switches the mode (below) and sends it to the agent as its instructions; it is also the MCP resource `coqo://skeletons/approved`. The agent writes the code, keeping each box's name, place and signature; if it needs another box, signature or call, it proposes a new revision first. Where the provider has a read-only mode, a session that starts with a skeleton runs in it until approval ([ADR 0035](adr/0035-skeleton-plan-mode.md), spike S8). For Claude Code over ACP:
- **The session runs in `plan`.** `propose_skeleton` is a read-only tool there, and it replaces Claude Code's own plan approval: the skill tells the agent not to write a plan file or call ExitPlanMode.
- **Edits are refused before approval.** Until the skeleton is approved, Coqo refuses Claude Code's file-edit requests itself.
- **Approval is one step.** Coqo switches the session back to the mode it had (`session/set_mode`, `acceptEdits` if it started in plan), then sends the outcome as the agent's next prompt. That turn goes on to the build.
- **Terminal mode is the exception.** Coqo can't change a TUI's mode or answer its plan dialog, so a terminal session stays in the user's mode and relies on the agent stopping, and Coqo flags any file change while a proposal is open. Codex gets no skill yet, so the tool's description, schema and refusals carry the rules.

**Schema** (generated from the Rust types and served as the MCP resource `coqo://schemas/skeleton.json`; [ADR 0064](adr/0064-skeleton-map.md) has the full model):
```
Draft:    { title, summary, boxes[], links[], decisions[], responses[] }
Box:      { id, touches?: { path, name, line? }, change?: modify|remove,
            new?: { path, container?, name, kind, signature? }, note, signature?, members[],
            steps[] | parts[], failures[], data? }
Part:     { id, title, summary, steps[] }      Step: { id, text, call?, steps[] (branches) }
Link:     { id, kind: planned|removed, from, to }   (a box id or an existing symbol)
Decision: { id, question, options[], box, step? }
Response: { feedback, outcome: done|done_differently|declined, note }   (revision 2 on)
Stored:   Skeleton { id, revision, ..., boxes[], links[], graph (Coqo's, a snapshot),
            decisions[], feedback[], responses[], delta?, state, outcome?, ... }
```
A session has one skeleton, and each proposal is its next revision; a new one supersedes the open one. The user's feedback and answers are stored with the revision, so the daemon refuses an approval with a decision open. A session closed while a revision is under review abandons it. A stopped turn does not: the revision stays under review, and an outcome no tool call waited for reaches the agent with the session's next turn ([ADR 0036](adr/0036-skeletons.md)). Revisions in the older code and text forms load with no boxes; they can be sent back but not approved.

**Flow:**
1. **Propose:** the agent explores (with the graph tool), then calls `propose_skeleton`, which returns at once, and ends its turn: the chat stays free while the user reviews. The session is `needs_input`, an alert is raised (§7.9, source `agents.skeleton`), and the proposal is a transcript update, shown as the skeleton's card. The outcome reaches the agent as its next prompt ([ADR 0036](adr/0036-skeletons.md)).
2. **Skeleton review** (the **Skeleton map** boards, [design](design/skeleton.md)): the map; a box's panel with its signature, steps, decisions, failures and data; Focus for a long box; feedback on steps, parts, boxes and links; then **Approve** (enabled once every decision is answered) or **Send back** (always available).
3. **Contract:** on approval Coqo records the approved revision with the user's changes, and sends it to the agent.
4. **Build:** the agent writes the code from it. If a box, signature or call turns out wrong, it proposes a new revision instead of drifting.
5. **Drift check:** at `publish_walkthrough` and `request_review`, Coqo computes the real change map of the diff, with the best source available then (the index, and a ready language server), and compares it with the approved one: boxes missing, extra or with a changed signature, removed boxes still there, planned links that never appeared, calls never planned, removed calls still there, changes outside every box. It is deterministic; a mismatch that rests on a link the index only guessed is "can't confirm", not wrong. Steps that are not calls can't be proven from the graph, so each approved step must be referenced by a walkthrough step anchored inside its box; the rest are listed as uncovered. The agent sees the list first and fixes or explains each item; the user sees all of it, with the explanations. **Flagged, not blocked**, like the coverage guard (§7.6). The map review and the drift check ship together.
6. **Walkthrough:** steps name the boxes, parts and steps they implement (`skeleton_refs`: `b1`, `b1/p1`, `b1/s2`), and the player groups them that way: "you approved this; here is how it was built".

**When** (`skeleton.mode`: a global default, a per-repo default in `.coqo/settings.toml`, and a per-session choice beside the composer's mode chip):
- `always`: every task that changes code starts with a skeleton, and the session starts in the provider's read-only mode where it has one.
- `auto` (default): the agent decides, following Coqo's guide (§7.4), and leans towards proposing. It proposes one whenever the change touches more than one file, adds files or public symbols, changes signatures, or adds logic with more than one decision point. It skips one only for a bug fix inside one function, a one-branch edit, a rename or formatting. The tests that come with such a change, such as a regression test for a fix, do not count as a second file. Speed is never a reason to skip, and the agent never leaves work out to stay under the threshold. A skeleton of one step is an anchored question, so it asks that instead.
- `never`: `propose_skeleton` is not offered, so it costs no context.

**Session panel:** a stage line, Skeleton → Build → Walkthrough, with the skeleton's state, a link to its review, and the drift count once there is a change to compare.

**Providers:** ACP and terminal agents get the tool through MCP and a `coqo-skeleton` skill in Coqo's Claude Code plugin (`/coqo:skeleton`, beside `/coqo:walkthrough`). The native loop enforces the read-only phase itself.

**Storage:** in `coqo.db` with the session, every revision kept. Committing a skeleton next to its walkthrough (§7.6) can follow.

---

## 8. Data and storage

| Location | Contents |
|---|---|
| Daemon data (`~/Library/Application Support/Coqo`, `$XDG_DATA_HOME/coqo`) | `coqo.db` (workspaces and their projects, sessions, transcripts, **event log**, alerts, anchored questions and notes, skeletons, walkthroughs, review threads), per-workspace: `traces.db`, PR worktrees; `mods/` (the lock `installed.toml`, bare clones, pinned mod folders) and `mod-data/<id>/` ([ADR 0055](adr/0055-process-mods.md)); `home/`, the Home workspace's folder unless `home.folder` names another ([ADR 0057](adr/0057-home-orchestrator.md)) |
| UI data (`<data dir>/ui/`) | Workbench layouts saved while `coqod` was unreachable, and a window's no-workspace layout; the daemon keeps each workspace's layout in its state (`ui.layout`, [ADR 0004](adr/0004-workbench-layout.md)) |
| Config (`$COQO_CONFIG_DIR`, else `~/.config/coqo`, macOS equivalent) | `settings.toml` (the user's settings, checked against the settings schema the built-in features contribute; the daemon owns it, reloads it live and keeps its comments on writes, [ADR 0032](adr/0032-settings.md)), `keybindings.toml` (key overrides by command id, [ADR 0023](adr/0023-commands-and-keybindings.md)), themes |
| OS keychain | API keys, GitHub token |
| Repo `.coqo/` | `settings.toml` (workspace overrides of the user's settings, in the workspace's first root; user-only settings such as the theme are ignored there), `run.toml` (launch/trace configs), `walkthroughs/` (only if opted in) |

## 9. Security and privacy
- No telemetry by default. Crash reports are opt-in.
- Secrets live only in the keychain and never in files or logs: the macOS Keychain, or the Secret Service on Linux (pure Rust over D-Bus). With no keychain, Coqo reports it and never falls back to a file. `secrets/*` takes the daemon token only and never returns a value ([ADR 0037](adr/0037-secrets-in-the-os-keychain.md)).
- **Daemon socket:** a user-only directory (verified, never adopted: no symlinks, no other owner, no group or other access), 0600 permissions, a peer credential check (`SO_PEERCRED` / `LOCAL_PEERCRED`), a per-start daemon token in `coqod.token` (0600) that every `coqo/hello` must present, and per-session MCP tokens scoped to a workspace (one-time, since agent adapters may put an MCP server's environment on a command line; [ADR 0012](adr/0012-editor-mcp-bridge.md)). Such a token is held by one connection at a time, and it is valid again for a short window after that connection closes, while its session is open, so an agent can restart the server ([ADR 0048](adr/0048-editor-mcp-restarts.md)). The daemon token is an ephemeral capability in a user-only runtime file, not a long-lived secret, so it does not go in the keychain. See [ADR 0007](adr/0007-daemon-lifecycle.md).
- Trace redaction runs before writing, and tracing is never used against production.
- Agent permission prompts are always shown, and auto-approve rules can be set per workspace. Rules are an allowlist kept by the daemon: they only match simple commands (word-wise prefix) and files inside the workspace's roots (glob), never shell operators, paths outside the workspace or programs such as `rm`, `sudo` or `curl`; everything else is asked ([chat design](design/chat.md#permissions)).
- **Mods run as the user and are not sandboxed** ([ADR 0055](adr/0055-process-mods.md)). Coqo enforces only what a mod may ask the daemon for (an allowlist, per granted permission; writes stay inside the workspace's roots and never touch `.git/`), gives it an allowlisted environment with no keys or daemon token, pins installs to a commit, never updates them by itself, and asks for consent again whenever what a mod runs or may do changes. Mods never get Coqo's secrets; `keychain` gives a mod its own namespace only.
- Claude credential rules as in §7.3.

## 10. Repository structure (Cargo workspace)
```
crates/coqod/            daemon binary (incl. `coqod mcp` mode)
crates/coqo/             UI binary (GPUI) + `coqo` CLI subcommands
crates/client/           coqo-client: daemon socket paths + connect-or-spawn (UI, CLI, `coqod mcp`)
crates/kernel/           registries (services, contribution points), alerts service, supervisor, event log
crates/protocol/         Coqo Protocol types + schema (generates TS client)
crates/ui/               coqo-ui facade over GPUI + gpui-component, view renderer
crates/anchors/          anchor model + re-anchoring
crates/syntax/           coqo-syntax: languages, tree-sitter parsing, symbols, outline, folding (UI + daemon)
crates/symbols/          coqo-symbols: the workspace symbol index, fuzzy matcher, approximate navigation (ADR 0043)
crates/storage/          SQLite + migrations
crates/secrets/          coqo-secrets: tokens and keys in the OS keychain (ADR 0037)
crates/host-auth/        coqo-host-auth: code host sign-in (keychain, gh, device flow; ADR 0038)
crates/lsp-client/ crates/dap-client/ crates/acp-host/ crates/mcp/
crates/git/             coqo-git: git status, staging, commit, branches, worktrees, blame, log (`git/*`)
crates/search/          coqo-search: project search and replace (`search/*`)
crates/mods/            coqo-mods: mod manifest, lock, consent hash, pinned store and upstream checks (ADR 0055)
examples/mods/          sample mods (git-glance, the end-to-end fixture)
skills/                  coqo-review-default, … (native-loop skills, #62)
integrations/claude-code/coqo-plugin/  Coqo's Claude Code plugin: coqo-walkthrough, coqo-skeleton, coqo-mods and coqo-orchestrate skills, /coqo:walkthrough, /coqo:skeleton
docs/                    PLAN.md, ADRs, protocol docs
```

---

## 11. Risks and spikes (first, in parallel with M1)

| # | Risk | Spike (time-boxed) | Fallback |
|---|---|---|---|
| **S1** | Java + Kotlin in one Maven project, with **cross-language navigation** (required since 2026-11-29) | On `fixtures/checkout-service`, 36 navigation cases in both directions. kotlin-lsp alone: 14/36 (it answers nothing anchored in `.java`). JDT LS + kotlin-lsp routed per file: 15/36, and JDT LS deletes the Kotlin classes from `target/classes`, which breaks `mvn compile`. Routed, plus Coqo's classpath glue (no scrub, Kotlin classes as a JDT library) and stitching across the two servers: 36/36 on restart, warm definition 6 ms p50 / 62 ms p95, about 2.2 GB, Java diagnostics clean about 3 s after a `.kt` save. **Go** ([ADR 0041](adr/0041-jvm-mixed-navigation.md)), the default for everyone since 2026-12-01 ([ADR 0049](adr/0049-language-servers-defaults-and-layering.md); #82, #83). JetBrains' "Java and Kotlin by IntelliJ IDEA" server, the user's own licensed install, which navigates across the two itself, is an opt-in; the same 36 cases run against it on the maintainer's licensed machine ([ADR 0047](adr/0047-intellij-server-for-jvm.md), #460) | Stitching only, without the classpath glue (30/36, false Java errors filtered) |
| **S2** | Non-blocking JVM capture in mixed projects (one JDWP connection) | Run each of kotlin-lsp DAP (`start_debug_server`), java-debug, and a minimal JDI prototype against a Maven Spring Boot app with `.java` + `.kt` probes. Check: logpoint support, thread-only suspend, `.java` resolution in kotlin-lsp DAP, `.kt` resolution in java-debug, p50/p99 overhead per hit under load | `coqo-jvm-probe` (JDI/JDWP) |
| **S3** | Claude via ACP, policy-safe auth, daemon-owned sessions | Claude Agent ACP adapter: lifecycle, MCP injection, permissions, `available_commands`, `session/load` after daemon restart, billing-source detection; terminal mode + `--mcp-config` in a daemon PTY | Terminal mode only for subscription users. **Go** ([ADR 0005](adr/0005-claude-integration.md)) |
| **S4** | GPUI editor capability | gpui-component editor: 100k-line file, 500 decorations, anchored popovers, inline ghost values, side-by-side diff of a 5k-line file, multi-cursor feel | Own editor element on rope + tree-sitter |
| **S5** | Packaging and notifications | Notarized `.app` with daemon helper + notifications; AppImage/deb/rpm/Flatpak; Wayland + X11 | Per-platform workarounds |
| **S6** | UI↔daemon buffer replication | Op-log vs `yrs` CRDT: typing latency under 1 ms locally, concurrent agent + user edits, reattach with unsaved changes. **Decided ([ADR 0006](adr/0006-buffer-replication.md)): daemon-authoritative op-log with optimistic local apply** | `yrs` CRDT replicas behind the same `buffer/*` messages |
| **S7** | Dropped | The mod system, and with it the WASM mod API, was removed ([ADR 0046](adr/0046-remove-the-mod-system.md)) | |
| **S8** | The skeleton as plan mode on a provider's read-only mode (§7.11) | Claude Code over ACP in `plan` mode with a blocking `propose_skeleton`: callable there as a read-only tool; skeleton approval plus `session/set_mode` before the tool returns is one approval, and the turn goes on in `acceptEdits`; ExitPlanMode is avoided by the skill (its `reject` would end the turn). In `auto`: 11/11 multi-file features proposed with nothing written, 4/4 single-place fixes skipped. 29 of 30 decisions real; flow steps 96 % decisions on the fixture, 52 % on this repository. Terminal mode stays in the user's mode. **Go** ([ADR 0035](adr/0035-skeleton-plan-mode.md)) | The agent writes the stubs into the worktree in a normal mode and stops (guide and skill), and Coqo restores the files when the skeleton is sent back. Not needed: in every mode the proposal carries the stubs and Coqo writes them on approval. Where signatures can't be extracted (#276), the drift guard compares files and symbol names only. [ADR 0051](adr/0051-text-only-skeletons.md) made a skeleton text only for a day; [ADR 0054](adr/0054-code-skeletons.md) made it code, written on approval; since [ADR 0064](adr/0064-skeleton-map.md) it is a map with steps on the code graph, and approval writes nothing |
| **S9** | Third-party skills' questions and findings shown the Coqo way, without changing the skills (#340) | Pin `AskUserQuestion`, elicitations and permission options with an explicit `path:line`, an option preview or the selection (100 % precise on the samples), and answer through the original request with the labels unchanged; detect `file:line` findings in a message and check them against the workspace (34/35 on samples, 0 false positives; a syntax-only detector shows 18 % bogus references on 156 real reviews); never pin plain-text endings automatically; no hook for ACP. **Go** ([ADR 0030](adr/0030-skill-questions-in-code.md)) | Everything else stays a chat card with "Pin to code". A session-only plugin `PreToolUse` hook is policy-safe, and is kept for terminal mode only |
| **S10** | Dropped | The mod system, and with it installing mods from GitHub, was removed ([ADR 0046](adr/0046-remove-the-mod-system.md)); the prototype lives in git history | |

Other risks:
- **GPUI churn:** pin the exact `gpui-kit` release (which pins its `gpui-pre` snapshot), keep the `coqo-ui` facade, and keep the vendored `gpui-base` patch additive (ADR 0008).
- **The UI takes longer to build in Rust:** the protocol boundary allows an interim web UI if needed.
- **Anthropic billing/policy changes:** provider modes stay decoupled, and the billing source is shown in the UI.
- **ACP spec churn:** pin versions behind the `acp-host` adapter.
- **LSP memory across many workspaces:** idle suspension in the daemon.
- **Scope:** strict milestone gates, and dogfood early.

---

## 12. Roadmap

Each milestone becomes a GitHub milestone. Each bullet becomes an epic issue with sub-issues. The order is chosen so the team can **use Coqo to build Coqo** as early as possible.

**M0 · Spikes and foundations:** S1–S7. Cargo workspace, CI (fmt, clippy, test, `cargo-deny` licence/deps, e2e harness), CONTRIBUTING (incl. Claude policy rules), CODE_OF_CONDUCT, ADR folder, Apache-2.0 headers.

**M1 · Daemon, protocol, UI shell:** `coqod` lifecycle (spawn/attach/idle/start-at-login), Coqo Protocol + event log + subscriptions, kernel registry/services/supervisor, workspace model, UI shell (window, workbench docking/tabs, command palette, keybindings, settings, themes), `coqo` CLI basics.

**M2 · Mod system:** removed ([ADR 0046](adr/0046-remove-the-mod-system.md)). The kernel registries it needed stayed in M1.

**M3 · Editing core:** editor, replicated buffers, file tree, fuzzy finder, project search, terminal (daemon PTY), `syntax` (tree-sitter, always on), LSP client framework + ⚡ bolt (per-language on-demand servers, memory display, agent wake policy), `lang-web`, formatting, diagnostics.

**M4 · Agent chat (→ dogfood alpha):** chat UI as tab, AgentProvider API, daemon-owned sessions + reattach, ACP host, `agent-claude` (ACP login mode, terminal mode, API key, Bedrock/Vertex), `agent-openai`, `agent-acp`, `agent-native` + MCP client + skills loader, @-mentions, permission prompts, billing-source indicator.

**M5 · Editor MCP, questions, workspaces, alerts:** `coqod mcp` + tool registry, `coqo-anchors`, anchored questions + panel, `set_status`, workspace rail, alert engine + daemon OS notifications + center, agents overview.

**M6 · JVM:** Java, Kotlin and mixed projects on JDT LS and kotlin-lsp by default ([ADR 0049](adr/0049-language-servers-defaults-and-layering.md)): `lang-java` (JDT LS, #81, done), `lang-kotlin` and `jvm-mixed` (routing, cross-language navigation stitching, Kotlin classes on JDT LS's classpath, compile-on-save; [ADR 0041](adr/0041-jvm-mixed-navigation.md)); JetBrains' IntelliJ server as an opt-in, the user's own licensed install (#460, [ADR 0047](adr/0047-intellij-server-for-jvm.md)); `maven` + mixed-project doctor, `dap-jvm` interactive debugging (adapter chosen by S2).

**M7 · Git, diff, walkthrough:** git, worktrees, diff view, comment threads → agent, walkthrough schema + skill + coverage guard + player + storage modes; skeleton (§7.11, after spike S8): schema + `propose_skeleton` + skill, skeleton review, contract + drift guard, `skeleton.mode`.

**M8 · PR Inbox:** GitHub auth (`gh` reuse + device flow), daemon poller, inbox, PR view, threads, review submit, PR worktrees (on demand), PR walkthrough, review-skill drafts.

**M9 · Live trace:** trace service + storage + redaction, DAP client, probe planner (JVM + JS), `dap-jvm` (or `coqo-jvm-probe`), `dap-js`, scenario MCP tools, trace explorer, trace walkthrough with inline values, `trace_query`.

**M10 · Ship v1:** packaging (notarized universal dmg, AppImage/deb/rpm/Flatpak), auto-update (UI + daemon handoff; the GitHub Releases updater landed early with #349, ADR 0031), onboarding (detect `claude`/`gh`/JDK/Node/Maven), docs site, confirming the Claude integration with Anthropic.

Dependencies: M1 → M2 → M3 → M4 → M5 → (M6 ∥ M7) → M8. M9 depends on M5 and M6, and its JS part can start after M3. Spike S2 runs early because trace is the riskiest feature.

---

## 13. Decisions

| # | Decision | Status |
|---|---|---|
| 1 | Walkthrough storage: local by default; per-repo opt-in to commit to `.coqo/walkthroughs/` and/or attach to the PR | ✅ decided |
| 2 | Stack: full Rust (GPUI UI + Rust daemon); fallback for the UI is a web client on the same protocol | ✅ decided |
| 3 | Licence: Apache-2.0, open source | ✅ decided |
| 4 | GitHub auth: reuse `gh`, else device flow | ✅ decided |
| 5 | Name: Coqo | ✅ decided |
| 6 | Agents run in a background daemon that survives the UI and supports reattach | ✅ decided |
| 7 | Mixed Java+Kotlin: coexist and compile together, **with cross-language code navigation** (revised 2026-11-29). By default (2026-12-01, [ADR 0049](adr/0049-language-servers-defaults-and-layering.md)): JDT LS + kotlin-lsp, routed per file, with Coqo's classpath glue and stitching ([ADR 0041](adr/0041-jvm-mixed-navigation.md)). Opt-in: JetBrains' IntelliJ server, the user's own licensed install, never installed or activated by Coqo ([ADR 0047](adr/0047-intellij-server-for-jvm.md)) | ✅ decided by spike S1 and the maintainer (#460, #617) |
| 8 | JVM debug/trace adapter: kotlin-lsp DAP vs java-debug vs `coqo-jvm-probe`, chosen per project behind one interface | decided by spike S2 |
| 9 | Claude: the Claude Agent ACP adapter on the user's installed `claude`, with terminal mode beside it ([ADR 0005](adr/0005-claude-integration.md)) | ✅ decided by spike S3 |

## 14. Design mocks

**Visual language, "zen":** a soft warm-charcoal ground (`#16171A`) with floating panels (`#1C1D21`/`#1F2024`, 16 px radius, 10 px gaps, soft shadows), raised buttons (subtle top highlight + drop shadow), and relaxed accents: sage `#9DBF9E` (primary/OK), sand `#E2B97F` (needs you), soft blue `#8FB3D9` (info/links), lavender and peach for syntax, and dusty rose `#D98E8E` (risk/removed). All text meets 4.5:1 contrast. Inter for UI, JetBrains Mono for code.

Screens:
1. Main workbench: workspace rail · file tree · code editor · chat tab in a split
2. Anchored question popover (single and multi-anchor) + questions panel
3. Walkthrough player over the diff (step list, what/why/risks popover, coverage warnings)
4. Native diff review with comment threads → "Send to agent"
5. PR Inbox list + PR review view (AI-draft comments, approve/request changes)
6. Agents overview + alert center + OS notification (including the "UI was closed" reattach state)
7. Live trace explorer + trace walkthrough with inline values
8. Settings (providers/auth modes, daemon settings)
9. Skeleton review: element outline with seen marks · files with the steps as lines of their own, a detail under a step · decisions · review comments · approve / send back · a revision against the last; plus the chat card and `skeleton.mode` (v1), and sketches of the stage line, drift banner and grouped walkthrough (later). Replaced for the review by the **Skeleton map** boards (map, box, long function, focus, feedback; [ADR 0064](adr/0064-skeleton-map.md)). See [docs/design/skeleton.md](design/skeleton.md).
