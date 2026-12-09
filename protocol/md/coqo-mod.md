# The Coqo mod protocol, in brief

<!-- Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`. Do not edit. -->

What a mod and the Coqo this ships with say to each other: every message, every method and topic a mod may use with the permission it needs, and every type they use. The authoring guide explains them (`coqo://mods/guide.md`); each field's own doc is in `protocol/ts/coqo-mod.ts` in Coqo's source. Shapes are TypeScript: a field `x?:` may be absent or null.

**Wire.** JSON-RPC 2.0 on stdin and stdout, one message per line, at most 4 MiB a line; nothing else on stdout. Answer every request, `-32601` for one you don't handle. Errors a mod gets: `MOD_FORBIDDEN` (2809: not granted, or a path refused), `MOD_BUSY` (2810: a limit), `INVALID_PARAMS` (-32602), and each method's own. A view tree is at most 1 MiB, 5000 nodes and 32 levels deep; an event id at most 256 bytes.

## Coqo → mod

- `initialize` (request): The first message. Answer `{ api: 1 }` within 10 s, then make your own calls.
  `{ api: number; coqo: CoqoInfo; granted: string[]; methods: string[]; missing?: string[]; mod: ModSelf; primitives: string[]; settings?: SettingValues }` → `{ api: number }`
- `shutdown` (request): Answer `{}` within 2 s; then stdin closes and the process group is stopped.
  `ShutdownParams` → `ShutdownResult`
- `settings/changed` (notification): The user changed a setting: every setting again, as in `initialize`.
  `{ missing: string[]; settings: SettingValues }`
- `view/open` (notification): A window shows one of the mod's views: send `view/render` for `instance`, now and on every change. Sent again after a restart.
  `{ instance: number; kind: ViewKind; params?: unknown; view: string; workspace: string }`
- `view/close` (notification): No window shows the instance any more.
  `{ instance: number }`
- `view/event` (request): The user clicked, submitted or changed something in a view. Answer within 10 s, with one action or none (never `event` or `command`).
  `{ id: string; instance: number; kind: ViewEventKind; value?: string; values?: Record<string, unknown> }` → `ActionResult`
- `command/run` (request): The user ran one of the manifest's commands. Answer within 30 s, with one action or none.
  `{ command: string; workspace?: string }` → `ActionResult`
- `tool/call` (request): An agent called one of the manifest's tools; `args` match its `input_schema`. Answer within 120 s.
  `{ args?: Record<string, unknown>; tool: string; workspace: string }` → `{ isError?: boolean; json?: Record<string, unknown>; text: string }`
- `question/answered` (notification): With `questions.write`: the user answered or dismissed one of the mod's questions.
  `{ answer?: QuestionAnswer; question: QuestionId }`
- `edit/resolved` (notification): With `edits.propose`: one of the mod's proposals is no longer open.
  `{ changed?: string[]; outcome: ProposalOutcome; proposal: ProposalId }`
- `coqo/event` (notification): One event of a subscription.
  `{ event: unknown; seq: number; subscription: SubscriptionId }`
- `coqo/subscriptionEnded` (notification): Coqo ended a subscription (a closed workspace, a finished search; `RESUME_GAP` when the mod fell behind: subscribe again with `since`).
  `{ error?: ErrorObject; subscription: SubscriptionId }`

## Mod → Coqo

- `view/render` (notification): The instance's whole tree, and a tab's title. The latest wins, at most one per 50 ms.
  `{ instance: number; title?: string; tree: ViewNode }`
- `status/set` (notification): What one of the manifest's status items shows; `text: ""` hides it. Cleared when the process stops.
  `{ icon?: string; item: string; onClick?: ViewAction; text: string; tone?: Tone; tooltip?: string; workspace?: string }`
- `log` (notification): A line for the mod's log in Settings → Mods.
  `{ level: LogLevel; message: string }`
- `coqo/subscribe` (request): Subscribe to one of the topics below (with its permission); events arrive as `coqo/event`.
  `{ params?: unknown; since?: number; topic: string }` → `{ head: number; subscription: SubscriptionId }`
