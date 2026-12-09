// SPDX-License-Identifier: Apache-2.0
// Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`.
// Do not edit. Types for mods: the view tree, its actions, the stdio
// messages (`initialize`, `shutdown`, `log`, `view/*`, `command/run`,
// `tool/call`, `status/set`) and the mod API.

/** One acceptance criterion of a session's task. */
export type AcceptanceCriterion = {
  /** Who changed it last. */
  changedBy: CriterionAuthor;
  /** Why it has that status. */
  evidence?: Array<CriterionEvidence>;
  /** Stable id within the session (`AC1`, or the agent's own), which walkthroughs and trace scenarios refer to. */
  id: string;
  /** Whether it holds. */
  status: CriterionStatus;
  /** What must hold, one sentence. */
  text: string;
  /** When it last changed, Unix milliseconds. */
  updatedAt: number;
};

/** Result of `view/event` and `command/run` (and of `mods/event` and `mods/runCommand`): at most one action, which the window the gesture came from performs. coqod passes it on as it is. */
export type ActionResult = {
  /** The action, if any. */
  action?: ViewAction | null;
};

/** A question an agent asks with its own tooling, provider-neutral: the chat shows it as a question card and the answer goes back through the request that asked it, in the shape the agent expects. */
export type AgentQuestion = {
  /** Where in the code it is about, if the agent said. */
  anchor?: QuestionAnchorHint | null;
  /** A short label, such as `Auth method`. */
  header?: string | null;
  /** Identifies the question within its request; [`QuestionAnswer::id`]. */
  id: string;
  /** How it is answered. */
  kind?: AgentQuestionKind;
  /** The options, for `single` and `multi`. */
  options?: Array<QuestionChoice>;
  /** Whether a typed answer ("Other") is taken besides the options. */
  other?: boolean;
  /** The question. */
  question: string;
  /** Whether it must be answered for the answers to be taken. */
  required?: boolean;
};

/** How an [`AgentQuestion`] is answered. */
export type AgentQuestionKind = "single" | "multi" | "text" | "number";

/** What an agent session is doing. */
export type AgentState = "idle" | "working" | "needs_input" | "needs_permission" | "blocked" | "error" | "done";

/** What the agent says it is doing (`sessions/setStatus`, the `set_status` MCP tool). */
export type AgentStatus = {
  /** Progress, if the work is countable. */
  progress?: StatusProgress | null;
  /** The state the agent claimed with it, if any. */
  state?: StatusState | null;
  /** One short line, at most [`MAX_STATUS_CHARS`] characters. */
  text: string;
  /** The turn it was set in (`None` between turns). */
  turn?: number | null;
  /** When it was set, Unix milliseconds. */
  updatedAt: number;
};

/** How much an alert wants the user. */
export type AlertKind = "needs_you" | "error" | "done" | "info";

/** A table column's alignment. */
export type Align = "start" | "center" | "end";

/** Where the agent's usage is billed (from ACP `auth/status`). */
export type AuthKind = "account" | "api_key" | "gateway" | "external" | "none" | "unknown";

/** The billing source, for the usage indicator. Carries no identity: Coqo drops account emails and organizations. */
export type AuthStatus = {
  /** What kind of credential is in use. */
  kind: AuthKind;
  /** Display label, such as `Claude Max`. */
  label?: string | null;
  /** Plan name, if a plan login. */
  plan?: string | null;
};

/** A slash command or skill the agent offers (ACP `available_commands`). */
export type AvailableCommand = {
  /** What it does. */
  description?: string;
  /** Placeholder for its argument, if it takes one. */
  inputHint?: string | null;
  /** Name without the slash. */
  name: string;
};

/** A small coloured pill's content: a row's badge or a table cell's badge. */
export type BadgeSpec = {
  text: string;
  tone?: Tone;
};

/** Consecutive lines last changed by one commit. */
export type BlameHunk = {
  /** Lines in the hunk. */
  lines: number;
  /** The commit (a key of [`BlameResult::commits`]). */
  oid: string;
  /** The file's path in that commit, if it was renamed since. */
  origPath?: string | null;
  /** 1-based first line in the file as that commit left it. */
  origStart: number;
  /** The commit's parent the lines are blamed past (`previous` in `git blame --porcelain`): blame it at `previousPath` to see the lines before this commit. Absent for lines a root commit added. */
  previous?: string | null;
  /** The file's path in `previous`. */
  previousPath?: string | null;
  /** 1-based first line in the file. */
  start: number;
};

/** Params of [`Blame`]. */
export type BlameParams = {
  /** The file, repository-relative. */
  path: string;
  /** The revision to blame (default `HEAD`). Uncommitted changes are not blamed. */
  rev?: string | null;
  /** The root. */
  root: RootId;
  /** Return the file's lines at `rev` too ([`BlameResult::text`]). */
  text?: boolean;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Blame`]. */
export type BlameResult = {
  /** The commits the hunks name, by id. */
  commits: Record<string, unknown>;
  /** Hunks in line order, covering every line. */
  hunks: Array<BlameHunk>;
  /** Commits listed in the work tree's `.git-blame-ignore-revs` were skipped (as with `git blame --ignore-revs-file`). */
  ignoredRevs?: boolean;
  /** Lines in the file at that commit. */
  lineCount: number;
  /** The commit blamed. */
  rev: string;
  /** With [`BlameParams::text`]: the file's lines at `rev`, without their line breaks. */
  text?: Array<string> | null;
};

/** A branch, in [`BranchesResult`]. */
export type Branch = {
  /** `HEAD` is on it. */
  current: boolean;
  /** Short name: `main`, or `origin/main` for a remote branch. */
  name: string;
  /** The commit it points at. */
  oid: string;
  /** A remote-tracking branch. */
  remote: boolean;
  /** The commit's message's first line. */
  summary: string;
  /** The commit's time, in Unix seconds. */
  time: number;
  /** Its upstream (local branches). */
  upstream?: string | null;
};

/** Result of [`Branches`]. */
export type BranchesResult = {
  /** Local branches, then remote ones, each by name. */
  branches: Array<Branch>;
};

/** How a `button` looks. */
export type ButtonStyle = "primary" | "secondary" | "danger";

/** A table cell: plain text, or a badge. */
export type Cell = string | BadgeSpec;

/** A file that differs, in [`DiffFilesResult`]. */
export type ChangedFile = {
  /** Added lines (0 for binary files). */
  additions: number;
  /** Either side is binary. */
  binary: boolean;
  /** `added`, `modified`, `deleted`, `typeChanged` or `renamed`. */
  change: FileChange;
  /** Removed lines (0 for binary files). */
  deletions: number;
  /** Where a `renamed` file was on the old side. */
  origPath?: string | null;
  /** Repository-relative (the new side's path). */
  path: string;
};

/** Params of the [`Changes`] topic. */
export type ChangesParams = {
  /** The workspace to watch. It must be open. */
  workspace: WorkspaceId;
};

/** Params of `sessions/changes`. */
export type ChangesParams2 = {
  /** Only this workspace's sessions. */
  workspace?: string | null;
};

/** Params of the [`Changes`] topic. */
export type ChangesParams5 = {
  /** The workspace to watch. It must be open. */
  workspace: WorkspaceId;
};

/** Params of `mod/closeQuestion`. */
export type CloseQuestionParams = {
  /** The question. */
  question: QuestionId;
};

/** Result of `mod/closeQuestion`. */
export type CloseQuestionResult = {
  /** Whether it was open (else it was answered or closed already). */
  closed: boolean;
};

/** One column of a `table`. */
export type Column = {
  align?: Align;
  id: string;
  title?: string | null;
};

/** Params of `command/run`. */
export type CommandRunParams = {
  /** The command's id in the manifest. */
  command: string;
  /** The workspace of the window it was run in, if it has one. */
  workspace?: string | null;
};

/** Params of [`CommitDetails`]. */
export type CommitDetailsParams = {
  /** The commit: an id, a branch, `HEAD~2`, … */
  rev: string;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`CommitDetails`]: one commit in full (`git show -s`). */
export type CommitDetailsResult = {
  /** The author's name. */
  author: string;
  /** The commit time, in Unix seconds. */
  commitTime: number;
  /** The committer's name. */
  committer: string;
  /** The committer's email. */
  committerEmail: string;
  /** The author's email. */
  email: string;
  /** The whole message, without trailing blank lines. */
  message: string;
  /** Its id. */
  oid: string;
  /** Its parents, first parent first; empty for a root commit. */
  parents: Array<string>;
  /** Branches and tags at it (short names), and `HEAD`. */
  refs: Array<string>;
  /** The author time, in Unix seconds. */
  time: number;
};

/** A commit blame points at. */
export type CommitInfo = {
  /** The author's name. */
  author: string;
  /** The author's email. */
  email: string;
  /** Its id. */
  oid: string;
  /** The message's first line. */
  summary: string;
  /** The author time, in Unix seconds. */
  time: number;
};

/** Params of [`Commit`]. */
export type CommitParams = {
  /** Amend the last commit instead. */
  amend?: boolean;
  /** The message. May be empty only when amending (keeps the old one). */
  message: string;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Commit`]. */
export type CommitResult = {
  /** The new commit. */
  oid: string;
  /** Its message's first line. */
  summary: string;
};

/** One entry of a select [`SessionConfigOption`]. */
export type ConfigOptionValue = {
  /** Description. */
  description?: string | null;
  /** The name of the group it is listed under, if the agent groups its entries. Entries of one group are adjacent. */
  group?: string | null;
  /** Display name. */
  name: string;
  /** Value id, passed to `sessions/setConfigOption`. */
  value: string;
};

/** An unmerged path. */
export type Conflict = "bothDeleted" | "addedByUs" | "deletedByThem" | "addedByThem" | "deletedByUs" | "bothAdded" | "bothModified";

