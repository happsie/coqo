# Glossary of Coqo terms

The words the maintainer's requests and Coqo's issues use, in one place. Read it when a request or issue uses a term you don't know. Entries are alphabetical. Each gives a short definition, **UI** (where it shows: a design board, see [PLAN §14](PLAN.md#14-design-mocks)) and **Code** (the main crate or module). When the PLAN and the code disagree, see the drift list at the end. A term marked *(unconfirmed)* was inferred from issue titles or code and not defined in a doc: check with the maintainer before relying on it.

Paths are relative to the repository root. `crates/coqo` is the UI app, `crates/coqod` the daemon, `crates/ui` the shared GPUI widgets.

Boards: 1 Workbench, 2 Anchored question, 3 Code walkthrough, 4 Diff review, 5 PR Inbox, 6 Agents & alerts, 7 Live trace, 8 Settings, 9 Skeleton review.

## Terms

**ACP.** The Agent Client Protocol. Coqo is an ACP client (a "host"), so any ACP agent can sit behind the chat. Claude runs through the Claude Agent ACP adapter on the user's own `claude`, Codex through the Codex ACP adapter on the user's own `codex`, and harnesses that speak ACP themselves (OpenCode, Gemini CLI, Copilot CLI, …) as the user's own CLI with no adapter. The chat stays agent-neutral, not Claude-only: only `crates/agent-claude` and labelled adapter hooks may know about Claude, and only `crates/agent-codex` about Codex ([design](design/chat.md#agent-neutrality-604)). Code: `crates/acp-host`, `crates/agent-claude`, `crates/agent-codex`, `crates/agent-acp`. [ADR 0005](adr/0005-claude-integration.md), [ADR 0060](adr/0060-codex-integration.md), [ADR 0067](adr/0067-acp-harnesses.md).

**Agent session.** See *Session*.