- `coqo/unsubscribe` (request): Stop a subscription.
  `{ subscription: SubscriptionId }` → `boolean`

## Methods

Requests a mod sends, each with the permission it needs: `params` → `result`.

- `workspace/list` (`workspace.read`): Every known workspace, with the event-log seq the snapshot reflects.
  `null` → `{ seq: number; workspaces: WorkspaceInfo[] }`
- `workspace/get` (`workspace.read`): One workspace.
  `{ id: WorkspaceId }` → `WorkspaceInfo`
- `fs/list` (`workspace.read`): List a directory in a workspace root.
  `PathParams` → `{ entries: DirEntry[] }`
- `fs/stat` (`workspace.read`): Metadata of one path in a workspace root.
  `PathParams` → `{ ignored: boolean; kind: EntryKind; mtime?: number; size: number; symlink: boolean }`
- `fs/read` (`workspace.read`): Read a file in a workspace root, up to a size limit.
  `{ maxBytes?: number; path: string; root: RootId; workspace: WorkspaceId }` → `{ binary: boolean; mtime?: number; size: number; text?: string }`
- `fs/find` (`workspace.read`): Fuzzy-find files in an open workspace from the daemon's file index (daemon token only).
  `{ limit?: number; query?: string; workspace: WorkspaceId }` → `{ files: number; indexing?: boolean; matches: FindMatch[]; total: number }`
- `symbols/search` (`workspace.read`): Definitions across a workspace by fuzzy name (the tree-sitter symbol index), with kind and path filters.
  `{ kinds?: SymbolKind[]; limit?: number; path?: string; query: string; workspace: WorkspaceId }` → `{ files: number; indexed: number; indexing?: boolean; symbols: SymbolMatch[]; total: number; truncated?: boolean }`
- `git/status` (`git.read`): A root's repository: branch and changed paths.
  `{ collapseUntracked?: boolean; root: RootId; workspace: WorkspaceId }` → `{ entries: StatusEntry[]; head: Head; repo: RepoInfo }`
- `git/untracked` (`git.read`): The files of one untracked folder, listed on demand.
  `{ path: string; root: RootId; workspace: WorkspaceId }` → `{ files: string[]; truncated?: boolean }`
- `git/diff` (`git.read`): One file's hunks between two sides (work tree, index, a revision).
  `{ base: DiffSide; context?: number; head: DiffSide; origPath?: string; path: string; root: RootId; workspace: WorkspaceId }` → `{ additions: number; binary: boolean; deletions: number; hunks: Hunk[]; new?: FileSide; old?: FileSide; origPath?: string; path: string }`
- `git/diffFiles` (`git.read`): The files that differ between two sides, with line counts.
  `{ base: DiffSide; head: DiffSide; root: RootId; workspace: WorkspaceId }` → `{ files: ChangedFile[] }`
- `git/log` (`git.read`): Commits newest first, a page at a time, with graph lanes.
  `{ hide?: string[]; limit?: number; lines?: LineRange2; path?: string; revs?: string[]; root: RootId; search?: LogSearch; skip?: number; workspace: WorkspaceId }` → `{ commits: LogCommit[]; more: boolean }`
- `git/branches` (`git.read`): Local and remote branches.
  `{ root: RootId; workspace: WorkspaceId }` → `{ branches: Branch[] }`
- `git/blame` (`git.read`): Which commit last changed each line of a file.
  `{ path: string; rev?: string; root: RootId; text?: boolean; workspace: WorkspaceId }` → `{ commits: Record<string, unknown>; hunks: BlameHunk[]; ignoredRevs?: boolean; lineCount: number; rev: string; text?: string[] }`
- `git/commitDetails` (`git.read`): One commit in full: message, author, committer, parents, refs.
  `{ rev: string; root: RootId; workspace: WorkspaceId }` → `{ author: string; commitTime: number; committer: string; committerEmail: string; email: string; message: string; oid: string; parents: string[]; refs: string[]; time: number }`
