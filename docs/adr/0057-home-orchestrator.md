# 57. Home: chats that orchestrate agents across every project

- **Status:** Accepted
- **Date:** 2026-12-05
- **Issue:** epic #986 (M5; tasks #987–#994); supersedes #359 (its part 1, #381, stays)

## Context

With several projects and worktrees open, the user ends up being the dispatcher. They make a worktree, start a chat in it, paste the task, check back, and repeat in another project. Claude Code's own subagents and agent teams can fan work out, but they run inside one process. Coqo can't see them, and the user can't steer them, review their skeletons or answer their questions where the code is.

#359 specified editor-MCP tools so that an agent in one chat can make worktrees and start real Coqo sessions in them, but only inside the caller's own project. Cross-repository work was out of scope, and the issue was paused until the maintainer decided it was needed. On 2026-12-05 the maintainer asked for a parent chat that "can manage worktrees inside Coqo" across **all projects added to Coqo**, while they keep jumping around in Coqo. They also decided:

- **The parent chat lives in Home**, a button on the rail with its own chats list. Any Home chat is an orchestrator.
- **Home runs in Coqo's data folder** by default, or in a folder the user sets in Settings.

## Decision

### Home is a workspace of kind `home`

The daemon keeps exactly one **Home workspace**. It is an ordinary folder workspace, so its window, its CHATS list, its terminals and its Files pane work unchanged, and it carries `kind = 'home'`. That is global migration 27, a `workspaces.kind` column that is NULL for every other workspace. It reaches clients as `WorkspaceInfo.home: true`.