**Agents overview.** One view listing every agent session in every workspace with its state and how long it has waited, under a *welcome back* banner after the UI was away. A *place* of the window, not a tab (#1358): it takes over the window as *Pull requests* does, and a project on the rail goes back to a worktree. UI: board 6; rail button with a four-squares icon. Code: `crates/coqo/src/agents/`. [design](design/agents.md).

**AI review.** The PR view's tab that runs a user-chosen review skill on a PR and returns *drafts* (comments only you see, marked "AI draft"). Nothing is posted automatically. An open issue removes the tab for now. UI: board 5. Code: `crates/coqod/src/ai_review/`, `crates/coqo/src/pr_view/ai_review.rs`. [ADR 0039](adr/0039-githost.md).

**Alerts / alert center.** Things that need you (a question, a permission request, a finished turn, review requested, CI failed). The daemon's alert engine keeps one alert per source and key and sends OS notifications; the bell at the bottom of the rail opens the center. UI: board 6. Code: `crates/coqod/src/alerts/`, `crates/kernel/src/alerts.rs`, `crates/coqo/src/alerts/`. [ADR 0019](adr/0019-alert-engine.md), [design](design/alerts.md).

**Anchor.** A pointer into code that survives edits: path, range, the text and its context, the enclosing symbol and a revision. Questions, walkthrough steps, review threads, skeleton elements and notes all use it. Its status is `exact`, `moved`, `fuzzy` or `orphaned`. Code: `crates/anchors`. [ADR 0013](adr/0013-anchors.md).

**Anchored question.** A question an agent pins to code (`ask_question`), shown as a gutter marker and an *in-code card* with options and a free-text reply; one question can have several anchors. Kinds: `decision`, `clarification`, `confirmation`, `info`. UI: board 2. Code: `crates/coqod/src/questions/`, `crates/coqo/src/questions/`. [ADR 0016](adr/0016-anchored-questions.md), [design](design/questions.md).

**Annotate / note.** An agent's `annotate` pins a note (no answer needed) to code, shown as a dismissible gutter note. See also *Findings*.

**Bell.** The rail button that opens the alert center. See *Alerts*.

**Blame.** A column in a file tab showing the commit that last changed each line, with a card per commit. Code: `crates/git/src/blame.rs`. [ADR 0040](adr/0040-blame-and-history.md).

**Bolt (⚡).** The top-bar button whose popover turns language intelligence (language servers) on and off per language and shows each server's state. The button is an icon only; the words are in the tooltip. The **Run** button sits right before it. UI: board 1. Code: `crates/coqo/src/intellisense/`, `crates/coqod/src/intellisense.rs`. [ADR 0044](adr/0044-bolt-intellisense-service.md), [design](design/bolt.md).

**Box (skeleton box).** One symbol of a skeleton map's change: a **touched** box is an existing symbol the agent names (Coqo finds it in the index and computes its callers and callees), a **new** box one the change adds, with its signature (the only code in a skeleton), and for a new type its members. A box has a one-line note and opens into *steps* (or *parts*), failure cases and data read and written. Drawn in the map's middle column, grouped by file; a new box is `blue` with a `new` chip; a `◆` marks an open decision (`sand`) or all answered (`sage`). UI: Skeleton map boards. [ADR 0064](adr/0064-skeleton-map.md), [design](design/skeleton.md).

**Buffer.** An open file's text, held and replicated by the daemon so every window and agent edits the same copy, including unsaved edits. Code: `crates/buffers`, `crates/coqod/src/buffers/`. [ADR 0006](adr/0006-buffer-replication.md), [0010](adr/0010-replicated-buffers.md).

**Chat / chat tab.** A chat is a tab, like a file, showing one agent session's transcript and composer, with the *session panel* at its right. Chat and session are not the same thing: the session lives in the daemon, the tab is one view of it. UI: board 1. Code: `crates/coqo/src/chat/`. [design](design/chat.md).

**CHATS list.** The per-window list of the workspace's agent sessions at the bottom of the sidebar. UI: board 1. Code: `crates/coqo/src/chat/list.rs`.

**Code host.** A GitHub (later GitLab, Gitea, Bitbucket) account the user signs in to; Settings → Code hosts lists them. Code: `crates/githost`, `crates/host-auth`. [ADR 0038](adr/0038-code-host-sign-in.md), [0039](adr/0039-githost.md).

**Coqo plugin.** Coqo's own Claude Code plugin (`integrations/claude-code/coqo-plugin`) carrying the `coqo-walkthrough`, `coqo-skeleton`, `coqo-mods` and `coqo-orchestrate` skills. Coqo loads it into its Claude sessions and installs nothing into the user's Claude setup. See *Harness*.

**coqod.** The background daemon. It owns workspaces, buffers, agent sessions, terminals, git, the inbox poller and alerts; the UI and the `coqo` CLI are clients over a local socket. It keeps running when the window closes. The **coqod control** at the end of the dock's top-right tab strip shows connection state (an open issue adds Restart and Stop). Code: `crates/coqod`, `crates/client`, `crates/protocol`. [ADR 0003](adr/0003-coqo-protocol-v0.md), [0007](adr/0007-daemon-lifecycle.md).

**Change map.** A map of a change, prototyped by spike #798: the changed symbols in the middle (grouped by file), the code that calls them on the left, what they call on the right, from the *symbol index* (no language server); each link is **certain** (proven, drawn solid) or **likely** (matched by name, an import or the package; drawn dashed, and a card known only through likely links says so). A caller's ◀ or a callee's ▶ adds one more layer of callers or calls (`symbols/neighbours`). The same map can be built around existing symbols *named* by file and name rather than found in a diff, for a plan (`symbols/namedMap`; the agent's `map_symbols` tool); a name that matches nothing or several definitions is reported, never guessed. UI: the palette's **Change map** tab (no design board yet). With a ready language server the graph also asks it for calls and merges them over the index, and each link says its source (#1264). It is also the base of the *skeleton* map: the same engine from named symbols (#1258) computes the callers and callees of the boxes a skeleton touches, and the drift check compares the real change map of the build with the approved skeleton. Code: `crates/symbols/src/changemap.rs`, `crates/coqod/src/change_map.rs`, `crates/coqo/src/git/change_map_tab.rs`. [ADR 0052](adr/0052-change-map.md), [0064](adr/0064-skeleton-map.md).

**Coverage guard.** Coqo computes a walkthrough's diff itself and flags changed hunks no step covers (or lists as trivial). Flagged, not blocked. Code: `crates/coqod/src/walkthroughs/coverage.rs`. Compare *Drift guard*.

**DAP.** Debug Adapter Protocol, used by *Live trace*. Code: `crates/dap-client` (a stub today). [PLAN §7.10](PLAN.md).

**Daemon.** See *coqod*.

**Decision (skeleton decision).** A question inside a skeleton that only the user can settle, with options and room for an answer in the user's own words. In the map form ([ADR 0064](adr/0064-skeleton-map.md)) it sits at the *step* where it arises, or on its *box* (`Decision { question, options, box, step?, answer }`), and shows as a `sand` card under that step. Answering every decision is the **only** gate on Approve (the maintainer, 2026-12-12). Before 0064 it sat on a line of an element's code (`element_refs`, `at`) as an *in-code card*. UI: Skeleton map boards (board 9 before). Code: `crates/coqo/src/skeleton/`, `crates/coqod/src/skeletons/`. [ADR 0036](adr/0036-skeletons.md), [0064](adr/0064-skeleton-map.md). Not to be confused with the anchored-question kind `decision`.

**Diff view.** The shared side-by-side/unified diff, fed by any diff source (working tree, a commit, a PR). Other views add markers and overlays to it. UI: board 4. Code: `crates/ui/src/diff`, `crates/coqo/src/diff/`. [ADR 0021](adr/0021-diff-view.md), [design](design/diff.md).

**Dock.** The workbench's main area: an own split tree of *tab groups* holding tabs (files, chats, diffs, PRs, ...), saved and restored per workspace. UI: board 1. Code: `crates/ui/src/dock/`. [ADR 0004](adr/0004-workbench-layout.md), [design](design/workbench.md). Tabs can also be grouped by hand under a named, coloured chip (*groups*; clusters in code), see [design](design/workbench.md#groups-of-tabs).

**Drift guard (drift check).** After a skeleton is approved, at `publish_walkthrough` (and `request_review`) Coqo computes the real *change map* of the build and compares it with the approved map: boxes missing, extra or with a changed signature, removed boxes still there, planned links that never appeared, calls never planned, removed calls still there, changes outside every box. Deterministic; an item that rests on a likely link is "can't confirm", not wrong. Each approved *step* must also be referenced by a walkthrough step anchored inside its box (`skeleton_refs`), or it is listed as uncovered. The agent sees the report first and fixes or explains each item; flagged, not blocked; shown as a banner and a drift count in the session panel. The report is stored on the walkthrough (`drift`) and leads `publish_walkthrough`'s result (`DRIFT: n items`); the agent explains items in the walkthrough's `drift_notes`, and `skeletons/drift` computes it again (the map's **Check now**). A walkthrough step names what it covers as `b1` (a box), `b1/p1` or `b1/s2` (a part or step with its box). UI: marks on the approved map and a list in its side panel, a chip in the walkthrough player's header, a drift count on the session panel's stage line. [ADR 0064](adr/0064-skeleton-map.md) (it replaces 0054's code drift guard, never built: #277 was closed unbuilt). Code: `crates/coqod/src/skeletons/drift.rs`, `crates/coqo/src/skeleton/drift.rs`, `crates/coqo/src/walkthrough/player/drift.rs`. [PLAN §7.11](PLAN.md).

**Editor.** The code editor tab, Coqo's own `CodeEditor` (GPUI, rope buffer, tree-sitter syntax). Not Zed's GPL `editor` crate. Code: `crates/ui/src/editor/`. [ADR 0002](adr/0002-ui-editor-component.md).

**Editor MCP.** The stdio MCP server an agent launches (`coqod mcp`) that gives it Coqo's tools: live editor state, questions, notes, status, walkthroughs, skeletons, the symbol index, worktrees. A tool exists only for what the harness lacks. Code: `crates/mcp`, `crates/coqod/src/editor_mcp/`, `crates/coqod/src/mcp_tools/`. [ADR 0012](adr/0012-editor-mcp-bridge.md), [0014](adr/0014-editor-tools-and-mod-tools.md).

**Elicitation.** MCP's form request from a server or a skill (Claude's `AskUserQuestion` arrives as one). Coqo pins it to the code it names, or shows a question card. Code: `crates/acp-host/src/elicit.rs`. [ADR 0029](adr/0029-agent-question-tools.md), [0030](adr/0030-skill-questions-in-code.md).

**Epic.** A GitHub issue (`type:epic`) grouping a milestone's tasks as sub-issues; never implemented directly. See CLAUDE.md.

**Findings.** A review skill's output as text lines like `src/cart.rs:42 - the sum can overflow`. Coqo turns them into gutter notes linked to the chat message ("3 notes in code"). In the PR view, the AI review's drafts are also its findings. Code: `crates/coqo/src/questions/findings*`. [design](design/questions.md).

**Flow (skeleton element kind).** Removed: before [ADR 0054](adr/0054-code-skeletons.md), a skeleton element for a change inside an existing file, as one-line intent steps drawn as ghost lines. The map ([ADR 0064](adr/0064-skeleton-map.md)) has *steps* in *boxes* instead; a revision stored with flows loads with no boxes and can only be sent back.

**Fork.** A new chat started from an existing session's history; native ACP `session/fork` is an open issue. [ADR 0026](adr/0026-session-resume-and-forks.md).

**Ghost line.** Removed: before [ADR 0054](adr/0054-code-skeletons.md), a skeleton step drawn as a line of its own in the review's read-only editor. Not the trace explorer's *inline ghost values*.

**Child agent.** A session started by another session (its *parent*) with the orchestrator's `start_agent`, in a worktree. A real session in every way; its questions and reviews go to the user, never the parent. UI: "Started by …" in its status strip's details, grouped under the parent in the agents overview. [ADR 0057](adr/0057-home-orchestrator.md).

**Harness.** The agent's own host program, such as Claude Code. Skills, slash commands, plugins, and file reading and searching belong to the harness, not to Coqo; Coqo adds editor MCP tools only for what the harness cannot do. [PLAN §5, §7.4](PLAN.md).

**Home.** The workspace of kind `home` behind the house button at the top of the rail: a folder (`home.folder`, by default `<data dir>/home`) that is never a project. Its chats are *orchestrators*. UI: the rail ([design](design/home.md)). Code: `crates/coqod/src/home.rs`, `crates/coqod/src/workspace/`, `crates/coqo/src/shell/rail.rs`. [ADR 0057](adr/0057-home-orchestrator.md).

**In-code card (code overlay).** A card drawn over the code next to a marker: an anchored question, a walkthrough step's what/why/risks, a skeleton decision, a review thread. The editor API calls it an *overlay* (`CodeEditor::set_overlay`); the docs mostly say *popover*; "in-code card" is the maintainer's name and what issue titles use. Placement keeps it beside its anchor (a flicker when it is taller than the room is an open issue). UI: boards 2, 3, 9. Code: `crates/ui/src/editor/markers.rs`.

**Inbox.** See *PR Inbox*.

**Intent.** In the skeleton review, what the agent intends to do: the proposal's `summary`, shown in the side panel's Intent section (rendered as markdown). UI: Skeleton map boards, board 9. [design](design/skeleton.md).

**Kernel.** The small core: typed service registry and contribution points that built-in features register with at daemon startup. Code: `crates/kernel`. [PLAN §5](PLAN.md). See *Mod*.

**Language server / LSP.** The client behind the *bolt*: completion, hover, definitions. Servers are installed or detected per language (gopls, kotlin-lsp, JetBrains' IntelliJ server for JVM). Code: `crates/lsp-client`, `crates/coqod/src/lsp.rs`, `crates/coqod/src/langservers/`. [ADR 0042](adr/0042-lsp-client.md), [0045](adr/0045-language-server-installs.md), [0047](adr/0047-intellij-server-for-jvm.md).

**Live trace.** Planned (M9): run the app under a debugger, capture values with logpoints and show them against code and scenarios. UI: board 7. Code: `crates/dap-client` (stub). [PLAN §7.10](PLAN.md).

**Mod.** A third-party program in any language that coqod runs and supervises, talking JSON-RPC over stdio. It adds tabs, sidebar panes, palette commands, status items and agent tools by sending *view trees*, and may call an allowlist of protocol methods (reads, and writes such as proposed edits, file writes, stage and commit) per granted permission. Installed from a git repository **pinned** to a commit (never updated by Coqo itself; Settings shows "12 commits behind main", a compare link, update with review and roll back) or loaded from a local folder ("local, unpinned"). A mod can declare its own settings (`[[settings]]`: text, secret, boolean, number, select), which Coqo draws in its section of Settings → Mods; secrets go to the OS keychain. Found through Settings → Mods → Browse, which lists GitHub repositories with the topic `coqo-mods` (not reviewed by Coqo). Not a built-in feature: those are ordinary crates. Not a Claude Code plugin either: those belong to the *harness*. UI: Settings → Mods (board 8), mod tabs and panes. Code: `crates/mods` (manifest, lock, store), `crates/coqod/src/mods/` (host), `crates/coqo/src/mods/` (UI). [ADR 0055](adr/0055-process-mods.md); how to write one: [docs/mods](mods/README.md), with the sample `examples/mods/git-glance`.

**Navigation without a language server (fallback navigation).** Go to definition and references answered from the *symbol index* when no server serves the file; results are approximate. Code: `crates/coqo/src/codenav/fallback.rs`, `crates/symbols/src/nav.rs`. [ADR 0041](adr/0041-jvm-mixed-navigation.md), [0043](adr/0043-workspace-symbol-index.md). Hover-lite (declared type and signature from the index) and a scope-aware resolver are open issues.

**Orchestrator.** A chat that starts and follows *child agents* in worktrees (and, when the user asks, pushes and merges their branches) with the orchestrator tools (`list_projects`, `create_worktree`, `start_agent`, `agent_status`, `send_to_agent`, `await_agent`, ...). A Home chat reaches every project, any other chat only its own. The daemon wakes it with a note when a child is done or waiting; its session panel shows the *team card*. Code: `crates/coqod/src/orchestrator/`, `crates/coqo/src/chat/tab/team.rs`. [ADR 0057](adr/0057-home-orchestrator.md).

**Palette (command palette).** The popup opened from the search button at the end of the dock's top-right tab strip: commands, file finder and symbol search. Code: `crates/coqo/src/commands/`. [design](design/palette.md), [ADR 0023](adr/0023-commands-and-keybindings.md).

**Part (skeleton part).** A named group of a skeleton box's *steps* ("1 · Check the request · 4 steps · 1 call"), required when a level would hold more than seven steps; it folds to its one-line summary and call chips. [ADR 0064](adr/0064-skeleton-map.md).

**Pending review.** Review comments you have written but not yet sent. In a local diff they build up until "Send to agent"; in a PR, until you submit Approve / Request changes / Comment (an open issue adds a pending state to Submit). UI: boards 4, 5. Code: `crates/coqo/src/threads/`, `crates/coqod/src/threads/`. [ADR 0022](adr/0022-review-threads.md).

**Permission rules.** Saved allow/deny rules for an agent's tool calls, listed in the session panel. Code: `crates/agents/src/rules.rs`.

**Plan mode.** Claude Code's own mode. Coqo's version is the *skeleton*: `propose_skeleton` runs in plan mode and replaces Claude's plan approval. [PLAN §7.11](PLAN.md).

**Planned link.** In a skeleton map, a call or use the agent plans, from a *box* to another box or to an existing symbol, drawn `blue`; a step that makes that call names it. Every planned link must end at a box or a symbol the index knows. Beside it: Coqo's computed links (certain, solid grey; likely, dashed grey) and **removed** links (a call the change removes, `rose` dotted). The drift check flags a planned link that never appeared. [ADR 0064](adr/0064-skeleton-map.md).

**Popover.** Used for a transient popup (the bolt's, the update popover, the breadcrumb dropdown) and, in older docs, for an *in-code card*. Transient popups close on an outside click and when the window loses focus. [design/workbench.md](design/workbench.md#transient-popups).

**PR Inbox.** Pull requests that need you (review requested, assigned, authored, mentioned) across every signed-in account, including repositories that aren't cloned, with a PR view tab per request, all in the **Pull requests** place (not in a workspace's dock; its layout is the user's). The rail's pull-request button, under Home, shows it. The daemon polls, so alerts arrive with the UI closed. A local worktree per PR is made only on demand; a row can offer **Open worktree**, **Open project** or **Clone owner/repo...** (the user's own `git clone`). UI: board 5. Code: `crates/coqod/src/inbox/`, `crates/coqo/src/inbox/`, `crates/coqo/src/pr_view/`, `crates/githost`. [ADR 0039](adr/0039-githost.md), [ADR 0063](adr/0063-pull-requests-place.md), [design](design/pr-inbox.md).

**Problems.** The status-bar count and pane of diagnostics. Code: `crates/coqo/src/problems/`. [design](design/problems.md).

**Project.** A repository with all its worktrees, or a folder in no repository; one rail button each. See *Workspace*. [ADR 0028](adr/0028-worktrees-and-projects.md).

**Provenance.** Which agent session last changed a file, when, and how sure Coqo is, recorded by the daemon per file (not per hunk). It sets the default target of "Send to agent" and the "made by Claude in ..." header. Keeping the user's search-replace and file-tree changes out of "turn" evidence is an open issue. Code: `crates/coqod/src/provenance/`. [ADR 0022](adr/0022-review-threads.md).

**Pseudo-code block.** Removed with [ADR 0064](adr/0064-skeleton-map.md): in 0054's code skeletons, a block of line comments that started with `TODO(skeleton):` and said what a body would do, at the place it went. The map has no code but signatures; a revision stored that way loads with no boxes and can only be sent back. [ADR 0054](adr/0054-code-skeletons.md).

**Pull requests (place).** A place of the window, not a workspace, that takes it over as Home does: the *PR Inbox* and the PR views in a dock of their own whose layout is the user's. While it is shown the *worktree strip* says only "Pull requests", the rail lights its button (under Home) and no project, the sidebar goes and that dock fills the row. A project on the rail, or anything of a worktree the user opens from it, switches the window back to a worktree; what opens without the user (an agent's reveal) waits there. Shown at quit, it is shown again after a restart. The *Agents overview* and *Settings* are places the same way, each a view of its own with no tabs (#1358). Code: `crates/coqo/src/shell.rs`, `Workspaces::place` (`WindowPlace`). [ADR 0063](adr/0063-pull-requests-place.md), [design](design/pr-inbox.md#the-pull-requests-place).

**Rail (workspace rail).** The 52 px strip at the far left: one button per project with its initials (or the icon the user gave it, in the colour they gave it: `workspace/setAppearance`), badges for waiting, failed and working agents. Three parts: a fixed top (Home, the pull-request button under it, a hairline), the scrolling project list and its **+**, and a fixed bottom (the sidebar button, the agents overview, the bell and Settings). Drag a button to reorder the projects; the daemon keeps the order (`workspace/reorder`). UI: board 1. Code: `crates/coqo/src/shell/rail.rs`. [design](design/workbench.md).

**Review thread.** A comment thread on code, pinned by anchor; one model for local diffs (backend `local`) and GitHub (backend `host`). Agent replies arrive through `reply_to_review`. Code: `crates/coqod/src/threads/`. [ADR 0022](adr/0022-review-threads.md).

**Run / run configuration.** A *run configuration* is how a service of the project runs: a name, a command, a directory in the worktree, env vars or an `.env` file, an optional pre-run step and an optional `${PORT}`, defined once for the **project**, so every worktree lists it. It is saved in Coqo (`coqod`'s database) by default, or, when the user ticks **Save to repo**, in the repository's `.coqo/run.toml` to commit and share; it moves between the two. A *run* is one configuration running in one worktree, in `coqod`, so the same configuration runs in `main` and a feature worktree at once, each on its own port, and keeps running when the window switches or closes. The file's commands run only after the user trusts its content (the **trust prompt**); the ones saved in Coqo never ask. UI: the **Run** button and dropdown in the top bar, right before the bolt (with the add and edit form), the **Run** tab (output, Stop, Restart, Clear), a `play` glyph on worktree pills. The dropdown's **Detected** section suggests configurations from the worktree's build files (`package.json`, Cargo, Maven or Gradle Spring Boot, compose, Makefile, `Procfile`); one is saved only when the user accepts it. Agents use the same runs through the `run_list`, `run_start`, `run_stop`, `run_logs` and `run_wait_ready` tools, in their own worktree, and never run a file the user has not trusted. Code: `crates/coqod/src/run/` (the tools in `run/tools.rs`), `crates/coqo/src/run/`. [ADR 0066](adr/0066-run-configurations.md), [design](design/run.md).

**Scratch file.** An untitled note tab ("Scratch 1") to type in without saving. The daemon keeps its text in the workspace's database, never in the repository, so it survives restarts until its tab is closed (which never asks); **Save as…** turns it into an ordinary file tab. Agents don't see it. UI: board 1 (a tab kind). Code: `crates/coqo/src/files/scratch.rs`, `crates/coqod/src/scratch.rs` (`scratch/*`). [design](design/files.md#scratch-files).

**Session.** An agent conversation, owned by the daemon (`sessions/*` methods), with a state: `idle`, `working`, `needs_input`, `needs_permission`, `blocked`, `error`, `done`. A *chat tab* views it; closing the tab doesn't end it. Code: `crates/agents`, `crates/coqod/src/agents.rs`. [ADR 0015](adr/0015-agent-state-and-status.md).

**Session panel.** The 300 px column at the right of a chat tab: only the cards with something in them: team, plan, walkthroughs, skeleton, rules ([ADR 0065](adr/0065-no-acceptance-criteria.md)); with none, no panel. The session's status is in the **status strip** on top of the composer (#1285). UI: board 1. Code: `crates/coqo/src/chat/tab/`.

**Shape (skeleton element kind).** Removed with [ADR 0064](adr/0064-skeleton-map.md): the stored form of every skeleton element of a code skeleton ([ADR 0054](adr/0054-code-skeletons.md)), one file the change adds, modifies, removes or moves, with `stub`, its whole proposed text. The agent proposes it as `content` (a new file) or `edits` (`old_text` / `new_text` in an existing one). See *Skeleton*.

**Skeleton.** Coqo's plan mode: before writing a change the agent proposes it as a **map with steps** on Coqo's code graph, with no proposed code ([ADR 0064](adr/0064-skeleton-map.md)): the existing symbols it touches (*boxes*; Coqo computes their callers and callees), new boxes with signatures, *planned* and removed *links*, each box's *steps* (in *parts* when long), failure cases, data, and *decisions* at their steps. The user reads the map, answers the decisions, comments on, edits or removes steps, boxes and links (sent back in one go), and approves: Approve needs every decision answered and nothing else. Approving writes nothing; the agent gets the approved record as its instructions and writes the code, and the *drift guard* checks the result. States: `proposed`, `changes_requested`, `approved`, `superseded`, `abandoned`. Setting `skeleton.mode`: `always`, `auto`, `never`. The map replaces the older forms outright (no switch, no setting); a revision an older Coqo stored loads with no boxes and can only be sent back. UI: the **Skeleton map** boards (board 9 before), plus the chat card and the session panel's stage line (Skeleton, Build, Walkthrough). Code: `crates/coqo/src/skeleton/`, `crates/coqod/src/skeletons/`, `crates/coqod/src/skeleton_mode.rs`. [PLAN §7.11](PLAN.md), [ADR 0035](adr/0035-skeleton-plan-mode.md), [0036](adr/0036-skeletons.md), [0054](adr/0054-code-skeletons.md), [design](design/skeleton.md).

**Skill.** A Claude Code skill (`SKILL.md`). Skills and plugins belong to the harness; Coqo never installs or bundles the user's. See *Coqo plugin*.

**Step (skeleton step).** One line in plain words of what a skeleton *box* will do, numbered through the box (5, 6, 6.1). A step that is a call names its *planned link* (a call chip in the review, lighting the link on hover); every other step is just a step. Branches nest under a step; more than seven steps at one level are grouped into *parts*. Each has an id the agent keeps across revisions, unique within its box (every box may have its `s1`), which feedback, the drift report and walkthrough `skeleton_refs` refer to with its box (`b1/s2`). Before [ADR 0064](adr/0064-skeleton-map.md), a skeleton step was a one-line flow step (ADR 0035, 0051). [ADR 0064](adr/0064-skeleton-map.md).

**Step (walkthrough step).** One stop in a walkthrough: title, kind (`entry_point`, `flow`, `data_model`, `logic`, `edge_case`, `test`, `config`, `migration`), anchors, what, why and risks. Not the same as a *skeleton step*. [PLAN §7.6](PLAN.md).

**Symbol index.** The daemon's workspace-wide index of declarations (all roots, with unsaved buffers over it), used by the palette's symbol search, the `find_symbol` and `find_references_approx` tools and *fallback navigation*. Code: `crates/symbols`, `crates/coqod/src/symbols/`. [ADR 0043](adr/0043-workspace-symbol-index.md). Public symbols and signatures also come from `crates/syntax` (an open issue).

**Syntax layer.** Tree-sitter highlighting, folding and symbol extraction; always on. Code: `crates/syntax`. [ADR 0011](adr/0011-syntax-layer.md).

**Terminal.** An integrated terminal tab running a PTY in the daemon, so it survives UI restarts. Code: `crates/coqo/src/terminal/`, `crates/coqod/src/terminal/`. [ADR 0009](adr/0009-daemon-terminals.md), [design](design/terminal.md).

**Terminal mode.** A Claude session where Coqo runs the user's official `claude` TUI in a daemon PTY (with `--mcp-config`) instead of through ACP. Coqo can't change the TUI's mode or answer its dialogs, so skeleton plan mode degrades there. As built, a chat moves to it and back between turns ("Continue in the terminal", the terminal icon in the composer's row): the CLI runs `claude --resume <session>` in a terminal tab while a bar stands in for the composer, and "Back to chat" (or quitting the CLI) returns the session, bringing in what the CLI added. A chat with no turn yet starts its conversation there (`claude --session-id <uuid>`), and the setting **New chats start in: Terminal** opens the chats the user starts that way (#1233). Code: `crates/agents/src/manager/handoff.rs`, `crates/coqod/src/terminal/agent.rs`, `crates/coqo/src/chat/tab/handoff.rs`. [ADR 0005](adr/0005-claude-integration.md), [0059](adr/0059-cli-handoff.md).

**Trace explorer.** See *Live trace*.

**View tree.** What a *mod* draws with: a JSON tree of a small set of primitives (`stack`, `section`, `heading`, `text`, `markdown`, `code`, `badge`, `progress`, `list`, `row`, `table`, `empty`, `button`, `input`, `select`) and actions (`event`, `open_file`, `open_diff`, `open_url`, `open_tab`, `open_proposal`, `open_settings`, `command`). Coqo renders it natively with its own widgets and theme; unknown or broken nodes are skipped, never drawn. Code: `crates/ui/src/modview/`, types in `crates/protocol`. [ADR 0055](adr/0055-process-mods.md#the-view-tree).

**Walkthrough.** An agent's explanation of a change as ordered *steps* anchored in the diff, with what/why/risks and a *coverage guard*. Published with `publish_walkthrough`; stored in `coqo.db`, optionally committed in `.coqo/walkthroughs/` or attached to a PR. The player lists steps with progress and opens each as an *in-code card*; steps can name skeleton elements (`skeleton_refs`). Setting `walkthrough.mode`: `always` (an agent that ends a turn with changed files and no walkthrough is reminded once), `auto`, `never`; each chat can choose its own in the Session menu. UI: board 3 (**Code walkthrough**). Code: `crates/coqo/src/walkthrough/`, `crates/coqod/src/walkthroughs/`, `crates/coqod/src/walkthrough_mode.rs`. [ADR 0020](adr/0020-walkthroughs.md), [0062](adr/0062-walkthrough-mode.md), [design](design/walkthrough.md).

**Welcome back.** The summary banner of what happened while the UI was away; part of the *Agents overview*. Code: `crates/coqo/src/agents/away.rs`.

**Workbench.** The main window: rail, *worktree strip*, sidebar, dock (its top-right tab strip ends with the window's controls), status bar. UI: board 1. Code: `crates/coqo/src/shell.rs`. [design](design/workbench.md).

**Workspace.** One folder (or several roots) the daemon tracks, with its own files, chats, terminals, git state and saved layout. In a git repository each *worktree* is its own workspace. A window shows one workspace; background ones keep their agents running. Code: `crates/coqod/src/workspace/`, `crates/kernel/src/workspace.rs`. [ADR 0028](adr/0028-worktrees-and-projects.md).

**Worktree.** A git worktree of a repository, and its own workspace (with its own tabs and layout). The *worktree strip* shows which one the window shows and switches between those with a workspace; its chevron opens the **worktree switcher**'s list, which moves the window between all of them and creates or removes them (never with `--force`); a PR can get one on demand. Code: `crates/coqo/src/worktrees.rs`, `crates/git/src/worktree.rs`. [ADR 0028](adr/0028-worktrees-and-projects.md), [design](design/workbench.md).

**Worktree strip.** The row on the window's ground over the sidebar and the dock that says which worktree the window shows: the project's name, one pill per worktree that has a workspace (the shown one lit in the rail's sage; each with its branch and its agents' state), the chevron that opens the worktree switcher's list, and a plus for a new worktree, then a divider. Home, a place (*Pull requests* with its count of review requests, *Agents*, *Settings*), a plain folder or no workspace say so in its place. UI: board Worktree strip (Strip-B2). Code: `crates/coqo/src/worktrees.rs`, `strip_*` widgets in `crates/ui/src/widgets.rs`. [design](design/workbench.md#worktree-strip).

## Terms whose meaning drifted from the PLAN

- **Mods.** PLAN v1 said "everything is a mod". That is gone: built-in features are ordinary crates ([ADR 0046](adr/0046-remove-the-mod-system.md)). Older ADRs (0014, 0018, 0023, 0025, 0032, 0033) still say "mod" and "mod tool" for built-ins; read them through 0046. "Files mod", "maven mod" and "git mod" in issue titles mean the feature's own crate (`crates/git`, `crates/search`, ...). Since [ADR 0055](adr/0055-process-mods.md), "mod" means a third-party *process mod* (see *Mod*).
- **Workspace vs project vs worktree.** The v1 PLAN had one rail icon per workspace; it is now one per *project*, and each worktree is a workspace ([ADR 0028](adr/0028-worktrees-and-projects.md)).
- **Chat vs session.** PLAN §7.3 says "chat" for both; the daemon owns *sessions* and a chat tab is a view of one.
- **Popover.** The PLAN's "popover" for questions and steps is what the maintainer calls the *in-code card*.
- **Bolt.** The PLAN's wording may suggest a labelled control; it is an icon only, with the words in the tooltip ([design](design/bolt.md)).
- **Claude-only.** The PLAN centres Claude; the chat stays agent-neutral (ACP). Which code may know about Claude is set out in [design/chat.md](design/chat.md#agent-neutrality-604).

## Removed or dropped concepts

- **The v1 mod system:** the mod API (`coqo-mod-api`), the WASM and process mod hosts (`mod-host-wasm`, `mod-host-proc`), content mods, the mod marketplace, "everything is a mod", the mod boundary check, spikes S7 and S10, and milestone M2. Removed in #485, [ADR 0046](adr/0046-remove-the-mod-system.md) (it supersedes ADR 0033). The kernel registries stayed. Claude Code plugins and skills are unchanged and belong to the harness. Process mods, pinned installs from git and a mod manifest (`coqo-mod.toml`) came back with [ADR 0055](adr/0055-process-mods.md); WASM, content mods and marketplaces did not.
- **`mods/git` and `mods/search`.** Now `crates/git` (`coqo-git`) and `crates/search` (`coqo-search`).
- **"Mod SDK docs and example mods"** in the M10 docs-site issue: replaced by ADR 0055's authoring guide (`docs/mods/`) and sample mod (`examples/mods/git-glance`).
- **The code skeleton** ([ADR 0054](adr/0054-code-skeletons.md)) and the forms before it ([0035](adr/0035-skeleton-plan-mode.md), [0036](adr/0036-skeletons.md), [0051](adr/0051-text-only-skeletons.md)): stub files, pseudo-code, the code review in the diff view (`SkeletonDiffSource`) and its editor, the seen marks and "every element seen" gate (`skeletons/markSeen`), file writes on approval and error 2305 (retired, never reused). Replaced outright by the map ([ADR 0064](adr/0064-skeleton-map.md), #1256).
- **Key hints in UI text** ("press X to ..."): not allowed; see [design/README.md](design/README.md).