- `git/worktrees` (`git.read`): Every worktree of a root's repository, with its branch and change count.
  `{ changes?: boolean; root: RootId; workspace: WorkspaceId }` → `{ worktrees: Worktree[]; worktreesDir: string }`
- `sessions/list` (`agents.read`): Agent sessions, with the sessions/changes seq the list reflects.
  `{ includeClosed?: boolean; workspace?: string }` → `{ seq: number; sessions: SessionInfo[] }`
- `sessions/get` (`agents.read`): One session's folded state and the seq of its last update.
  `{ session: SessionId }` → `{ auth?: AuthStatus; availableCommands: AvailableCommand[]; configOptions?: SessionConfigOption[]; head: number; info: SessionInfo; modes?: SessionModes; pendingPermissions: PermissionRequest[]; plan: PlanEntry[]; running: boolean; turns: number; usage?: Usage }`
- `editor/getContext` (`editor.read`): What the windows showing a workspace have open, focused window first.
  `{ workspace: WorkspaceId }` → `{ windows: WindowState[]; workspace: WorkspaceId }`
- `mod/secretGet` (`keychain`): The value the mod stored under `name` in the keychain, or null.
  `SecretNameParams` → `{ value?: Secret }`
- `mod/secretSet` (`keychain`): Store a value under `name` in the keychain, replacing what was there.
  `{ name: string; value: Secret }` → `SecretSetResult`
- `mod/secretDelete` (`keychain`): Delete the value stored under `name` in the keychain.
  `SecretNameParams` → `{ deleted: boolean }`
- `mod/proposeEdit` (`edits.propose`): Propose new text for files (or their deletion) for the user to review; nothing is written unless they accept, and the outcome comes back as `edit/resolved`.
  `{ files: ProposedFile[]; root?: RootId; title: string; workspace: WorkspaceId }` → `{ proposal: ProposalId }`
- `mod/withdrawProposal` (`edits.propose`): Take back one of the mod's own open proposals.
  `{ proposal: ProposalId }` → `{ withdrawn: boolean }`
- `fs/create` (`workspace.write`): Create an empty file or a folder in a workspace root (daemon token only).
  `{ kind: EntryKind; path: string; root: RootId; workspace: WorkspaceId }` → `EntryResult`
- `fs/rename` (`workspace.write`): Rename or move an entry within a workspace root; open buffers follow it (daemon token only).
  `{ from: string; root: RootId; to: string; workspace: WorkspaceId }` → `EntryResult`
- `fs/copy` (`workspace.write`): Copy a file or folder within a workspace root, naming the copy ' copy', ' copy 2' where the name is taken (daemon token only).
  `{ dir: string; from: string; root: RootId; workspace: WorkspaceId }` → `EntryResult`
- `fs/delete` (`workspace.write`): Move an entry to the OS trash, or delete it for good with permanent (daemon token only).
  `{ path: string; permanent?: boolean; root: RootId; workspace: WorkspaceId }` → `{ no_restore?: string; restore?: string; trashed: boolean }`
- `fs/restore` (`workspace.write`): Bring back an entry fs/delete deleted, from the OS trash or Coqo's copy (daemon token only).
  `{ path: string; restore: string; root: RootId; workspace: WorkspaceId }` → `EntryResult`
- `mod/writeFile` (`workspace.write`): Make `text` the whole of a workspace file, through its open buffer as a revertible change when it has one.
  `{ path: string; root?: RootId; text: string; workspace: WorkspaceId }` → `{ buffer: boolean; path: string }`
- `git/stage` (`git.write`): Stage whole files, or chosen lines of one file.
  `StageParams` → `null`
- `git/unstage` (`git.write`): Unstage whole files, or chosen lines of one file.
  `StageParams` → `null`
- `git/commit` (`git.write`): Commit what is staged, or amend.
  `{ amend?: boolean; message: string; root: RootId; workspace: WorkspaceId }` → `{ oid: string; summary: string }`
