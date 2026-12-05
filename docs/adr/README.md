# Architecture Decision Records

Architecture decisions for Coqo, one file per decision. See [ADR 0001](0001-record-architecture-decisions.md) for the format and when to write one.

| ADR | Title | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-ui-editor-component.md) | UI editor component: gpui-component's editor, extended by Coqo | Accepted |
| [0003](0003-coqo-protocol-v0.md) | Coqo Protocol v0: wire format, handshake and subscriptions | Accepted |
| [0004](0004-workbench-layout.md) | Workbench layout: an own split tree, saved through a layout store | Accepted |
| [0005](0005-claude-integration.md) | Claude integration: the Claude Agent ACP adapter on the user's own `claude`, with terminal mode beside it | Accepted |
| [0006](0006-buffer-replication.md) | Buffer replication: daemon-authoritative op-log with optimistic local apply | Accepted |
| [0007](0007-daemon-lifecycle.md) | Daemon lifecycle: socket, single-instance lock, spawn-on-demand, idle policy and socket security | Accepted |
| [0008](0008-editor-remote-edits-patch.md) | Editor remote edits: a vendored, patched gpui-base behind `coqo_ui::editor` | Accepted |
| [0009](0009-daemon-terminals.md) | Daemon terminals: PTY and emulator in `coqod`, the UI mirrors rows | Accepted |
| [0010](0010-replicated-buffers.md) | Replicated buffers: protocol details, disk merges and the journal (refines 0006) | Accepted |
| [0011](0011-syntax-layer.md) | Syntax layer: `coqo-syntax`, shared by the daemon and the UI | Accepted |
| [0012](0012-editor-mcp-bridge.md) | Editor MCP bridge: `coqod mcp`, one-time session tokens and the tool registry | Accepted |
| [0013](0013-anchors.md) | Anchors: `coqo-anchors`, exact mapping first, fingerprint relocation after a gap | Accepted |
| [0014](0014-editor-tools-and-mod-tools.md) | Editor MCP tools: core tools, editor context, and tools from mods | Accepted ; amended by 0046 |
| [0015](0015-agent-state-and-status.md) | Agent state machine and the agent's status (`set_status`) | Accepted |
| [0016](0016-anchored-questions.md) | Anchored questions: the question store, the anchors service and the blocking tools | Accepted |
| [0017](0017-acceptance-criteria.md) | Acceptance criteria per session (`set_acceptance_criteria`) | Accepted |
| [0018](0018-git-mod-and-protocol.md) | The git mod and `git/*`: gix reads, CLI writes, line staging and `git/changes` | Accepted ; amended by 0046 |
| [0019](0019-alert-engine.md) | Alert engine: one alert per source and key, auto-resolved, in the daemon | Accepted |
| [0020](0020-walkthroughs.md) | Walkthroughs: the schema, `publish_walkthrough` and where they are kept | Accepted |
| [0021](0021-diff-view.md) | The diff view: one review surface over any diff source | Accepted |
| [0022](0022-review-threads.md) | Review threads: comments on diff lines, the pending review, and backends | Accepted |
| [0023](0023-commands-and-keybindings.md) | Commands, the command palette and keybindings (`keybindings.toml`, `commands/*`) | Accepted ; amended by 0046 |
| [0024](0024-agent-drafted-commit-messages.md) | Agent-drafted commit messages: a short-lived session, the staged diff, no tools | Accepted |
| [0025](0025-search-mod.md) | Project search and replace: the search mod and `search/*` | Accepted ; amended by 0046 |
| [0026](0026-session-resume-and-forks.md) | Session resume: ended sessions, new chats with context, forks, retry and reopen | Accepted |
| [0027](0027-watcher-ignored-folders.md) | The file watcher skips ignored folders, nested repositories and build caches | Accepted |
| [0028](0028-worktrees-and-projects.md) | Worktrees are workspaces; the rail shows one icon per project (git common directory) | Accepted |
| [0029](0029-agent-question-tools.md) | The agent's own question tools (`AskUserQuestion`, forms, plan approval) as chat cards, answered through the request that asked | Accepted |
| [0030](0030-skill-questions-in-code.md) | Third-party skills' questions and findings, shown in the code without changing the skills | Accepted |
| [0031](0031-in-app-updater.md) | The in-app updater: GitHub Releases, minisign against a compiled-in key, a two-rename swap, idle daemon handoff and a one-time rollback | Accepted |
| [0032](0032-settings.md) | Settings: a daemon-side service for `settings.toml`, a schema contributed through the mod API, and a generic settings page | Accepted ; amended by 0046 |
| [0033](0033-mods-from-github.md) | Mods from GitHub repositories: pinned installs, a dry-run plan, content mods, and Claude plugins in Coqo's sessions | Superseded by 0046 |
| [0034](0034-fetch-pull-push.md) | Fetch, pull and push through the user's own `git`: never prompting, redacted URLs, fast-forward-only pulls, never forced | Accepted |
| [0035](0035-skeleton-plan-mode.md) | The skeleton on Claude Code's plan mode: `propose_skeleton` replaces ExitPlanMode, and approval plus `session/set_mode` is one approval (spike S8) | Accepted; amended by 0054 (0051 superseded) |
| [0036](0036-skeletons.md) | Skeletons: the draft and its schema, checked in full; one skeleton per session with every revision kept; the review state gated in the daemon; `propose_skeleton` waits for an outcome that resolve hooks finish first | Accepted; amended by 0054 (0051 superseded) |
| [0037](0037-secrets-in-the-os-keychain.md) | Secrets in the OS keychain: keyring-rs with the pure-Rust Secret Service and the macOS Keychain, a redacted `Secret`, no file fallback, write-only `secrets/*` routes on the daemon token | Accepted |
| [0038](0038-code-host-sign-in.md) | Code host sign-in: a provider-neutral `TokenSource` per (provider, host); Coqo's keychain, then `gh auth token`, then the OAuth device flow or a checked pasted token; sign-out never touches gh; Settings → Code hosts | Accepted |
| [0039](0039-githost.md) | Git hosts: a provider-neutral `GitHost` trait with capabilities and `provider_data`, account-wide inboxes (remotes only map to local clones), GitHub over batched GraphQL plus REST with ETags, typed errors and rate-limit backoff | Accepted |
| [0040](0040-blame-and-history.md) | Blame and history: `git blame --porcelain` (with `.git-blame-ignore-revs`) instead of `gix`, `git/commitDetails`, a blame column that follows the buffer off the UI thread, commits in the shared diff | Accepted |
| [0041](0041-jvm-mixed-navigation.md) | Java↔Kotlin navigation in one Maven project: JDT LS and kotlin-lsp routed per file, with Coqo's classpath glue (no output scrub, Kotlin classes as a JDT library) and cross-server stitching (spike S1) | Accepted; amended by 0047, which 0049 reverses (the default JVM design again) |
| [0042](0042-lsp-client.md) | The LSP client: one manager in the daemon, instances per (server, project root), requests routed to every matching server and merged, positions in UTF-8 columns, workspace/external/virtual targets with `binary_name`, edits through the buffers, crash resync with live text, command resolution user → PATH → managed as #452's seam | Accepted |
| [0043](0043-workspace-symbol-index.md) | The workspace symbol index: tree-sitter definitions per workspace in the daemon (`coqo-symbols`), following the file index and open buffers, saved so a restart is warm, a `WorkspaceSymbolProvider` seam for LSP, and approximate `definitionAt`/`referencesAt` | Accepted; layering amended by 0049 |
| [0044](0044-bolt-intellisense-service.md) | The ⚡ bolt: a daemon `intellisense/*` service over the LSP manager, one switch per language (Java and Kotlin apart) kept per workspace over repo and user settings, an agent wake policy with an idle sleep, and a `ServerInstaller` seam for #452 | Accepted |
| [0045](0045-language-server-installs.md) | Language server installs: turning a language on is the consent; pinned upstream releases verified by a pinned SHA-256 before a safe unpack, or the user's own npm (`--ignore-scripts`) and Go; atomic staging under `<data>/language-servers/<id>/<version>/`; two versions kept for rollback; the user's own server always wins | Accepted |
| [0046](0046-remove-the-mod-system.md) | Remove the mod system: built-ins are plain crates, the mod API folds into the kernel, `mods/git` and `mods/search` become `crates/git` and `crates/search` | Accepted; partly superseded by 0055 (process mods) |
| [0047](0047-intellij-server-for-jvm.md) | Java and Kotlin for v1: JetBrains' IntelliJ server, the user's own unmodified, licensed install (never installed, never activated by Coqo, no `--eula`/`--license-*`), found by setting, `PATH`, the VS Code extension or Toolbox; one process per project root for both languages; its own words when not activated | Accepted; superseded in part by 0049 (the IntelliJ server is an opt-in) |
| [0048](0048-editor-mcp-restarts.md) | Editor MCP restarts: a one-time token is held by one connection at a time and re-armed for 15 s after it closes, while its session is open; not MCP-over-ACP, whose adapter puts a reusable bearer token for a loopback port on the command line | Accepted |
| [0049](0049-language-servers-defaults-and-layering.md) | Language servers: JDT LS and kotlin-lsp by default (the IntelliJ server only when picked); a language's alternatives (the first installed runs, a pick never falls back) and additions (optionally only where a project marker or config is present); a Ready server answers, otherwise the symbol index and tree-sitter answer at once, and the UI says which; no language servers in CI, real-server checks per PR and the maintainer's manual test as the gate | Accepted; §3 amended by 0056 (a loading server is asked first) |
| [0050](0050-mcp-and-plugins-settings.md) | MCP servers and plugins in Settings: lists from the user's own `claude mcp list` / `claude plugin list --json` and the open chats' `system/init`; sign-in as `claude mcp login <name>` in a terminal (the token stays with Claude Code); reconnect, enable and disable as the adapter's `/mcp` commands in open chats; a neutral `agents/tools` shape, empty for generic ACP agents | Accepted |
| [0051](0051-text-only-skeletons.md) | Text-only skeletons: every element is one-line steps with an optional detail, no stubs; shapes only for files added, removed or moved, a change to an existing file is a flow; approval switches the mode and writes nothing (code 2305 retired) | Superseded by 0054 |
| [0052](0052-change-map.md) | The change map: a code graph around a change from the symbol index for every language: changed symbols, callers checked back to them, callees with receivers of unknown type left out, links labelled certain (solid) or likely (dashed); `symbols/changeMap`; a three-column prototype tab (spike #798) | Proposed |
| [0053](0053-theme-files.md) | Theme files: one TOML file per theme in `<config dir>/themes/` (palette tokens and syntax classes, the rest from zen dark or light by `appearance`); `appearance.theme` is a string (`system`, `dark`, `light` or a file id); the UI owns and polls the folder; terminal colours stay derived | Accepted |
| [0054](0054-code-skeletons.md) | Code skeletons: one element per file, real declarations and `TODO(skeleton):` pseudo-code blocks with a not-implemented placeholder (`content` for a new file, `edits` for an existing one, a decision's `at`); reviewed in the shared diff view; approval writes it (2305 reinstated); no compile check; supersedes 0051 | Accepted |
| [0055](0055-process-mods.md) | Process mods: any-language programs coqod supervises over stdio JSON-RPC, drawing through a declarative view tree Coqo renders natively (tabs, panes, commands, status items, MCP tools); an allowlist of protocol methods, reads and writes (proposed edits, file writes in the roots, stage and commit, questions, alerts), each gated by a granted permission; installed from git pinned to a commit (never auto-updated, commits behind and a compare link, update with review and re-consent, roll back) or run from a local folder, unpinned; found by browsing GitHub repositories with the topic `coqo-mods` (discovery, not review) | Accepted |
| [0056](0056-ask-a-loading-server-first.md) | Navigation asks a running server first, even while it starts or loads the project: its answer wins when it finds something within 3 s, otherwise the symbol index answers (amends 0049 §3) | Accepted |