/** A piece of message content (ACP `ContentBlock`). */
export type ContentBlock = {
  /** The text. */
  text: string;
  type: "text";
} | {
  /** Base64 data. */
  data: string;
  /** MIME type, such as `image/png`. */
  mimeType: string;
  type: "image";
  /** Where it came from, if anywhere. */
  uri?: string | null;
} | {
  /** MIME type. */
  mimeType?: string | null;
  /** Display name. */
  name: string;
  /** Size in bytes. */
  size?: number | null;
  type: "resource_link";
  /** The resource's URI, such as `file:///src/app/main.rs`. */
  uri: string;
} | {
  /** MIME type. */
  mimeType?: string | null;
  /** Its text. */
  text: string;
  type: "resource";
  /** The resource's URI. */
  uri: string;
};

/** Params of [`CopyEntry`]. */
export type CopyParams = {
  /** The existing folder to put the copy in (`""` is the root). Giving the source's own folder duplicates it. */
  dir: string;
  /** The file or folder to copy (a folder with everything in it). A symlink is copied as a link, not through to its target. */
  from: string;
  /** The root both paths are relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** `initialize`'s `coqo`. */
export type CoqoInfo = {
  /** Coqo's version, `0.4.2`. */
  version: string;
};

/** A cost figure. */
export type Cost = {
  /** Amount. */
  amount: number;
  /** ISO currency code, such as `USD`. */
  currency: string;
};

/** Params of [`Create`]. */
export type CreateParams = {
  /** [`File`](EntryKind::File) (empty) or [`Dir`](EntryKind::Dir). */
  kind: EntryKind;
  /** `/`-separated path of the new entry, relative to the root. Missing folders on the way are created. */
  path: string;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of `mod/createQuestion`: `questions/create`'s, without the session (the mod asks). */
export type CreateQuestionParams = {
  /** The code it is about: 1 to 8 locations in the workspace. */
  anchors: Array<NewAnchor>;
  /** The question or note, in markdown. */
  body: string;
  /** What kind of answer it wants; `annotation` for a note. */
  kind: QuestionKind;
  /** A decision's options (at least 2). Confirmation and info get theirs from Coqo; the other kinds take none. */
  options?: Array<NewOption>;
  /** A note's severity (default `info`). */
  severity?: Severity | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of `mod/createQuestion`. */
export type CreateQuestionResult = {
  /** The new question's id, as `question/answered` names it. */
  question: QuestionId;
};

/** Who last changed a criterion. */
export type CriterionAuthor = "agent" | "user";

/** Why a criterion has its status: a test, a command, a place in the code. */
export type CriterionEvidence = {
  /** Line in `path`, **1-based**. */
  line?: number | null;
  /** A file that shows it: absolute (a relative path is taken from the session's `cwd`). */
  path?: string | null;
  /** What shows it, in a few words ("test `volume_discount_caps` passes"). */
  text: string;
};

/** Whether an acceptance criterion holds. */
export type CriterionStatus = "pending" | "met" | "failed" | "unknown";

/** Params of [`Delete`]. */
export type DeleteParams = {
  /** The entry to delete (a folder with everything in it). A symlink is deleted itself, not its target. */
  path: string;
  /** Delete it for good instead of moving it to the OS trash. Without it, an entry that cannot go to the trash is left alone and the call fails with [`TRASH_FAILED`](super::codes::TRASH_FAILED). */
  permanent?: boolean;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Delete`]. */
export type DeleteResult = {
  /** Why the entry can't be restored (deleted for good, too large for a copy where the trash can't give it back), for the user. */
  no_restore?: string | null;
  /** What [`Restore`] takes to bring the entry back (undo), while this daemon runs. Absent when it can't be restored; `no_restore` says why. */
  restore?: string | null;
  /** Whether it went to the OS trash (`false`: deleted for good). */
  trashed: boolean;
};

/** Params of [`DiffFiles`]. */
export type DiffFilesParams = {
  /** The old side. */
  base: DiffSide;
  /** The new side. */
  head: DiffSide;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`DiffFiles`]. */
export type DiffFilesResult = {
  /** The files, sorted by path (`git diff --numstat`). Untracked files are not on the `worktree` side. */
  files: Array<ChangedFile>;
};

/** One line of a [`Hunk`]. */
export type DiffLine = {
  /** What it is. */
  kind: LineKind;
  /** 1-based line on the new side (context and added lines). */
  newLine?: number | null;
  /** `false` for a last line without a line break ("\ No newline at end of file"). */
  newline: boolean;
  /** 1-based line on the old side (context and removed lines). */
  oldLine?: number | null;
  /** The text, without its line break. */
  text: string;
};

/** Params of [`Diff`]. */
export type DiffParams = {
  /** The old side. Unstaged changes: `index` → `worktree`; staged ones: `{"rev": "HEAD"}` → `index`. */
  base: DiffSide;
  /** Lines of context around changes (default 3, at most 10 000). */
  context?: number | null;
  /** The new side. */
  head: DiffSide;
  /** Its path on the old side, for a rename ([`ChangedFile::orig_path`], [`StatusEntry::orig_path`]). Default: `path`. */
  origPath?: string | null;
  /** The file, repository-relative: its path on the new side. */
  path: string;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** One side of a diff. */
export type DiffSide = "worktree" | "index" | {
  rev: string;
};

/** One entry of a directory listing. */
export type DirEntry = {
  /** Whether ignore rules exclude it. */
  ignored: boolean;
  /** What it is. For a symlink, the kind of its target. */
  kind: EntryKind;
  /** Last modification, in Unix milliseconds, if known. */
  mtime?: number | null;
  /** File name (the last path component). */
  name: string;
  /** Size in bytes (of the target, for a symlink; 0 for directories). */
  size: number;
  /** Whether the entry itself is a symlink. */
  symlink: boolean;
};

/** Which way a `stack` lays its children. */
export type Direction = "vertical" | "horizontal";

/** How a graph line meets a row. */
export type EdgeKind = "through" | "in" | "out";

/** Params of `edit/resolved`. */
export type EditResolvedParams = {
  /** For `stale`: the files (root-relative paths) that changed since the proposal or had unsaved edits, so nothing was written. */
  changed?: Array<string>;
  /** What became of it. */
  outcome: ProposalOutcome;
  /** The proposal. */
  proposal: ProposalId;
};

/** Result of [`GetContext`]. */
export type EditorContext = {
  /** The windows that show it: the focused one first, then the most recently updated. Empty when no UI shows the workspace. */
  windows: Array<WindowState>;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A file tab open in a window. */
export type EditorTab = {
  /** Whether this is the tab the user works in: the active tab of the focused pane. At most one per window. */
  active?: boolean;
  /** Whether it has unsaved edits. */
  dirty?: boolean;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The root the path is relative to. */
  root: RootId;
  /** Its selections and cursors, the primary one first. Empty if the tab shows no editor (not loaded yet, or a binary file). */
  selections?: Array<Selection>;
  /** The lines on screen, if the tab is visible. */
  visible?: LineRange | null;
};

/** Whether a session's `coqo-editor` tools reach the daemon ([`SessionInfo::editor_tools`], #201). */
export type EditorTools = "connected" | "disconnected" | "failed" | "off";

/** What a path points at. */
export type EntryKind = "file" | "dir" | "other";

/** Result of [`Create`], [`Rename`] and [`CopyEntry`]: the entry's path, normalised (`./a//b` is `a/b`). */
export type EntryResult = {
  /** `/`-separated path relative to the root. */
  path: string;
};

/** How a path changed on one side. */
export type FileChange = "added" | "modified" | "deleted" | "typeChanged" | "untracked" | "renamed";

/** Result of [`Diff`]. */
export type FileDiff = {
  /** Added lines. */
  additions: number;
  /** Either side is binary (then there are no hunks). */
  binary: boolean;
  /** Removed lines. */
  deletions: number;
  /** The changes; empty when the contents are equal. */
  hunks: Array<Hunk>;
  /** The new side's file; absent for a deleted file. */
  new?: FileSide | null;
  /** The old side's file; absent for an added file. */
  old?: FileSide | null;
  /** The old side's path, when it differs (a rename). */
  origPath?: string | null;
  /** The file, repository-relative (the new side's path). */
  path: string;
};

/** The matches of one file. */
export type FileMatches = {
  /** In order. */
  matches: Array<SearchMatch>;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The file's root. */
  root: RootId;
};

/** A file as one diff side has it. */
export type FileSide = {
  /** Git's mode: `33188` (`0o100644`), `33261` (`0o100755`), `40960` (`0o120000`, a symlink) or `57344` (`0o160000`, a submodule). */
  mode: number;
  /** The blob id; absent for a work-tree file. */
  oid?: string | null;
};

/** Result of [`Stat`]. */
export type FileStat = {
  /** Whether ignore rules exclude it. */
  ignored: boolean;
  /** What it is. For a symlink, the kind of its target. */
  kind: EntryKind;
  /** Last modification, in Unix milliseconds, if known. */
  mtime?: number | null;
  /** Size in bytes (0 for directories). */
  size: number;
  /** Whether the path itself is a symlink. */
  symlink: boolean;
};

/** One file [`Find`] matched. */
export type FindMatch = {
  /** `/`-separated path relative to the root. */
  path: string;
  /** Byte offsets in `path` of the characters the query matched. */
  positions: Array<number>;
  /** The root the path is relative to. */
  root: RootId;
  /** How well it matched: higher is better. Only comparable within one result. */
  score: number;
};

/** Params of [`Find`]. */
export type FindParams = {
  /** How many matches to return, best first. Default [`DEFAULT_FIND_LIMIT`], at most [`MAX_FIND_LIMIT`]. */
  limit?: number | null;
  /** What to look for: a fuzzy pattern over the root-relative path, such as `srcmain` or `tree.rs`. Whitespace is ignored. Smart case: an upper-case letter makes the match case-sensitive. Empty lists the files nearest the roots first. */
  query?: string;
  /** The workspace. It must be open. */
  workspace: WorkspaceId;
};

/** Result of [`Find`]. */
export type FindResult = {
  /** How many files the index holds. */
  files: number;
  /** The index is still being built: ask again for complete results. */
  indexing?: boolean;
  /** The best matches, best first (ties: shorter paths, then by path). */
  matches: Array<FindMatch>;
  /** How many indexed files matched in all. */
  total: number;
};

/** Params of [`Untracked`] and [`Ignore`]. */
export type FolderParams = {
  /** Repository-relative path of the untracked folder (a trailing `/` is fine). */
  path: string;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** One event of the [`Changes`] topic: paths under one root that changed during a debounce window (about 100 ms).  Paths are reported, not operations: the client re-lists or re-stats them (a path that no longer exists was removed). Changes deep inside ignored directories (such as `target/` or `node_modules/`) and inside `.git` are not reported, but an ignored entry appearing or disappearing directly in a non-ignored directory is. */
export type FsChanges = {
  /** Changed paths, sorted and without duplicates. Empty when `rescan`. */
  paths: Array<string>;
  /** Too much changed to report individually (or the watcher lost events): re-list everything under this root that the client shows. */
  rescan: boolean;
  /** The root the paths are relative to. */
  root: RootId;
};

/** The space between a `stack`'s children. */
export type Gap = "none" | "small" | "normal";

/** Params of [`GetContext`]. */
export type GetContextParams = {
  /** The workspace. */
  workspace: WorkspaceId;
};

/** What may have changed, in a [`GitChanges`] event. */
export type GitChangeKind = "worktree" | "index" | "head" | "refs" | "stash" | "worktrees";

/** One event of [`Changes`]: a root's repository may have changed. */
export type GitChanges = {
  /** What may have changed, sorted. Status depends on `worktree`, `index` and `head`; branches on `head` and `refs`; the log on `head` and `refs`; the stash list on `stash`; the worktree list on `worktrees`. */
  kinds: Array<GitChangeKind>;
  /** The root whose repository changed. */
  root: RootId;
};

/** A graph line within one row. */
export type GraphEdge = {
  /** The lane it starts in. */
  from: number;
  /** How it meets the row. */
  kind: EdgeKind;
  /** The lane it ends in. */
  to: number;
};

/** The graph at one commit's row. Rows are the same whatever the page. */
export type GraphRow = {
  /** The commit's lane (0 is leftmost). */
  column: number;
  /** The lines crossing the row. */
  edges: Array<GraphEdge>;
};

/** Where `HEAD` is. */
export type Head = {
  /** Commits the upstream lacks. */
  ahead: number;
  /** Commits on the upstream the branch lacks. */
  behind: number;
  /** The branch's short name; absent when `HEAD` is detached. */
  branch?: string | null;
  /** The commit; absent on a branch with no commits yet. */
  oid?: string | null;
  /** The branch's upstream, such as `origin/main`. */
  upstream?: string | null;
};

/** A run of changes with context, as `git diff` groups them. */
export type Hunk = {
  /** The lines. */
  lines: Array<DiffLine>;
  /** New lines in the hunk. */
  newLines: number;
  /** First new line (the one before, when `new_lines` is 0). */
  newStart: number;
  /** Old lines in the hunk. */
  oldLines: number;
  /** First old line (the one before, when `old_lines` is 0). */
  oldStart: number;
  /** The heading after `@@` (the enclosing function, roughly). */
  section?: string | null;
};

/** Params of `initialize`. coqod never logs them: `settings` may hold a secret. */
export type InitializeParams = {
  /** The mod API coqod speaks with this mod: its manifest's `api`. */
  api: number;
  /** Which Coqo it runs in. */
  coqo: CoqoInfo;
  /** The `coqo` permissions the user granted, by id (`workspace.read`). */
  granted: Array<string>;
  /** The protocol methods this Coqo lets a mod call (with their permission granted), for feature checks. */
  methods: Array<string>;
  /** The `required` settings without a value, by key. */
  missing?: Array<string>;
  /** The mod itself. */
  mod: ModSelf;
  /** The view tree primitives this Coqo draws, for feature checks. */
  primitives: Array<string>;
  /** The mod's own settings by key (ADR 0055, "Mod settings"): the user's value, else the default; secrets included, from the keychain. A setting with neither is absent. */
  settings?: SettingValues;
};

/** Result of `initialize`. */
export type InitializeResult = {
  /** The mod API the mod speaks; must equal its manifest's `api`. */
  api: number;
};

/** Params of the [`Lifecycle`] topic. */
export type LifecycleParams = Record<string, unknown>;

/** What a diff line is. */
export type LineKind = "context" | "added" | "removed";

/** Lines shown in a tab's viewport: 0-based, `end` inclusive. */
export type LineRange = {
  /** Last visible line. */
  end: number;
  /** First visible line. */
  start: number;
};

/** 1-based lines, `start` to `end` inclusive. */
export type LineRange2 = {
  end: number;
  start: number;
};

/** Lines of one file's diff, by their numbers in it. Choosing a whole hunk is choosing all its removed and added lines. */
export type LineSelection = {
  /** New-side numbers of added lines. */
  added?: Array<number>;
  /** Old-side numbers of removed lines. */
  removed?: Array<number>;
};

/** Result of [`ListDir`]. */
export type ListDirResult = {
  /** Entries: directories first, then files, each sorted by name. */
  entries: Array<DirEntry>;
};

/** Result of [`List`]: a snapshot of every known workspace. */
export type ListResult = {
  /** The event-log `seq` this snapshot reflects. Subscribe to [`Events`] with `since` set to it to get every later change. */
  seq: number;
  /** Every known workspace, most recently opened first. */
  workspaces: Array<WorkspaceInfo>;
};

/** Params of `sessions/list`. */
export type ListSessionsParams = {
  /** Include closed sessions. */
  includeClosed?: boolean;
  /** Only this workspace's sessions. */
  workspace?: string | null;
};

/** One commit of [`LogResult`]. */
export type LogCommit = {
  /** The author's name. */
  author: string;
  /** The author's email. */
  email: string;
  /** Its row of the graph. */
  graph: GraphRow;
  /** Its id. */
  oid: string;
  /** Its parents, first parent first. */
  parents: Array<string>;
  /** In a file's or lines' history ([`LogParams::path`]): the file's path in this commit, which differs before a rename. */
  path?: string | null;
  /** Branches and tags at it (short names), and `HEAD`. */
  refs: Array<string>;
  /** The message's first line. */
  summary: string;
  /** The author time, in Unix seconds. */
  time: number;
};

/** A log line's level. */
export type LogLevel = "error" | "warn" | "info" | "debug";

/** Params of [`Log`]. */
export type LogParams = {
  /** Leave out these revisions and their history (`git log revs ^hide`): a branch's own commits are `hide: ["<merge base>"]`. Not with `path` or `search`. */
  hide?: Array<string>;
  /** Commits to return (default 100, at most 1000). */
  limit?: number | null;
  /** With `path`: only the commits that changed these lines of it (`git log -L`), as the file is at the starting revision. */
  lines?: LineRange2 | null;
  /** Only the commits that changed this file, following renames (`git log --follow`), from the first of `revs` (or `HEAD`). Each commit then says the file's [`LogCommit::path`] in it, and rows have no graph. */
  path?: string | null;
  /** Start from these revisions (`git log a b`); empty for `HEAD`. */
  revs?: Array<string>;
  /** The root. */
  root: RootId;
  /** Only the commits matching this, from the first of `revs` (or `HEAD`), through the user's `git`. Rows then have no graph. Not with `path`. */
  search?: LogSearch | null;
  /** Commits to skip (paging). */
  skip?: number;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Log`]. */
export type LogResult = {
  /** Newest first (by committer time, as `git log`). */
  commits: Array<LogCommit>;
  /** More commits follow: ask again with `skip` past these. */
  more: boolean;
};

/** A search of [`Log`]: `text` in one field, ignoring case, as is (not a pattern). */
export type LogSearch = {
  field: LogSearchField;
  text: string;
};

/** Where a [`LogSearch`] looks. */
export type LogSearchField = "message" | "author" | "path";

/** An MCP server's tool, such as `coqo-editor`'s `start_agent`. */
export type McpToolRef = {
  /** The server's name, as Coqo configures it for the agent (`coqo-editor`). */
  server: string;
  /** The tool's name on that server (`start_agent`). */
  tool: string;
};

/** Where opening a mod's alert goes. */
export type ModAlertLink = {
  kind: "file";
  /** The 0-based line, if a line is meant. */
  line?: number | null;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The root `path` is relative to. */
  root: RootId;
} | {
  kind: "tab";
  /** The tab's params. */
  params?: unknown;
  /** The tab's id. */
  tab: string;
};

/** The `data` of a [`MOD_FORBIDDEN`](crate::methods::codes::MOD_FORBIDDEN) answer to a mod. */
export type ModForbidden = {
  /** The method or topic it asked for. */
  method: string;
  /** The permission it needs, when it is in the mod API; absent when a mod may not call it at all. */
  permission?: string | null;
};

/** Params of `log`. */
export type ModLogParams = {
  /** How much it matters. */
  level: LogLevel;
  /** The line. Longer than 8 KiB is cut. */
  message: string;
};

/** `initialize`'s `mod`: where the mod is. */
export type ModSelf = {
  /** Its own data folder, kept across updates (`COQO_MOD_DATA`). */
  dataDir: string;
  /** Its folder (also its working directory and `COQO_MOD_DIR`). */
  dir: string;
  /** Its id, as in its manifest. */
  id: string;
};

/** A code location to pin a question to: whole lines of a file. */
export type NewAnchor = {
  /** The lines, 0-based, `end` inclusive. */
  lines: LineRange;
  /** `/`-separated path of a file relative to the root. */
  path: string;
  /** The root `path` is relative to. */
  root: RootId;
};

/** An option as the agent offers it; the daemon numbers them. */
export type NewOption = {
  /** More detail, if any. */
  description?: string | null;
  /** The button text. */
  label: string;
};

/** Params naming a path in a workspace. */
export type PathParams = {
  /** `/`-separated path relative to the root; `""` for the root itself. */
  path?: string;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** The body of a permission card Coqo asks with ([`PermissionRequest::detail`]). The request's `title` stays the whole question in plain text, for alerts and lists. */
export type PermissionDetail = {
  /** A block shown in mono and collapsed to a few lines, such as the prompt the new agent gets. */
  body?: string | null;
  /** What the request is about, which `title` ends with: the card shows it in mono (`coqo · parser-split`). */
  subject?: string | null;
  /** A line under the title, such as the new agent's title. */
  text?: string | null;
};

/** One answer to a permission request. */
export type PermissionOption = {
  /** Option id, passed back in the outcome. */
  id: string;
  /** What it means. */
  kind: PermissionOptionKind;
  /** Label. */
  name: string;
};

/** What choosing a permission option means (ACP `PermissionOptionKind`). Auto-approve rules select options by kind, never by label. */
export type PermissionOptionKind = "allow_once" | "allow_always" | "reject_once" | "reject_always";

/** The agent asks the user to allow something, usually a tool call. */
export type PermissionRequest = {
  /** What the card shows besides its title, for a request Coqo itself makes rather than the agent (`SessionManager::ask`), such as the orchestrator's "Start an agent in `coqo · parser-split`" (ADR 0057). */
  detail?: PermissionDetail | null;
  /** Id within the session, for `sessions/respondPermission`. */
  id: PermissionRequestId;
  /** The possible answers. */
  options: Array<PermissionOption>;
  /** Questions the agent asks with its own tooling (ACP form elicitation, such as Claude Code's `AskUserQuestion`). A request with questions is a question, not a permission: the session is `needs_input`, `options` is empty, and it is answered with [`PermissionOutcome::Answered`] or [`PermissionOutcome::Declined`]. Rules never answer it. */
  questions?: Array<AgentQuestion>;
  /** The workspace rule that answering with `remember: true` creates. Only offered for requests a rule may answer (a simple command, or files inside the workspace's roots), and only in a workspace. */
  suggestedRule?: PermissionRuleSpec | null;
  /** What is asked, such as `Write pong.txt`. */
  title: string;
  /** The tool call it is about, with its diff if it edits a file. */
  toolCall?: ToolCallUpdate | null;
};

/** Identifies a permission request within a session. */
export type PermissionRequestId = number;

/** What a permission rule matches.  - `execute`: `pattern` is a command prefix, word by word (`cargo test`   matches `cargo test -p shop` but not `cargo testing`). Only simple   commands match: no shell operators, redirections, substitutions,   globs or `~`, no `..`, every absolute path inside the workspace, and   never programs such as `rm`, `sudo`, `curl` or a shell. - `edit` and `read`: `pattern` is a glob over paths relative to a   workspace root (`src/**`, `docs/*.md`); every file the request touches   must be inside the workspace's roots and match. */
export type PermissionRuleSpec = {
  /** The command prefix or path glob. */
  pattern: string;
  /** The tool kind: `execute`, `edit` or `read`. */
  tool: ToolKind;
};

/** One entry of the agent's plan (todo list). */
export type PlanEntry = {
  /** What the step is. */
  content: string;
  /** Priority. */
  priority?: PlanPriority;
  /** Status. */
  status?: PlanEntryStatus;
};

/** Status of a plan entry. */
export type PlanEntryStatus = "pending" | "in_progress" | "completed";

/** Priority of a plan entry. */
export type PlanPriority = "high" | "medium" | "low";

/** A place in a text: 0-based line and character (Unicode scalar values). */
export type Position = {
  /** 0-based character within the line. */
  character: number;
  /** 0-based line. */
  line: number;
};

/** The repository a workspace's first root is in, shared by all of its worktrees (ADR 0028). */
export type ProjectInfo = {
  /** The repository's git common directory, absolute and canonical (what `git rev-parse --git-common-dir` names): the project's identity. */
  id: string;
  /** The main worktree's folder, absolute and canonical; absent for a bare repository. */
  mainWorktree?: string | null;
  /** Display name: the main worktree's folder name (`coqo` for `~/code/coqo/.git`), or a bare repository's minus `.git`. */
  name: string;
};

/** A proposal's id: `p-` and 16 hex digits, unique across daemon restarts. */
export type ProposalId = string;

/** What became of a proposal. */
export type ProposalOutcome = "accepted" | "rejected" | "stale" | "withdrawn";

/** Params of `mod/proposeEdit`. */
export type ProposeEditParams = {
  /** The files: 1 to 50, each named once. */
  files: Array<ProposedFile>;
  /** The root the files' paths are relative to; the workspace's first root when absent. */
  root?: RootId | null;
  /** What it does and why, one line (at most 200 characters): the review's title. */
  title: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of `mod/proposeEdit`. */
export type ProposeEditResult = {
  /** The proposal's id, as `open_proposal` and `edit/resolved` name it. */
  proposal: ProposalId;
};

/** A file of a proposed edit: its whole new `text`, or `delete`. */
export type ProposedFile = {
  /** Delete the file (to the trash) instead. */
  delete?: boolean;
  /** `/`-separated, relative to the root. No `..`, and no `.git`, `.coqo` or `.claude` in it. */
  path: string;
  /** The file's whole new text (creating it when it isn't there). */
  text?: string | null;
};

/** Where in the code a question is about, when the agent says so. No provider fills it yet; spike #340 explores pinning these questions to code like `ask_question` does. */
export type QuestionAnchorHint = {
  /** The last line, 1-based, inclusive. */
  endLine?: number | null;
  /** The first line, 1-based. */
  line?: number | null;
  /** The file, absolute or relative to the session's cwd. */
  path: string;
};

/** The user's answer. */
export type QuestionAnswer = {
  /** The chosen option's id. */
  option?: string | null;
  /** A free-text reply or comment (markdown). */
  text?: string | null;
};

/** Params of `question/answered`. */
export type QuestionAnsweredParams = {
  /** The user's answer; absent when they dismissed it. */
  answer?: QuestionAnswer | null;
  /** The question. */
  question: QuestionId;
};

/** One option of an [`AgentQuestion`]. */
export type QuestionChoice = {
  /** A line under the label. */
  description?: string | null;
  /** What it says. */
  label: string;
  /** Shown while the option is focused, such as a mockup or a code snippet (Claude's `preview`). Plain text, often several lines. */
  preview?: string | null;
  /** What is sent back when it is picked. */
  value: string;
};

/** Identifies a question or note. Assigned by the daemon, never reused. */
export type QuestionId = number;

/** What kind of answer a question wants (PLAN §7.5), or a note. */
export type QuestionKind = "decision" | "clarification" | "confirmation" | "info" | "annotation";

/** Params of `mod/raiseAlert`. */
export type RaiseAlertParams = {
  /** More detail, plain text. */
  body?: string | null;
  /** The mod's own key for it: raising under the same key replaces the alert. 1 to 256 bytes. */
  key: string;
  /** How much it wants the user. */
  level: AlertKind;
  /** Where opening it goes. */
  link?: ModAlertLink | null;
  /** One line. */
  title: string;
  /** The workspace it is about; needed for a file `link`. */
  workspace?: WorkspaceId | null;
};

/** Result of `mod/raiseAlert`. */
export type RaiseAlertResult = {
  /** Whether the alert changed (`false` when it was the same, or the user muted the mod's alerts). */
  raised: boolean;
};

/** A range of a text. `start` is not after `end`; equal is an empty range. */
export type Range = {
  /** Where it ends (exclusive). */
  end: Position;
  /** Where it starts. */
  start: Position;
};

/** Params of [`ReadFile`]. */
export type ReadParams = {
  /** Fail with [`FILE_TOO_LARGE`](super::codes::FILE_TOO_LARGE) if the file is larger. Default [`DEFAULT_READ_LIMIT`], at most [`MAX_READ_LIMIT`]. */
  maxBytes?: number | null;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`ReadFile`]. */
export type ReadResult = {
  /** Whether the file is not valid UTF-8 (then `text` is absent). */
  binary: boolean;
  /** Last modification, in Unix milliseconds, if known. */
  mtime?: number | null;
  /** Size in bytes. */
  size: number;
  /** The contents, if they are valid UTF-8. */
  text?: string | null;
};

/** Params of [`Rename`]. */
export type RenameParams2 = {
  /** The entry to rename or move. A symlink is moved itself, not its target. */
  from: string;
  /** The root both paths are relative to. */
  root: RootId;
  /** Its new path. The folder it goes in must exist, and nothing may be there yet ([`ALREADY_EXISTS`](super::codes::ALREADY_EXISTS)). */
  to: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Where a root's repository is. */
export type RepoInfo = {
  /** The root's path within the work tree (`""` when the root is the top). A git path `p` is the root-relative path `p` minus `prefix + "/"`. */
  prefix: string;
  /** The work tree's top folder, absolute. */
  workdir: string;
};

/** Params naming a workspace root, whose repository the method acts on. */
export type RepoParams = {
  /** The root; its repository is the one whose work tree contains it. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of `mod/resolveAlert`. */
export type ResolveAlertParams = {
  /** The key it was raised under. */
  key: string;
};

/** Result of `mod/resolveAlert`. */
export type ResolveAlertResult = {
  /** Whether an open alert was resolved. */
  resolved: boolean;
};

/** Params of [`Restore`]. */
export type RestoreParams = {
  /** Where the entry was: the path [`Delete`] was given. */
  path: string;
  /** [`DeleteResult::restore`]. */
  restore: string;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Identifies a root within its workspace. Stable for the root's lifetime and never reused within the workspace. */
export type RootId = number;

/** A row's status, drawn as a dot (`running` is a spinner). */
export type RowStatus = "ok" | "warn" | "error" | "info" | "running";

/** Params of [`Run`]. */
export type RunParams = {
  /** Stop after this many matches (default [`DEFAULT_MAX_MATCHES`], at most [`MAX_MATCHES`]); [`SearchSummary::limit_hit`] then says there are more. */
  max_matches?: number | null;
  /** What to search for. */
  query: SearchQuery;
  /** Only these roots; omitted: every root. */
  roots?: Array<RootId> | null;
  /** The workspace to search. */
  workspace: WorkspaceId;
};

/** An event of [`Run`]. */
export type SearchEvent = {
  /** Each with its matches. */
  files: Array<FileMatches>;
  kind: "files";
} | SearchSummary & {
  kind: "done";
};

/** One match. */
export type SearchMatch = {
  /** 0-based character where it ends (exclusive), on the same line. */
  end: number;
  /** 0-based line. */
  line: number;
  /** The line without its line ending and leading whitespace; a window around the match, with `…` where cut, if the line is long. */
  preview: string;
  /** Where it ends in `preview` (bytes, exclusive). */
  preview_end: number;
  /** Where the match starts in `preview` (bytes). */
  preview_start: number;
  /** 0-based character where it starts on the line. */
  start: number;
};

/** Params of [`Search`]. */
export type SearchParams = {
  /** Only these kinds. Default: every kind. */
  kinds?: Array<SymbolKind> | null;
  /** How many to return, best first. Default [`DEFAULT_SEARCH_LIMIT`], at most [`MAX_SEARCH_LIMIT`]. */
  limit?: number | null;
  /** Only files whose root-relative path matches this glob (`src/**\/*.ts`); a pattern without `/` matches anywhere in the path (`*.kt`, `checkout`). Default: every file. */
  path?: string | null;
  /** A fuzzy pattern over the name (`plcOrd`, `CheckoutService`), ignoring case; a matched character in the same case ranks a little higher. With a separator (`.`, `::`, `#`, `->`) the part before it matches the container: `Checkout.place`. Whitespace is ignored. */
  query: string;
  /** The workspace. It must be open. */
  workspace: WorkspaceId;
};

/** What to search for. */
export type SearchQuery = {
  /** Match case; otherwise case is ignored. */
  case_sensitive?: boolean;
  /** Never files or folders matching these globs (`target`, `*.min.js`). */
  exclude?: Array<string>;
  /** Only files matching one of these globs (gitignore syntax, relative to the root: `*.rs`, `src/**`; a plain name such as `src` also covers what is under it). Empty: every file. */
  include?: Array<string>;
  /** The text, or a regular expression if `regex`. Must not be empty. */
  pattern: string;
  /** `pattern` is a regular expression (Rust `regex` syntax, as ripgrep); otherwise it is matched literally. */
  regex?: boolean;
  /** Only matches with a word boundary at both ends. */
  whole_word?: boolean;
};

/** Result of [`Search`]. */
export type SearchResult = {
  /** How many files and definitions the index holds. */
  files: number;
  indexed: number;
  /** The index is still being built (or brought up to date after a restart): ask again for complete results. The daemon waits up to 2 s for the index before it answers so, and answers as soon as the index has caught up, so asking again right away is paced. */
  indexing?: boolean;
  /** The best matches, best first. */
  symbols: Array<SymbolMatch>;
  /** How many definitions matched in all. */
  total: number;
  /** More matched than were returned (`total` > the limit). */
  truncated?: boolean;
};

/** How a search went: the last event of [`Run`]. */
export type SearchSummary = {
  /** How long it took, in milliseconds. */
  elapsed_ms: number;
  /** Files with matches. */
  files: number;
  /** It stopped at `max_matches`: there are more. */
  limit_hit: boolean;
  /** Matches. */
  matches: number;
  /** Files searched. */
  searched: number;
};

/** A secret value (a token, an API key). The daemon keeps it in the OS keychain and never logs or returns it. */
export type Secret = string;

/** Result of `mod/secretDelete`. */
export type SecretDeleteResult = {
  /** Whether there was a value to delete. */
  deleted: boolean;
};

/** Result of `mod/secretGet`. */
export type SecretGetResult = {
  /** The value, or `null` when nothing is stored under the name. */
  value?: Secret | null;
};

/** Params of `mod/secretGet` and `mod/secretDelete`. */
export type SecretNameParams = {
  /** The mod's own name for it: `^[a-z0-9_.-]{1,64}$`, without `..`. */
  name: string;
};

/** Params of `mod/secretSet`. */
export type SecretSetParams = {
  /** The mod's own name for it: `^[a-z0-9_.-]{1,64}$`, without `..`. */
  name: string;
  /** The value. Must not be empty: delete the name instead. */
  value: Secret;
};

/** Result of `mod/secretSet`: `{}`. */
export type SecretSetResult = Record<string, unknown>;

/** One choice of a `select`. */
export type SelectOption = {
  label?: string | null;
  value: string;
};

/** A selection or cursor in a tab. */
export type Selection = {
  /** The selected range; empty for a cursor. */
  range: Range;
  /** The selected text, for a non-empty selection, at most [`MAX_SELECTION_TEXT`] bytes. */
  text?: string | null;
  /** Whether `text` was cut short. */
  truncated?: boolean;
};

/** A setting the agent offers for the session (ACP session config options): the model, the reasoning effort, a fast-mode toggle, the mode, an agent persona, …. The agent decides which there are and their order; they can change at any time (a new model may offer other efforts), and every [`SessionUpdate::ConfigOptions`] replaces the whole list. */
export type SessionConfigOption = {
  /** What the option is about, for placement and icons only: ACP's [`config_category`] names (`mode`, `model`, `model_config`, `thought_level`, `speed`) or any other string. Never needed to use the option. */
  category?: string | null;
  /** Description. */
  description?: string | null;
  /** Option id, passed to `sessions/setConfigOption`. */
  id: string;
  /** Display name, such as `Model` or `Effort`. */
  name: string;
} & ({
  /** The chosen entry's `value`. */
  currentValue: string;
  /** The entries, in the agent's order. */
  options: Array<ConfigOptionValue>;
  type: "select";
} | {
  /** Whether it is on. */
  currentValue: boolean;
  type: "boolean";
});

/** Identifies an agent session. Generated by the daemon; stable forever. */
export type SessionId = string;

/** A session, as listed. */
export type SessionInfo = {
  /** Whether it was closed. */
  closed: boolean;
  /** Created, Unix milliseconds. */
  createdAt: number;
  /** The task's acceptance criteria, in order (`sessions/setCriteria`). */
  criteria?: Array<AcceptanceCriterion>;
  /** The agent's working directory (the workspace root). */
  cwd: string;
  /** Whether its `coqo-editor` tools are connected, once its agent was started. Absent before that, and for sessions without a workspace. Not stored: a restarted daemon starts with none. */
  editorTools?: EditorTools | null;
  /** Why, for `failed`: what the agent said. */
  editorToolsReason?: string | null;
  /** Id. */
  id: SessionId;
  /** Current mode id, if the provider has modes. */
  mode?: string | null;
  /** The session that started this one (`sessions/create`'s `parent`): a Home chat's child agent (ADR 0057). Absent for a session the user started. */
  parent?: SessionId | null;
  /** Provider id. */
  provider: string;
  /** The session's own skeleton mode (`sessions/setSkeletonMode`); absent means the `skeleton.mode` setting applies. */
  skeletonMode?: SkeletonMode | null;
  /** What it is doing. */
  state: AgentState;
  /** Why, for `error`, `blocked` and `needs_input`. */
  stateReason?: string | null;
  /** When `state` last changed, Unix milliseconds (how long it has waited, for alerts and the agents overview). */
  stateSince?: number | null;
  /** What the agent says it is doing, if it said so this turn (or its `blocked` or `done` outcome). */
  status?: AgentStatus | null;
  /** While the session runs in its agent's own CLI (`sessions/openInTerminal`): the daemon terminal it runs in. The chat takes no prompts meanwhile. Not stored: a restarted daemon starts with none. */
  terminal?: TerminalId | null;
  /** Title for tabs and the sidebar: the user's (`sessions/create`, `sessions/rename`), else the agent's own, else one derived from the first prompt. `None` until the first prompt. */
  title?: string | null;
  /** The tools the agent called this session and how often, in order of first use, counted from its tool calls (live ones, not replays). */
  toolUse?: Array<ToolUse>;
  /** Last change to this info, Unix milliseconds. */
  updatedAt: number;
  /** The session's own walkthrough mode (`sessions/setWalkthroughMode`); absent means the `walkthrough.mode` setting applies. */
  walkthroughMode?: WalkthroughMode | null;
  /** The workspace it belongs to, if any. */
  workspace?: string | null;
  /** Other worktrees of its project its tool calls touched lately, the one it went to last first. Each goes when the turn ends or after a quiet spell there. Not stored: a restarted daemon starts with none. */
  worktrees?: Array<WorktreeActivity>;
};

/** Result of `sessions/list`. */
export type SessionList = {
  /** The `sessions/changes` seq this list reflects; subscribe with `since: seq` to keep it current. */
  seq: number;
  /** Most recently updated first. */
  sessions: Array<SessionInfo>;
};

/** A session mode, such as Claude Code's `default` ("Manual"), `acceptEdits` or `plan`. */
export type SessionMode = {
  /** Description. */
  description?: string | null;
  /** Mode id, passed to `sessions/setMode`. */
  id: string;
  /** Display name. */
  name: string;
};

/** The session's modes. Whether a permission prompt appears depends on the mode, so the UI always shows it. */
export type SessionModes = {
  /** Every mode. */
  availableModes: Array<SessionMode>;
  /** The current mode's id. */
  currentModeId: string;
};

/** Params naming one session. */
export type SessionParams = {
  /** The session. */
  session: SessionId;
};

/** One session's folded state: what a chat tab shows before replaying the transcript. */
export type SessionSnapshot = {
  /** The billing source. */
  auth?: AuthStatus | null;
  /** The latest slash commands. */
  availableCommands: Array<AvailableCommand>;
  /** The session's config options (model, effort, …), in the agent's order. Empty if the provider has none. */
  configOptions?: Array<SessionConfigOption>;
  /** Seq of its last update (0 if none). Subscribe to `sessions/updates` with `since: head` to continue from here. */
  head: number;
  /** The session. */
  info: SessionInfo;
  /** The session's modes. */
  modes?: SessionModes | null;
  /** Permission requests waiting for an answer. */
  pendingPermissions: Array<PermissionRequest>;
  /** The latest plan. */
  plan: Array<PlanEntry>;
  /** Whether a turn is running. */
  running: boolean;
  /** Number of turns started. */
  turns: number;
  /** The latest usage. */
  usage?: Usage | null;
};

/** A mod's settings by key, secrets included. Its `Debug` shows the keys only, so a secret can't reach a log line through it. */
export type SettingValues = Record<string, unknown>;

/** Params of `settings/changed`: the mod's settings after a change. */
export type SettingsChangedParams = {
  /** The `required` settings without a value, by key. */
  missing: Array<string>;
  /** Every declared setting by key: the user's value, else the default. A secret is here when it is set. A setting with neither is absent. */
  settings: SettingValues;
};

/** How important a note is. */
export type Severity = "info" | "warning";

/** Params of `shutdown`: none. */
export type ShutdownParams = Record<string, unknown>;

/** Result of `shutdown`: `{}`. */
export type ShutdownResult = Record<string, unknown>;

/** The `skeleton.mode` setting and a session's own choice: when the agent proposes a skeleton (PLAN §7.11). */
export type SkeletonMode = "always" | "auto" | "never";

/** Params of [`Stage`] and [`Unstage`]. */
export type StageParams = {
  /** Only these lines of the file's diff: for [`Stage`] the unstaged diff (`index` → `worktree`), for [`Unstage`] the staged one (`HEAD` → `index`), both with 3 lines of context. Lines that are not in the current diff fail with [`STALE_SELECTION`](super::codes::STALE_SELECTION). */
  lines?: LineSelection | null;
  /** Repository-relative paths. With `lines`, exactly one. */
  paths: Array<string>;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** One changed path of [`Status`]. */
export type StatusEntry = {
  /** Set for an unmerged path (then `staged` and `unstaged` are absent). */
  conflict?: Conflict | null;
  /** For an untracked folder ([`StatusParams::collapse_untracked`]): how many files are in it, counted on disk (capped at [`UNTRACKED_COUNT_CAP`]). Absent for a nested repository. */
  files?: number | null;
  /** Where a `renamed` path came from: its path in `HEAD` (staged) or in the index (unstaged). The old path has no entry of its own. */
  origPath?: string | null;
  /** Repository-relative. An untracked folder git does not look into (a nested repository) ends in `/`. */
  path: string;
  /** `HEAD` → index. */
  staged?: FileChange | null;
  /** Index → work tree. */
  unstaged?: FileChange | null;
};

/** Params of [`Status`]. */
export type StatusParams = {
  /** List an untracked folder as one entry ending in `/` with its file count, as `git status` does by default, instead of every file in it (#457). Expand one with [`Untracked`]. */
  collapseUntracked?: boolean;
  /** The root; its repository is the one whose work tree contains it. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Countable progress: `current` of `total` steps done. */
export type StatusProgress = {
  /** Steps done (at most `total`). */
  current: number;
  /** All steps (at least 1). */
  total: number;
};

/** Result of [`Status`]. */
export type StatusResult = {
  /** Changed paths, sorted. Untracked files are listed one by one; ignored files are not listed; renames show as a deletion and an addition. */
  entries: Array<StatusEntry>;
  /** Where `HEAD` is. */
  head: Head;
  /** Where the repository is. */
  repo: RepoInfo;
};

/** Params of `status/set`. */
export type StatusSetParams = {
  /** An icon name (coqo-ui's `Icon`, kebab-case); an unknown one draws none. */
  icon?: string | null;
  /** The status item's `id` in the manifest. */
  item: string;
  /** What a click does, in the window clicked. Not `event`: a status item has no view to send it from; use `command`. */
  onClick?: ViewAction | null;
  /** One line, at most 60 characters; `""` hides the item. */
  text: string;
  /** Its colour: the theme's sage, sand, rose or blue for `ok`, `warn`, `error` and `info`. */
  tone?: Tone | null;
  /** Details shown on hover, at most 1,000 characters. */
  tooltip?: string | null;
  /** The workspace id (as `initialize` and `mods/view` give it) this is for: only windows on that workspace show it, and it wins there over the item's global value; `text: ""` hides the item there. Without it the value is global. A workspace's values go when it closes. */
  workspace?: string | null;
};

/** The state an agent claims with its status (`set_status`). */
export type StatusState = "working" | "blocked" | "done";

/** What a symbol is. */
export type SymbolKind = "module" | "class" | "interface" | "trait" | "struct" | "enum" | "enumMember" | "typeAlias" | "impl" | "function" | "method" | "constructor" | "field" | "constant" | "variable" | "macro" | "heading" | "key" | "table" | "element" | "rule";

/** One definition found by [`Search`]. */
export type SymbolMatch = {
  /** The names of the symbols containing it, outermost first (`["CheckoutService"]` for a method of it). */
  container?: Array<string>;
  endLine: number;
  /** What it is. */
  kind: SymbolKind;
  /** The file's language id. */
  language: string;
  /** The name. */
  name: string;
  /** Its file, relative to the root. */
  path: string;
  /** Byte offsets in `name` of the characters the query matched. */
  positions?: Array<number>;
  /** The name's range. */
  range: Range;
  /** The root its file is in. */
  root: RootId;
  /** How well it matched: higher is better. Only comparable within one result. */
  score: number;
  /** Where it came from. */
  source: SymbolSource;
  /** The definition's first and last line (0-based, inclusive). */
  startLine: number;
};

/** Where a symbol came from. */
export type SymbolSource = "index" | "buffer" | "lsp";

/** One row of a `table`. `cells` maps a column's `id` to its cell. */
export type TableRow = {
  cells?: Record<string, unknown>;
  key?: string | null;
  onClick?: ViewAction | null;
};

/** Identifies a terminal for the lifetime of the daemon. */
export type TerminalId = number;

/** How a node's text or badge is coloured. The theme decides what each means: `ok` is sage, `warn` sand, `error` rose and `info` blue. */
export type Tone = "default" | "muted" | "ok" | "warn" | "error" | "info";

/** What a tool call produced or proposes. */
export type ToolCallContent = {
  /** The content. */
  content: ContentBlock;
  type: "content";
} | {
  /** The text after. */
  newText: string;
  /** The text before; `null` for a new file. */
  oldText?: string | null;
  /** Absolute path of the file. */
  path: string;
  type: "diff";
} | {
  /** The terminal's id. */
  terminalId: string;
  type: "terminal";
};

/** Identifies a tool call within a session. */
export type ToolCallId = string;

/** A file location a tool call touches, for follow-along. */
export type ToolCallLocation = {
  /** 1-based line, if known. */
  line?: number | null;
  /** Absolute path. */
  path: string;
};

/** Params of `tool/call`. */
export type ToolCallParams = {
  /** Its arguments, checked against the tool's `input_schema`. */
  args?: Record<string, unknown>;
  /** The tool's `name` in the manifest (`recent_deploys`). */
  tool: string;
  /** The workspace of the agent that called it. */
  workspace: string;
};

/** Result of `tool/call`: what the agent gets back. */
export type ToolCallResult = {
  /** Whether the call failed: the model sees `text` as a tool error. */
  isError?: boolean;
  /** The same result as a JSON object, for agents that read structured results. */
  json?: Record<string, unknown> | null;
  /** Text for the model: the result, or what went wrong. */
  text: string;
};

/** Where a tool call is in its lifecycle. */
export type ToolCallStatus = "pending" | "in_progress" | "completed" | "failed";

/** A change to a tool call. Fields left out are unchanged; `content` and `locations` replace the earlier lists when present. */
export type ToolCallUpdate = {
  /** When the daemon recorded this report (see [`ToolCall::at`]). */
  at?: number | null;
  /** New content (replaces). */
  content?: Array<ToolCallContent> | null;
  /** The call to update. */
  id: ToolCallId;
  /** New kind. */
  kind?: ToolKind | null;
  /** New locations (replace). */
  locations?: Array<ToolCallLocation> | null;
  /** The MCP server and tool the call is to (see [`ToolCall::mcp`]). */
  mcp?: McpToolRef | null;
  /** A change to the command's output (see [`ToolCall::output`]). */
  output?: ToolOutputUpdate | null;
  /** The tool call this one runs under (see [`ToolCall::parent`]). */
  parent?: ToolCallId | null;
  /** Raw input. */
  rawInput?: unknown;
  /** Raw output. */
  rawOutput?: unknown;
  /** New status. */
  status?: ToolCallStatus | null;
  /** New title. */
  title?: string | null;
};

/** How a command ended. */
export type ToolExit = {
  /** Its exit code, when the agent knows it. */
  code?: number | null;
};

/** Which kind of tool a call used, for tool-use stats. */
export type ToolGroup = "coqo" | "mod" | "mcp" | "agent";

/** What kind of tool a call is, for icons and grouping (ACP `ToolKind`). */
export type ToolKind = "read" | "edit" | "delete" | "move" | "search" | "execute" | "think" | "fetch" | "switch_mode" | "other";

/** A change to a tool call's [`ToolOutput`]. */
export type ToolOutputUpdate = {
  /** The command ended. */
  exit?: ToolExit | null;
  /** `text` replaces the output so far. */
  replace?: boolean;
  /** Text to add to the output, or the whole output when `replace`. */
  text?: string;
};

/** How often a session called one tool. */
export type ToolUse = {
  /** Tool calls so far. */
  count: number;
  /** Which kind of tool it is. */
  group: ToolGroup;
  /** The tool: its own name for `coqo-editor` tools (`ask_question`), else the name the agent calls it by (`Read`, or its own full name for another server's tool), else `<server>/<tool>`. Tool calls whose agent gives no name count by their kind (`edit`). */
  name: string;
};

/** Result of [`Untracked`]. */
export type UntrackedFiles = {
  /** The files in the folder, repository-relative, sorted. */
  files: Array<string>;
  /** There were more than [`UNTRACKED_LIST_CAP`]. */
  truncated?: boolean;
};

/** Context and cost usage (ACP `usage_update`). */
export type Usage = {
  /** The model's context size in tokens. */
  contextSize?: number | null;
  /** Cost reported by the agent. On a subscription plan this is the SDK's notional figure, **not** a charge; show it only with [`AuthStatus::kind`] `api_key` / `external`. */
  cost?: Cost | null;
  /** Provider-specific extras (rate-limit windows, …). */
  meta?: unknown;
  /** Model in use. */
  model?: string | null;
  /** Tokens of context in use. */
  usedTokens?: number | null;
};

/** What a click does. The host performs it, in the window the click came from; a mod can't act on its own. */
export type ViewAction = {
  id: string;
  type: "event";
} | {
  column?: number | null;
  line?: number | null;
  path: string;
  type: "open_file";
} | {
  commit?: string | null;
  path?: string | null;
  root?: string | null;
  type: "open_diff";
} | {
  type: "open_url";
  url: string;
} | {
  params?: unknown;
  tab: string;
  type: "open_tab";
} | {
  proposal: string;
  type: "open_proposal";
} | {
  type: "open_settings";
} | {
  id: string;
  type: "command";
};

/** Params of `view/close`. */
export type ViewCloseParams = {
  /** The instance that closed. */
  instance: number;
};

/** `view/event`'s payload: what the user did in a view. */
export type ViewEvent = {
  id: string;
  kind: ViewEventKind;
  /** The input's or select's value, for `submit` and `change`. */
  value?: string | null;
  /** The current value of every `input` and `select` in the view, by id, from the window that sent the event. */
  values?: Record<string, unknown>;
};

/** What kind of gesture an event reports. */
export type ViewEventKind = "click" | "submit" | "change";

/** Params of `view/event`, and of `mods/event` (the UI → coqod). */
export type ViewEventParams = {
  /** The button's, row's, input's or select's id; at most 256 bytes. */
  id: string;
  /** The instance the event happened in. */
  instance: number;
  /** What happened. */
  kind: ViewEventKind;
  /** The input's or select's value, for `submit` and `change`. */
  value?: string | null;
  /** The current value of every `input` and `select` in the view, by id, from the window that sent the event. */
  values?: Record<string, unknown>;
};

/** Where a view is shown: one of the manifest's `tabs` or `panes`. */
export type ViewKind = "tab" | "pane";

/** One node of a view tree. */
export type ViewNode = {
  children?: Array<ViewNode>;
  direction?: Direction;
  gap?: Gap;
  type: "stack";
} | {
  /** Buttons in the section's header. */
  actions?: Array<ViewNode>;
  children?: Array<ViewNode>;
  collapsed?: boolean;
  title: string;
  type: "section";
} | {
  level?: number | null;
  text: string;
  type: "heading";
} | {
  mono?: boolean;
  text: string;
  tone?: Tone;
  type: "text";
} | {
  text: string;
  type: "markdown";
} | {
  language?: string | null;
  text: string;
  type: "code";
} | {
  text: string;
  tone?: Tone;
  type: "badge";
} | {
  label?: string | null;
  type: "progress";
  value?: number | null;
} | {
  children?: Array<ViewNode>;
  empty?: string | null;
  type: "list";
} | {
  /** Buttons shown while the row is hovered. */
  actions?: Array<ViewNode>;
  badges?: Array<BadgeSpec>;
  children?: Array<ViewNode>;
  /** Shown in the tooltip. */
  description?: string | null;
  /** Right-aligned. */
  detail?: string | null;
  /** Initial state of a row with `children`. */
  expanded?: boolean;
  /** A kebab-case Lucide icon name; an unknown name draws nothing. */
  icon?: string | null;
  /** Identifies the row across renders, for its expanded state. */
  key?: string | null;
  onClick?: ViewAction | null;
  status?: RowStatus | null;
  title: string;
  type: "row";
} | {
  columns?: Array<Column>;
  rows?: Array<TableRow>;
  type: "table";
} | {
  action?: ViewNode | null;
  icon?: string | null;
  text?: string | null;
  title?: string | null;
  type: "empty";
} | {
  action?: ViewAction | null;
  disabled?: boolean;
  icon?: string | null;
  id?: string | null;
  label: string;
  style?: ButtonStyle;
  type: "button";
} | {
  id: string;
  multiline?: boolean;
  placeholder?: string | null;
  secret?: boolean;
  type: "input";
  value?: string | null;
} | {
  id: string;
  options?: Array<SelectOption>;
  type: "select";
  value?: string | null;
};

/** Params of `view/open`. */
export type ViewOpenParams = {
  /** The instance: what `view/render`, `view/event` and `view/close` name. One per view, workspace and params, shared by every window showing it. */
  instance: number;
  /** Whether it is a tab or a pane. */
  kind: ViewKind;
  /** What the tab was opened with (`open_tab`'s `params`); `null` if none. */
  params?: unknown;
  /** The tab's or pane's id in the manifest. */
  view: string;
  /** The workspace it shows. */
  workspace: string;
};

/** Params of `view/render`. */
export type ViewRenderParams = {
  /** The instance `view/open` named. */
  instance: number;
  /** A tab's title; the manifest's until a render sets one. */
  title?: string | null;
  /** The whole tree. At most 1 MiB of JSON, 5,000 nodes and 32 levels; a bigger one is dropped and the view says it is too large. */
  tree: ViewNode;
};

/** The `walkthrough.mode` setting and a session's own choice: when the agent publishes a walkthrough (ADR 0062). */
export type WalkthroughMode = "always" | "auto" | "never";

/** A window's context as the daemon keeps it. */
export type WindowState = {
  /** Whether the window has the keyboard focus. */
  focused?: boolean;
  /** Its file tabs, in tab order. */
  tabs: Array<EditorTab>;
  /** When it last published, in milliseconds since the Unix epoch. */
  updatedAtMs: number;
  /** The window, as its UI named it. */
  window: string;
};

/** Params of `mod/withdrawProposal`. */
export type WithdrawProposalParams = {
  /** The proposal. */
  proposal: ProposalId;
};

/** Result of `mod/withdrawProposal`. */
export type WithdrawProposalResult = {
  /** Whether it was open (else it was resolved already, or Coqo doesn't know it). */
  withdrawn: boolean;
};

/** Stable identifier of a workspace, e.g. `ws-3f2a9c1d0b7e4a65`. */
export type WorkspaceId = string;

/** A workspace as the daemon knows it. */
export type WorkspaceInfo = {
  /** The colour of its project's rail button ([`SetAppearance`], #1150): the name of a tab group colour (`blue`, `green`, `sand`, `peach`, `rose`, `lavender`), so it follows the theme. Absent for the default. A project's is its main worktree's, as its name is. */
  color?: string | null;
  /** When the workspace was created, in Unix milliseconds. */
  createdAt: number;
  /** Whether this is the Home workspace (ADR 0057): the one workspace, in the `home.folder` setting's folder, whose chats orchestrate agents across every project. It is never in a project and can't be removed. Left out when false. */
  home?: boolean;
  /** What its project's rail button shows in place of the initials ([`SetAppearance`], #1150): a bundled icon's Lucide name (`rocket`); a client draws the initials for one it does not bundle. Absent for the initials. */
  icon?: string | null;
  /** Stable id. */
  id: WorkspaceId;
  /** When the workspace was last opened, in Unix milliseconds. */
  lastOpenedAt: number;
  /** Display name. */
  name: string;
  /** Whether the workspace is open (watched, shown in the rail). */
  open: boolean;
  /** The project (repository) its first root belongs to; absent when the first root is in no git repository. Every worktree of a repository has the same project, so the rail shows them as one (ADR 0028). */
  project?: ProjectInfo | null;
  /** Where the user dragged it on the rail ([`Reorder`]): lower is higher up. Absent until then; the rail puts those below, in the order they were created. */
  railPosition?: number | null;
  /** Folder roots, in display order. Never empty. */
  roots: Array<WorkspaceRoot>;
};

/** One event of the [`Lifecycle`] topic: what [`WorkspaceEvent`] says about a workspace appearing, changing and going, and nothing of its state. */
export type WorkspaceLifecycle = {
  type: "opened";
  /** The workspace after the change. */
  workspace: WorkspaceInfo;
} | {
  type: "closed";
  /** The workspace after the change. */
  workspace: WorkspaceInfo;
} | {
  type: "changed";
  /** The workspace after the change. */
  workspace: WorkspaceInfo;
} | {
  /** The removed workspace. */
  id: WorkspaceId;
  type: "removed";
};

/** Params naming one workspace. */
export type WorkspaceParams = {
  /** The workspace. */
  id: WorkspaceId;
};

/** One folder root of a workspace. */
export type WorkspaceRoot = {
  /** The root's id within the workspace. */
  id: RootId;
  /** Display name (the folder name by default). */
  name: string;
  /** Absolute, canonical path of the folder. */
  path: string;
};

/** One worktree of a root's repository ([`Worktrees`]). */
export type Worktree = {
  /** The branch checked out (short name); absent when `HEAD` is detached. */
  branch?: string | null;
  /** Changed files, staged or not, untracked included; absent when its status could not be read (its folder is gone) or was not asked for ([`WorktreesParams::changes`]). */
  changes?: number | null;
  /** The commit checked out; absent on a branch with no commits yet. */
  head?: string | null;
  /** The lock reason names a process (`pid N`) that is alive on this machine: an agent is using the worktree right now (best effort). */
  lock_pid_alive?: boolean;
  /** Why it is locked, as `git worktree lock --reason` or the tool that locked it wrote it (Claude Code: `claude agent agent-… (pid 6034 …)`). Absent when unlocked or locked without a reason. */
  lock_reason?: string | null;
  /** Locked (`git worktree lock`): git refuses to remove it. */
  locked: boolean;
  /** The main worktree, which is never removed. */
  main: boolean;
  /** Its top folder, absolute (canonical when it exists). A workspace whose first root is this folder shows it. */
  path: string;
  /** Its folder is gone; removing it only forgets it. */
  prunable: boolean;
};

/** Another worktree of a session's project that its tool calls are working in: a subagent of its own in `.claude/worktrees/…`, say (ADR 0028, #359). The work stays the session's; no session is made for it. */
export type WorktreeActivity = {
  /** The worktree's folder, as `git/worktrees` lists it. */
  path: string;
  /** When the session started working there, Unix milliseconds. */
  since: number;
};

/** Params of [`Worktrees`]. */
export type WorktreesParams = {
  /** Count each worktree's changed files (default `true`). Counting reads the status of every worktree, which takes long on a large repository; without it the list is `git worktree list` alone and every [`Worktree::changes`] is absent. The switcher asks without, shows the list, then asks with. */
  changes?: boolean;
  /** The root; its repository is the one whose work tree contains it. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Worktrees`]. */
export type WorktreesResult = {
  /** Every worktree, the main one first (as `git worktree list`; a bare repository's own entry is left out). */
  worktrees: Array<Worktree>;
  /** Where [`AddWorktree`] puts new ones: `<parent>/<repo>-worktrees` beside the main worktree. */
  worktreesDir: string;
};

/** Params of `mod/writeFile`. */
export type WriteFileParams = {
  /** The file: `/`-separated and relative to the root, or absolute and inside one of the workspace's roots. No `..`, and no `.git`, `.coqo` or `.claude` in it. */
  path: string;
  /** The root a relative `path` is relative to; the workspace's first root when absent. */
  root?: RootId | null;
  /** The file's whole new text. */
  text: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of `mod/writeFile`. */
export type WriteFileResult = {
  /** Whether an open buffer took the change (else the file was written). */
  buffer: boolean;
  /** The file's path relative to its root, `/`-separated. */
  path: string;
};

/** The mod API: requests a mod may send, with the permission each needs. */
export interface ModRequests {
  /** Every known workspace, with the event-log seq the snapshot reflects. */
  "workspace/list": { permission: "workspace.read"; params: null; result: ListResult };
  /** One workspace. */
  "workspace/get": { permission: "workspace.read"; params: WorkspaceParams; result: WorkspaceInfo };
  /** List a directory in a workspace root. */
  "fs/list": { permission: "workspace.read"; params: PathParams; result: ListDirResult };
  /** Metadata of one path in a workspace root. */
  "fs/stat": { permission: "workspace.read"; params: PathParams; result: FileStat };
  /** Read a file in a workspace root, up to a size limit. */
  "fs/read": { permission: "workspace.read"; params: ReadParams; result: ReadResult };
  /** Fuzzy-find files in an open workspace from the daemon's file index (daemon token only). */
  "fs/find": { permission: "workspace.read"; params: FindParams; result: FindResult };
  /** Definitions across a workspace by fuzzy name (the tree-sitter symbol index), with kind and path filters. */
  "symbols/search": { permission: "workspace.read"; params: SearchParams; result: SearchResult };
  /** A root's repository: branch and changed paths. */
  "git/status": { permission: "git.read"; params: StatusParams; result: StatusResult };
  /** The files of one untracked folder, listed on demand. */
  "git/untracked": { permission: "git.read"; params: FolderParams; result: UntrackedFiles };
  /** One file's hunks between two sides (work tree, index, a revision). */
  "git/diff": { permission: "git.read"; params: DiffParams; result: FileDiff };
  /** The files that differ between two sides, with line counts. */
  "git/diffFiles": { permission: "git.read"; params: DiffFilesParams; result: DiffFilesResult };
  /** Commits newest first, a page at a time, with graph lanes. */
  "git/log": { permission: "git.read"; params: LogParams; result: LogResult };
  /** Local and remote branches. */
  "git/branches": { permission: "git.read"; params: RepoParams; result: BranchesResult };
  /** Which commit last changed each line of a file. */
  "git/blame": { permission: "git.read"; params: BlameParams; result: BlameResult };
  /** One commit in full: message, author, committer, parents, refs. */
  "git/commitDetails": { permission: "git.read"; params: CommitDetailsParams; result: CommitDetailsResult };
  /** Every worktree of a root's repository, with its branch and change count. */
  "git/worktrees": { permission: "git.read"; params: WorktreesParams; result: WorktreesResult };
  /** Agent sessions, with the sessions/changes seq the list reflects. */
  "sessions/list": { permission: "agents.read"; params: ListSessionsParams; result: SessionList };
  /** One session's folded state and the seq of its last update. */
  "sessions/get": { permission: "agents.read"; params: SessionParams; result: SessionSnapshot };
  /** What the windows showing a workspace have open, focused window first. */
  "editor/getContext": { permission: "editor.read"; params: GetContextParams; result: EditorContext };
  /** The value the mod stored under `name` in the keychain, or null. */
  "mod/secretGet": { permission: "keychain"; params: SecretNameParams; result: SecretGetResult };
  /** Store a value under `name` in the keychain, replacing what was there. */
  "mod/secretSet": { permission: "keychain"; params: SecretSetParams; result: SecretSetResult };
  /** Delete the value stored under `name` in the keychain. */
  "mod/secretDelete": { permission: "keychain"; params: SecretNameParams; result: SecretDeleteResult };
  /** Propose new text for files (or their deletion) for the user to review; nothing is written unless they accept, and the outcome comes back as `edit/resolved`. */
  "mod/proposeEdit": { permission: "edits.propose"; params: ProposeEditParams; result: ProposeEditResult };
  /** Take back one of the mod's own open proposals. */
  "mod/withdrawProposal": { permission: "edits.propose"; params: WithdrawProposalParams; result: WithdrawProposalResult };
  /** Create an empty file or a folder in a workspace root (daemon token only). */
  "fs/create": { permission: "workspace.write"; params: CreateParams; result: EntryResult };
  /** Rename or move an entry within a workspace root; open buffers follow it (daemon token only). */
  "fs/rename": { permission: "workspace.write"; params: RenameParams2; result: EntryResult };
  /** Copy a file or folder within a workspace root, naming the copy ' copy', ' copy 2' where the name is taken (daemon token only). */
  "fs/copy": { permission: "workspace.write"; params: CopyParams; result: EntryResult };
  /** Move an entry to the OS trash, or delete it for good with permanent (daemon token only). */
  "fs/delete": { permission: "workspace.write"; params: DeleteParams; result: DeleteResult };
  /** Bring back an entry fs/delete deleted, from the OS trash or Coqo's copy (daemon token only). */
  "fs/restore": { permission: "workspace.write"; params: RestoreParams; result: EntryResult };
  /** Make `text` the whole of a workspace file, through its open buffer as a revertible change when it has one. */
  "mod/writeFile": { permission: "workspace.write"; params: WriteFileParams; result: WriteFileResult };
  /** Stage whole files, or chosen lines of one file. */
  "git/stage": { permission: "git.write"; params: StageParams; result: null };
  /** Unstage whole files, or chosen lines of one file. */
  "git/unstage": { permission: "git.write"; params: StageParams; result: null };
  /** Commit what is staged, or amend. */
  "git/commit": { permission: "git.write"; params: CommitParams; result: CommitResult };
  /** Pin a question or note to code for the user; the answer comes back as `question/answered`. */
  "mod/createQuestion": { permission: "questions.write"; params: CreateQuestionParams; result: CreateQuestionResult };
  /** Close one of the mod's own open questions. */
  "mod/closeQuestion": { permission: "questions.write"; params: CloseQuestionParams; result: CloseQuestionResult };
  /** Raise an alert of the mod's own source, or replace the one under `key`. */
  "mod/raiseAlert": { permission: "alerts.raise"; params: RaiseAlertParams; result: RaiseAlertResult };
  /** Resolve the mod's alert under `key`. */
  "mod/resolveAlert": { permission: "alerts.raise"; params: ResolveAlertParams; result: ResolveAlertResult };
}

/** Topics a mod may subscribe to (`coqo/subscribe`), with the permission each needs. */
export interface ModTopics {
  /** Workspaces opening, closing, changing and being removed, without their state (what a mod may follow). */
  "workspace/lifecycle": { permission: "workspace.read"; params: LifecycleParams; event: WorkspaceLifecycle };
  /** Debounced file-system changes in an open workspace (live only). */
  "fs/changes": { permission: "workspace.read"; params: ChangesParams; event: FsChanges };
  /** Search a workspace: batches of files with matches as they are searched, then a summary; unsubscribe to cancel. */
  "search/run": { permission: "workspace.read"; params: RunParams; event: SearchEvent };
  /** A root's repository may have changed: work tree, index, HEAD, refs or stash (live only). */
  "git/changes": { permission: "git.read"; params: ChangesParams5; event: GitChanges };
  /** The latest info of each session whose state, title or mode changed (resumable). */
  "sessions/changes": { permission: "agents.read"; params: ChangesParams2; event: SessionInfo };
}