- `mod/createQuestion` (`questions.write`): Pin a question or note to code for the user; the answer comes back as `question/answered`.
  `{ anchors: NewAnchor[]; body: string; kind: QuestionKind; options?: NewOption[]; severity?: Severity; workspace: WorkspaceId }` → `{ question: QuestionId }`
- `mod/closeQuestion` (`questions.write`): Close one of the mod's own open questions.
  `{ question: QuestionId }` → `{ closed: boolean }`
- `mod/raiseAlert` (`alerts.raise`): Raise an alert of the mod's own source, or replace the one under `key`.
  `{ body?: string; key: string; level: AlertKind; link?: ModAlertLink; title: string; workspace?: WorkspaceId }` → `{ raised: boolean }`
- `mod/resolveAlert` (`alerts.raise`): Resolve the mod's alert under `key`.
  `{ key: string }` → `{ resolved: boolean }`

## Topics

`coqo/subscribe { topic, params }`, each with the permission it needs: `params`, then each `coqo/event`'s `event`.

- `workspace/lifecycle` (`workspace.read`): Workspaces opening, closing, changing and being removed, without their state (what a mod may follow).
  `LifecycleParams`, events `WorkspaceLifecycle`
- `fs/changes` (`workspace.read`): Debounced file-system changes in an open workspace (live only).
  `{ workspace: WorkspaceId }`, events `{ paths: string[]; rescan: boolean; root: RootId }`
- `search/run` (`workspace.read`): Search a workspace: batches of files with matches as they are searched, then a summary; unsubscribe to cancel.
  `{ max_matches?: number; query: SearchQuery; roots?: RootId[]; workspace: WorkspaceId }`, events `SearchEvent`
- `git/changes` (`git.read`): A root's repository may have changed: work tree, index, HEAD, refs or stash (live only).
  `{ workspace: WorkspaceId }`, events `{ kinds: GitChangeKind[]; root: RootId }`
- `sessions/changes` (`agents.read`): The latest info of each session whose state, title or mode changed (resumable).
  `{ workspace?: string }`, events `SessionInfo`

## Types