- **Its folder** is the `home.folder` setting (user-only, a string). Empty means `<data dir>/home`, which the daemon creates. The default must never be the data folder itself. A folder the user picks can be a repository of their own ("a home repo" with a `CLAUDE.md` and skills for orchestrating). Changing the setting re-points the Home workspace's root. Running Home sessions keep their working directory, and new chats use the new folder.
- **It is never a project.** The daemon skips project detection for it, so a home folder inside a dotfiles repository doesn't join that repository's project. `workspace/remove` refuses it. The daemon creates it at start-up if it is missing.
- **How the daemon keeps it** (#987): a unique index on `workspaces.kind` allows one Home. A new Home is closed and never opened (`last_opened_at` 0), so it neither opens a window nor becomes the workspace the UI restores. If no Home exists yet and a workspace is already on the folder, that workspace becomes Home. Re-pointing keeps Home's id, so its chats stay its own; its roots are replaced by the one folder. A relative `home.folder`, or one naming the data folder, falls back to `<data dir>/home` with a warning, and so does a folder the daemon can't create at start-up. Opening the home folder by path opens Home.
- **On the rail** a Home button (house icon) sits at the top, above the projects and apart from them. It isn't counted in `Ctrl/Cmd+1..9`, can't be dragged, and has no "Remove from list". Its badges count the Home chats only, because children show on their own projects. This amends [ADR 0028](0028-worktrees-and-projects.md): the rail is one button per project **plus Home**.

### Children are real sessions with a parent

`CreateSessionParams.parent` and `SessionInfo.parent` hold the session that started the child. They are stored in `agent_sessions.parent` (migration 27, indexed). A child is an ordinary session in its worktree's workspace:

- it appears on the rail, in the worktree switcher, the overview and alerts;
- it gets Coqo's guide and plugin like any session;
- it uses the default provider (`agents.default`, #642, or the preferred provider until that lands).

**The child's questions go to the user, never to the parent.** Anchored questions, the agent's own questions, permission requests and skeleton reviews stay in the child's worktree, where the code is. The parent learns that a child is waiting, and why, but it can't answer for the user, and it can't approve a skeleton or a walkthrough. That is the point of Coqo ([PLAN §1](../PLAN.md); the maintainer: understanding "should NEVER be signed off as rubber stamping").

### Orchestrator tools are daemon tools, scoped by the caller's workspace

The tools are `DaemonTool`s in `coqod` (`crates/coqod/src/orchestrator/`), not bridge tools. A bridge tool only holds the session's token, and that token reaches its own workspace alone. A daemon tool receives the verified workspace and session (`mcp/call`) and enforces its own scope:

- **from a Home session:** every project and worktree Coqo knows;
- **from any other session:** only the caller's own project (#359's scope).

One function decides it for every tool (`orchestrator::Scope::of`, #989). A project is a repository with all of its worktrees, or a folder workspace in no repository, which is a project of its own. Home is in no project, so no caller reaches Home's chats. A session out of reach is answered exactly like one that doesn't exist. The read tools show open sessions only, and `list_agents` leaves the caller out.

`DaemonTool` gains `offered(workspace, session) -> bool`, so a tool can be left out of a session's `mcp/tools`, and `mcp/call` treats it as unknown for that session (default: offered). It takes the session because a child shares its worktree's workspace with the user's own sessions there; `mcp/tools` reads the session from the caller's session token, so `ToolsParams` and the bridge are unchanged (#989). The orchestrator tools are offered to every session except children (sessions with a `parent`), which keeps the team one level deep: only the user and the parent start agents. They add no session routes: [ADR 0014](0014-editor-tools-and-mod-tools.md)'s `SESSION_ROUTES` allowlist and ADR 0028's "worktree routes aren't open to agent sessions" still hold for the routes, and these tools are the deliberate, audited exception.

| Tool | What it does |
|---|---|
| `list_projects` | Projects in scope, each with its worktrees: path, branch, change count, and sessions with state. |
| `create_worktree {project?, branch, base?}` | `git/addWorktree` with #92's rules. Opens the workspace **in the background**, so it neither steals a window nor moves the project's rail button to the new worktree (no `last_opened_at` bump). Returns `{path, workspace}`. |
| `remove_worktree {project?, branch \| path}` | #92's rules, always with `confirm: false` and `unlock: false`. It never forces and never removes the main worktree. It refuses while any session in that worktree is working, and returns the reason when work is at risk. Only the user can remove it anyway, in the UI. |
| `start_agent {worktree, prompt, title?, mode?, provider?}` | Asks the user first (below), creates the child with `parent`, sends the prompt, and returns `{session}`. |
| `list_agents {mine?}` / `agent_status {session}` | State, `state_reason`, the last `set_status`, criteria with evidence, worktree and branch, changed files, and the skeleton stage. Any session in scope can be read. |
| `send_to_agent {session, message, queue?}` | A follow-up prompt, **only to the caller's own children**. Refused while a turn runs, unless `queue: true`. |
| `await_agent {sessions, until, timeout_s}` | Blocks until `done`, `needs_input` or `any` holds, or the timeout passes (default 600 s, max 3600). A bridge tool loops over short daemon waits and reports progress, because `mcp/call` carries none. It is for agents that can't be woken, such as terminal mode. |

### Asking before starting an agent: one card

`start_agent` asks the user in the **parent's** chat through a new `SessionManager::ask(session, PermissionAsk, detail)`, which reuses the permission-card path: "Start an agent in `<project> · <branch>`: `<title>`" with the prompt shown. The options are **Allow once**, **Allow for this chat** (kept per parent by the orchestrator, not as a workspace rule) and **Deny**. `agents.max_children` (default 4) limits the children of one parent that are not `done` or ended. Over the limit the tool returns an error, not a queue.

How it is built (#991):

- **The card is a permission request** recorded in the parent's transcript, so `needs_permission`, the alert and the OS notification are those of any agent request. No rule answers it and it can't be remembered. Dropping the ask (the call went away) takes the request back, and an ask outside a turn gives the session its state back once answered.
- **Its body** is a protocol field, `PermissionRequest.detail` (`PermissionDetail { subject, text, body }`): the worktree in mono, the child's title, and the prompt collapsed to four lines with "Show all". The request's `title` stays the whole sentence in plain text, for alerts and lists.
- **"Allow for this chat"** is kept in the daemon's memory, by parent session. A daemon restart forgets it, so the next start asks again.
- **The worktree** is a path or `{project, branch}` (`project` is the id or the name from `list_projects`; no `branch` means the main worktree). It must be in scope and have a workspace open in Coqo; a worktree with none is refused with a pointer to `create_worktree`.
- **The provider** (#1058) is the optional `provider` argument: an id from `providers: [{id, name, available}]`, which `list_projects` returns, so a parent of any agent can start children on any set-up agent. An unknown or not-set-up id is refused with the ids and names that can be used. Without it, the default is Claude Code when it is set up, else the first available one, as the UI's preferred provider, until `agents.default` (#642) lands. The card names the agent when it isn't the default ("Start a Codex agent in alpha · feature"), from `ProviderInfo.name`. The tool's description says the child's questions and reviews go to the user and are never answered for them.
- **`send_to_agent` with `queue: true`** keeps the messages per child and sends them as one prompt when the child's `sessions/updates` reports `turn_ended`, not by polling. If another prompt wins that race, they wait for the next turn's end; if the child ends, they are dropped.

To avoid two cards, Coqo's permission rules answer the harness's own permission request for the orchestrator's read-only tools and for `start_agent` and `send_to_agent` with *allow* (`crates/agents/src/rules.rs`). The answer leaves no card and no trace in the transcript, because there was nothing to ask (`rules::ALWAYS_ALLOWED`, matched by `(coqo-editor, <tool>)` from the call's `ToolCall.mcp`, which the agent's provider fills, see *Agent neutrality*; #989 lists the read-only tools, #991 added its two, and #992 the read-only `await_agent`). The daemon asks the real question itself, and it also asks when the harness's mode skips permission requests. `create_worktree` and `remove_worktree` keep the harness's normal permission request.

### The daemon wakes the parent

An orchestrator shouldn't hold its turn open in `await_agent` while the user wants to talk to it. A daemon **wake service** follows `sessions/changes`. When a child reaches `done`, `needs_input`, `blocked`, `error` or ends, it sends the parent a short note as a prompt with `PromptSource::Child`, for example: "Agent *Split the parser* (coqo · parser-split) is done: 4 of 4 criteria met." Unlike `Settings`, that source has normal turn semantics: the parent's state and title change as for any prompt. The transcript shows the note as a system row that links to the child, not as the user's words.

- **A child's `needs_permission` never wakes the parent** (#1048). A child in the default permission mode asks often, and a note per request would spend the parent's turns on something it can't act on: it must not answer for the user, who already has the card, the alert and the OS notification in the child's chat. `agent_status` and the team card still show `needs_permission`, and a child that goes `needs_permission` then `working` then `done` wakes once, for `done`. `await_agent` is an explicit wait, not a wake, so its `needs_input` condition still counts `needs_permission`.
- **If the parent is in a turn**, notes wait and are merged into one prompt when the turn ends. If the user's queued message wins the race, the note waits for the next idle moment.
- **A closed or ended parent isn't woken.** Its children carry on, and the overview still groups them under it.
- **Terminal-mode parents** can't take prompts from Coqo, so they use `await_agent`.

How it is built (#992):

- **The source carries the notes.** One prompt can hold several children's notes, so the source is `PromptSource::Child { notes: Vec<ChildNote> }` rather than one session: each `ChildNote` has the child's `session`, its `title`, its `place` (`project · branch`), its `state` then and the `text` after the title ("is done: 4 of 4 criteria met."). The agent gets one text block per note (`ChildNote::prompt`), and the chat draws one row per note from the source. Like a command from Settings, a note isn't what `sessions/retry` sends; unlike one, it takes the services' prompt notes and titles an untitled chat.
- **Once per change, never replayed.** The service (`orchestrator/wake.rs`) keeps each child's last state, reason and `state_since`, and wakes when that changes into one of the states above or the child closes (`needs_permission` is not one, so `needs_input` then `needs_permission` wakes once). So `needs_input` with a new question wakes again, and a later `set_status` while `done` doesn't. At start-up it reads every child's state before following the feed from its head, so a restarted daemon replays nothing. It handles changes in order, one at a time.
- **Busy parents.** The notes wait in the queue `send_to_agent` uses (`orchestrator/queue.rs`, generic over what it holds), which follows the parent's `sessions/updates` for `turn_ended`: `sessions/changes` says nothing when a turn ends in a state that doesn't change. A child's newer note replaces its older one while they wait.
- **Terminal mode** is a session whose provider's kind is `terminal`.

`await_agent {sessions, until, timeout_s}` (#992) is a daemon tool like the others, so it has their scope and is never offered to a child: any session in the caller's reach, open, other than the caller, and an unknown or unreachable one is refused alike. It waits on `sessions/changes`. `until: done` holds when every session is done, failed or closed; `needs_input` when one waits for the user (`needs_input`, `needs_permission` or `blocked`); `any` (the default) when either holds for one of them. It answers with each session's state, reason, status line and, for `needs_input`, the question, and `met`. The bridge offers the daemon's tool through its own `AwaitAgentTool` (`crates/mcp/src/tools/await_agent.rs`): it calls the daemon in 10-second slices and sends MCP progress between them until `met` or the agent's timeout. `await_agent` is read-only and joins `rules::ALWAYS_ALLOWED`.

### Seeing the team

- **The team card** in a chat's session panel, shown when the session has children: rows grouped by project, each with state, title, `project · branch`, the status line, criteria met/total and the skeleton stage. A row opens the child's chat in its worktree (`Shell::open_agent`).
- **"Started by `<parent>`"** in a child's status card links back to the parent.
- **The agents overview** groups children under their parent ("3 agents started by *Release prep*").

### Pushing and merging children's branches, when the user asks

The parent may push a child's branch, open or merge its pull request, or merge children's branches into one another or into a base branch, **when the user asks it to**, never on its own initiative (maintainer, 2026-12-05). It does so with the harness's own tools, the user's `git` and `gh`, under the harness's normal permission requests in the parent's chat. Coqo adds no push or merge tool, because the harness already has one, and a tool exists only for what the harness lacks ([PLAN §5](../PLAN.md)). Pushes go through the user's credential helpers and SSH agent, as everywhere in Coqo ([ADR 0034](0034-fetch-pull-push.md)).

Rules, written into the skill:

- **Only when asked.** "Merge the parser work into main" is permission for that merge, and not for the next one.
- **Only a settled child.** The child is `done` or idle, its worktree is clean, and nothing in it waits for the user (`agent_status`). Never while it is working or waiting for the user.
- **Never force.** No `push --force`, no `reset --hard` of a branch that has been pushed, no history rewriting of a pushed branch.
- **Merge where no agent works.** Do the merge in a worktree with no session working in it. That can be the target's own worktree, or a new one from `create_worktree`, never a busy child's. When there are conflicts, the parent stops and tells the user which files conflict, and resolves them only if the user asks.
- **Pull requests go through the host's own checks.** `gh pr merge` without `--admin`, and only once the required checks pass.

### Coqo's orchestration skill

`coqo-orchestrate` joins Coqo's built-in plugin (`integrations/claude-code/coqo-plugin/skills/`). It covers:

- one worktree per independent task, and a self-contained prompt per child;
- children deliver through their own worktree and pull request;
- never answering a child's questions for the user; tell the user where to look instead;
- waiting for wake notes rather than polling;
- pushing and merging children's branches only when the user asks, with the rules above;
- reporting progress to the user in a few lines.

The guide stays within its word budget and doesn't name the tools; the skill does.

As built (#994): the skill is `skills/coqo-orchestrate/SKILL.md` in plugin 0.6.0, and also says to call `list_projects` first, to give each child its goal, scope, acceptance criteria and delivery (its own pull request), to use `await_agent` only where no wake note can come (a terminal-mode chat) or when the user asks to wait, and to remove a child's worktree only once its work is merged. Guide v11 points to it in one sentence ("For parallel tasks in other worktrees, use the coqo-orchestrate skill."). The `orchestrate-*` scenarios of `coqo-evals` ([docs/evals.md](../evals.md)) check it with a real Claude, and `home_real_claude` in coqod's `it` tests runs the whole loop, a child started, its file written, the parent woken ([docs/testing.md](../testing.md)).

### Agent neutrality (#1051)

The orchestrator works with any ACP agent as parent or child, under the rules in [design/chat.md, "Agent neutrality"](../design/chat.md#agent-neutrality-604).

- **Neutral already:** the tools are MCP tools of `coqo-editor`, which every agent gets; the daemon's own card (`SessionManager::ask`); wake notes, which are ordinary prompts; the team card, the "Started by" line and the overview.
- **Recognising Coqo's own tools.** Whether an agent's permission request is for one of `rules::ALWAYS_ALLOWED` is decided by `(server, tool)` only. A tool call carries `ToolCall.mcp: Option<McpToolRef { server, tool }>` (also on `ToolCallUpdate`), which the provider's ACP extension fills from the agent's own shape (`ToolCallMeta.mcp`, read from a `tool_call`'s, an update's or a permission request's `_meta`). `coqo-agent-claude`'s `ClaudeExtensions` splits Claude Code's `mcp__<server>__<tool>` (`_meta.claudeCode.toolName`). Tool-use stats group by the same field. `crates/agents`, `crates/protocol` and `crates/coqod/src/orchestrator` hold no tool-name shape; a test (`shared_code_never_reads_claudes_mcp_tool_names`) checks their code.
- **An agent that says nothing** degrades visibly and safely: its own request for `start_agent` is a card like any MCP tool's, then the daemon's card follows (two cards). Nothing is allowed by a guess from a name or title, and its `coqo-editor` tools count as its own in the stats.
- **The rules reach every agent** (#1057): each orchestrator tool's description carries its rule (`crates/coqod/src/orchestrator/{read,worktrees,wait,agents}.rs`, guarded by `each_tool_description_names_its_rule` in `orchestrator/tests/rules.rs`), and one paragraph of the `coqo-editor` server's MCP instructions (`INSTRUCTIONS` in `crates/mcp/src/server.rs`) sums them up.
- **Any agent as parent or child:** `start_agent {provider?}` and `list_projects`' `providers` (#1058), described under *Asking before starting an agent*.
- **Claude-only delivery:** the `coqo-orchestrate` skill in Coqo's plugin is Claude's richer copy of the rules and must not contradict the neutral ones. Terminal mode's need for `await_agent` is Claude's terminal mode's (`crates/coqod/src/terminal/agent.rs`).
- **Tests:** the fake ACP agent's `mcp <server> <tool>` command asks for an MCP tool like Claude's adapter, or with no `_meta` under `FAKE_ACP_PLAIN=1`: a plain agent's request is asked (`coqos_own_tools_skip_the_card_only_when_the_provider_names_them`), Claude's isn't (`coqo_editor_tools_are_named_through_the_claude_hook`). In a daemon with the real router, a plain parent in Home gets its own card, then the daemon's, starts a child on the same agent and gets its wake note (`orchestrator_plain` in coqod's `it` tests).

## Consequences

- One Home is enough to start with. Several Homes, such as one per client, would be a `kind` value and a setting later.
- Each child runs its own adapter process, as every worktree session already does, so `agents.max_children` is a resource limit as much as a usage one.
- By default each child delivers its own pull request, through the PR Inbox. When the user asks, the parent pushes and merges children's branches with its own `git` and `gh`. A dedicated merge tool or view (a merge queue of children) can come later, if the harness's tools prove too blunt.
- Coqo sends prompts to the user's own Claude Code on the user's behalf (the wake notes). This stays inside PLAN §7.3: the binary is unmodified, Coqo uses no credentials, and the user signs in there.
- #359 is superseded by epic #986. Its part 1 (#381, worktrees made outside Coqo shown live) stays.