```ts
type AcceptanceCriterion = { changedBy: CriterionAuthor; evidence?: CriterionEvidence[]; id: string; status: CriterionStatus; text: string; updatedAt: number };
type ActionResult = { action?: ViewAction };
type AgentQuestion = { anchor?: QuestionAnchorHint; header?: string; id: string; kind?: AgentQuestionKind; options?: QuestionChoice[]; other?: boolean; question: string; required?: boolean };
type AgentQuestionKind = "single" | "multi" | "text" | "number";
type AgentState = "idle" | "working" | "needs_input" | "needs_permission" | "blocked" | "error" | "done";
type AgentStatus = { progress?: StatusProgress; state?: StatusState; text: string; turn?: number; updatedAt: number };
type AlertKind = "needs_you" | "error" | "done" | "info";
type Align = "start" | "center" | "end";
type AuthKind = "account" | "api_key" | "gateway" | "external" | "none" | "unknown";
type AuthStatus = { kind: AuthKind; label?: string; plan?: string };
type AvailableCommand = { description?: string; inputHint?: string; name: string };
type BadgeSpec = { text: string; tone?: Tone };
type BlameHunk = { lines: number; oid: string; origPath?: string; origStart: number; previous?: string; previousPath?: string; start: number };
type Branch = { current: boolean; name: string; oid: string; remote: boolean; summary: string; time: number; upstream?: string };
type ButtonStyle = "primary" | "secondary" | "danger";
type Cell = string | BadgeSpec;
type ChangedFile = { additions: number; binary: boolean; change: FileChange; deletions: number; origPath?: string; path: string };
type Column = { align?: Align; id: string; title?: string };
type CommitInfo = { author: string; email: string; oid: string; summary: string; time: number };
type ConfigOptionValue = { description?: string; group?: string; name: string; value: string };
type Conflict = "bothDeleted" | "addedByUs" | "deletedByThem" | "addedByThem" | "deletedByUs" | "bothAdded" | "bothModified";
type ContentBlock =
  | { type: "text"; text: string }
  | { type: "image"; data: string; mimeType: string; uri?: string }
  | { type: "resource_link"; mimeType?: string; name: string; size?: number; uri: string }
  | { type: "resource"; mimeType?: string; text: string; uri: string };
type CoqoInfo = { version: string };
type Cost = { amount: number; currency: string };
type CriterionAuthor = "agent" | "user";
type CriterionEvidence = { line?: number; path?: string; text: string };
type CriterionStatus = "pending" | "met" | "failed" | "unknown";
type DiffLine = { kind: LineKind; newLine?: number; newline: boolean; oldLine?: number; text: string };
type DiffSide =
  | "worktree"
  | "index"
  | { rev: string };
type DirEntry = { ignored: boolean; kind: EntryKind; mtime?: number; name: string; size: number; symlink: boolean };
type Direction = "vertical" | "horizontal";
type EdgeKind = "through" | "in" | "out";
type EditorTab = { active?: boolean; dirty?: boolean; path: string; root: RootId; selections?: Selection[]; visible?: LineRange };
type EditorTools = "connected" | "disconnected" | "failed" | "off";
type EntryKind = "file" | "dir" | "other";
type EntryResult = { path: string };
type ErrorObject = { code: number; data?: unknown; message: string };
type FileChange = "added" | "modified" | "deleted" | "typeChanged" | "untracked" | "renamed";
type FileMatches = { matches: SearchMatch[]; path: string; root: RootId };
type FileSide = { mode: number; oid?: string };
type FindMatch = { path: string; positions: number[]; root: RootId; score: number };
type Gap = "none" | "small" | "normal";
type GitChangeKind = "worktree" | "index" | "head" | "refs" | "stash" | "worktrees";
type GraphEdge = { from: number; kind: EdgeKind; to: number };
type GraphRow = { column: number; edges: GraphEdge[] };
type Head = { ahead: number; behind: number; branch?: string; oid?: string; upstream?: string };
type Hunk = { lines: DiffLine[]; newLines: number; newStart: number; oldLines: number; oldStart: number; section?: string };
type LifecycleParams = Record<string, unknown>;
type LineKind = "context" | "added" | "removed";
type LineRange = { end: number; start: number };
type LineRange2 = { end: number; start: number };
type LineSelection = { added?: number[]; removed?: number[] };
type LogCommit = { author: string; email: string; graph: GraphRow; oid: string; parents: string[]; path?: string; refs: string[]; summary: string; time: number };
type LogLevel = "error" | "warn" | "info" | "debug";
type LogSearch = { field: LogSearchField; text: string };
type LogSearchField = "message" | "author" | "path";
type McpToolRef = { server: string; tool: string };
type ModAlertLink =
  | { kind: "file"; line?: number; path: string; root: RootId }
  | { kind: "tab"; params?: unknown; tab: string };
type ModForbidden = { method: string; permission?: string };
type ModSelf = { dataDir: string; dir: string; id: string };
type NewAnchor = { lines: LineRange; path: string; root: RootId };
type NewOption = { description?: string; label: string };
type PathParams = { path?: string; root: RootId; workspace: WorkspaceId };
type PermissionDetail = { body?: string; subject?: string; text?: string };
type PermissionOption = { id: string; kind: PermissionOptionKind; name: string };
type PermissionOptionKind = "allow_once" | "allow_always" | "reject_once" | "reject_always";
type PermissionRequest = { detail?: PermissionDetail; id: PermissionRequestId; options: PermissionOption[]; questions?: AgentQuestion[]; suggestedRule?: PermissionRuleSpec; title: string; toolCall?: ToolCallUpdate };
type PermissionRequestId = number;
type PermissionRuleSpec = { pattern: string; tool: ToolKind };
type PlanEntry = { content: string; priority?: PlanPriority; status?: PlanEntryStatus };
type PlanEntryStatus = "pending" | "in_progress" | "completed";
type PlanPriority = "high" | "medium" | "low";
type Position = { character: number; line: number };
type ProjectInfo = { id: string; mainWorktree?: string; name: string };
type ProposalId = string;
type ProposalOutcome = "accepted" | "rejected" | "stale" | "withdrawn";
type ProposedFile = { delete?: boolean; path: string; text?: string };
type QuestionAnchorHint = { endLine?: number; line?: number; path: string };
type QuestionAnswer = { option?: string; text?: string };
type QuestionChoice = { description?: string; label: string; preview?: string; value: string };
type QuestionId = number;
type QuestionKind = "decision" | "clarification" | "confirmation" | "info" | "annotation";
type Range = { end: Position; start: Position };
type RepoInfo = { prefix: string; workdir: string };
type RootId = number;
type RowStatus = "ok" | "warn" | "error" | "info" | "running";
type SearchEvent =
  | { kind: "files"; files: FileMatches[] }
  | SearchSummary & { kind: "done" };
type SearchMatch = { end: number; line: number; preview: string; preview_end: number; preview_start: number; start: number };
type SearchQuery = { case_sensitive?: boolean; exclude?: string[]; include?: string[]; pattern: string; regex?: boolean; whole_word?: boolean };
type SearchSummary = { elapsed_ms: number; files: number; limit_hit: boolean; matches: number; searched: number };
type Secret = string;
type SecretNameParams = { name: string };
type SecretSetResult = Record<string, unknown>;
type SelectOption = { label?: string; value: string };
type Selection = { range: Range; text?: string; truncated?: boolean };
type SessionConfigOption = { category?: string; description?: string; id: string; name: string } & ({ type: "select"; currentValue: string; options: ConfigOptionValue[] } | { type: "boolean"; currentValue: boolean });
type SessionId = string;
type SessionInfo = { closed: boolean; createdAt: number; criteria?: AcceptanceCriterion[]; cwd: string; editorTools?: EditorTools; editorToolsReason?: string; id: SessionId; mode?: string; parent?: SessionId; provider: string; skeletonMode?: SkeletonMode; state: AgentState; stateReason?: string; stateSince?: number; status?: AgentStatus; terminal?: TerminalId; title?: string; toolUse?: ToolUse[]; updatedAt: number; walkthroughMode?: WalkthroughMode; workspace?: string; worktrees?: WorktreeActivity[] };
type SessionMode = { description?: string; id: string; name: string };
type SessionModes = { availableModes: SessionMode[]; currentModeId: string };
type SettingValues = Record<string, unknown>;
type Severity = "info" | "warning";
type ShutdownParams = Record<string, unknown>;
type ShutdownResult = Record<string, unknown>;
type SkeletonMode = "always" | "auto" | "never";
type StageParams = { lines?: LineSelection; paths: string[]; root: RootId; workspace: WorkspaceId };
type StatusEntry = { conflict?: Conflict; files?: number; origPath?: string; path: string; staged?: FileChange; unstaged?: FileChange };
type StatusProgress = { current: number; total: number };
type StatusState = "working" | "blocked" | "done";
type SubscriptionId = number;
type SymbolKind = "module" | "class" | "interface" | "trait" | "struct" | "enum" | "enumMember" | "typeAlias" | "impl" | "function" | "method" | "constructor" | "field" | "constant" | "variable" | "macro" | "heading" | "key" | "table" | "element" | "rule";
type SymbolMatch = { container?: string[]; endLine: number; kind: SymbolKind; language: string; name: string; path: string; positions?: number[]; range: Range; root: RootId; score: number; source: SymbolSource; startLine: number };
type SymbolSource = "index" | "buffer" | "lsp";
type TableRow = { cells?: Record<string, unknown>; key?: string; onClick?: ViewAction };
type TerminalId = number;
type Tone = "default" | "muted" | "ok" | "warn" | "error" | "info";
type ToolCallContent =
  | { type: "content"; content: ContentBlock }
  | { type: "diff"; newText: string; oldText?: string; path: string }
  | { type: "terminal"; terminalId: string };
type ToolCallId = string;
type ToolCallLocation = { line?: number; path: string };
type ToolCallStatus = "pending" | "in_progress" | "completed" | "failed";
type ToolCallUpdate = { at?: number; content?: ToolCallContent[]; id: ToolCallId; kind?: ToolKind; locations?: ToolCallLocation[]; mcp?: McpToolRef; output?: ToolOutputUpdate; parent?: ToolCallId; rawInput?: unknown; rawOutput?: unknown; status?: ToolCallStatus; title?: string };
type ToolExit = { code?: number };
type ToolGroup = "coqo" | "mod" | "mcp" | "agent";
type ToolKind = "read" | "edit" | "delete" | "move" | "search" | "execute" | "think" | "fetch" | "switch_mode" | "other";
type ToolOutputUpdate = { exit?: ToolExit; replace?: boolean; text?: string };
type ToolUse = { count: number; group: ToolGroup; name: string };
type Usage = { contextSize?: number; cost?: Cost; meta?: unknown; model?: string; usedTokens?: number };
type ViewAction =
  | { type: "event"; id: string }
  | { type: "open_file"; column?: number; line?: number; path: string }
  | { type: "open_diff"; commit?: string; path?: string; root?: string }
  | { type: "open_url"; url: string }
  | { type: "open_tab"; params?: unknown; tab: string }
  | { type: "open_proposal"; proposal: string }
  | { type: "open_settings" }
  | { type: "command"; id: string };
type ViewEvent = { id: string; kind: ViewEventKind; value?: string; values?: Record<string, unknown> };
type ViewEventKind = "click" | "submit" | "change";
type ViewKind = "tab" | "pane";
type ViewNode =
  | { type: "stack"; children?: ViewNode[]; direction?: Direction; gap?: Gap }
  | { type: "section"; actions?: ViewNode[]; children?: ViewNode[]; collapsed?: boolean; title: string }
  | { type: "heading"; level?: number; text: string }
  | { type: "text"; mono?: boolean; text: string; tone?: Tone }
  | { type: "markdown"; text: string }
  | { type: "code"; language?: string; text: string }
  | { type: "badge"; text: string; tone?: Tone }
  | { type: "progress"; label?: string; value?: number }
  | { type: "list"; children?: ViewNode[]; empty?: string }
  | { type: "row"; actions?: ViewNode[]; badges?: BadgeSpec[]; children?: ViewNode[]; description?: string; detail?: string; expanded?: boolean; icon?: string; key?: string; onClick?: ViewAction; status?: RowStatus; title: string }
  | { type: "table"; columns?: Column[]; rows?: TableRow[] }
  | { type: "empty"; action?: ViewNode; icon?: string; text?: string; title?: string }
  | { type: "button"; action?: ViewAction; disabled?: boolean; icon?: string; id?: string; label: string; style?: ButtonStyle }
  | { type: "input"; id: string; multiline?: boolean; placeholder?: string; secret?: boolean; value?: string }
  | { type: "select"; id: string; options?: SelectOption[]; value?: string };
type WalkthroughMode = "always" | "auto" | "never";
type WindowState = { focused?: boolean; tabs: EditorTab[]; updatedAtMs: number; window: string };
type WorkspaceId = string;
type WorkspaceInfo = { color?: string; createdAt: number; home?: boolean; icon?: string; id: WorkspaceId; lastOpenedAt: number; name: string; open: boolean; project?: ProjectInfo; railPosition?: number; roots: WorkspaceRoot[] };
type WorkspaceLifecycle =
  | { type: "opened"; workspace: WorkspaceInfo }
  | { type: "closed"; workspace: WorkspaceInfo }
  | { type: "changed"; workspace: WorkspaceInfo }
  | { type: "removed"; id: WorkspaceId };
type WorkspaceRoot = { id: RootId; name: string; path: string };
type Worktree = { branch?: string; changes?: number; head?: string; lock_pid_alive?: boolean; lock_reason?: string; locked: boolean; main: boolean; path: string; prunable: boolean };
type WorktreeActivity = { path: string; since: number };
```
