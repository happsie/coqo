// SPDX-License-Identifier: Apache-2.0
// Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`.
// Do not edit. Types for the Coqo Protocol, for tooling and future clients.

export const PROTOCOL_VERSION = { major: 0, minor: 1 } as const;

/** JSON-RPC 2.0 error codes used by the protocol. */
export const ErrorCodes = {
  ALREADY_EXISTS: 1010,
  AUTH_REQUIRED: 1107,
  CHANGE_REQUEST_NOT_FOUND: 2514,
  CODE_HOST_AUTH_FAILED: 2511,
  CODE_HOST_FORBIDDEN: 2512,
  CODE_HOST_RATE_LIMITED: 2513,
  CODE_HOST_REJECTED: 2515,
  CODE_HOST_SIGNED_OUT: 2510,
  CODE_HOST_UNREACHABLE: 2505,
  DEVICE_FLOW_UNAVAILABLE: 2504,
  FILE_TOO_LARGE: 1005,
  FORBIDDEN: -32007,
  GH_UNAVAILABLE: 2506,
  GIT_AUTH_FAILED: 1605,
  GIT_DIVERGED: 1604,
  GIT_FAILED: 1603,
  GIT_IN_PROGRESS: 1607,
  GIT_PUSH_REJECTED: 1606,
  INCOMPATIBLE_PROTOCOL: -32001,
  INTERNAL_ERROR: -32603,
  INVALID_CODE_HOST: 2502,
  INVALID_EDIT: 1204,
  INVALID_PARAMS: -32602,
  INVALID_QUERY: 2001,
  INVALID_REQUEST: -32600,
  INVALID_SECRET_KEY: 2403,
  INVALID_SETTING: 2202,
  INVALID_SKELETON: 2302,
  INVALID_WALKTHROUGH: 1702,
  IO_ERROR: 1009,
  METHOD_NOT_FOUND: -32601,
  MOD_BUSY: 2810,
  MOD_CONSENT_MISMATCH: 2803,
  MOD_EXISTS: 2807,
  MOD_FETCH_FAILED: 2806,
  MOD_FORBIDDEN: 2809,
  MOD_INVALID: 2802,
  MOD_NOT_RUNNING: 2804,
  MOD_REPOSITORY_CHANGED: 2808,
  MOD_TIMEOUT: 2805,
  MOD_UNKNOWN: 2801,
  NOT_A_DIRECTORY: 1006,
  NOT_A_FILE: 1007,
  NOT_A_REPOSITORY: 1601,
  NOT_FOUND: 1004,
  NOT_INITIALIZED: -32002,
  NOT_YOUR_COMMENT: 1803,
  NO_SUCH_TERMINAL: 1301,
  PARSE_ERROR: -32700,
  PATH_OUTSIDE_WORKSPACE: 1003,
  PERMISSION_DENIED: 1011,
  PROVIDER_ERROR: 1108,
  REQUEST_CANCELLED: -32005,
  RESUME_GAP: -32003,
  REVISION_GONE: 1203,
  SAVE_CONFLICT: 1205,
  SEARCH_UNAVAILABLE: 2002,
  SECRETS_FAILED: 2404,
  SECRETS_LOCKED: 2402,
  SECRETS_UNAVAILABLE: 2401,
  SESSION_BUSY: 1103,
  SESSION_CLOSED: 1104,
  SESSION_ENDED: 1110,
  SESSION_IN_TERMINAL: 1111,
  SETTINGS_FILE_INVALID: 2203,
  SKELETON_CLOSED: 2303,
  SKELETON_NOT_REVIEWED: 2304,
  SPAWN_FAILED: 1302,
  STALE_SELECTION: 1602,
  STORAGE_ERROR: 1109,
  TOKEN_REJECTED: 2503,
  TRASH_FAILED: 1012,
  UNAUTHORIZED: -32006,
  UNKNOWN_BUFFER: 1201,
  UNKNOWN_CODE_HOST: 2501,
  UNKNOWN_COMMENT: 1802,
  UNKNOWN_PERMISSION_REQUEST: 1105,
  UNKNOWN_PROVIDER: 1102,
  UNKNOWN_ROOT: 1002,
  UNKNOWN_SESSION: 1101,
  UNKNOWN_SETTING: 2201,
  UNKNOWN_SKELETON: 2301,
  UNKNOWN_SUBSCRIPTION: -32004,
  UNKNOWN_THREAD: 1801,
  UNKNOWN_TOOL: 1401,
  UNKNOWN_WALKTHROUGH: 1701,
  UNKNOWN_WORKSPACE: 1001,
  UNSUPPORTED: 1106,
  UNSUPPORTED_ENCODING: 1202,
  WORKSPACE_CLOSED: 1008,
} as const;

export type Id = number | string;

export interface Request<P = unknown> { jsonrpc: "2.0"; id: Id; method: string; params?: P }
export interface Notification<P = unknown> { jsonrpc: "2.0"; method: string; params?: P }
export type Response<R = unknown> =
  | { jsonrpc: "2.0"; id: Id; result: R }
  | { jsonrpc: "2.0"; id: Id | null; error: ErrorObject };
export type Message = Request | Notification | Response;

/** How an account's polling stands. */
export type AccountState = {
  kind: "ok";
} | {
  kind: "signed_out";
} | {
  kind: "rate_limited";
  /** When polling resumes, Unix milliseconds. */
  resetAt: number;
} | {
  kind: "error";
  /** What went wrong, for the user (never a token). */
  message: string;
};

/** Result of `view/event` and `command/run` (and of `mods/event` and `mods/runCommand`): at most one action, which the window the gesture came from performs. coqod passes it on as it is. */
export type ActionResult = {
  /** The action, if any. */
  action?: ViewAction | null;
};

/** Params of `codehosts/add`. */
export type AddParams = {
  /** What the user typed: `ghe.example.com`, or a URL on it. */
  address: string;
  /** The client id of an OAuth app registered on that host, for the device flow. Public, not a secret. */
  oauthClientId?: string | null;
  /** `github`. */
  provider: string;
};

/** Params of [`AddRoot`]. */
export type AddRootParams = {
  /** The workspace. */
  id: WorkspaceId;
  /** Display name (default: the folder name). */
  name?: string | null;
  /** Folder to add. Adding a folder that is already a root is a no-op. */
  path: string;
};

/** Params of [`AddWorktree`]. */
export type AddWorktreeParams = {
  /** What a new branch starts from (default: `HEAD` of the root). */
  base?: string | null;
  /** The branch to check out. One that does not exist is created from `base`; an existing one is checked out as it is. */
  branch: string;
  /** Where the worktree goes, absolute (default: [`WorktreesResult::worktrees_dir`]`/<branch>`, `/` in the branch as `-`). It must not exist. */
  path?: string | null;
  /** The root whose repository gets the worktree. */
  root: RootId;
  /** Bring `base` up to date from its upstream first (#1305): its remote is fetched and a new branch starts from the upstream's latest commit (the local base is fast-forwarded when it is checked out nowhere). A base with no upstream, a tag or a commit is used as it is. A failed fetch, or a base that diverged from its upstream, is an error and no worktree is made. Ignored for an existing branch. */
  updateBase?: boolean;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`AddWorktree`]. */
export type AddWorktreeResult = {
  /** The workspace opened on it (`workspace/open` of its folder). */
  workspace: WorkspaceInfo;
  /** The new worktree. */
  worktree: Worktree;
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

/** Params of [`AgentReply`]. */
export type AgentReplyParams = {
  /** The reply, in markdown. */
  body: string;
  /** Also resolve the thread (its request is done). */
  resolve?: boolean;
  /** The agent session replying. */
  session: SessionId;
  /** The thread. */
  thread: ThreadId;
  /** The workspace: the thread's. */
  workspace: WorkspaceId;
};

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

/** An agent's MCP servers and plugins in a workspace (`agents/tools`), with what the user can do about each. ACP has no such list, so each provider supplies it; every label and sentence comes from the provider. */
export type AgentTools = {
  /** The agent's MCP servers; `null` when the provider doesn't report them. */
  mcpServers?: Array<McpServerRow> | null;
  /** A note from the provider for the whole list, such as why a list is missing or empty. */
  note?: string | null;
  /** The agent's plugins; `null` when the provider doesn't report them. */
  plugins?: Array<PluginRow> | null;
};

/** One alert, as it is now. */
export type Alert = {
  /** More detail (the question, the error), plain text. */
  body?: string | null;
  /** When this occurrence was raised, Unix milliseconds. */
  createdAt: number;
  /** Whether the user dismissed it (hidden from the list). */
  dismissed: boolean;
  /** Id. */
  id: AlertId;
  /** The source's key for it: raising under the same source and key replaces it. A session's id for the agent sources. */
  key: string;
  /** How much it wants the user. */
  kind: AlertKind;
  /** Whether the user has seen it (a resolved alert counts as read). */
  read: boolean;
  /** When the condition cleared, if it has: Unix milliseconds. */
  resolvedAt?: number | null;
  /** The `alerts/changes` seq of this state. */
  seq: number;
  /** The agent session it is about, if any. */
  session?: SessionId | null;
  /** The source that raised it: a core source (`agents.permission`, `agents.skeleton`, `agents.question`, `agents.blocked`, `agents.error`, `agents.done`) or a contributed alert source's id. */
  source: string;
  /** Where opening it goes. */
  target?: AlertTarget | null;
  /** One line: "Permission requested: Run cargo test". */
  title: string;
  /** When it last changed, Unix milliseconds. */
  updatedAt: number;
  /** The workspace it is about; absent for one about no workspace. */
  workspace?: WorkspaceId | null;
};

/** Identifies an alert. Assigned by the daemon, never reused; an alert raised again under its source and key keeps its id. */
export type AlertId = number;

/** How much an alert wants the user. */
export type AlertKind = "needs_you" | "error" | "done" | "info";

/** Result of [`List`]. */
export type AlertList = {
  /** The alerts not dismissed, most recently raised first, at most [`LIST_LIMIT`]. */
  alerts: Array<Alert>;
  /** The `alerts/changes` seq this list reflects; subscribe with `since: seq` to keep it current. */
  seq: number;
};

/** The user's alert settings. */
export type AlertSettings = {
  /** Do not disturb: alerts are still recorded, but nothing pops up (no toasts, no desktop notifications). */
  doNotDisturb?: boolean;
  /** Sources that raise nothing, by id. */
  muted?: Array<string>;
};

/** Result of [`GetSettings`]. */
export type AlertSettingsInfo = {
  /** The settings. */
  settings: AlertSettings;
  /** Every source: the core ones, then contributed ones, by id. */
  sources: Array<AlertSourceInfo>;
};

/** A source of alerts, for the per-source settings. */
export type AlertSourceInfo = {
  /** What it alerts about. */
  description?: string | null;
  /** Id, as in [`Alert::source`]. */
  id: string;
  /** Whether it is muted. */
  muted: boolean;
  /** Display name. */
  name: string;
};

/** Where opening an alert takes the user, in the alert's workspace. */
export type AlertTarget = {
  kind: "session";
  /** The session. */
  session: SessionId;
} | {
  kind: "question";
  /** Its first code location. */
  location?: FileLocation | null;
  /** The question. */
  question: QuestionId;
  /** The asking session. */
  session: SessionId;
} | {
  kind: "file";
  /** Where. */
  location: FileLocation;
} | {
  kind: "skeleton";
  /** The revision under review. */
  revision: number;
  /** The proposing session. */
  session: SessionId;
  /** The skeleton. */
  skeleton: SkeletonId;
} | {
  /** The change request. */
  id: ChangeRef;
  kind: "change_request";
} | {
  kind: "mod_tab";
  /** The mod's id. */
  mod: string;
  /** The tab's params, as the mod gave them. */
  params?: unknown;
  /** The tab's id in the mod's manifest. */
  tab: string;
} | {
  kind: "mod_proposal";
  /** The proposing mod's id. */
  mod: string;
  /** The proposal. */
  proposal: ProposalId;
};

/** Result of [`MarkRead`], [`Dismiss`] and [`DismissAll`]. */
export type AlertsChanged = {
  /** The alerts that changed (each is also an `alerts/changes` event). */
  changed: Array<AlertId>;
};

/** Lines of a file a step is about, as the file is now (open buffers with their unsaved edits). */
export type AnchorDraft = {
  /** Last line, 1-based, inclusive. Default: `start_line`. */
  end_line?: number | null;
  /** The file, relative to the root or absolute inside the workspace. */
  path: string;
  /** Root id from `editor_context`. Default: the scope's root, or the root an absolute path is in. */
  root?: RootId | null;
  /** First line, 1-based. */
  start_line: number;
  /** Code that must be in those lines (a line of it is enough; whitespace is ignored), so a stale line number is caught instead of pinning the wrong code. */
  text?: string | null;
};

/** A spot in a text: 0-based line, byte column within the line and byte offset from the start (UTF-8, as in `buffer/*`). */
export type AnchorPoint = {
  /** Byte column within the line. */
  col: number;
  /** 0-based line. */
  line: number;
  /** Byte offset from the start of the text. */
  offset: number;
};

/** Where an anchor is now. */
export type AnchorResolution = {
  /** The open buffer `range` is in, if the file is open; else `range` is in the file on disk. */
  buffer?: BufferId | null;
  /** Its range in the current text; absent when orphaned. */
  range?: AnchorSpan | null;
  /** That buffer's revision. */
  rev?: number | null;
  /** How well it was found. */
  status: AnchorStatus;
};

/** A range of a text, `end` exclusive. */
export type AnchorSpan = {
  /** Where it ends (exclusive). */
  end: AnchorPoint;
  /** Where it starts. */
  start: AnchorPoint;
};

/** How well an anchor was found in the current text. */
export type AnchorStatus = {
  kind: "exact";
} | {
  kind: "moved";
} | {
  /** How sure the match is. */
  confidence: number;
  kind: "fuzzy";
} | {
  kind: "orphaned";
};

/** The innermost symbol an anchor was in (tree-sitter, `coqo-syntax`). */
export type AnchorSymbol = {
  /** Its kind, as `syntax/*` names kinds (`method`, `function`, …). */
  kind: string;
  /** How many lines below the symbol's first line the anchor started. */
  lineOffset?: number;
  /** Its containers and name, outermost first: `["shapes", "Circle", "area"]`. */
  path: Array<string>;
};

/** Params of [`Answer`]. Params of [`Answer`]. With neither `option` nor `text` the decision's answer is cleared. */
export type AnswerDecisionParams = {
  /** The decision (id). */
  decision: string;
  /** The skeleton. */
  id: SkeletonId;
  /** The option chosen, by its label. */
  option?: string | null;
  /** The revision under review. */
  revision: number;
  /** The answer in the user's words. */
  text?: string | null;
};

/** Params of [`Answer`]. */
export type AnswerParams = {
  /** The language whose row asks. */
  language: string;
  /** The question's value as the row showed it: the answer is refused if the row asks something else by now. */
  value: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`Answer`]. */
export type AnswerParams2 = {
  /** The question. */
  id: QuestionId;
  /** The chosen option's id. Required for a confirmation and info; a decision takes an option, `text`, or both. */
  option?: string | null;
  /** A free-text reply (markdown). Required for a clarification. */
  text?: string | null;
};

/** What applying an edit did. */
export type Applied = {
  /** Open buffers edited (the change is unsaved, and undoable there). */
  buffers: number;
  /** Files left alone. */
  failed?: Array<ApplyFailure>;
  /** Files written on disk (none was open). */
  files: number;
};

/** Params of [`ApplyCodeAction`]. */
export type ApplyCodeActionParams = {
  /** [`CodeAction::handle`]. */
  handle: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A file an edit could not be applied to. */
export type ApplyFailure = {
  /** Why. */
  message: string;
  /** The server's URI for the file. */
  uri: string;
};

/** Params of [`Approve`]. */
export type ApproveSkeletonParams = {
  /** The skeleton. */
  id: SkeletonId;
  /** The mode the session goes on in (an ACP mode id it offers). Default: the mode it was proposed in, or [`APPROVED_MODE`] if that was [`PLAN_MODE`] or unknown. */
  mode?: string | null;
  /** What the user says with the approval (markdown). */
  note?: string | null;
  /** The revision under review. */
  revision: number;
  /** Approve with the feedback items not sent yet ("Approve · 2 notes"): their edits and removals are applied to the approved record and their comments go with it as notes. A revision with pending items is not approved without it, so no item the user did not see counted goes along. */
  with_notes?: boolean;
};

/** Params of [`Approved`]. */
export type ApprovedParams = {
  /** The agent session. */
  session: string;
  /** The session's workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Approved`]. */
export type ApprovedResult = {
  /** The session's latest approved revision (its outcome carries the approved record); absent when none was approved. */
  skeleton?: Skeleton | null;
};

/** What an approval of a map records: the contract the drift check compares the build with (ADR 0064 §6). */
export type ApprovedSkeleton = {
  /** The boxes, with the user's edits applied and removals dropped. */
  boxes: Array<MapBox>;
  /** Every decision, answered. */
  decisions?: Array<Decision>;
  /** What the user rewrote, so the agent knows whose words they are. */
  edited?: Array<Target>;
  /** The graph as the user reviewed it. */
  graph: ComputedGraph;
  /** The planned and removed links, the same. */
  links?: Array<PlannedLink>;
  /** The comments approved with: the agent follows or answers them. */
  notes?: Array<FeedbackItem>;
  /** The revision approved. */
  revision: number;
};

/** A question a server's row asks, answered with one click (#687). Only the daemon knows the answer's effect: a client says "answer the row's question" (`intellisense/answer`), never what to write. */
export type Ask = {
  /** The button: "Trust this Gradle wrapper". */
  label: string;
  /** Answering adds `value` to the server's list option `option` (`lsp.<server>.<option>`) in the user's settings, then restarts the server. */
  option: string;
  /** What is asked and why, for people. */
  text: string;
  /** What is added (a SHA-256). */
  value: string;
};

/** Params of [`Ask`]. */
export type AskParams = {
  /** The code it is about: 1 to [`MAX_ANCHORS`] locations, as for [`Create`]; none when it is about a skeleton (`skeleton`). */
  anchors?: Array<NewAnchor>;
  /** The question, markdown. */
  body: string;
  /** The agent session to ask; it must not be running a turn. */
  session: SessionId;
  /** Instead of code: a box or step of a skeleton revision under review (ADR 0064 §7). The prompt names the box and the step in their current words; nothing is written. */
  skeleton?: SkeletonPlace | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of the routes about a position in a document. */
export type AtParams = {
  /** The position. */
  at: Pos;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** The buffer revision `at` refers to, if the caller has one. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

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

/** Who wrote a comment. */
export type Author = {
  kind: "user";
} | {
  kind: "agent";
  /** The session. */
  session: SessionId;
} | {
  kind: "host";
  /** Their login. */
  login: string;
  /** The provider (`github`). */
  provider: string;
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

/** Where a thread lives besides Coqo. */
export type Backend = "local" | "host";

/** The keychain the daemon uses, and whether it works. */
export type BackendStatus = {
  /** Whether it answered. */
  available: boolean;
  /** Why not, and what to do about it, when it is not available. */
  message?: string | null;
  /** For people: "macOS Keychain", "Secret Service", "memory" (tests). */
  name: string;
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

/** What a box will do: steps, or parts of steps. */
export type Body = {
  steps: Array<Step2>;
} | {
  parts: Array<Part>;
};

/** What the change does to a box. */
export type BoxChange = "add" | "modify" | "remove";

/** One box of the map: give exactly one of `touches` (an existing symbol) and `new` (one the change adds). */
export type BoxDraft = {
  /** With `touches`: `modify` (the default) or `remove`. */
  change?: TouchChange | null;
  /** The data it reads and writes, as names (not checked). */
  data?: DataDraft | null;
  /** What can go wrong, each at the step where it happens; at most 20. */
  failures?: Array<FailureDraft>;
  /** Unique across the skeleton (with link and decision ids): `b1`, `refund-partial`. */
  id: string;
  /** A new type's fields or variants, each a name and one line; at most 40. Only for a new type. */
  members?: Array<Member>;
  /** A symbol the change adds. */
  new?: NewBoxDraft | null;
  /** One line: what changes in it, or what it is for. */
  note: string;
  /** More than seven steps: group them into named parts of at most 7 steps each (at most 7 parts). */
  parts?: Array<PartDraft>;
  /** Its declaration without a body, as code (at most 2 KiB). Required for a new function, method or field; on a touched box only when the signature changes. */
  signature?: string | null;
  /** What it will do, as numbered steps in plain words: at most 7 at one level, branches at most 3 deep, 60 in all. Either `steps` or `parts`, not both. */
  steps?: Array<StepDraft2>;
  /** An existing symbol the change touches. Find it with the graph tool (`map_symbols`). */
  touches?: SymbolRefDraft | null;
};

/** Which words of a box a feedback item is about. */
export type BoxField = "note" | "signature";

/** Where a box comes from. */
export type BoxOrigin = {
  existing: {
  /** The symbol as it is today. */
  symbol: GraphSymbol;
};
} | {
  new: {
  /** Its containers, outermost first (empty: top level). */
  container?: Array<string>;
  /** What it is. */
  kind: NewKind;
  /** Its name. */
  name: string;
  /** The file does not exist yet. */
  newFile?: boolean;
  /** The file, relative to the root. */
  path: string;
  /** The root. */
  root: RootId;
};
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

/** One event of the [`Changes`] topic: a committed change. The event's subscription `seq` equals `rev`. */
export type BufferChange = {
  /** The replica's `client_seq` for client changes, else 0. */
  clientSeq?: number;
  /** A disk or agent change that overlapped unsaved edits; both were kept, and the user should look at the result. */
  conflict?: boolean;
  /** Whether the text differs from the file on disk after this change. */
  dirty: boolean;
  /** The edits, sorted and non-overlapping, against the text at `rev - 1`. */
  edits: Array<TextEdit>;
  /** Who made it. */
  origin: Origin;
  /** The revision this change produced (the previous one plus 1). */
  rev: number;
};

/** Identifies an open buffer in the running daemon. Not stable across daemon restarts or after a buffer is unloaded: reopen by path then. */
export type BufferId = number;

/** A byte range of the buffer text. */
export type ByteRange = {
  /** One past the last byte. */
  end: number;
  /** First byte. */
  start: number;
};

/** Params of [`Call`]. */
export type CallParams = {
  /** Its arguments. */
  arguments?: Record<string, unknown>;
  /** The tool, as [`Tools`] names it. */
  name: string;
  /** The calling agent session. */
  session: string;
  /** The calling session's workspace. */
  workspace: WorkspaceId;
};

/** What a step calls. */
export type CallRefDraft = string | {
  /** The symbol. */
  symbol: SymbolRefDraft;
};

/** Result of [`Call`]: what the agent gets back. */
export type CallResult = {
  /** Whether the tool failed (invalid arguments, or the tool's error). The model sees `text` and can correct itself. */
  isError?: boolean;
  /** The result as JSON, if it has one. */
  structured?: unknown;
  /** Text for the model: the result, or what went wrong. */
  text: string;
};

/** Result of [`IncomingCalls`] and [`OutgoingCalls`]. */
export type CallsResult = {
  /** The calls. */
  calls: Array<HierarchyCall>;
};

/** What happened to a walkthrough. */
export type ChangeKind = "published" | "updated" | "deleted";

/** A change request: its repository and number. The same JSON as `coqo-githost`'s `ChangeRef`. */
export type ChangeRef = {
  /** Its number there. */
  number: number;
  /** The repository it targets. */
  repo: RepoRef;
};

/** Open, closed or merged. */
export type ChangeState = "open" | "closed" | "merged";

/** How sure the daemon is that a session made a file's change (`agents/changedBy`). */
export type ChangeStrength = "turn" | "write";

/** Params of `agents/changedBy`. */
export type ChangedByParams = {
  /** `/`-separated paths, relative to the root. */
  paths: Array<string>;
  /** The root the paths are relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of `agents/changedBy`. */
export type ChangedByResult = {
  /** The sessions, most recent change first. A file counts for the session that changed it last; files no session changed are left out. */
  sessions: Array<SessionChange>;
};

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

/** Params of `agents/changedSince`. */
export type ChangedSinceParams = {
  /** From when, Unix milliseconds. */
  since: number;
  /** Only this workspace's files. Default: every workspace's. */
  workspace?: WorkspaceId | null;
};

/** Result of `agents/changedSince`. */
export type ChangedSinceResult = {
  /** How many files agent sessions changed since then, each file counted once. */
  files: number;
  /** The same by session, most files first. A file counts for the session that changed it last. */
  sessions: Array<SessionFiles>;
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
export type ChangesParams3 = {
  /** The buffer. */
  buffer: BufferId;
};

/** Params of the [`Changes`] topic. */
export type ChangesParams4 = {
  /** Only this workspace's questions. */
  workspace?: WorkspaceId | null;
};

/** Params of the [`Changes`] topic. */
export type ChangesParams5 = {
  /** The workspace to watch. It must be open. */
  workspace: WorkspaceId;
};

/** Params of the [`Changes`] topic. */
export type ChangesParams6 = {
  /** Only this workspace's alerts. */
  workspace?: WorkspaceId | null;
};

/** Params of the [`Changes`] topic. */
export type ChangesParams7 = {
  /** Only this workspace's walkthroughs. */
  workspace?: WorkspaceId | null;
};

/** Params of the [`Changes`] topic. */
export type ChangesParams8 = {
  /** Only this workspace's threads. */
  workspace?: WorkspaceId | null;
};

/** Params of [`Changes`]. */
export type ChangesParams9 = Record<string, unknown>;

/** Params of `agents/chatCommand`: a [`ProviderActionRun::ChatCommand`]'s fields, with where it goes. */
export type ChatCommandParams = {
  /** Provider id. */
  provider: string;
  /** Only these sessions; `null` for every open chat. Sessions of another provider or workspace, closed ones, and ones whose agent isn't running are left out. */
  sessions?: Array<SessionId> | null;
  /** The prompt, sent verbatim. */
  text: string;
  /** The workspace whose open chats get it. */
  workspace: string;
};

/** Result of `agents/chatCommand`. */
export type ChatCommandResult = {
  /** The sessions it started a turn in. */
  sent: Array<SessionId>;
  /** The open chats it didn't start a turn in (one is running there, or the prompt failed), and why. */
  skipped?: Array<SkippedSession>;
};

/** How one check stands. */
export type CheckOutcome = "passed" | "failed" | "pending" | "skipped";

/** Params of `mods/checkUpdates`. */
export type CheckUpdatesParams = {
  /** The mod; every git mod when none. */
  id?: string | null;
};

/** Params of [`Checkout`]. */
export type CheckoutParams = {
  /** The change request. */
  id: ChangeRef;
  /** Why (default `user`). */
  reason?: CheckoutReason | null;
};

/** Why a worktree is wanted. Only for the daemon's log and the progress message; it changes nothing about what is made. */
export type CheckoutReason = "user" | "walkthrough" | "review" | "tests" | "agent";

/** Result of [`Checkout`]. */
export type CheckoutResult = {
  /** Made by this call (`false`: it already existed). */
  created: boolean;
  /** The change request's worktree. */
  worktree: PrWorktree;
};

/** The head commit's checks, combined. */
export type ChecksState = "passing" | "failing" | "pending" | "none";

/** A row's checks: "2 of 14 failing". */
export type ChecksSummary = {
  /** How many failed (0 when the host does not count them). */
  failing: number;
  /** Combined. */
  state: ChecksState;
  /** How many there are (0 when the host does not count them). */
  total: number;
};

/** What the daemon tells a parent about one of its children ([`PromptSource::Child`]): "Agent *Split the parser* (coqo · parser-split) is done: Split into three modules." */
export type ChildNote = {
  /** Where it works: `project · branch`, or its workspace's name. */
  place: string;
  /** The child. */
  session: SessionId;
  /** Its state then. */
  state: AgentState;
  /** What happened, after the title and place: "is done: Split into three modules." */
  text: string;
  /** Its title then. */
  title: string;
};

/** Params of [`CloneRepo`]. */
export type CloneParams = {
  /** The new clone's folder, absolute. Its parent must exist, and it must not exist yet (or be empty). */
  dest: string;
  /** The repository as errors name it (`owner/repo`), never by its URL. */
  name?: string | null;
  /** Its ssh URL, if it has one. The daemon clones from it instead of `url` when most of the remotes of the repositories Coqo knows use ssh; https is the default. */
  sshUrl?: string | null;
  /** Where to clone from: the repository's https URL (or any URL `git` takes, a local path included). */
  url: string;
};

/** Result of [`CloneRepo`]. */
export type CloneResult = {
  /** The clone's top folder (canonical). Open it with `workspace/open`. */
  path: string;
  /** Cloned over ssh (`sshUrl`) rather than `url`. */
  ssh: boolean;
};

/** Where a repository clones from. */
export type CloneUrls = {
  /** `https://host/owner/name.git`. */
  https?: string | null;
  /** `git@host:owner/name.git`. */
  ssh?: string | null;
};

/** Params of [`Close`]. */
export type CloseParams = {
  /** The buffer. */
  buffer: BufferId;
  /** The replica going away. */
  replica: ReplicaId;
};

/** A fix or refactoring a server offers. */
export type CodeAction = {
  /** Why it can't be applied now, if it can't. */
  disabled?: string | null;
  /** Pass to [`ApplyCodeAction`]. */
  handle: string;
  /** Its kind (`quickfix`, `refactor.extract.method`, `source.organizeImports`). */
  kind?: string | null;
  /** The server's preferred fix. */
  preferred?: boolean;
  /** The server. */
  server: string;
  /** What it does. */
  title: string;
};

/** Params of [`CodeActions`]. */
export type CodeActionsParams = {
  /** Only actions of these kinds (`quickfix`, `refactor.extract`, …). */
  only?: Array<string>;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** The selection (or the cursor, as an empty range). */
  range: TextRange;
  /** The buffer revision `range` refers to. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`CodeActions`]. */
export type CodeActionsResult = {
  /** The actions, merged across servers. */
  actions: Array<CodeAction>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
};

/** Code a question is pinned to, as it was when the agent asked: where, and a fingerprint to find it again (ADR 0013). */
export type CodeAnchor = {
  /** Up to 3 lines after. */
  contextAfter?: Array<string>;
  /** Up to 3 lines before. */
  contextBefore?: Array<string>;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The start of the first line, up to the range. */
  prefix?: string;
  /** Where the anchored text was. */
  range: AnchorSpan;
  /** The buffer revision `range` was taken at; absent for a file read from disk. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The rest of the last line after the range. */
  suffix?: string;
  /** The enclosing symbol, if the file's language is known. */
  symbol?: AnchorSymbol | null;
  /** The anchored text as it was: what to show when it is orphaned. */
  text: string;
  /** FNV-1a 64 hash of `text`, in hex. */
  textHash: string;
};

/** One event of `codehosts/changes`. */
export type CodeHostsChanged = {
  /** Goes up with each change. */
  generation: number;
};

/** Result of `codehosts/list`. */
export type CodeHostsList = {
  /** The hosts, github.com first. */
  hosts: Array<HostStatus>;
  /** The providers a host can be added for. */
  providers: Array<ProviderInfo2>;
};

/** A cell colour. Indexed colours are resolved by the client's theme. */
export type Color = "default" | {
  indexed: number;
} | {
  rgb: [number, number, number];
};

/** How the daemon would run a server. */
export type CommandInfo = {
  /** Copies found that said their build has expired (#817: an old kotlin-lsp on `PATH`), in the order found. They are skipped, unless `path` is one of them (the user's setting names it, or it is Coqo's own): then it doesn't run. */
  expired?: Array<string>;
  /** The program, if found. */
  path?: string | null;
  /** Where it was found; `None`: missing. */
  source?: CommandSource | null;
  /** What was tried, in order, when it is missing. */
  tried?: Array<string>;
  /** Its version, when known (a managed install's, or what the program printed). */
  version?: string | null;
};

/** Where a server's command was found. */
export type CommandSource = "user" | "path" | "managed" | "known" | "project";

/** One comment of a thread. */
export type Comment = {
  /** Who wrote it. */
  author: Author;
  /** The comment, in markdown. */
  body: string;
  /** Written, Unix milliseconds. */
  createdAt: number;
  /** Last edited, Unix milliseconds. */
  editedAt?: number | null;
  /** Id. */
  id: CommentId;
  /** Part of the user's pending review: not sent yet. */
  pending?: boolean;
};

/** Identifies a comment, across threads. Assigned by the daemon, never reused. */
export type CommentId = number;

/** Params of [`DeleteComment`]. */
export type CommentParams = {
  /** The comment: one of the user's. */
  comment: CommentId;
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

/** One completion. */
export type CompletionItem = {
  /** More edits elsewhere in the document (an import). */
  additionalEdits?: Array<RangeEdit>;
  /** Characters that accept it when typed. */
  commitCharacters?: Array<string>;
  /** Marked deprecated. */
  deprecated?: boolean;
  /** A signature or type. */
  detail?: string | null;
  /** Documentation. */
  documentation?: Markup | null;
  /** Filter by this (else the label). */
  filterText?: string | null;
  /** Plain or snippet. */
  format?: InsertFormat;
  /** Pass to [`ResolveCompletion`] for documentation and extra edits the server computes lazily; `None` when there is nothing to resolve. */
  handle?: string | null;
  /** What to insert. */
  insert: string;
  /** What it is. */
  kind?: CompletionKind | null;
  /** What the list shows. */
  label: string;
  /** Select it first. */
  preselect?: boolean;
  /** The range `insert` replaces; `None`: the word before the cursor. */
  range?: TextRange | null;
  /** The server. */
  server: string;
  /** Sort by this (else the label). */
  sortText?: string | null;
};

/** What a completion inserts (LSP's completion item kinds). */
export type CompletionKind = "text" | "method" | "function" | "constructor" | "field" | "variable" | "class" | "interface" | "module" | "property" | "unit" | "value" | "enum" | "keyword" | "snippet" | "color" | "file" | "reference" | "folder" | "enumMember" | "constant" | "struct" | "event" | "operator" | "typeParameter" | "other";

/** Params of [`Completion`]. */
export type CompletionParams = {
  /** The cursor. */
  at: Pos;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** The buffer revision `at` refers to. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The character typed that asked for completion (`.`), if any; otherwise completion was invoked. */
  trigger?: string | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Completion`]. */
export type CompletionResult = {
  /** Typing more should ask again rather than filter this list. */
  incomplete: boolean;
  /** The items, merged across servers. */
  items: Array<CompletionItem>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
};

/** Coqo's graph around the touched boxes: computed, never the agent's. */
export type ComputedGraph = {
  /** Calls that only matched several definitions by name: left out. */
  ambiguousCalls?: number;
  /** Callers of a touched box left off the map, by box id. */
  boxMoreCallers?: Record<string, unknown>;
  /** When, Unix milliseconds. */
  computedAt?: number;
  /** The computed calls between boxes and nodes. */
  edges?: Array<GraphEdge2>;
  /** How long it took. */
  elapsedMs?: number;
  /** A refresh only (`skeletons/refreshGraph`): the touched boxes whose symbol, and the links whose existing end, are no longer in the code. */
  gone?: Array<Target>;
  /** Callers and callees of the touched boxes, and every existing symbol a planned or removed link ends at. */
  nodes?: Array<GraphNode>;
  /** Per language, where the links came from (#1264). */
  sources?: Array<LanguageSource>;
  /** The time budget ran out: callers may be missing. */
  truncated?: boolean;
};

/** How a definition was found, most certain first. None involves a compiler: the resolver reads names, scopes, imports and the types the source writes down. */
export type Confidence = "declaration" | "local" | "member" | "sameFile" | "imported" | "samePackage" | "nameMatch";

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

/** A value for `sessions/setConfigOption`: a select entry's `value`, or a boolean for a toggle. */
export type ConfigValue = boolean | string;

/** Names a workspace. */
export type ConfigsParams = {
  workspace: WorkspaceId;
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

/** A cost figure. */
export type Cost = {
  /** Amount. */
  amount: number;
  /** ISO currency code, such as `USD`. */
  currency: string;
};

/** Params of [`CreateBranch`]. */
export type CreateBranchParams = {
  /** The new branch. */
  name: string;
  /** The root. */
  root: RootId;
  /** Where it starts (default `HEAD`). */
  start?: string | null;
  /** Switch to it. */
  switch?: boolean;
  /** The workspace. */
  workspace: WorkspaceId;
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

/** Params of [`Create`]. */
export type CreateParams2 = {
  /** The code it is about: 1 to [`MAX_ANCHORS`] locations, the files as they are now (open buffers with their unsaved edits). */
  anchors: Array<NewAnchor>;
  /** The question or note, in markdown. */
  body: string;
  /** What kind of answer it wants; `annotation` for a note. */
  kind: QuestionKind;
  /** A decision's options (at least 2). Confirmation and info get theirs from the daemon; the other kinds take none. */
  options?: Array<NewOption>;
  /** The chat message a finding was made from (the UI's findings as notes, #345); only for an annotation. */
  origin?: NoteOrigin | null;
  /** The asking agent session. */
  session: string;
  /** A note's severity (default `info`). */
  severity?: Severity | null;
  /** The asking session's workspace. */
  workspace: WorkspaceId;
};

/** Params of [`Create`]. */
export type CreateParams3 = {
  /** The publishing agent session. */
  session: string;
  /** The [`WalkthroughDraft`], as the agent wrote it. Checked by the daemon, which reports every problem at once, so it is any JSON here. */
  walkthrough: WalkthroughDraft;
  /** The publishing session's workspace. */
  workspace: WorkspaceId;
};

/** Params of [`Create`]. */
export type CreateParams4 = {
  /** The first comment, in markdown. */
  body: string;
  /** The diff source's identity, so the thread can be listed by diff. */
  diff?: string | null;
  /** The lines (1-based, at most [`MAX_THREAD_LINES`]); omit to comment on the whole file. */
  lines?: ThreadLines | null;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** Add it to the pending review (what the review UI does) rather than as a comment already made. */
  pending?: boolean;
  /** The root `path` is relative to. */
  root: RootId;
  /** The diff side the user commented on. */
  side?: ThreadSide;
  /** The version of the file that side shows (see [`ThreadAnchor::version`]). */
  version: DiffSide;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of `sessions/create`. */
export type CreateSessionParams = {
  /** The agent's working directory (absolute; the workspace root). */
  cwd: string;
  /** Start from another session's transcript: "Start a new chat with this context", and forks. The new session's first prompt carries that transcript to the agent as context. */
  from?: StartFrom | null;
  /** Initial mode id, if the provider has modes. */
  mode?: string | null;
  /** The session starting this one, which becomes its parent ([`SessionInfo::parent`], ADR 0057). Stored with the session. */
  parent?: SessionId | null;
  /** Provider id, from `agents/providers`. */
  provider: string;
  /** Title. */
  title?: string | null;
  /** The workspace it belongs to. */
  workspace?: string | null;
};

/** Params of [`Create`]. */
export type CreateSkeletonParams = {
  /** The proposing agent session. */
  session: string;
  /** The [`SkeletonDraft`], as the agent wrote it. Checked by the daemon, which reports every problem at once, so it is any JSON here. */
  skeleton: SkeletonDraft;
  /** The proposing session's workspace. */
  workspace: WorkspaceId;
};

/** Params of [`CreateThread`]: a new thread in the user's pending review. */
export type CreateThreadParams = {
  /** The comment, in markdown. With `suggestion`, the note above the suggested change (may be empty). */
  body: string;
  /** The change request. */
  id: ChangeRef;
  /** The lines, 1-based; omit for a comment on the whole file (`capabilities.fileThreads`). More than one needs `capabilities.multiLineThreads`. */
  lines?: ThreadLines | null;
  /** The file, at the head (its old path for a line of a renamed file's base). */
  path: string;
  /** `old`: lines of the base (at the merge base); `new`: of the head. */
  side: ThreadSide;
  /** A suggested change: the text to put in place of `lines` of the head (`side: new`, `capabilities.suggestions`). The daemon writes it as the host's suggestion block after `body`. */
  suggestion?: string | null;
};

/** The cursor, in screen coordinates. */
export type Cursor = {
  col: number;
  row: number;
  shape?: CursorShape;
};

/** Cursor shapes. */
export type CursorShape = "block" | "underline" | "beam" | "hollowBlock";

/** Result of `daemon/status`. */
export type DaemonStatus = {
  /** The daemon's build id (also in the handshake's `Welcome.build`). */
  build: string;
  /** What keeps the daemon busy (agent sessions, traces, …). Busy work keeps the daemon alive with no clients attached. */
  busy: Array<string>;
  /** Clients attached right now, including the one asking. */
  connections: number;
  /** The idle policy and where the daemon is in it. */
  idle: IdleStatus;
  /** The memory the daemon and every process it started (language servers, agents, terminals) use. Absent when the platform can't tell. */
  memory?: MemoryUsage | null;
  /** The daemon's process id. */
  pid: number;
  /** The protocol version the daemon speaks. */
  protocol: ProtocolVersion;
  /** When the daemon started, in milliseconds since the Unix epoch. */
  startedAtMs: number;
  /** How long the daemon has been running, in milliseconds. */
  uptimeMs: number;
  /** The daemon's version, e.g. `0.1.0`. */
  version: string;
};

/** The data a box reads and writes, as words. */
export type DataDraft = {
  /** What it reads: `capturedAmount`. */
  reads?: Array<string>;
  /** What it writes: `refundedAmount`, `status`. */
  writes?: Array<string>;
};

/** A choice that is the user's, and their answer. */
export type Decision = {
  /** The user's answer; absent until they give one. Approving waits for every decision's. */
  answer?: DecisionAnswer | null;
  /** The box it is about (id). Absent only in a row stored by an older Coqo. */
  box?: string | null;
  /** Unique across the skeleton (with box and link ids). */
  id: string;
  /** The choices; empty for a free-text answer. */
  options?: Array<string>;
  /** The question (markdown). */
  question: string;
  /** The step of that box where it arises (id); absent when it belongs to the box as a whole. */
  step?: string | null;
};

/** The user's answer to a decision: one of its options, their own words, or both. */
export type DecisionAnswer = {
  /** When, Unix milliseconds. */
  at: number;
  /** The option chosen, by its label. */
  option?: string | null;
  /** The answer in the user's words. */
  text?: string | null;
};

/** A choice that is the user's, at the box (and step) where it arises. */
export type DecisionDraft = {
  /** The box it is about (id). */
  box: string;
  /** Unique across the skeleton: `d1`. */
  id: string;
  /** The choices, one line each: none (a free-text answer) or 2 to 6. */
  options?: Array<string>;
  /** The question, in markdown. */
  question: string;
  /** The step of that box where it arises (id); absent when it belongs to no step. */
  step?: string | null;
};

/** A definition [`DefinitionAt`] found. */
export type DefinitionLocation = {
  /** How it was found. */
  confidence: Confidence;
  /** Its container path, outermost first. */
  container?: Array<string>;
  /** What it is; absent for a local. */
  kind?: SymbolKind | null;
  language: string;
  /** The name. */
  name: string;
  path: string;
  /** The name's range. */
  range: Range;
  root: RootId;
};

/** Result of [`DefinitionAt`]. */
export type DefinitionResult = {
  /** Always `true`: found without a language server. */
  approximate: boolean;
  /** The candidates, best first. Several when the name is defined in several places and nothing tells them apart. */
  definitions: Array<DefinitionLocation>;
  /** The name is defined outside the workspace (a library, the JDK), as far as the file's imports and declared types tell: nothing to go to. */
  external?: boolean;
  /** The identifier at the position; `null` when there is none. */
  identifier?: IdentifierAt | null;
  /** The index is still being built: candidates in files not read yet are missing. */
  indexing?: boolean;
  /** The scope, the imports and the declared types narrowed it to the one definition. Otherwise the candidates are a ranked guess. */
  resolved?: boolean;
};

/** Result of [`DeleteComment`]. */
export type DeleteCommentResult = {
  /** The thread without the comment; absent when it was the last one, and the thread went with it. */
  thread?: Thread | null;
};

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

/** Params of [`Delete`]. */
export type DeleteParams2 = {
  /** Also delete its committed file, if it has one. Default: the file stays (it may be committed already; git is the user's). */
  deleteFile?: boolean;
  /** The walkthrough. */
  id: WalkthroughId;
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

/** Result of `secrets/delete`. */
export type DeleteResult2 = {
  /** Whether there was a value to delete. */
  deleted: boolean;
};

/** A problem a server found in a document. */
export type Diagnostic = {
  /** The server's code for it. */
  code?: string | null;
  /** The message. */
  message: string;
  /** Where. */
  range: TextRange;
  /** Related places. */
  related?: Array<RelatedInfo>;
  /** The server. */
  server: string;
  /** How bad (`None`: the server didn't say; show it as an error). */
  severity?: Severity2 | null;
  /** Who found it (`javac`, `ts`). */
  source?: string | null;
  /** Tags. */
  tags?: Array<DiagnosticTag>;
};

/** A tag on a diagnostic. */
export type DiagnosticTag = "unnecessary" | "deprecated";

/** Result of [`Diagnostics`]. */
export type DiagnosticsResult = {
  /** The diagnostics of every server for the file: pulled from servers that support it, the last pushed set from the others. */
  diagnostics: Array<Diagnostic>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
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

/** Params of [`Discard`]. */
export type DiscardParams = {
  /** Only these lines of the file's unstaged diff (`index` → `worktree`, 3 lines of context). Lines that are not in the current diff fail with [`STALE_SELECTION`](super::codes::STALE_SELECTION). */
  lines?: LineSelection | null;
  /** Repository-relative paths with unstaged changes. With `lines`, exactly one. */
  paths: Array<string>;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Discard`]. */
export type DiscardResult = {
  /** The untracked files, moved to the OS trash. */
  trashed?: Array<TrashedFile>;
};

/** Result of [`Discard`]. */
export type DiscardResult2 = {
  /** How many pending comments were deleted. */
  discarded: number;
};

/** Params of [`DismissAll`]. */
export type DismissAllParams = {
  /** Only this workspace's; every alert if absent. */
  workspace?: WorkspaceId | null;
};

/** Params of [`Dismiss`]. */
export type DismissParams = {
  /** The alerts. */
  ids: Array<AlertId>;
};

/** Params of the routes about a whole document. */
export type DocParams = {
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** The buffer revision the request is about, if the caller has one. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A symbol of a document, with the symbols inside it. */
export type DocumentSymbol = {
  /** The symbols inside it. */
  children?: Array<DocumentSymbol>;
  /** Marked deprecated. */
  deprecated?: boolean;
  /** More about it (a signature). */
  detail?: string | null;
  /** What it is. */
  kind: SymbolKind2;
  /** The name. */
  name: string;
  /** Its whole extent. */
  range: TextRange;
  /** Its name. */
  selection: TextRange;
};

/** Result of [`DocumentSymbols`]. */
export type DocumentSymbolsResult = {
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
  /** The server that answered (the first that can). */
  server?: string | null;
  /** The outline. */
  symbols: Array<DocumentSymbol>;
};

/** Params of `themes/download`. */
export type DownloadParams = {
  /** The file's URL: `https` only. */
  url: string;
};

/** Result of `themes/download`. */
export type DownloadResult = {
  /** The file's text. */
  text: string;
};

/** How sure the drift check is of an item. */
export type DriftCertainty = "differs" | "cant_confirm";

/** A drift report in numbers, for the places that list walkthroughs (the session panel's stage line, #1274). */
export type DriftCounts = {
  /** Items that can't be confirmed. */
  cantConfirm?: number;
  /** Items that are facts. */
  differs?: number;
  /** Items the agent explained. */
  explained?: number;
  /** The approved revision compared with. */
  revision: number;
  /** The skeleton. */
  skeleton: SkeletonId;
  /** The report could not be computed. */
  unavailable?: boolean;
  /** Approved steps no walkthrough step covers. */
  uncovered?: number;
};

/** One difference between the code and the approved map. */
export type DriftItem = {
  /** What the code has. */
  actual?: string | null;
  /** A fact, or can't confirm. */
  certainty: DriftCertainty;
  /** What the map says: a signature, a link's ends. */
  expected?: string | null;
  /** The agent's one-line explanation (`drift_notes` of its walkthrough). */
  explanation?: string | null;
  /** Stable across checks: a hash of its kind and what it is about (not of line numbers), so an explanation sticks. `d` and 8 hex digits. */
  id: string;
  /** What differs. */
  kind: DriftKind;
  /** The lines, 0-based, `end` inclusive. */
  lines?: LineRange | null;
  /** Where to look, relative to the root. */
  path?: string | null;
  /** `cant_confirm` only: why not. */
  reason?: string | null;
  /** The root of `path`. */
  root?: RootId | null;
  /** The real symbol, when there is one (its lines as they are now). */
  symbol?: GraphSymbol | null;
  /** The approved box or link it is about; absent for `box_extra` and `change_outside`. */
  target?: Target | null;
  /** The item in one sentence, for the agent and the user. */
  text: string;
};

/** What a drift item says about the code against the approved map. */
export type DriftKind = "box_missing" | "box_extra" | "box_not_removed" | "signature_changed" | "link_missing" | "link_unplanned" | "link_not_removed" | "change_outside";

/** The agent's one-line explanation of a drift item, in its walkthrough (`drift_notes`). */
export type DriftNote = {
  /** The drift item's id (`d1a2b3c4d`), from `publish_walkthrough`'s result. */
  item: string;
  /** One line: why the code differs from the approved skeleton. */
  text: string;
};

/** Params of [`Drift`]. */
export type DriftParams = {
  /** The skeleton. */
  id: SkeletonId;
  /** An approved revision. Default: the latest approved one. */
  revision?: number | null;
};

/** How a build compares with its approved skeleton (ADR 0064 §8): what differs, what can't be confirmed, and the approved steps no walkthrough step covers. A report, never a gate: nothing is refused or rewritten. */
export type DriftReport = {
  /** When, Unix milliseconds. */
  computedAt: number;
  /** What differs, boxes first, then links, then changes outside. */
  items?: Array<DriftItem>;
  /** The approved revision compared with. */
  revision: number;
  /** The change compared: the walkthrough's scope, else the work tree of the first box's root against `HEAD`. */
  scope: WalkthroughScope;
  /** The skeleton. */
  skeleton: SkeletonId;
  /** Per language, where the code's links came from (the index, a ready language server). */
  sources?: Array<LanguageSource>;
  /** Why it could not be computed (no diff, no index); then there are no items. */
  unavailable?: string | null;
  /** Approved steps (`{ box, step }`) that no walkthrough step covers with an anchor inside the definition its box became. */
  uncovered?: Array<Target>;
  /** The walkthrough whose steps cover the approved steps and whose `drift_notes` explain items; absent when the session has published none since the approval (then `uncovered` is empty: not checked). */
  walkthrough?: WalkthroughId | null;
};

/** Whether an edge of a change map is a fact or a likely match. */
export type EdgeConfidence = "certain" | "likely";

/** How a graph line meets a row. */
export type EdgeKind = "through" | "in" | "out";

/** Params of [`EditComment`]. */
export type EditCommentParams = {
  /** Its new text, in markdown. */
  body: string;
  /** The comment: one of the user's. */
  comment: CommentId;
};

/** Params of the [`Edit`] notification: one change made by a replica. */
export type EditParams = {
  /** The revision the edits were made against. */
  baseRev: number;
  /** The buffer. */
  buffer: BufferId;
  /** Per-replica sequence number, strictly increasing from 1. Resending a change keeps its seq; the daemon ignores seqs it has committed. */
  clientSeq: number;
  /** The edits, sorted and non-overlapping, against the text at `base_rev`. */
  edits: Array<TextEdit>;
  /** The replica that made the change. */
  replica: ReplicaId;
};

/** Params of the [`EditRejected`] notification. */
export type EditRejectedParams = {
  /** The buffer. */
  buffer: BufferId;
  /** The rejected change's seq. */
  clientSeq: number;
  /** Why, e.g. [`REVISION_GONE`](super::codes::REVISION_GONE) or [`INVALID_EDIT`](super::codes::INVALID_EDIT). */
  error: ErrorObject;
  /** The replica whose change was rejected. */
  replica: ReplicaId;
};

/** An edit across files: what [`Rename`] and [`ApplyCodeAction`] return. */
export type EditResult = {
  /** What applying them did; `None` if they were not applied. */
  applied?: Applied | null;
  /** The edits, file by file. */
  files: Array<FileEdits>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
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

/** Params of `mods/enable`. */
export type EnableParams = {
  /** The consent hash the dialog showed. */
  consentSha256: string;
  /** The mod. */
  id: string;
};

/** How a frame's payload is encoded.  JSON is mandatory and is always used for the handshake. MessagePack is optional and is switched on for the rest of the connection when both sides list it in the handshake; it is intended for hot paths (buffer ops, trace streams). */
export type Encoding = "json" | "msgpack";

/** An end of a link: a box of the change, or an existing symbol. */
export type EndDraft = {
  /** The box id. */
  box: string;
} | {
  /** The symbol. */
  symbol: SymbolRefDraft;
};

/** What a path points at. */
export type EntryKind = "file" | "dir" | "other";

/** Result of [`Create`], [`Rename`] and [`CopyEntry`]: the entry's path, normalised (`./a//b` is `a/b`). */
export type EntryResult = {
  /** `/`-separated path relative to the root. */
  path: string;
};

/** A JSON-RPC 2.0 error object (§5.1). */
export type ErrorObject = {
  /** One of [`codes`] or an application-defined code. */
  code: number;
  /** Structured details, if any. */
  data?: unknown;
  /** A short human-readable description. */
  message: string;
};

/** Params of `coqo/event`. */
export type EventParams = {
  /** The event, shaped by the topic. */
  event: unknown;
  /** The event's sequence number. */
  seq: number;
  /** The subscription this event belongs to. */
  subscription: SubscriptionId;
};

/** Params of the [`Events`] topic. */
export type EventsParams = {
  /** Only events of this workspace; omit for every workspace. */
  workspace?: WorkspaceId | null;
};

/** Params of [`Events`]. */
export type EventsParams2 = {
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Something that can go wrong in a box. */
export type Failure = {
  /** Unique within its box. */
  id: string;
  /** The step (id) where it happens. */
  step: string;
  /** Then. */
  then: string;
  /** When. */
  when: string;
};

/** Something that can go wrong. */
export type FailureDraft = {
  /** Unique within its box (with its parts and steps). */
  id: string;
  /** The step of this box where it happens (id). */
  step: string;
  /** Then: "the payment is unchanged and the result is Pending". */
  then: string;
  /** When: "the PSP times out". */
  when: string;
};

/** What a feedback item asks. */
export type FeedbackAction = {
  kind: "comment";
  /** What the user says. */
  text: string;
} | {
  kind: "edit";
  /** The new words. */
  text: string;
} | {
  kind: "remove";
};

/** One thing the user said about a revision of a map (ADR 0064 §5). */
export type FeedbackItem = {
  /** Comment, edit or remove. */
  action: FeedbackAction;
  /** Written, Unix milliseconds. */
  createdAt: number;
  /** Coqo's: `f1`, `f2`, … unique in the skeleton across revisions. */
  id: string;
  /** The revision it was written on. */
  revision: number;
  /** Pending, sent or applied. */
  state: FeedbackState;
  /** What it is about. */
  target: Target;
};

/** What [`Feedback`] does. */
export type FeedbackOp = "add" | "update" | "discard";

/** Params of [`Feedback`]. */
export type FeedbackParams = {
  /** What it says, for `add` and `update`. */
  action?: FeedbackAction | null;
  /** The skeleton. */
  id: SkeletonId;
  /** The item (`f3`), for `update` and `discard`. */
  item?: string | null;
  /** Add, update or discard. */
  op: FeedbackOp;
  /** The revision under review. */
  revision: number;
  /** What it is about, for `add`: a box (and its `note` or `signature`), a step or part of a box, a planned or removed link, or a decision (comments only). */
  target?: Target | null;
};

/** Where a feedback item is. */
export type FeedbackState = "pending" | "sent" | "applied";

/** Params of [`Fetch`]. */
export type FetchParams = {
  /** Every remote (`--all`), not just the current branch's. */
  all?: boolean;
  /** The root whose repository to fetch. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** What [`Fetch`] did. */
export type FetchResult = {
  /** The remotes fetched from, by name. */
  remotes: Array<string>;
};

/** One setting of a section. */
export type FieldInfo = {
  /** The value when nobody set it. */
  default: unknown;
  /** What it does. */
  description?: string;
  /** The full key, such as `files.auto_reveal`. */
  key: string;
  /** The kind of value. */
  kind: FieldKind;
  /** Upper bound of a number. */
  maximum?: number | null;
  /** Lower bound of a number. */
  minimum?: number | null;
  /** Who may set it. */
  scope?: FieldScope;
  /** Title shown on its row. */
  title: string;
  /** The allowed values of an `enum`. */
  values?: Array<string>;
};

/** What kind of value a field holds, and so how the settings page edits it. */
export type FieldKind = "boolean" | "string" | "text" | "integer" | "number" | "enum" | "string_list";

/** Who may set a field. */
export type FieldScope = "workspace" | "user";

/** How a path changed on one side. */
export type FileChange = "added" | "modified" | "deleted" | "typeChanged" | "untracked" | "renamed";

/** Every diagnostic one server has for one file. */
export type FileDiagnostics = {
  /** The diagnostics; empty clears the file's. */
  diagnostics: Array<Diagnostic>;
  /** The buffer revision they are for, when the server said. */
  rev?: number | null;
  /** The server. */
  server: string;
  /** The file. */
  target: Target2;
  /** The server's URI for it. */
  uri: string;
};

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

/** The edits to one file. */
export type FileEdits = {
  /** The edits, in the file's coordinates before any of them. */
  edits: Array<RangeEdit>;
  /** The file. */
  target: Target2;
  /** The server's URI for it. */
  uri: string;
};

/** A place in a file of the alert's workspace. */
export type FileLocation = {
  /** The 0-based line, if a line is meant. */
  line?: number | null;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The root `path` is relative to. */
  root: RootId;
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

/** One file of a [`ReplaceResult`]. */
export type FileReplaced = {
  /** Its open buffer, if it has one. */
  buffer?: BufferId | null;
  /** For `held` only: the edits, in order, against the buffer at `rev`. */
  edits?: Array<TextEdit>;
  /** For `failed`: why. */
  error?: string | null;
  /** What happened. */
  outcome: ReplaceOutcome;
  /** Its path, as given. */
  path: string;
  /** Matches replaced (or to replace, when held). */
  replaced: number;
  /** The buffer's revision after the change (`buffer`), or the one the edits apply to (`held`). */
  rev?: number | null;
  /** The file's root. */
  root: RootId;
};

/** One settings file: where it is, its valid values and its problems. */
export type FileSettings = {
  /** Whether the file exists. */
  exists?: boolean;
  /** The file's absolute path (it may not exist yet). */
  path: string;
  /** What is wrong in it: invalid TOML, invalid values, unknown keys. */
  problems?: Array<SettingsProblem>;
  /** The valid values it sets, by full key. While the file is not valid TOML, the values it had when it last was. */
  values?: Record<string, unknown>;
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

/** `data` of a [`FILE_TOO_LARGE`](super::codes::FILE_TOO_LARGE) error. */
export type FileTooLarge = {
  /** The limit that applied. */
  limit: number;
  /** The file's size in bytes. */
  size: number;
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

/** Result of [`FindWalkthrough`]. */
export type FindResult2 = {
  /** The change request's head commit now, from its host. */
  headSha: string;
  /** The merge base of its diff, from its host. */
  mergeBase: string;
  /** Its walkthrough. */
  walkthrough: PrWalkthrough;
};

/** How strongly a finding written as text is worded (ADR 0030): the severity words of its line or heading. It sets the note's colour. */
export type FindingLevel = "critical" | "warning" | "note";

/** Params of [`Focus`]. */
export type FocusParams = {
  /** Whether the inbox is on screen. */
  focused: boolean;
};

/** What a fold holds (LSP's `FoldingRangeKind`). */
export type FoldKind = "region" | "comment" | "imports";

/** Params of [`Untracked`] and [`Ignore`]. */
export type FolderParams = {
  /** Repository-relative path of the untracked folder (a trailing `/` is fine). */
  path: string;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Lines that can be folded: `start_line` stays visible, the lines after it through `end_line` are hidden. */
export type FoldingRange = {
  /** Last line folded (0-based, inclusive). */
  endLine: number;
  /** What the fold holds. */
  kind: FoldKind;
  /** First line (0-based). */
  startLine: number;
};

/** Result of [`Folding`]. */
export type FoldingResult = {
  /** The language id, or `null` for plain text. */
  language?: string | null;
  /** The ranges, sorted by start line, at most one per line. */
  ranges: Array<FoldingRange>;
  /** The revision the ranges describe. */
  rev: number;
};

/** Params of [`Format`]. */
export type FormatParams = {
  /** Apply the edits to the open buffer (a `format` change) or the file. */
  apply?: boolean;
  /** Use the file's own indentation: its `.editorconfig`, else what its text uses. `tab_size` and `insert_spaces` fill in what neither says. */
  fileIndent?: boolean;
  /** Indent with spaces. */
  insertSpaces: boolean;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** Only this range; the whole document otherwise. */
  range?: TextRange | null;
  /** The buffer revision `range` refers to. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** Indent width. */
  tabSize: number;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Format`]. */
export type FormatResult = {
  /** What applying them did, if asked. */
  applied?: Applied | null;
  /** The edits. */
  edits: Array<RangeEdit>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision the edits are against. */
  rev: number;
  /** The server that formatted. */
  server?: string | null;
};

/** What changed on screen since the previous frame. */
export type Frame = {
  cursor?: Cursor | null;
  display_offset?: number;
  /** The screen starts over (after a resize): rows left out are blank. */
  full?: boolean;
  history_size?: number;
  modes?: Modes;
  /** The changed rows. */
  rows?: Array<RowUpdate>;
  size: TermSize;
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

/** Params of [`GetContext`]. */
export type GetContextParams = {
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`Get`]. */
export type GetParams = {
  /** Workspaces whose own files to include too. The daemon follows each one asked for from then on, and [`Changes`] reports when it changes. */
  workspaces?: Array<WorkspaceId>;
};

/** Result of [`Get`]. */
export type GetResult = {
  /** How many times the settings changed since the daemon started, as in [`Changes`]. */
  generation: number;
  /** The settings page's sections, in display order. */
  sections: Array<SectionInfo>;
  /** The user's `settings.toml`. */
  user: FileSettings;
  /** The workspaces asked for that are known, in the order asked. */
  workspaces?: Array<WorkspaceSettings>;
};

/** What the user's gh says about a host. */
export type GhState = "missing" | "loggedOut" | "loggedIn" | "failed";

/** What may have changed, in a [`GitChanges`] event. */
export type GitChangeKind = "worktree" | "index" | "head" | "refs" | "stash" | "worktrees";

/** One event of [`Changes`]: a root's repository may have changed. */
export type GitChanges = {
  /** What may have changed, sorted. Status depends on `worktree`, `index` and `head`; branches on `head` and `refs`; the log on `head` and `refs`; the stash list on `stash`; the worktree list on `worktrees`. */
  kinds: Array<GitChangeKind>;
  /** The root whose repository changed. */
  root: RootId;
};

/** A git source. */
export type GitSource = {
  /** The branch or tag to follow; the remote's default branch when not given. */
  ref?: string | null;
  /** The mod's folder in the repository, when not its root. */
  subdir?: string | null;
  /** The repository's URL. */
  url: string;
};

/** How a graph computed again differs from the one the review shows (ADR 0064 §3, "The graph over time"). Empty: nothing to announce. */
export type GraphChanges = {
  /** Callees and link ends added. */
  calleesAdded?: number;
  /** Callees and link ends gone. */
  calleesGone?: number;
  /** Callers added (by key). */
  callersAdded?: number;
  /** Callers gone. */
  callersGone?: number;
  /** Likely calls that are certain now. */
  confirmed?: number;
  /** Calls added between boxes and nodes that were there. */
  edgesAdded?: number;
  /** Calls gone between boxes and nodes still there. */
  edgesGone?: number;
  /** Touched boxes and links no longer in the code (the new graph's `gone`). */
  gone?: Array<Target>;
  /** Languages whose language server answers now and didn't, by name. */
  serversReady?: Array<string>;
  /** Certain calls that are only likely now. */
  weakened?: number;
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

/** A computed call or use. */
export type GraphEdge2 = {
  /** A fact, or likely (matched by name). */
  confidence: EdgeConfidence;
  /** The index says certain and a language server didn't list it. */
  disputed?: boolean;
  /** The caller. */
  from: GraphEnd;
  /** Call or use sites. */
  sites: number;
  /** The index, a language server, or both. */
  source?: LinkSource;
  /** The callee. */
  to: GraphEnd;
};

/** An end of a computed edge or a planned link. */
export type GraphEnd = {
  box: string;
} | {
  node: string;
};

/** An existing symbol on the map that is not a box. */
export type GraphNode = {
  /** `<root>:<path>:<Container.name>:<startLine>`. */
  key: string;
  /** Callers left off the map. */
  moreCallers?: number;
  /** Caller, callee, or a link's target. */
  role: GraphRole;
  /** The symbol. */
  symbol: GraphSymbol;
  /** It is a test. */
  test?: boolean;
};

/** Result of [`RefreshGraph`]. */
export type GraphRefresh = {
  /** How the graph computed now differs from the one the review shows. */
  changes: GraphChanges;
  /** The revision with the new graph stored, when `apply`. */
  skeleton?: Skeleton | null;
};

/** What a node is to the change. */
export type GraphRole = "caller" | "callee" | "target";

/** The graph at one commit's row. Rows are the same whatever the page. */
export type GraphRow = {
  /** The commit's lane (0 is leftmost). */
  column: number;
  /** The lines crossing the row. */
  edges: Array<GraphEdge>;
};

/** An existing symbol, as Coqo's index has it. */
export type GraphSymbol = {
  /** Its containers, outermost first. */
  container?: Array<string>;
  /** Its last line, 0-based, inclusive. */
  endLine: number;
  /** What it is; absent for a symbol in a file the index does not map. */
  kind?: SymbolKind | null;
  /** The file's language id (`kotlin`); empty when unknown. */
  language?: string;
  /** Its own name. */
  name: string;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The root `path` is relative to. */
  root: RootId;
  /** Its declaration without the body, whitespace normalised, as it is today; absent for languages without signature rules (Python, data files), which compare names only. */
  signature?: string | null;
  /** Its first and last line, 0-based, inclusive. */
  startLine: number;
};

/** A move between the chat and the agent's own CLI ([`SessionUpdate::Handoff`]). */
export type Handoff = {
  /** The terminal. */
  terminal: TerminalId;
  to: "terminal";
} | {
  to: "chat";
} | {
  /** Why. */
  reason: string;
  to: "not_imported";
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

/** Params of `coqo/hello`, sent by the client. */
export type Hello = {
  /** The client's build id (version + commit), shown in errors and logs. */
  build: string;
  /** What the client is, e.g. `coqo-ui`, `coqo-cli`, `coqod-mcp`. */
  client: string;
  /** Encodings the client accepts after the handshake, in preference order. JSON is always accepted, even if not listed. */
  encodings?: Array<Encoding>;
  /** The client's protocol version. */
  protocol: ProtocolVersion;
  /** The session token that authenticates this client (since 0.1). A server that authenticates (`coqod` does) rejects a missing or wrong one with [`codes::UNAUTHORIZED`]. Never logged; servers drop it from the [`Hello`] they hand to request handlers. */
  token?: SessionToken | null;
};

/** One call edge of a call hierarchy. */
export type HierarchyCall = {
  /** The caller ([`IncomingCalls`]) or the callee ([`OutgoingCalls`]). */
  item: HierarchyItem;
  /** The call sites: in the caller's file for incoming calls, in the expanded item's file for outgoing calls. */
  ranges: Array<TextRange>;
};

/** An item of a type or call hierarchy. */
export type HierarchyItem = {
  /** More about it. */
  detail?: string | null;
  /** Pass it to the expanding routes ([`Supertypes`], [`IncomingCalls`], …). It names the item to the server that made it; it is gone when that server restarts ([`LSP_STALE_HANDLE`](super::codes::LSP_STALE_HANDLE)). */
  handle: string;
  /** What it is. */
  kind: SymbolKind2;
  /** The name. */
  name: string;
  /** Its whole extent. */
  range: TextRange;
  /** Its name. */
  selection: TextRange;
  /** The server that made it. */
  server: string;
  /** Where it is. */
  target: Target2;
  /** The server's URI for it. */
  uri: string;
};

/** Params of the hierarchy expansions. */
export type HierarchyParams = {
  /** [`HierarchyItem::handle`]. */
  item: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** One occurrence of the symbol at a position, in the same document. */
export type Highlight = {
  /** Read, write or text. */
  kind: HighlightKind;
  /** Where. */
  range: TextRange;
};

/** How a highlighted occurrence uses its symbol. */
export type HighlightKind = "text" | "read" | "write";

/** Result of [`Highlights`]. */
export type HighlightsResult = {
  /** The occurrences. */
  highlights: Array<Highlight>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
};

/** What a code host can do, as `coqo-githost`'s `Capabilities` (the same JSON, snake_case). The UI hides what a host cannot do. */
export type HostCapabilities = {
  /** Several searches go in one request. */
  batched_search: boolean;
  /** Checks and statuses are reported. */
  checks: boolean;
  /** Review comments can be deleted. */
  delete_comments: boolean;
  /** Change requests can be drafts. */
  drafts: boolean;
  /** Comments can be edited. */
  edit_comments: boolean;
  /** Threads can be on a whole file. */
  file_threads: boolean;
  /** Threads can span lines. */
  multi_line_threads: boolean;
  /** Review comments wait in a pending review until submitted. */
  pending_reviews: boolean;
  /** "Request changes" exists. */
  request_changes: boolean;
  /** Threads can be resolved. */
  resolvable_threads: boolean;
  /** A review can carry a verdict. */
  review_verdicts: boolean;
  /** Suggested changes in comments. */
  suggestions: boolean;
};

/** Params naming a host. */
export type HostParams = {
  /** `github.com`. */
  host: string;
  /** `github`. */
  provider: string;
};

/** A host and who is signed in to it. */
export type HostStatus = {
  /** The REST API base. */
  apiUrl: string;
  /** Whether the device flow can sign in here (an OAuth app's client id is configured for the host). */
  deviceFlow: boolean;
  /** What gh says about this host. */
  gh: GhState;
  /** `github.com`, `ghe.example.com`. */
  host: string;
  /** Scopes the PR Inbox needs that the token lacks. */
  missingScopes?: Array<string>;
  /** Where the token comes from now, if there is one. */
  origin?: TokenOrigin | null;
  /** What is wrong, for people: the host refused the token, could not be reached, the keychain is unavailable. */
  problem?: string | null;
  /** `github`. */
  provider: string;
  /** `GitHub`. */
  providerName: string;
  /** Whether it can be removed (github.com can't). */
  removable: boolean;
  /** The token's scopes, when the host tells (classic tokens and OAuth apps; not fine-grained tokens). */
  scopes?: Array<string> | null;
  /** A device flow waiting for the user's approval. */
  signIn?: PendingSignIn | null;
  /** Why the last device flow failed (expired, denied). */
  signInError?: string | null;
  /** Whether gh's login is used when Coqo has no token of its own. */
  useGh: boolean;
  /** The signed-in user's login, once the token was checked. */
  user?: string | null;
  /** `https://github.com`. */
  webUrl: string;
};

/** The code-host side of a [`Backend::Host`] thread: which change request it is on and what the host says about it.  Its anchor is the host's: `anchor.side` is `old` for the base (GitHub's `LEFT`, numbered at the merge base) or `new` for the head (`RIGHT`), `anchor.lines` its lines (`startLine`/`line`), absent for a thread on the whole file. An [`outdated`](Self::outdated) thread's code changed since it was written: its lines are where they were then, and its anchor is orphaned, so it shows on the file. */
export type HostThread = {
  /** The user may reply. */
  canReply?: boolean;
  /** The user may resolve or reopen it. */
  canResolve?: boolean;
  /** The change request. */
  change: ChangeRef;
  /** The host has more comments than the thread holds. */
  commentsTruncated?: boolean;
  /** The diff hunk its first comment was written on, ending at its line: what an outdated thread shows. */
  diffHunk?: string | null;
  /** The host's id of the thread (opaque). */
  id: string;
  /** The code it was written on changed since. */
  outdated?: boolean;
  /** Who resolved it. */
  resolvedBy?: string | null;
};

/** What a server says about the symbol at a position. */
export type Hover = {
  /** The text. */
  contents: Markup;
  /** The span it is about. */
  range?: TextRange | null;
  /** The server. */
  server: string;
};

/** Result of [`HoverInfo`]. */
export type HoverResult = {
  /** One per server that had something to say. */
  hovers: Array<Hover>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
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

/** Params of `mods/disable`, `mods/restart` and `mods/log`. */
export type IdParams = {
  /** The mod. */
  id: string;
};

/** The identifier at the asked position. */
export type IdentifierAt = {
  /** Its text. */
  name: string;
  /** The identifier before a `.`, `->` or `::` right before it. */
  qualifier?: string | null;
  /** Its range. */
  range: Range;
};

/** Where the daemon is in its idle policy. */
export type IdlePhase = "active" | "idle" | "servicesStopped";

/** The idle policy (PLAN §4.3) and the daemon's current idle phase. */
export type IdleStatus = {
  /** Seconds with no clients and nothing busy before the daemon exits. `null` means never ("always on"). */
  exitAfterSecs?: number | null;
  /** The current phase. */
  phase: IdlePhase;
  /** Seconds with no clients and nothing busy before idle services (such as language servers) stop. `null` means never. */
  stopServicesAfterSecs?: number | null;
};

/** Params of `agents/image`. */
export type ImageParams = {
  /** The image's hash, from its `coqo-blob:` URI. */
  hash: string;
};

/** Result of `agents/image`. */
export type ImageResult = {
  /** Base64 data. */
  data: string;
  /** MIME type, such as `image/png`. */
  mimeType: string;
};

/** Params of [`ImportWalkthrough`]. */
export type ImportParams = {
  /** The change request. */
  id: ChangeRef;
  /** The committed file, as [`PrWalkthrough::Committed`] named it, or the comment's URL, as [`PrWalkthrough::Attached`] named it. */
  path: string;
};

/** Result of [`ImportWalkthrough`]. */
export type ImportResult = {
  /** The stored walkthrough. */
  id: WalkthroughId;
  /** The workspace it plays in: the change request's worktree. */
  workspace: WorkspaceId;
};

/** The program that runs a server now. */
export type InUse = {
  /** Its path. */
  path: string;
  /** The user's (their setting, or on `PATH`) or Coqo's. */
  source: CommandSource;
  /** A managed install's version. */
  version?: string | null;
};

/** One code-host account the inbox covers. */
export type InboxAccount = {
  /** What the host can do; absent while it is not open (signed out). */
  capabilities?: HostCapabilities | null;
  /** The host. */
  host: string;
  /** The provider id (`github`). */
  provider: string;
  /** When it was last polled successfully, Unix milliseconds. */
  refreshedAt?: number | null;
  /** How polling stands. */
  state: AccountState;
  /** The signed-in user's login, once known. */
  user?: string | null;
};

/** The event of [`Changes`]. */
export type InboxChanged = {
  /** The inbox as it is now. */
  snapshot: InboxSnapshot;
};

/** One change request in the inbox. */
export type InboxRow = {
  /** Lines added. */
  additions: number;
  /** The author's login (absent for a deleted account). */
  author?: string | null;
  /** The head commit's checks. */
  checks: ChecksSummary;
  /** Where its repository clones from. */
  cloneUrls: CloneUrls;
  /** Lines removed. */
  deletions: number;
  /** A draft. */
  draft: boolean;
  /** Its head branch, once the daemon has fetched its details. */
  headRef?: string | null;
  /** Its id. */
  id: ChangeRef;
  /** Where it is checked out; absent when it is not cloned. */
  local?: LocalMatch | null;
  /** Its number (as in `id`). */
  number: number;
  /** In [`SectionKey::ReviewRequested`] because it has new commits after the user's own latest review (which ended the request), not only because a review is requested. */
  reReview?: boolean;
  /** Its repository (as in `id`). */
  repo: RepoRef;
  /** The reviews' verdict, where the repository requires reviews. */
  reviewDecision?: ReviewDecision | null;
  /** Reviews still requested. */
  reviewRequests?: Array<ReviewRequest>;
  /** Every section it is in (a row is in each of them, the same row). */
  sections: Array<SectionKey>;
  /** Open, closed or merged. */
  state: ChangeState;
  /** Title. */
  title: string;
  /** Changed since the user last opened it in Coqo ([`MarkRead`]). */
  unread: boolean;
  /** Last changed in any way, Unix milliseconds. */
  updatedAt: number;
  /** The web page. */
  url: string;
};

/** One section of the inbox, across every account. */
export type InboxSection = {
  /** Which. */
  key: SectionKey;
  /** The rows, most recently updated first. */
  rows: Array<InboxRow>;
  /** How many the hosts say there are (the rows may stop short of it for a very long section). */
  total: number;
};

/** Result of [`Get`] and [`Refresh`], and the event of [`Changes`]. */
export type InboxSnapshot = {
  /** Every code-host account, signed in or not. */
  accounts: Array<InboxAccount>;
  /** The sections, in [`SectionKey::ALL`] order. */
  sections: Array<InboxSection>;
};

/** `data` of the [`codes::INCOMPATIBLE_PROTOCOL`] error. */
export type IncompatibleProtocol = {
  /** The server's build id. */
  build: string;
  /** The server's protocol version. */
  protocol: ProtocolVersion;
};

/** Text shown inline that is not in the document. */
export type InlayHint = {
  /** Where. */
  at: Pos;
  /** What it shows. */
  kind?: InlayHintKind | null;
  /** The text. */
  label: string;
  /** Pad before. */
  paddingLeft?: boolean;
  /** Pad after. */
  paddingRight?: boolean;
  /** The server. */
  server: string;
  /** A tooltip. */
  tooltip?: string | null;
};

/** What an inlay hint shows. */
export type InlayHintKind = "type" | "parameter";

/** Result of [`InlayHints`]. */
export type InlayHintsResult = {
  /** The hints, merged across servers. */
  hints: Array<InlayHint>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
};

/** Params of [`Input`]. */
export type InputParams = {
  /** Bytes for the PTY, as text: typed characters, escape sequences for keys, or pasted text (already wrapped for bracketed paste). */
  data: string;
  id: TerminalId;
};

/** How [`CompletionItem::insert`] is written. */
export type InsertFormat = "plain" | "snippet";

/** Params of `mods/inspect`. */
export type InspectParams = {
  /** What to inspect. */
  source: ModSource;
};

/** How Coqo can install a missing server (#452). */
export type InstallInfo = {
  /** `npm`, `archive`, `goInstall` or `pip`. */
  method: string;
  /** The package, archive or module. */
  package: string;
  /** What it needs to run (`node`, `java >= 21`, `go`), if anything. */
  runtime?: string | null;
  /** The pinned version. */
  version: string;
};

/** What installing a server would fetch: the confirm line before the first install ("Downloads kotlin-server-271.3588.0.tar.gz (358 MB) from download.jetbrains.com"). */
export type InstallOffer = {
  /** `bytes` is an estimate. */
  approximate?: boolean;
  /** How big: exact for a download, about for npm and Go. */
  bytes?: number | null;
  /** Where it comes from: the download's URL, `registry.npmjs.org` (or the user's npm registry), or the Go module proxy. */
  from: string;
  /** `npm`, `archive`, `goInstall` or `pip`. */
  method: string;
  /** What it needs to run or install (`node >= 18`, `java >= 25`). */
  runtime?: string | null;
  /** The version Coqo pins. */
  version: string;
  /** The npm package, the file, or the Go module. */
  what: string;
};

/** Params of `update/install`. */
export type InstallParams = {
  /** The install folder the UI runs from (`…/Coqo.app`, or the bin folder). The daemon refuses if it runs from another one, so a UI never swaps an install it does not relaunch from. */
  install: string;
};

/** Params of [`Install`]. */
export type InstallParams2 = {
  /** The language whose server to install. */
  language: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of `mods/install`. */
export type InstallParams3 = {
  /** For a git source: the commit `mods/inspect` showed, 40 hex digits. That commit is installed even when the ref moved since. Without it, the ref is resolved again. */
  commit?: string | null;
  /** The consent hash the dialog showed; required with `enable`. */
  consentSha256?: string | null;
  /** Turn it on too. */
  enable?: boolean;
  /** What to install. */
  source: ModSource;
};

/** One server process for one project root. */
export type InstanceInfo = {
  /** A question for the user, answered with one click (#687): trust a Gradle wrapper that isn't an official Gradle release's. */
  ask?: Ask | null;
  /** Its log: what it wrote to stderr and the LSP messages both ways (absolute path), when it has one (#516). */
  log?: string | null;
  /** The last crash or error, if any. */
  message?: string | null;
  /** What the server itself says is keeping it from working, in its own words (the IntelliJ server without an active license, #460), with what the user can do about it. */
  notice?: string | null;
  /** Its process id, while running. */
  pid?: number | null;
  /** Work in progress. */
  progress?: Array<Progress>;
  /** Restarts after crashes so far. */
  restarts: number;
  /** The project root it serves (absolute; the workspace root or a folder in it with the server's root marker). */
  root: string;
  /** Its resident memory (with its children), while running. */
  rssBytes?: number | null;
  /** Starting or loading the project, it has said nothing for a while: it may be stuck (#516). */
  stalled?: boolean;
  /** Its state. */
  state: ServerState;
};

/** Params of `secrets/delete`. */
export type KeyParams = {
  /** The key, `<namespace>:<name>`. */
  key: string;
};

/** Whether a key is set. */
export type KeyStatus = {
  /** The key. */
  key: string;
  /** Whether it has a value. */
  set: boolean;
};

/** One language of the bolt. */
export type LanguageInfo = {
  /** A question its server asks, answered with one click on the row ([`Answer`]): trust a Gradle wrapper (#687). */
  ask?: Ask | null;
  /** About how much memory it takes when on: the most it took in this workspace before, else a typical figure. */
  estimateBytes?: number | null;
  /** The copy of its server that would run has expired and doesn't run (#817: the user's `lsp.<id>.command` names it, or Coqo's own did): the row says "expired", and `message` what to do. */
  expired?: boolean;
  /** File extensions it covers, without the dot (`kt`, `kts`). */
  extensions: Array<string>;
  /** Files of the language in the workspace (0 when it is on without any). */
  files: number;
  /** Its key (`kotlin`): the server's first language id. */
  id: string;
  /** How Coqo could install its server, when it is missing. */
  install?: InstallInfo | null;
  /** Its server's log (absolute path; stderr and the LSP messages), while it has one (#516). */
  log?: string | null;
  /** The last error (a crash, a failed install), if any. */
  message?: string | null;
  /** Its name (`Kotlin`). */
  name: string;
  /** What the user must bring when its server is missing and Coqo will not install it (JetBrains' IntelliJ server: the user's own install and license, #460). Never offered for install. */
  needs?: Needs | null;
  /** Which copy of its server runs and why another was skipped, for the tooltip; not a problem (#817): "Your kotlin-lsp at <path> has expired; using Coqo's." */
  note?: string | null;
  /** The user wants it on. */
  on: boolean;
  /** Work in progress (importing, indexing). */
  progress?: Progress | null;
  /** Resident memory of its processes now, while running. */
  rssBytes?: number | null;
  /** The server that runs for it (`kotlin-lsp`). */
  server: string;
  /** Its short name for the bolt (`kotlin-lsp`, `jdtls`). */
  serverLabel: string;
  /** Where `on` comes from. */
  source: OnSource;
  /** Starting or loading the project, its server has said nothing for a while: it may be stuck (#516). `message` says so. */
  stalled?: boolean;
  /** What it is doing. */
  state: LanguageState;
  /** Running only because an agent's tool woke it; it sleeps again after the agents' idle time. */
  wokenByAgent: boolean;
};

/** Per language at the map's centre: its server, and where its links came from. */
export type LanguageSource = {
  /** The language id (`rust`, `typescript`). */
  language: string;
  /** A ready server didn't answer every question before the deadline. */
  partial?: boolean;
  server: ServerReadiness;
  used: LinksFrom;
};

/** What a language's server is doing. */
export type LanguageState = "sleeping" | "starting" | "indexing" | "ready" | "failed" | "missing" | "installing";

/** An event of [`Changes`]: something about the workspace's languages changed; list them again. */
export type LanguagesChanged = {
  /** The language that changed, when it is one. */
  language?: string | null;
};

/** Params of the [`Lifecycle`] topic. */
export type LifecycleParams = Record<string, unknown>;

/** The file's line-ending convention, detected from its first line break.  The buffer text keeps line breaks exactly as they are on disk (mixed files round-trip unchanged); this tells the editor which break to insert. */
export type LineEnding = "lf" | "crlf";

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

/** A planned or removed call. */
export type LinkDraft = {
  /** The caller: always a box of the change (`{ "box": "b1" }`). A planned link from a box with steps is named by one of its steps (`call`). */
  from: EndDraft;
  /** Unique across the skeleton: `l1`. */
  id: string;
  /** `planned` (the change adds it) or `removed` (it goes away). */
  kind: LinkKind;
  /** The callee: a box, or an existing symbol. */
  to: EndDraft;
};

/** A call the change adds or takes away. */
export type LinkKind = "planned" | "removed";

/** Where a link of a change map comes from (#1264). */
export type LinkSource = "index" | "server" | "both";

/** What a map's links of one language came from. */
export type LinksFrom = "index" | "indexAndServer";

/** Result of [`ListDir`]. */
export type ListDirResult = {
  /** Entries: directories first, then files, each sorted by name. */
  entries: Array<DirEntry>;
};

/** Params of [`List`] and the [`Changes`] topic. */
export type ListParams = {
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`List`] and [`Changes`]. */
export type ListParams2 = {
  /** The workspace whose projects are looked in: a server a project brings (`node_modules/.bin/vtsls`) is in use there (#487). `None`: none is. */
  workspace?: WorkspaceId | null;
};

/** Params of [`List`]. */
export type ListParams3 = {
  /** Answered and dismissed ones too (most recent first, up to 200). */
  includeClosed?: boolean;
  /** …and this file (`/`-separated, relative to `root`; in any root if `root` is omitted). */
  path?: string | null;
  /** Only questions with an anchor in this root… */
  root?: RootId | null;
  /** Only this session's. */
  session?: SessionId | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`List`]. */
export type ListParams4 = {
  /** Only this workspace's alerts. */
  workspace?: WorkspaceId | null;
};

/** Params of [`List`]. */
export type ListParams5 = {
  /** Only this session's. */
  session?: SessionId | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`List`]. */
export type ListParams6 = {
  /** Only threads started in this diff. */
  diff?: string | null;
  /** …and this file (`/`-separated, relative to `root`; in any root if `root` is omitted). */
  path?: string | null;
  /** Only threads in this root… */
  root?: RootId | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of `codehosts/list` and `codehosts/changes`. */
export type ListParams7 = Record<string, unknown>;

/** Params of `mods/list` and `mods/changes`. */
export type ListParams8 = Record<string, unknown>;

/** Result of [`List`]: a snapshot of every known workspace. */
export type ListResult = {
  /** The event-log `seq` this snapshot reflects. Subscribe to [`Events`] with `since` set to it to get every later change. */
  seq: number;
  /** Every known workspace, most recently opened first. */
  workspaces: Array<WorkspaceInfo>;
};

/** Result of [`List`]. */
export type ListResult2 = {
  /** Minutes an agent-woken server stays up after the agents' last call (`intellisense.agent_idle_minutes`). */
  agentIdleMinutes: number;
  /** Agents' language tools may wake a sleeping server (`intellisense.agents_wake`). */
  agentsWake: boolean;
  /** The file index was still being built: more languages may come. */
  indexing: boolean;
  /** The languages found in the workspace (by its files' extensions), and any language that is on or awake without files, in the registry's order. */
  languages: Array<LanguageInfo>;
};

/** Result of [`List`]. */
export type ListResult3 = {
  /** Every server Coqo knows, in registry order. */
  servers: Array<ManagedServer>;
};

/** Params of `sessions/list`. */
export type ListSessionsParams = {
  /** Include closed sessions. */
  includeClosed?: boolean;
  /** Only this workspace's sessions. */
  workspace?: string | null;
};

/** Where a row's repository is checked out. */
export type LocalMatch = {
  /** The workspaces with a clone (a remote of the repository), the main worktree's first. */
  projects: Array<LocalProject>;
  /** A worktree on the head branch, if one exists. */
  worktree?: LocalWorktree | null;
};

/** A workspace root with a clone of the row's repository. */
export type LocalProject = {
  /** Its root in the repository. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A local folder source. */
export type LocalSource = {
  /** The folder with `coqo-mod.toml`, absolute. */
  path: string;
};

/** Where a change request's worktree stands. */
export type LocalState = {
  kind: "none";
} | {
  kind: "ready";
  /** Its folder. */
  path: string;
} | {
  /** The change's head as the inbox last polled it. */
  headSha: string;
  kind: "behind";
  /** The commit the worktree is at. */
  localSha: string;
  /** Its folder. */
  path: string;
} | {
  kind: "dirty";
  /** Its folder. */
  path: string;
};

/** A worktree of a clone, on the row's head branch. */
export type LocalWorktree = {
  /** Its branch: the change request's head branch (`pr/<number>-<slug>` for the one Coqo made for it). */
  branch: string;
  /** Its folder, absolute. */
  path: string;
  /** Where the worktree Coqo made for this change request stands (`prs/checkout`); absent for one made outside Coqo. */
  state?: LocalState | null;
  /** The workspace open on it; absent for a worktree made outside Coqo that is not a workspace yet (open it with `workspace/open`). */
  workspace?: WorkspaceId | null;
};

/** A place a server pointed at. */
export type Location = {
  /** The span at the request's position the result is for (the word under the cursor), when the server gave one. */
  origin?: TextRange | null;
  /** The whole range (a definition's full extent, a reference's word). */
  range: TextRange;
  /** The part to select and reveal (a definition's name), when the server gave one. */
  selection?: TextRange | null;
  /** The id of the server that answered. */
  server: string;
  /** Where. */
  target: Target2;
  /** The server's URI for it, verbatim (for [`VirtualDocument`] and for stitching results of several servers). */
  uri: string;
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

/** One event of [`Events`]. */
export type LspEvent = {
  /** Why (the crash, the missing command), if anything. */
  message?: string | null;
  /** Restarts so far. */
  restarts: number;
  /** The project root. */
  root: string;
  /** The server. */
  server: string;
  /** The new state. */
  state: ServerState;
  type: "state";
} | {
  /** It ended. */
  done: boolean;
  /** The work. */
  progress: Progress;
  /** The project root. */
  root: string;
  /** The server. */
  server: string;
  type: "progress";
} | {
  /** How loud. */
  level: MessageLevel;
  /** The project root. */
  root: string;
  /** The server. */
  server: string;
  /** The text. */
  text: string;
  type: "message";
} | FileDiagnostics & {
  type: "diagnostics";
};

/** One server of the Language servers page. */
export type ManagedServer = {
  /** Why Coqo can't install it here (no Node, Java too old, no download for this platform). */
  blocked?: string | null;
  /** Why the last install failed. */
  error?: string | null;
  /** The server's id (`kotlin-lsp`). */
  id: string;
  /** What runs it now; `None`: not installed. */
  inUse?: InUse | null;
  /** Coqo's installs of it, oldest first. */
  installed?: Array<string>;
  /** An install running, with its progress. */
  installing?: Progress | null;
  /** The languages it serves. */
  languages: Array<string>;
  /** Its name. */
  name: string;
  /** What the user must bring, for a server Coqo never installs (JetBrains' IntelliJ server). */
  needs?: Needs | null;
  /** Which copy runs and why another was skipped, or that the one in use has expired (#817): "Your kotlin-lsp at <path> has expired; using Coqo's." */
  note?: string | null;
  /** What an install fetches. */
  offer?: InstallOffer | null;
  /** The version this Coqo pins, when it can install it at all. */
  pinned?: string | null;
  /** The other version kept, to roll back to. */
  previous?: string | null;
  /** Where it was looked for, when it is missing and Coqo never installs it (#515). */
  tried?: Array<string>;
  /** The pinned version, when Coqo's install in use is another (a newer Coqo pins a newer one): offer Update. */
  update?: string | null;
};

/** One box of a stored map. */
export type MapBox = {
  /** Its steps or parts. */
  body?: Body;
  /** `add` (new), `modify` or `remove`. */
  change: BoxChange;
  /** What it reads and writes. */
  data?: DataDraft | null;
  /** What can go wrong. */
  failures?: Array<Failure>;
  /** Unique across the skeleton (with link and decision ids). */
  id: string;
  /** A new type's members. */
  members?: Array<Member>;
  /** One line: what changes in it, or what it is for. */
  note: string;
  /** An existing symbol, or a new one. */
  origin: BoxOrigin;
  /** The signature the change gives it: a new box's, or a touched box's new one; absent when a touched box keeps today's (`origin.existing.symbol.signature`). */
  signature?: string | null;
  /** Why the index could not check it (its file's language is not mapped): no computed links. Absent when checked. */
  unchecked?: string | null;
};

/** Params of [`MarkRead`]. */
export type MarkReadParams = {
  /** These alerts. */
  ids?: Array<AlertId>;
  /** And every unread alert of this agent session (its chat is on screen). */
  session?: SessionId | null;
};

/** Params of [`MarkRead`]. */
export type MarkReadParams2 = {
  /** The change request the user opened. */
  id: ChangeRef;
};

/** Documentation text. */
export type Markup = {
  /** The format. */
  kind: MarkupKind;
  /** The text. */
  value: string;
};

/** How [`Markup::value`] is written. */
export type MarkupKind = "plaintext" | "markdown";

/** Where a match is: its line and character columns, as [`SearchMatch`] gives them. */
export type MatchAt = {
  /** 0-based end character (exclusive). */
  end: number;
  /** 0-based line. */
  line: number;
  /** 0-based start character. */
  start: number;
};

/** One of an agent's MCP servers, as its provider reports it. */
export type McpServerRow = {
  /** What the user can do with it, such as sign in or reconnect. */
  actions?: Array<ProviderAction>;
  /** A further line from the provider, such as where the server runs or in how many open chats it is down. */
  detail?: string | null;
  /** Why it failed, in the agent's words. */
  error?: string | null;
  /** Stable id within the provider: the `target` of its daemon actions. */
  id: string;
  /** The server's name, as the agent shows it. */
  name: string;
  /** Where it is configured, a label from the provider (such as `user` or `project`). */
  source: string;
  /** Its state. */
  state: McpServerState;
};

/** An MCP server's state, mapped by the provider from the agent's own. */
export type McpServerState = {
  kind: "connected";
} | {
  kind: "failed";
} | {
  kind: "needs_sign_in";
} | {
  kind: "connecting";
} | {
  kind: "disabled";
} | {
  kind: "pending_approval";
} | {
  kind: "other";
  /** The agent's words. */
  text: string;
};

/** An MCP server's tool, such as `coqo-editor`'s `start_agent`. */
export type McpToolRef = {
  /** The server's name, as Coqo configures it for the agent (`coqo-editor`). */
  server: string;
  /** The tool's name on that server (`start_agent`). */
  tool: string;
};

/** A member of a new type: a field or a variant. */
export type Member = {
  /** Its name: `Rejected`. */
  name: string;
  /** One line: what it is ("the policy's reason"). */
  text: string;
};

/** The memory of the daemon and its child processes (`daemon/status`). */
export type MemoryUsage = {
  /** How many processes: the daemon and its descendants. */
  processes: number;
  /** Their resident set size together, in bytes. */
  rssBytes: number;
};

/** Whether a change request merges cleanly. */
export type Mergeable = "mergeable" | "conflicting" | "unknown";

/** How loud a server's message is. */
export type MessageLevel = "error" | "warning" | "info" | "log";

/** A mod's palette command. */
export type ModCommand = {
  /** Its id in the mod. */
  id: string;
  /** A tab of the mod it opens without asking the mod. */
  tab?: string | null;
  /** Its title in the palette. */
  title: string;
};

/** What the consent dialog shows, and the hash "Turn on" sends back. */
export type ModConsent = {
  /** The consent hash of all the above (with the `api`). */
  consentSha256: string;
  /** What it asks Coqo for: permission ids (`git.read`, `workspace.write`), in the manifest's order. */
  coqo: Array<string>;
  /** Files it says it uses (declared, not enforced). */
  files?: Array<string>;
  /** The folder it runs in. */
  folder: string;
  /** Whether the user agreed to exactly this hash. */
  granted: boolean;
  /** Network hosts it says it uses (declared, not enforced). */
  network?: Array<string>;
  /** Programs it says it starts (declared, not enforced). */
  processes?: Array<string>;
  /** What runs, verbatim (the manifest's `run`). */
  run: Array<string>;
  /** Its tools for agents. */
  tools?: Array<ModTool>;
};

/** What a mod adds to Coqo. */
export type ModContributions = {
  /** Its palette commands. */
  commands?: Array<ModCommand>;
  /** Its side menu panes. */
  panes?: Array<ModPane>;
  /** Its own settings (ADR 0055, "Mod settings"), in the manifest's order. In `mods/list`, with whether each is set and its value. */
  settings?: Array<ModSetting>;
  /** Its status bar items. */
  statusItems?: Array<ModStatusItem>;
  /** Its tabs. */
  tabs?: Array<ModTab>;
};

/** What an update adds to Coqo and takes away (no consent needed). */
export type ModContributionsDiff = {
  /** Tabs, panes, commands and status items the new manifest adds. */
  added?: ModContributions;
  /** Those it no longer has. */
  removed?: ModContributions;
};

/** An installed mod. */
export type ModInfo = {
  /** Who made it. */
  authors?: Array<string>;
  /** What it runs and asks for, for the consent dialog; none when the manifest has errors. */
  consent?: ModConsent | null;
  /** What it adds to Coqo. */
  contributions?: ModContributions;
  /** One line about it. */
  description?: string | null;
  /** Its `https` home page. */
  homepage?: string | null;
  /** Its id, `acme.deploys`. */
  id: string;
  /** Why, for `failed` and `crashed` (the reason, the last stderr lines) and `needs_consent`. */
  message?: string | null;
  /** Its name; the id when the manifest can't be read. */
  name: string;
  /** The commit it is pinned to; none for a local folder. */
  pin?: ModPin | null;
  /** The pin before the last update, which `mods/rollback` goes back to; `committedAt` is empty when the lock doesn't say. */
  previous?: ModPin | null;
  /** Its manifest's problems: errors (it is `failed`) and warnings. */
  problems?: Array<ModProblem>;
  /** Its process was started by an agent's `mod_restart`, so it runs without its secrets (secret settings, its own keychain entries) until the user starts it (#1019). */
  secretsWithheld?: boolean;
  /** Where it comes from. For git, `ref` is the branch or tag it tracks. */
  source: ModSource;
  /** Its state. */
  state: ModState;
  /** What the last upstream check found; none for a local folder, and until one ran. */
  upstream?: ModUpstream | null;
  /** Its version, as the manifest says; empty when it can't be read. */
  version: string;
};

/** Data a removed mod left under the id a plan installs, and whether the install keeps it: only for the source it came from (#1018). */
export type ModKeptData = {
  /** The source that left it: a repository (`github.com/acme/coqo-jira`) or a folder; none when Coqo didn't record it (a removal before #1018). */
  from?: string | null;
  /** `true`: the same source, which gets its data back. `false`: the data is deleted before the install. */
  same: boolean;
};

/** Items of a list added and removed. */
export type ModListDiff = {
  /** In the new manifest only. */
  added?: Array<string>;
  /** In the current manifest only. */
  removed?: Array<string>;
};

/** One line of a mod's log (`mods/log`). */
export type ModLogLine = {
  /** The line was longer than 8 KiB and was cut. */
  cut?: boolean;
  /** Its level: a `log` notification's, or Coqo's own. None for stderr and stdout. */
  level?: LogLevel | null;
  /** Where it came from. */
  source: ModLogSource;
  /** The text, at most 8 KiB. */
  text: string;
  /** When, in milliseconds since the Unix epoch. */
  timeMs: number;
};

/** Where a [`ModLogLine`] came from. */
export type ModLogSource = "coqo" | "stderr" | "stdout" | "mod";

/** A mod's side menu pane. */
export type ModPane = {
  /** An icon name. */
  icon?: string | null;
  /** Its id in the mod. */
  id: string;
  /** 0–899; the UI registers it at `100 + order`. */
  order: number;
  /** Its title. */
  title: string;
};

/** Permissions added and removed by an update. */
export type ModPermissionsDiff = {
  /** What it asks Coqo for (permission ids). */
  coqo?: ModListDiff;
  /** Files it says it uses. */
  files?: ModListDiff;
  /** Network hosts it says it uses. */
  network?: ModListDiff;
  /** Programs it says it starts. */
  processes?: ModListDiff;
};

/** A git mod's pin. */
export type ModPin = {
  /** The commit, 40 hex digits. */
  commit: string;
  /** When it was made (RFC 3339). */
  committedAt: string;
  /** Its message's first line; given by `mods/inspect`. */
  subject?: string | null;
};

/** Result of `mods/inspect`: what installing would do. */
export type ModPlan = {
  /** Who made it. */
  authors?: Array<string>;
  /** What it runs and asks for, and the hash to install it with; none when the manifest has errors. */
  consent?: ModConsent | null;
  /** What it adds. */
  contributions?: ModContributions;
  /** One line about it. */
  description?: string | null;
  /** Its home page. */
  homepage?: string | null;
  /** The manifest's id, when it has a valid one. */
  id?: string | null;
  /** Whether a mod with this id is installed already (installing would fail with [`MOD_EXISTS`](super::codes::MOD_EXISTS)). */
  installed: boolean;
  /** Data a removed mod with this id left (its settings, keychain entries and `mod-data`), and what installing does with it (#1018); none when there is none. */
  keptData?: ModKeptData | null;
  /** The manifest's name, when it has no errors. */
  name?: string | null;
  /** The commit a git source resolved to; none for a local folder. */
  pin?: ModPin | null;
  /** The manifest's problems. With an error, it can't be installed. */
  problems?: Array<ModProblem>;
  /** The source, as resolved (a local path made absolute and canonical). */
  source: ModSource;
  /** The manifest's version, when it has no errors. */
  version?: string | null;
};

/** A problem with a mod's manifest. */
export type ModProblem = {
  /** Where, as the manifest spells it: `id`, `tabs[1].title`; empty for the whole file. */
  field: string;
  /** What is wrong, for people. */
  message: string;
  /** How bad. */
  severity: ProblemSeverity;
};

/** `data` of a [`MOD_INVALID`](super::codes::MOD_INVALID) error about a manifest: every problem. */
export type ModProblems = {
  /** Every problem, errors and warnings. */
  problems: Array<ModProblem>;
};

/** A proposed edit. */
export type ModProposal = {
  /** Its files, in the mod's order. */
  files: Array<ProposalFile>;
  /** Its id. */
  id: ProposalId;
  /** The proposing mod's id. */
  mod: string;
  /** The mod's name, as the daemon knows it (its id otherwise). */
  modName: string;
  /** Where it is. */
  status: ProposalStatus;
  /** What it does, one line, in the mod's words. */
  title: string;
  /** The workspace of its files. */
  workspace: WorkspaceId;
};

/** Params of `mods/proposals`' event. */
export type ModProposals = {
  /** The open proposals, oldest first. */
  proposals: Array<ModProposal>;
};

/** The command a mod runs, before and after. */
export type ModRunChange = {
  /** What it runs now. */
  from: Array<string>;
  /** What it would run. */
  to: Array<string>;
};

/** One repository of `mods/search`. */
export type ModSearchHit = {
  /** Whether it is archived. */
  archived: boolean;
  /** Its default branch. */
  defaultBranch: string;
  /** Its description. */
  description?: string | null;
  /** `owner/name`. */
  fullName: string;
  /** Its page on GitHub. */
  htmlUrl: string;
  /** The installed mod that comes from this repository, when one does. */
  installed?: ModSearchInstalled | null;
  /** When it was last pushed to (RFC 3339). */
  pushedAt?: string | null;
  /** Its stars. */
  stars: number;
};

/** An installed mod a search result is the source of. */
export type ModSearchInstalled = {
  /** The commit it is pinned to. */
  commit: string;
  /** The mod's id. */
  id: string;
};

/** When GitHub's search limit lifts. */
export type ModSearchRateLimited = {
  /** Milliseconds since the Unix epoch. */
  resetAt: number;
};

/** Result of `mods/search`. Rate limits are an answer, not an error. */
export type ModSearchResults = {
  /** Whether the search used a signed-in GitHub account (else it was anonymous, with a smaller limit). */
  authenticated: boolean;
  /** GitHub's search limit was reached. */
  rateLimited?: ModSearchRateLimited | null;
  /** The page's repositories, most stars first. Empty when rate limited. */
  results: Array<ModSearchHit>;
  /** How many repositories match in all (GitHub lists the first 1,000). */
  total: number;
};

/** One of a mod's settings, as its manifest declares it, and in `mods/list` its state. A secret's value is never here. */
export type ModSetting = {
  /** Its value when the user set none. */
  default?: unknown;
  /** One line about it. */
  description?: string | null;
  /** A `string`'s value must be an `https` URL. */
  https?: boolean;
  /** A `number` must be whole. */
  integer?: boolean;
  /** Its key in the mod (`host`). */
  key: string;
  /** A `number`'s highest value. */
  max?: number | null;
  /** A `number`'s lowest value. */
  min?: number | null;
  /** `mods/list` only: it is required and has no value, so the mod's card says "Needs setup". */
  missing?: boolean;
  /** A `select`'s choices. */
  options?: Array<string>;
  /** A `string`'s whole value must match this regular expression. */
  pattern?: string | null;
  /** Shown in an empty field. */
  placeholder?: string | null;
  /** The mod needs a value. */
  required?: boolean;
  /** `mods/list` only: the user set it (a secret: it is in the keychain). */
  set?: boolean;
  /** Its title. */
  title: string;
  /** What it holds. */
  type: ModSettingType;
  /** `mods/list` only: the user's value of a setting that isn't a secret. */
  value?: unknown;
};

/** What kind of value a mod's setting holds. */
export type ModSettingType = "string" | "secret" | "boolean" | "number" | "select";

/** Where a mod comes from: `{ "git": { url, ref?, subdir? } }` or `{ "local": { path } }`. */
export type ModSource = {
  git: GitSource;
} | {
  local: LocalSource;
};

/** A mod's state (ADR 0055, "The mod model in coqod"). */
export type ModState = "off" | "starting" | "running" | "stopped" | "crashed" | "failed" | "needs_consent";

/** What one status item shows, as its mod last set it. */
export type ModStatusContent = {
  /** An icon name (coqo-ui's `Icon`, kebab-case). */
  icon?: string | null;
  /** The item's id in its manifest. */
  item: string;
  /** The mod's id. */
  mod: string;
  /** What a click does: an action of the view tree's, read by the UI. */
  onClick?: ViewAction | null;
  /** One line, 1 to 60 characters; empty only for a workspace's "hidden". */
  text: string;
  /** Its colour. */
  tone?: Tone | null;
  /** Details shown on hover. */
  tooltip?: string | null;
  /** Set: for this workspace's windows only, and it wins there over the item's global value. An empty `text` then means "hidden in this workspace" (a global value exists, or may later). Unset: global. */
  workspace?: string | null;
};

/** A mod's status bar item. */
export type ModStatusItem = {
  /** Its id in the mod. */
  id: string;
  /** 0–899; the UI registers it at `100 + order`. */
  order: number;
  /** Which end of the status bar. */
  side: StatusSide;
};

/** An event of `mods/statusItems`: every status item that shows something. */
export type ModStatusItems = {
  /** By mod, then item. */
  items: Array<ModStatusContent>;
};

/** A mod's tab. */
export type ModTab = {
  /** An icon name (coqo-ui's `Icon`, kebab-case). */
  icon?: string | null;
  /** Its id in the mod. */
  id: string;
  /** Its title. */
  title: string;
};

/** A tool for agents. */
export type ModTool = {
  /** What it does, for agents and for the consent dialog. */
  description: string;
  /** Its input's JSON Schema. */
  inputSchema: unknown;
  /** Its name in the mod (`recent_deploys`). */
  name: string;
};

/** Tools for agents added, removed and changed by an update. */
export type ModToolsDiff = {
  /** New tools. */
  added?: Array<ModTool>;
  /** Tools whose description or input schema changed, as they would be. */
  changed?: Array<ModTool>;
  /** Tools it drops. */
  removed?: Array<ModTool>;
};

/** Result of `mods/updatePlan`: what an update (or a roll back) changes. */
export type ModUpdatePlan = {
  /** Commits from `from` to `to` (in the mod's folder when it has one); none when `to` doesn't contain `from` (a roll back, history rewritten). */
  commits?: number | null;
  /** The host's compare page from `from` to `to`, when the host's kind is known. */
  compareUrl?: string | null;
  /** The new manifest's consent content and hash, for the dialog; none when it has errors. */
  consent?: ModConsent | null;
  /** Tabs, panes, commands and status items added and removed. */
  contributionsDiff?: ModContributionsDiff;
  /** The pin it has. */
  from: ModPin;
  /** The mod. */
  id: string;
  /** The new manifest's name; none when it has errors. */
  name?: string | null;
  /** What it runs or may do (the consent hash) differs from what the user agreed to: `mods/update` needs `consent.consentSha256`. False for a mod the user never agreed to (it is off; turning it on asks). */
  needsConsent: boolean;
  /** Permissions added and removed. */
  permissionsDiff?: ModPermissionsDiff;
  /** The new manifest's problems. With an error, the update is refused. */
  problems?: Array<ModProblem>;
  /** `a1b2c3d..9f8e7d6`, for a host without a compare page. */
  range?: string | null;
  /** Whether github.com still names the repository it was installed from. */
  repositoryCheck: RepositoryCheck;
  /** This is the plan of `mods/rollback`: `to` is the previous pin. */
  rollback?: boolean;
  /** The command it runs, when it changed. */
  runChanged?: ModRunChange | null;
  /** The commit it would be pinned to, with its date and subject. */
  to: ModPin;
  /** Tools for agents added, removed and changed. */
  toolsDiff?: ModToolsDiff;
  /** The branch or tag it would track: a newer tag replaces the one it tracked. */
  track: string;
  /** The version the manifest says now. */
  versionFrom: string;
  /** The version the new manifest says; none when it has errors. */
  versionTo?: string | null;
  /** Things to look at first: the installed tag moved, history rewritten, the repository couldn't be checked, a step back. */
  warnings?: Array<string>;
};

/** What the upstream check found about a git mod's pin (#932). */
export type ModUpstream = {
  /** Commits from the pin to `head` (in the mod's folder when it has one); none when `head` doesn't contain the pin, or on a problem. */
  behind?: number | null;
  /** When it was checked (RFC 3339). */
  checkedAt: string;
  /** The host's page for the change from the pin to `head`, when the host's kind is known (GitHub, GitLab, Gitea and Forgejo). */
  compareUrl?: string | null;
  /** The commit an update would move the pin to: the branch's head, or the highest newer tag's. None when the repository wasn't reached. */
  head?: string | null;
  /** When `head` was committed (RFC 3339). */
  headDate?: string | null;
  /** The highest SemVer tag, when a tag is tracked and a higher one exists. */
  latestTag?: string | null;
  /** The commit the pin was at when this was found; `head` and `behind` are relative to it. */
  pin: string;
  /** Why the check couldn't finish (offline, sign-in, the ref is gone). Never a state of the mod. */
  problem?: string | null;
  /** `a1b2c3d..9f8e7d6`: the pin and `head`, shown with a copy button when there is no `compareUrl`. */
  range?: string | null;
  /** The branch or tag the mod tracks (`main`, `v1.0.0`). */
  track: string;
  /** Something to look at: the pin is no longer in the branch, or the installed tag now points at another commit. */
  warning?: string | null;
};

/** Terminal modes that change how a client encodes input. */
export type Modes = {
  /** The alternate screen is active (full-screen programs such as `top`); it has no scrollback, so a client turns wheel scrolling into arrow keys. */
  altScreen?: boolean;
  /** DECCKM: arrow keys send `ESC O A` instead of `ESC [ A`. */
  appCursor?: boolean;
  /** DECKPAM: application keypad. */
  appKeypad?: boolean;
  /** Wrap pasted text in `ESC [200~` … `ESC [201~`. */
  bracketedPaste?: boolean;
  /** The program asked for mouse reports. */
  mouse?: boolean;
};

/** One event of `mods/changes`. */
export type ModsChanged = {
  /** Goes up with each change. */
  generation: number;
};

/** Result of `mods/list`. */
export type ModsList = {
  /** Set when the lock (`installed.toml`) can't be read or doesn't parse: what is wrong with it. No mod starts, and nothing can be installed or changed, until it is fixed by hand or deleted. */
  lockProblem?: string | null;
  /** Every installed mod, in install order. Empty while the lock is broken. */
  mods: Array<ModInfo>;
};

/** Params of [`Move`]. */
export type MoveParams = {
  /** The configuration's name. */
  config: string;
  /** Where it goes. */
  to: RunSource;
  workspace: WorkspaceId;
};

/** Result of the go-to routes and [`References`]. */
export type NavResult = {
  /** Every location, merged across servers, without duplicates. */
  locations: Array<Location>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The buffer revision the request's position was read at. */
  rev: number;
};

/** What a navigation request outside the workspace asks for ([`NavigateOutside`]). */
export type NavWhat = "definition" | "declaration" | "typeDefinition" | "implementation" | "references";

/** A server the user brings themselves: what to say, and where its docs are. */
export type Needs = {
  /** "Needs JetBrains' IntelliJ server (your license)". */
  label: string;
  /** Its own docs. */
  url: string;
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

/** A symbol the change adds. */
export type NewBoxDraft = {
  /** The type or module it goes in, dotted (`RefundService`); absent for a top-level symbol. */
  container?: string | null;
  /** What it is. */
  kind: NewKind;
  /** Its own name: `refundPartial`. Not the name of a symbol already in that container (file, class or module): to change that one, use `touches`. */
  name: string;
  /** The file it goes in (it may not exist yet), relative to the root or absolute inside the workspace. */
  path: string;
  /** Root id from `editor_context`. Default: the first root. */
  root?: RootId | null;
  /** Accepted here too as the box's `signature` (its place is on the box); if both are given they must be the same. */
  signature?: string | null;
};

/** What a new box is. */
export type NewKind = "function" | "method" | "type" | "field" | "constant" | "module";

/** An option as the agent offers it; the daemon numbers them. */
export type NewOption = {
  /** More detail, if any. */
  description?: string | null;
  /** The button text. */
  label: string;
};

/** The chat message a note was made from (#345, ADR 0030): findings an agent wrote as text (`file:line - issue`), pinned by the UI as notes that link back to the message. Only the UI sets it; the message is of the note's `session`. */
export type NoteOrigin = {
  /** How its text words the finding. */
  level?: FindingLevel;
  /** The message: the seq of its first `sessions/updates` chunk. */
  message: number;
};

/** Why the updater is off. */
export type OffReason = "setting" | "devBuild" | "noReleaseKey" | "unsupported";

/** Why a language is on or off. */
export type OnSource = "default" | "user" | "repository" | "workspace";

/** Params of `sessions/openInTerminal`. */
export type OpenInTerminalParams = {
  /** The session. */
  session: SessionId;
  /** The terminal's size, if the client knows the tab's. */
  size?: TermSize | null;
};

/** Params of [`Open`]. Give exactly one of `path` and `id`. */
export type OpenParams = {
  /** Reopen a known workspace. */
  id?: WorkspaceId | null;
  /** Name for a newly created workspace (default: the folder name). */
  name?: string | null;
  /** Open the workspace for this folder, creating it if needed. A workspace whose first root is this folder (after canonicalising the path) is reused, so opening the same folder twice is idempotent. */
  path?: string | null;
};

/** Params of [`Open`]. */
export type OpenParams2 = {
  /** `/`-separated path of a file relative to the root. */
  path: string;
  /** Reuse this replica id (when reopening after a reconnect or a resume gap), so the daemon reports which of its changes it already has. */
  replica?: ReplicaId | null;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Open`]: a snapshot of the buffer. */
export type OpenResult = {
  /** The buffer. The same file opened twice (from two windows, or through a symlink) is the same buffer. */
  buffer: BufferId;
  /** Whether the text differs from the file on disk. */
  dirty: boolean;
  /** Encoding on disk. */
  encoding: TextEncoding;
  /** The highest `client_seq` of `replica` the daemon has committed (0 if none): a pending change with a seq at or below it is already in `text`. */
  lastSeq: number;
  /** Line-ending convention. */
  lineEnding: LineEnding;
  /** This replica's id: the one asked for, or a new one. */
  replica: ReplicaId;
  /** The revision `text` reflects. Subscribe to [`Changes`] with `since` set to it. */
  rev: number;
  /** Revision of the last save or reload from disk. */
  savedRev: number;
  /** The buffer text, including unsaved edits. */
  text: string;
};

/** Who made a change, with an id whose meaning depends on the kind. */
export type Origin = {
  /** The source's id, if it has one. */
  id?: string | null;
  /** What kind of source. */
  kind: OriginKind;
};

/** Who made a change. */
export type OriginKind = "client" | "agent" | "disk" | "format" | "revert" | "save" | "replace" | "mod";

/** A symbol and the symbols inside it. */
export type OutlineItem = {
  /** The symbols directly inside it, in document order. */
  children?: Array<OutlineItem>;
  /** Last line (0-based, inclusive). */
  endLine: number;
  /** What it is. */
  kind: SymbolKind;
  /** The name. */
  name: string;
  /** The name. */
  nameRange: ByteRange;
  /** The whole definition. */
  range: ByteRange;
  /** First line (0-based). */
  startLine: number;
};

/** Result of [`Outline`]. */
export type OutlineResult = {
  /** The top-level symbols. */
  items: Array<OutlineItem>;
  /** The language id, or `null` for plain text. */
  language?: string | null;
  /** The revision the outline describes. */
  rev: number;
};

/** Params of [`NavigateOutside`]: a position in a document a jump opened read-only, outside the workspace. */
export type OutsideAtParams = {
  /** The position. */
  at: Pos;
  /** The server that showed the document ([`Location::server`]): it is the one asked. */
  server: string;
  /** The document ([`Location::uri`]): a `file://` URI outside the workspace (a JDK's or a toolchain's sources), or a server's own (`jdt://`). */
  uri: string;
  /** What to look for. */
  what: NavWhat;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A named group of steps. */
export type Part = {
  /** Unique within its box. */
  id: string;
  /** Its steps. */
  steps: Array<Step2>;
  /** One line. */
  summary: string;
  /** Its name. */
  title: string;
};

/** A named group of at most seven steps. */
export type PartDraft = {
  /** Unique within its box (with its steps and failures). */
  id: string;
  /** Its steps: 1 to 7. */
  steps: Array<StepDraft2>;
  /** One line: what it does. */
  summary: string;
  /** Its name: "Check the request". */
  title: string;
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

/** A comment of the pending review, with what it is about. */
export type PendingComment = {
  /** The code the thread is about, resolved now. */
  anchor: ThreadAnchor;
  /** The comment. */
  comment: Comment;
  /** The diff the thread was started in. */
  diff?: string | null;
  /** Its thread. */
  thread: ThreadId;
};

/** Result of [`Pending`]. */
export type PendingReview = {
  /** They, by thread (oldest first), then oldest first. */
  comments: Array<PendingComment>;
  /** How many comments are pending. */
  count: number;
};

/** A device flow waiting for the user. */
export type PendingSignIn = {
  /** When the code expires, in ms since the Unix epoch. */
  expiresAtMs: number;
  /** The code to enter, `ABCD-1234`. */
  userCode: string;
  /** Where to enter it: `https://github.com/login/device`. */
  verificationUri: string;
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

/** The answer to a permission request. */
export type PermissionOutcome = {
  /** The option's id. */
  optionId: string;
  outcome: "selected";
} | {
  /** One per question answered. */
  answers: Array<QuestionAnswer>;
  outcome: "answered";
} | {
  outcome: "declined";
} | {
  outcome: "cancelled";
};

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

/** A per-workspace auto-approve (or auto-reject) rule. Rules answer a permission request before it reaches the UI; a request no rule matches is asked. A reject rule wins over an allow rule. */
export type PermissionRule = {
  /** Created, Unix milliseconds. */
  createdAt: number;
  /** Allow or reject. */
  decision: RuleDecision;
  /** Id. */
  id: PermissionRuleId;
  /** The command prefix or path glob. */
  pattern: string;
  /** The tool kind: `execute`, `edit` or `read`. */
  tool: ToolKind;
  /** The workspace it belongs to. */
  workspace: string;
};

/** Identifies a workspace permission rule. Generated by the daemon. */
export type PermissionRuleId = number;

/** What a permission rule matches.  - `execute`: `pattern` is a command prefix, word by word (`cargo test`   matches `cargo test -p shop` but not `cargo testing`). Only simple   commands match: no shell operators, redirections, substitutions,   globs or `~`, no `..`, every absolute path inside the workspace, and   never programs such as `rm`, `sudo`, `curl` or a shell. - `edit` and `read`: `pattern` is a glob over paths relative to a   workspace root (`src/**`, `docs/*.md`); every file the request touches   must be inside the workspace's roots and match. */
export type PermissionRuleSpec = {
  /** The command prefix or path glob. */
  pattern: string;
  /** The tool kind: `execute`, `edit` or `read`. */
  tool: ToolKind;
};

/** How far a [`Progress`] event is. */
export type Phase = "started" | "done" | "failed" | "updated" | "removed";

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

/** A planned or removed link, as stored. */
export type PlannedLink = {
  /** The caller. */
  from: GraphEnd;
  /** Unique across the skeleton (with box and decision ids). */
  id: string;
  /** Planned or removed. */
  kind: LinkKind;
  /** A removed link: how the graph knows the call today; absent when it doesn't ("not on the graph"). Always absent for a planned link. */
  onGraph?: EdgeConfidence | null;
  /** The callee. */
  to: GraphEnd;
};

/** One of an agent's plugins, as its provider reports it. */
export type PluginRow = {
  /** What the user can do with it, such as enable or disable it. */
  actions?: Array<ProviderAction>;
  /** A further line from the provider, such as that a change applies to new chats. */
  detail?: string | null;
  /** Whether it is on. */
  enabled: boolean;
  /** Stable id within the provider: the `target` of its daemon actions. */
  id: string;
  /** Display name. */
  name: string;
  /** Where it is installed, a label from the provider (such as `user`). */
  scope: string;
  /** What it does, in a line. */
  summary?: string | null;
};

/** A position: 0-based line, and column in UTF-8 bytes within the line. */
export type Pos = {
  /** UTF-8 byte offset within the line. */
  col: number;
  /** 0-based line. */
  line: number;
};

/** A place in a text: 0-based line and character (Unicode scalar values). */
export type Position = {
  /** 0-based character within the line. */
  character: number;
  /** 0-based line. */
  line: number;
};

/** A position in a file of a workspace. */
export type PositionParams = {
  /** The file, relative to the root. Its open buffer's text is used when it has one. */
  path: string;
  /** On (or right after) the identifier. */
  position: Position;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. It must be open. */
  workspace: WorkspaceId;
};

/** A user, bot or other account on the host. */
export type PrActor = {
  /** An app or bot account. */
  bot?: boolean;
  /** Login, e.g. `sara-l`. */
  login: string;
};

/** A check run or a commit status of the head commit. */
export type PrCheck = {
  /** Its name (`test (ubuntu-latest)`) or status context (`ci/jenkins`). */
  name: string;
  /** How it stands. */
  outcome: CheckOutcome;
  /** Branch rules require it. */
  required?: boolean;
  /** The workflow or app it belongs to. */
  suite?: string | null;
  /** Its page. */
  url?: string | null;
};

/** The head commit's checks. */
export type PrChecks = {
  /** The checks (the first page: up to 100). */
  checks: Array<PrCheck>;
  /** Combined. */
  state: ChecksState;
  /** The host has more than `checks`. */
  truncated?: boolean;
};

/** Result of [`Conversation`]. */
export type PrConversation = {
  /** Oldest first. */
  items: Array<PrTimelineItem>;
  /** The host has more than the daemon fetched ([`MAX_PAGES`] pages). */
  truncated?: boolean;
};

/** Params of [`Create`]. */
export type PrCreateParams = {
  /** The branch to merge into, on the remote (`main`). */
  base: string;
  /** The description, in markdown. */
  body?: string;
  /** The local branch the caller saw ([`PrTarget::branch`]). When given, the daemon refuses if the root is on another branch now. */
  branch?: string | null;
  /** Open it as a draft (where [`PrTarget::drafts`]). */
  draft?: boolean;
  /** The commit `HEAD` was at when the caller looked ([`PrTarget::head_sha`]). When given, the daemon refuses if it moved. */
  head_sha?: string | null;
  /** The root whose current branch it is. */
  root: RootId;
  /** Title; not blank. */
  title: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Create`]: the new change request. */
export type PrCreated = {
  /** Its id: open it with [`Get`]. */
  id: ChangeRef;
  /** The web page. */
  url: string;
};

/** A change request's header and description. */
export type PrDetails = {
  /** Lines added. */
  additions: number;
  /** Assignees' logins. */
  assignees?: Array<string>;
  /** Who opened it (absent for a deleted account). */
  author?: PrActor | null;
  /** The branch it merges into (`main`). */
  baseRef: string;
  /** The base branch's tip, as the host last saw it. */
  baseSha: string;
  /** The description, in markdown. */
  body: string;
  /** Files changed. */
  changedFiles: number;
  /** Where its repository clones from: "Clone owner/repo…" when it is not cloned (#109). */
  cloneUrls?: CloneUrls;
  /** Closed, Unix milliseconds. */
  closedAt?: number | null;
  /** Opened, Unix milliseconds. */
  createdAt: number;
  /** Lines removed. */
  deletions: number;
  /** A draft. */
  draft: boolean;
  /** The branch it merges from. */
  headRef: string;
  /** The repository the head branch is in, for one from a fork. */
  headRepo?: RepoRef | null;
  /** The head commit. */
  headSha: string;
  /** Its id. */
  id: ChangeRef;
  /** Labels. */
  labels?: Array<PrLabel>;
  /** The commit the diff is against: the merge base of the base branch and the head. `prs/file` with `side: base` reads files there. */
  mergeBase: string;
  /** Whether it merges cleanly. */
  mergeable: Mergeable;
  /** Merged, Unix milliseconds. */
  mergedAt?: number | null;
  /** The reviews' verdict, where the repository requires reviews. */
  reviewDecision?: ReviewDecision | null;
  /** Reviews still requested. */
  reviewRequests?: Array<ReviewRequest>;
  /** Open, closed or merged. */
  state: ChangeState;
  /** Title. */
  title: string;
  /** Last changed, Unix milliseconds. */
  updatedAt: number;
  /** The web page. */
  url: string;
};

/** What happened in a [`PrTimelineItem`]. */
export type PrEvent = {
  /** In markdown. */
  body: string;
  /** Last edited, Unix milliseconds. */
  editedAt?: number | null;
  /** The host's id. */
  id: string;
  kind: "comment";
  /** The web page. */
  url: string;
} | {
  /** Its summary comment (may be empty). */
  body: string;
  kind: "reviewed";
  /** Its verdict. */
  state: PrReviewState;
} | {
  /** Its message's first line. */
  headline: string;
  kind: "committed";
  /** Its sha. */
  sha: string;
} | {
  kind: "force_pushed";
} | {
  kind: "review_requested";
  /** From whom (absent when the reviewer is gone). */
  reviewer?: ReviewRequest | null;
} | {
  kind: "ready_for_review";
} | {
  kind: "converted_to_draft";
} | {
  kind: "merged";
} | {
  kind: "closed";
} | {
  kind: "reopened";
};

/** An open change request already there for a branch. */
export type PrExisting = {
  /** A draft. */
  draft: boolean;
  /** Its id. */
  id: ChangeRef;
  /** Title. */
  title: string;
  /** The web page. */
  url: string;
};

/** A file the change request changes, without its contents. */
export type PrFile = {
  /** Lines added. */
  additions: number;
  /** The host shows no line diff for it and counts no lines: a binary file. */
  binary?: boolean;
  /** Lines removed. */
  deletions: number;
  /** The path at the head. */
  path: string;
  /** The path at the base, for a rename or copy. */
  previousPath?: string | null;
  /** How it changed. */
  status: PrFileStatus;
};

/** Result of [`File`]: a file's contents at one side. */
export type PrFileContent = {
  kind: "missing";
} | {
  kind: "text";
  /** The text. */
  text: string;
} | {
  kind: "binary";
} | {
  kind: "too_large";
  /** Its size in bytes. */
  sizeBytes: number;
};

/** Params of [`File`]. */
export type PrFileParams = {
  /** Read at this commit instead of the one the daemon last remembered for the change request. A view that listed the files at one head passes it, so a later `prs/get` of a newer head can't change what a lazily loaded file shows. */
  commit?: string | null;
  /** The change request. */
  id: ChangeRef;
  /** The path on that side (a renamed file's old path at the base). */
  path: string;
  /** Which version. */
  side: PrSide;
};

/** How a file changed. */
export type PrFileStatus = "added" | "modified" | "removed" | "renamed" | "copied";

/** Result of [`Files`]. */
export type PrFiles = {
  /** The files, in the host's order (by path). */
  files: Array<PrFile>;
  /** The host lists no more than these (GitHub: 3000). */
  truncated?: boolean;
};

/** A label. */
export type PrLabel = {
  /** Colour, `rrggbb`. */
  color: string;
  /** Name. */
  name: string;
};

/** Result of [`Get`]. */
export type PrOverview = {
  /** What the host can do: the UI hides the rest. */
  capabilities: HostCapabilities;
  /** The head commit's checks; absent when the host has none (`capabilities.checks`). */
  checks?: PrChecks | null;
  /** The header and description. */
  details: PrDetails;
  /** The reviews, oldest first. */
  reviews: Array<PrReview>;
  /** The signed-in user's login on the host, once known. */
  viewer?: string | null;
};

/** Params naming one change request. */
export type PrParams = {
  /** The change request. */
  id: ChangeRef;
};

/** Params of [`Get`], [`Files`], [`Threads`] and [`Conversation`]. */
export type PrParams2 = {
  /** The change request. */
  id: ChangeRef;
};

/** A review. */
export type PrReview = {
  /** Who. */
  author?: PrActor | null;
  /** The summary comment, in markdown (may be empty). */
  body: string;
  /** The host's id. */
  id: string;
  /** Its state. */
  state: PrReviewState;
  /** Submitted, Unix milliseconds (absent while pending). */
  submittedAt?: number | null;
  /** The web page. */
  url: string;
};

/** A review's state. */
export type PrReviewState = "pending" | "commented" | "approved" | "changes_requested" | "dismissed";

/** Which version of a file. */
export type PrSide = "base" | "head";

/** Result of [`SubmitReview`]. */
export type PrSubmitted = {
  /** The review as submitted. */
  review: PrReview;
  /** The threads read again: the comments are posted now. */
  threads: PrThreads;
};

/** Where a change request from a root's current branch would go: the result of [`Target`]. */
export type PrTarget = {
  /** Commits of `HEAD` that [`base_rev`](Self::base_rev) lacks (0 without it). */
  ahead: number;
  /** The branch it merges into (`main`). */
  base: string;
  /** The base as this clone last saw it on the remote (`origin/main`); absent when the clone doesn't have it. */
  baseRev?: string | null;
  /** The local branch. */
  branch: string;
  /** The host can open it as a draft. */
  drafts: boolean;
  /** An open change request from this head into this base, if the host has one: open it rather than a second. */
  existing?: PrExisting | null;
  /** The branch's name on the remote: the change request's head. */
  head: string;
  /** The commit `HEAD` is at. */
  headSha?: string | null;
  /** The merge base of [`base_rev`](Self::base_rev) and `HEAD`: what the change request's diff is against. `git/log` with `hide: [mergeBase]` lists its commits. */
  mergeBase?: string | null;
  /** The remote has the branch at `HEAD`: [`Create`] can open it without a push first. */
  pushed: boolean;
  /** The remote it is pushed to, by name (`origin`). */
  remote: string;
  /** The commit the remote has for the branch, as last fetched or pushed; absent when it doesn't have the branch. */
  remoteSha?: string | null;
  /** The repository on the host the branch is pushed to. */
  repo: RepoRef;
};

/** Params of [`Target`]. */
export type PrTargetParams = {
  /** The branch to merge into, on the remote (`main`). Default: the remote's default branch. */
  base?: string | null;
  /** The root whose current branch it is. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Threads`]: the change request's review threads, as the unified thread model has them (`threads/*`, ADR 0022): each a [`Thread`] with [`Backend::Host`](super::threads::Backend::Host) and its [`HostThread`](super::threads::HostThread), kept in the change request's scope ([`change_scope`](super::threads::change_scope)). */
export type PrThreads = {
  /** The `threads/changes` seq the list reflects: follow the scope from it. */
  seq: number;
  /** Every thread, oldest first. */
  threads: Array<Thread>;
  /** The host has more than the daemon fetched ([`MAX_PAGES`] pages). */
  truncated?: boolean;
};

/** One entry of the conversation. */
export type PrTimelineItem = {
  /** Who (absent when unknown or deleted). */
  actor?: PrActor | null;
  /** When, Unix milliseconds. */
  at: number;
  /** What. */
  event: PrEvent;
  /** The host's id. */
  id: string;
};

/** A review's verdict, for [`SubmitReview`]. */
export type PrVerdict = "comment" | "approve" | "request_changes";

/** A change request's walkthrough, if it has one. */
export type PrWalkthrough = {
  kind: "none";
} | {
  /** The head commit it was made for. */
  headSha: string;
  /** The walkthrough (`walkthroughs/get`). */
  id: WalkthroughId;
  kind: "stored";
  /** The change request has a newer head than that. */
  outdated?: boolean;
  /** The workspace it plays in: the change request's worktree. */
  workspace: WorkspaceId;
} | {
  /** The head commit it was read at. */
  headSha: string;
  kind: "committed";
  /** The file, `.coqo/walkthroughs/<id>.json`. */
  path: string;
  /** How many steps it has. */
  steps: number;
  /** Its title. */
  title: string;
} | {
  /** The comment's web page; pass it as the `path` of [`ImportWalkthrough`]. */
  commentUrl: string;
  /** The head commit it was made for. */
  headSha: string;
  kind: "attached";
  /** The change request has a newer head than that. */
  outdated?: boolean;
  /** How many steps it has. */
  steps: number;
  /** Its title. */
  title: string;
};

/** The worktree of a change request. */
export type PrWorktree = {
  /** Its local branch, `pr/<number>-<slug>`. */
  branch: string;
  /** Its folder, absolute: under the daemon's data folder, never inside the user's repository. */
  path: string;
  /** The workspace open on it, labelled `#<number> <title>`. */
  workspace: WorkspaceId;
};

/** Result of [`PrepareTypeHierarchy`] and [`PrepareCallHierarchy`]. */
export type PrepareHierarchyResult = {
  /** The items at the position (usually one per server). */
  items: Array<HierarchyItem>;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
};

/** Result of [`PrepareRename`]. */
export type PrepareRenameResult = {
  /** The current name to start from. */
  placeholder?: string | null;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The span that would be renamed; `None` if nothing can be renamed here. */
  range?: TextRange | null;
  /** The revision. */
  rev: number;
  /** The server that would rename. */
  server?: string | null;
};

/** How bad a [`ModProblem`] is. */
export type ProblemSeverity = "error" | "warning";

/** Work a server reports as in progress. */
export type Progress = {
  /** The current step. */
  message?: string | null;
  /** 0–100, when the server knows. */
  percentage?: number | null;
  /** What (`Importing Maven projects`). */
  title: string;
  /** The server's token for it. */
  token: string;
};

/** The event of [`Progress`]. */
export type ProgressEvent = {
  /** The change request. */
  id: ChangeRef;
  /** For the user, e.g. "Checking out #123 locally…". */
  message: string;
  /** How far. */
  phase: Phase;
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

/** Params of `sessions/prompt`. */
export type PromptParams = {
  /** The prompt: text, `@`-mentions as resource links, embedded selections, images (with data, or a stored image by reference). */
  content: Array<ContentBlock>;
  /** The session. */
  session: SessionId;
};

/** Result of `sessions/prompt`. */
export type PromptResult = {
  /** Seq of the turn's `user_message` update. */
  seq: number;
  /** The turn number. */
  turn: number;
};

/** Where a prompt came from, when the user didn't type it in the chat. */
export type PromptSource = "settings" | {
  child: {
  /** One note per child, oldest first. */
  notes: Array<ChildNote>;
};
} | "walkthrough_reminder";

/** Result of `mods/proposal` and `mods/resolveProposal`. */
export type ProposalDetail = {
  /** The proposal, its status and files. */
  proposal: ModProposal;
  /** Each file's texts, in the order of `proposal.files`, while it is open; empty once it is resolved. */
  texts?: Array<ProposalTexts>;
};

/** A file of a proposal. */
export type ProposalFile = {
  /** It changed since the proposal (or has unsaved edits in an editor): why a stale proposal wasn't written, or, in `mods/proposal`'s answer for an open one, why accepting it now would be refused. */
  changed?: boolean;
  /** The file doesn't exist yet: the proposal creates it. */
  create?: boolean;
  /** The proposal deletes it. */
  delete?: boolean;
  /** `/`-separated, relative to the root. */
  path: string;
  /** Its root. */
  root: RootId;
};

/** A proposal's id: `p-` and 16 hex digits, unique across daemon restarts. */
export type ProposalId = string;

/** Params of `mods/proposal`. */
export type ProposalParams = {
  /** The proposal. */
  proposal: ProposalId;
};

/** Where a proposal is. */
export type ProposalStatus = "open" | "accepted" | "rejected" | "stale" | "withdrawn";

/** A proposed file's text now and as proposed. */
export type ProposalTexts = {
  /** The text now (an open buffer's, unsaved edits included); absent for a file that doesn't exist. */
  current?: string | null;
  /** Why the text now couldn't be read. */
  error?: string | null;
  /** The proposed text; absent when the file is deleted. */
  proposed?: string | null;
};

/** A protocol version: `major.minor`. */
export type ProtocolVersion = {
  /** Incremented for breaking changes. */
  major: number;
  /** Incremented for additive changes. */
  minor: number;
};

/** A button for a provider's setup. */
export type ProviderAction = {
  /** What to do with it, in a sentence the client shows beside it, such as how to sign in once the agent's own tool is open. Agent-specific wording comes from the provider here, never from the client. */
  description?: string | null;
  /** Action id, for `agents/runAction`. */
  id: string;
  /** Button label, such as `Install Claude ACP adapter (npm)`. */
  label: string;
  /** What pressing it does. */
  run: ProviderActionRun;
};

/** What a [`ProviderAction`] does. */
export type ProviderActionRun = {
  kind: "daemon";
} | {
  /** Its arguments. */
  args?: Array<string>;
  kind: "terminal";
  /** The program (absolute path). */
  program: string;
} | {
  kind: "chat_command";
  /** Only these sessions (the provider knows which chats need it); `null` for every open chat of the provider in the workspace. An empty list sends to none. */
  sessions?: Array<SessionId> | null;
  /** The prompt, sent verbatim. */
  text: string;
};

/** What a provider supports. */
export type ProviderCapabilities = {
  /** Prompts may contain embedded resources (file contents). */
  embeddedContext?: boolean;
  /** Prompts may contain images. */
  images?: boolean;
  /** Sessions have modes (`sessions/setMode`). */
  modes?: boolean;
  /** Sessions can be reattached after the daemon restarts (ACP `session/resume` or `session/load`). */
  resume?: boolean;
  /** A session can move to the agent's own CLI in a daemon terminal and back (`sessions/openInTerminal`, `sessions/backToChat`). */
  terminal?: boolean;
  /** With `terminal`: a session with no turn yet can move there too, the CLI starting a new conversation that the chat continues once it is back (#1233). Without it, a session moves only once it has a turn. */
  terminalStart?: boolean;
};

/** An agent provider, for the chat's provider picker. */
export type ProviderInfo = {
  /** Whether sessions can be created now: the provider is registered and the provider is set up (`status.ready`, when it reports a status). */
  available: boolean;
  /** What it supports; `null` when not available. */
  capabilities?: ProviderCapabilities | null;
  /** Short description for the picker. */
  description?: string | null;
  /** Provider id, such as `claude-acp`. */
  id: string;
  /** How the agent runs. */
  kind: ProviderKind;
  /** Display name. */
  name: string;
  /** Which of its modes and models play a part Coqo needs; absent when it names none. */
  roles?: ProviderRoles;
  /** Whether it is set up, and what the user can do about it; `null` when the provider has nothing to report (always ready). */
  status?: ProviderStatus | null;
};

/** A code host provider. */
export type ProviderInfo2 = {
  /** What "Add host" asks for: `GitHub Enterprise Server address`. */
  addHostLabel: string;
  /** `github`. */
  id: string;
  /** `GitHub`. */
  name: string;
};

/** How an agent provider runs (mirrors the kernel's `AgentProviderKind`). */
export type ProviderKind = "acp" | "terminal" | "native";

/** Which of a provider's modes and models play a part Coqo needs (#640). ACP has no standard for these, so the provider names them. Each is optional; without it, the feature that needs it falls back safely.  A mode is named by its id: an id of the session's modes, or a value of its `mode` config option (an agent may offer either, or both). */
export type ProviderRoles = {
  /** The mode that asks before every change: commit drafts run in it, and every request is turned down. Without it, Coqo won't draft with this provider, as its mode might act without asking. */
  askingMode?: string | null;
  /** The cheap, quick model for small jobs such as commit drafts: a part of a value or name of the session's `model` option, matched without case (so a dated model id still matches). Without it, or when no model matches, a draft runs at the lowest effort instead. */
  cheapModel?: string | null;
  /** The read-only planning mode: a session under skeleton mode `always` starts in it. Without it, the session keeps its mode, and edits are still refused until a skeleton is approved. */
  planMode?: string | null;
};

/** Whether a provider can start sessions on this machine, such as Claude Code being installed and the ACP adapter set up. */
export type ProviderStatus = {
  /** Setup steps the user can take now, such as installing the agent's adapter. Shown when not ready. Never run without the user asking. */
  actions?: Array<ProviderAction>;
  /** What is missing or wrong, for the user; `null` when ready. */
  message?: string | null;
  /** Sessions can start now. */
  ready: boolean;
  /** How the user signs in to the agent's own tool, offered when a session fails with `AUTH_REQUIRED`. Coqo never runs a login itself. */
  signIn?: ProviderAction | null;
};

/** Params of [`PublishContext`]. */
export type PublishContextParams = {
  /** Its context; `null` when the window closes or stops showing the workspace. */
  context?: WindowContext | null;
  /** The window, unique within the publishing connection. */
  window: string;
  /** The workspace the window shows. */
  workspace: WorkspaceId;
};

/** How [`Pull`] joins the upstream's commits with the branch's (the `git.pull_mode` setting). */
export type PullMode = "ffOnly" | "rebase" | "merge";

/** Params of [`Pull`]. */
export type PullParams = {
  /** How; fast-forward only when absent. */
  mode?: PullMode | null;
  /** The root whose repository to pull into. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** What [`Pull`] did. */
export type PullResult = {
  /** Commits of the upstream the branch did not have; `0` is "already up to date". */
  commits: number;
  /** The upstream pulled from, such as `origin/main`. */
  upstream: string;
};

/** What [`Push`] did. */
export type PushResult = {
  /** The branch pushed. */
  branch: string;
  /** Commits the remote did not have. */
  commits: number;
  /** The remote pushed to, by name. */
  remote: string;
  /** The branch had no upstream: it was pushed with `-u` and now tracks `remote/branch`. */
  setUpstream: boolean;
  /** The remote already had everything. */
  upToDate: boolean;
};

/** Params of `scratch/put`. */
export type PutScratchParams = {
  /** The scratch file: made if the workspace has none with this id. */
  id: ScratchId;
  /** The language it is highlighted as; `None` for plain text. */
  language?: string | null;
  /** The whole text, at most [`MAX_TEXT_BYTES`]. */
  text: string;
  /** The tab's title, such as "Scratch 2". */
  title: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A question or note, as the daemon keeps it. */
export type Question = {
  /** The code it is about: at least one, unless it is about a skeleton under review ([`skeleton`](Self::skeleton)), which has no code yet. */
  anchors?: Array<QuestionAnchor>;
  /** The answer, once answered. */
  answer?: QuestionAnswer2 | null;
  /** Who asked: an agent, the user ([`Ask`]) or a mod. */
  author?: QuestionAuthor;
  /** The question or note, in markdown. */
  body: string;
  /** Answered or dismissed, Unix milliseconds. */
  closedAt?: number | null;
  /** Asked, Unix milliseconds. */
  createdAt: number;
  /** Id. */
  id: QuestionId;
  /** What kind of answer it wants (a thread the user started is a `clarification`). */
  kind: QuestionKind;
  /** The name of the mod that asked, for a mod's question (its id when the daemon doesn't know the mod's name). */
  modName?: string | null;
  /** The answers it offers, in order (empty for a clarification or a note). */
  options?: Array<QuestionOption>;
  /** The chat message the note was made from, for a finding written as text; absent for what an agent pinned itself. */
  origin?: NoteOrigin | null;
  /** The `questions/changes` seq of this state. */
  seq: number;
  /** The agent session that asked (or, for a thread the user started, the session asked; for a mod's question, the mod's id). */
  session: SessionId;
  /** How important a note is (annotations only). */
  severity?: Severity | null;
  /** A thread the user started on a skeleton's box or step (ADR 0064 §7, #1277): the map, not the code. */
  skeleton?: SkeletonPlace | null;
  /** Open, answered or dismissed. */
  status: QuestionStatus;
  /** A thread the user started: their messages, oldest first, each with the turn that answers it. Empty for an agent's question. */
  thread?: Array<ThreadMessage>;
  /** Whether the agent is blocked on it right now (a waiting `ask_question` or `await_answer`). */
  waiting?: boolean;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** One code location of a question. */
export type QuestionAnchor = {
  /** The code as it was asked about. */
  anchor: CodeAnchor;
  /** Where it is now. */
  resolution: AnchorResolution;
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

/** The answer to one [`AgentQuestion`]. A question left out, or with no picks and no text, was skipped. */
export type QuestionAnswer = {
  /** The question's id. */
  id: string;
  /** The values of the picked options. */
  picks?: Array<string>;
  /** The typed answer: "Other", or a `text` or `number` question's. */
  text?: string | null;
};

/** The user's answer. */
export type QuestionAnswer2 = {
  /** The chosen option's id. */
  option?: string | null;
  /** A free-text reply or comment (markdown). */
  text?: string | null;
};

/** Who started a question. */
export type QuestionAuthor = "agent" | "user" | "mod";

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

/** Result of [`List`]. */
export type QuestionList = {
  /** Open questions oldest first, then (with `includeClosed`) closed ones, most recently closed first. */
  questions: Array<Question>;
  /** The `questions/changes` seq this list reflects; subscribe with `since: seq` to keep it current. */
  seq: number;
};

/** One answer a question offers. */
export type QuestionOption = {
  /** More detail, if any. */
  description?: string | null;
  /** What [`AnswerParams::option`] names: `1`, `2`, … for a decision, `yes` / `no` for a confirmation, `ok` for info. */
  id: string;
  /** The button text. */
  label: string;
};

/** Params of [`Get`] and [`Dismiss`]. */
export type QuestionParams = {
  /** The question. */
  id: QuestionId;
};

/** Where a question is in its life. */
export type QuestionStatus = "open" | "answered" | "dismissed";

/** A range of a text. `start` is not after `end`; equal is an empty range. */
export type Range = {
  /** Where it ends (exclusive). */
  end: Position;
  /** Where it starts. */
  start: Position;
};

/** An edit of a document: replace `range` with `text`. */
export type RangeEdit = {
  /** What to replace. */
  range: TextRange;
  /** The replacement. */
  text: string;
};

/** Params of the routes about a range of a document. */
export type RangeParams = {
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** The range. */
  range: TextRange;
  /** The buffer revision `range` refers to, if the caller has one. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** The `data` of a [`CODE_HOST_RATE_LIMITED`](super::codes::CODE_HOST_RATE_LIMITED) error. */
export type RateLimited = {
  /** When the host takes requests again, Unix milliseconds. */
  resetAt: number;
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

/** How a reference was found. */
export type ReferenceConfidence = "scoped" | "resolved" | "name";

/** A reference [`ReferencesAt`] found. */
export type ReferenceLocation = {
  /** How it was found. */
  confidence: ReferenceConfidence;
  /** It is a definition's (or a local's declaration's) name. */
  definition?: boolean;
  path: string;
  /** Its line, trimmed (at most 200 characters). */
  preview: string;
  /** The identifier's range. */
  range: Range;
  root: RootId;
};

/** Params of [`References`]. */
export type ReferencesParams = {
  /** The position. */
  at: Pos;
  /** Include the declaration itself. */
  includeDeclaration?: boolean;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** The buffer revision `at` refers to. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`ReferencesAt`]. */
export type ReferencesParams2 = {
  /** At most this many. Default [`DEFAULT_REFERENCES_LIMIT`], at most [`MAX_REFERENCES_LIMIT`]. */
  limit?: number | null;
  /** The file, relative to the root. Its open buffer's text is used when it has one. */
  path: string;
  /** On (or right after) the identifier. */
  position: Position;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. It must be open. */
  workspace: WorkspaceId;
};

/** Result of [`ReferencesAt`]. */
export type ReferencesResult = {
  /** Always `true`: found by heuristics, not a language server. */
  approximate: boolean;
  /** How many files' text was searched. */
  filesSearched: number;
  /** The identifier at the position; `null` when there is none. */
  identifier?: IdentifierAt | null;
  /** The index is still being built: files not read yet are missing. */
  indexing?: boolean;
  /** They are a local's, in its scope only. */
  local?: boolean;
  /** The references, by file then position. */
  references: Array<ReferenceLocation>;
  /** The limit or the time budget cut the search short. */
  truncated?: boolean;
};

/** Params of [`RefreshGraph`]. */
export type RefreshGraphParams = {
  /** Store the new graph as the revision's `graph`; without it the graph is only computed and compared (whether to announce a change). */
  apply?: boolean;
  /** The skeleton. */
  id: SkeletonId;
  /** A revision under review. */
  revision: number;
};

/** Params of [`Refresh`]: one account, or every one. */
export type RefreshParams = {
  /** Only this host. */
  host?: string | null;
  /** Only this provider's accounts. */
  provider?: string | null;
};

/** Another place a diagnostic refers to. */
export type RelatedInfo = {
  /** What about it. */
  message: string;
  /** The range. */
  range: TextRange;
  /** Where. */
  target: Target2;
  /** The server's URI. */
  uri: string;
};

/** A release, as the updater offers it. */
export type ReleaseInfo = {
  /** The release notes (Markdown). */
  notes: string;
  /** When it was published (RFC 3339). */
  publishedAt?: string | null;
  /** Its page on GitHub. */
  url?: string | null;
  /** Its version, `X.Y.Z`. */
  version: string;
};

/** Params of `mods/remove`. */
export type RemoveParams = {
  /** The mod. */
  id: string;
  /** Keep its data folder (`<data>/mod-data/<id>/`), its settings and its secret settings in the keychain. */
  keepData?: boolean;
};

/** Params of [`RemoveRoot`]. */
export type RemoveRootParams = {
  /** The workspace. */
  id: WorkspaceId;
  /** The root to remove. The last root cannot be removed. */
  root: RootId;
};

/** Params of [`RemoveWorktree`]. */
export type RemoveWorktreeParams = {
  /** Remove it although it has commits no other branch, remote-tracking branch or tag has. Uncommitted changes stop removal regardless: Coqo never forces it. */
  confirm?: boolean;
  /** The worktree's folder, as [`Worktree::path`]. */
  path: string;
  /** A root in the worktree's repository (any of its worktrees). */
  root: RootId;
  /** Remove it although it is locked (`git worktree lock`; Claude Code locks an agent's worktree while it uses it): unlock it, then remove it, still never forced. Without this a locked worktree is refused. */
  unlock?: boolean;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`RemoveWorktree`]. */
export type RemoveWorktreeResult = {
  /** Its changed files, staged or not, untracked included. */
  changes: number;
  /** The workspaces on it, forgotten with it (`workspace/remove`). */
  forgotten?: Array<WorkspaceId>;
  /** Whether it was removed (its branch stays). `false`: it has work, counted below; commit or stash the changes, or confirm the commits. */
  removed: boolean;
  /** Commits only its `HEAD` has. */
  unpushed: number;
};

/** Params of [`Rename`]. */
export type RenameParams = {
  /** The workspace. */
  id: WorkspaceId;
  /** The new display name (not empty). */
  name: string;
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

/** Params of `sessions/rename`. */
export type RenameParams3 = {
  /** The session. */
  session: SessionId;
  /** The new title: whitespace collapsed, cut at 120 characters; must not be empty. */
  title: string;
};

/** Params of [`Rename`]. */
export type RenameParams4 = {
  /** Apply the edit through the daemon's write path (open buffers are edited, other files written); otherwise only return it. */
  apply?: boolean;
  /** The symbol's position. */
  at: Pos;
  /** The new name. */
  newName: string;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** The buffer revision `at` refers to. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`Reorder`]. */
export type ReorderParams = {
  /** Workspaces in rail order, top to bottom: each gets its index as its [`WorkspaceInfo::rail_position`]. Workspaces left out keep theirs. */
  ids: Array<WorkspaceId>;
};

/** A file to replace in. */
export type ReplaceFile = {
  /** Only the matches at these places; omitted: every match in the file. A place where the current text no longer has a match (it changed since the search) is skipped. */
  matches?: Array<MatchAt> | null;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The file's root. */
  root: RootId;
};

/** What happened to one file of a [`Replace`]. */
export type ReplaceOutcome = "buffer" | "written" | "held" | "unchanged" | "failed";

/** Params of [`Replace`]. */
export type ReplaceParams = {
  /** The files. */
  files: Array<ReplaceFile>;
  /** Open buffers the client edits itself (its editor tabs, so the replacement joins their undo history): their edits come back as [`ReplaceOutcome::Held`] instead of being applied. */
  hold?: Array<BufferId>;
  /** The search whose matches to replace. */
  query: SearchQuery;
  /** What each match becomes. For a regular expression it may name capture groups (`$1`, `${name}`; `$$` is a `$`); otherwise it is literal. */
  replacement: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Replace`]. */
export type ReplaceResult = {
  /** One entry per file asked for, in order. */
  files: Array<FileReplaced>;
  /** Matches replaced in all (held ones included). */
  replaced: number;
};

/** Identifies one replica of a buffer (one editor in one window), e.g. `r-3f2a9c1d0b7e4a65`. Assigned by [`Open`]; a replica keeps it across reconnects and reopens so the daemon can recognise its changes. */
export type ReplicaId = string;

/** Params of [`Reply`]. */
export type ReplyParams = {
  /** The follow-up, markdown. */
  body: string;
  /** The thread. */
  id: QuestionId;
};

/** Params of [`Reply`]. */
export type ReplyParams2 = {
  /** The comment, in markdown. */
  body: string;
  /** Add it to the pending review. */
  pending?: boolean;
  /** The thread. */
  thread: ThreadId;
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

/** A repository on a code host: `owner/name` on `host` of `provider`. The same JSON as `coqo-githost`'s `RepoRef`. */
export type RepoRef = {
  /** The host: `github.com`, or an Enterprise host. */
  host: string;
  /** The repository's name. */
  name: string;
  /** The owner (user or organisation), or a GitLab namespace path. */
  owner: string;
  /** The provider id: `github` (later `gitlab`, `bitbucket`, `gitea`). */
  provider: string;
};

/** Whether a github.com repository is still the one a mod was installed from (ADR 0055, "Repository identity"). */
export type RepositoryCheck = "same" | "unchecked" | "none";

/** Params of [`Resize`]. */
export type ResizeParams = {
  id: TerminalId;
  size: TermSize;
};

/** Params of [`ResolveCompletion`]. */
export type ResolveParams = {
  /** [`CompletionItem::handle`]. */
  handle: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of `mods/resolveProposal`. */
export type ResolveProposalParams = {
  /** Accept (write it) or reject (drop it). */
  accept: boolean;
  /** The proposal. */
  proposal: ProposalId;
};

/** Params of `sessions/respondPermission`. */
export type RespondPermissionParams = {
  /** The answer. */
  outcome: PermissionOutcome;
  /** Also create the request's `suggestedRule` in the session's workspace, allowing or rejecting as the chosen option does. The chosen option still goes to the agent unchanged. */
  remember?: boolean;
  /** The request. */
  requestId: PermissionRequestId;
  /** The session. */
  session: SessionId;
};

/** The agent's answer to one feedback item the user sent back. */
export type ResponseDraft = {
  /** The feedback item's id (`f3`). */
  feedback: string;
  /** One line: what was done, or why not. */
  note: string;
  /** `done`, `done_differently` or `declined`. */
  outcome: ResponseOutcome;
};

/** How a feedback item was answered. */
export type ResponseOutcome = "done" | "done_differently" | "declined";

/** Params of `daemon/restartWhenIdle`. */
export type RestartParams = {
  /** Restart now, stopping running agent turns (the UI warns first). */
  now?: boolean;
};

/** The daemon is waiting to restart. */
export type RestartPending = {
  /** Agent turns still running; it restarts when this reaches 0. */
  running: number;
};

/** Result of `daemon/restartWhenIdle`. */
export type RestartResult = {
  /** Whether it is exiting now. */
  restarting: boolean;
  /** Agent turns running now. The daemon restarts when this reaches 0. */
  running: number;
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

/** `data` of a [`RESUME_GAP`](codes::RESUME_GAP) error. */
export type ResumeGap = {
  /** The source's latest sequence number. */
  head: number;
  /** The first sequence number the subscriber needed. */
  needed: number;
  /** The oldest sequence number still available (`head + 1` if none). */
  oldest: number;
};

/** One event of the [`Reveals`] topic: open `path` and select `range`. */
export type RevealEvent = {
  /** `/`-separated path relative to the root. */
  path: string;
  /** What to show and select; the top of the file if omitted. */
  range?: Range | null;
  /** The root the path is relative to. */
  root: RootId;
  /** The agent session that asked, if an agent did. */
  session?: string | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`Reveal`]. */
export type RevealParams = {
  /** `/`-separated path of a file relative to the root. */
  path: string;
  /** What to show and select; the top of the file if omitted. */
  range?: Range | null;
  /** The root the path is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Reveal`]. */
export type RevealResult = {
  /** Whether a UI window shows the workspace, so someone will see it. */
  delivered: boolean;
};

/** Params of the [`Reveals`] topic. */
export type RevealsParams = {
  /** Only reveals in this workspace; omit for every workspace. */
  workspace?: WorkspaceId | null;
};

/** Params of [`RevertChange`]. */
export type RevertParams = {
  /** The buffer. */
  buffer: BufferId;
  /** The revision whose change to undo. */
  rev: number;
};

/** Result of [`RevertChange`]. */
export type RevertResult = {
  /** The revision of the reverting change. */
  rev: number;
};

/** The reviews' verdict so far, where the repository requires reviews. */
export type ReviewDecision = "approved" | "changes_requested" | "review_required";

/** What stands between a revision and its approval: open decisions only (ADR 0064 §6). */
export type ReviewGaps = {
  /** Decisions (ids) without an answer. */
  unanswered?: Array<string>;
};

/** Params of [`Pending`] and [`Discard`]. */
export type ReviewParams = {
  /** Only comments on threads started in this diff. */
  diff?: string | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Who a review is requested from. */
export type ReviewRequest = {
  kind: "user";
  /** Login. */
  login: string;
} | {
  kind: "team";
  /** The organisation. */
  org: string;
  /** The team's slug. */
  slug: string;
};

/** What changed between a revision and the one before, by id. */
export type RevisionDelta = {
  /** Boxes, parts, steps, links and decisions new in this revision. */
  added?: Array<Target>;
  /** The revision before. */
  against: number;
  /** Those whose words, call, signature, members, place (box, part, parent step), or a decision's question or options, changed. */
  changed?: Array<Target>;
  /** Those of the revision before that are gone. */
  removed?: Array<Target>;
};

/** Something that could go wrong with a step's code. */
export type Risk = {
  /** How bad. */
  severity: RiskSeverity;
  /** What could go wrong, and what would show it. */
  text: string;
};

/** How bad it would be if a risk came true. */
export type RiskSeverity = "low" | "med" | "high";

/** Params of `mods/rollback`. */
export type RollbackParams = {
  /** The roll back plan's consent hash, when it said `needsConsent`. */
  consentSha256?: string | null;
  /** The mod. */
  id: string;
};

/** An update that was rolled back. */
export type RolledBack = {
  /** Why: what its daemon wrote before it exited. */
  reason: string;
  /** The version restored. */
  restored: string;
  /** The version that did not start. */
  version: string;
};

/** Identifies a root within its workspace. Stable for the root's lifetime and never reused within the workspace. */
export type RootId = number;

/** One row of the screen, as sparse spans in column order. */
export type Row = {
  spans?: Array<Span>;
};

/** One row of a [`Frame`]. */
export type RowUpdate = {
  /** Row index, 0 at the top of the viewport. */
  row: number;
  spans?: Array<Span>;
};

/** Whether a permission rule allows or rejects what it matches. */
export type RuleDecision = "allow" | "reject";

/** Params of `agents/deletePermissionRule`. */
export type RuleParams = {
  /** The rule. */
  id: PermissionRuleId;
};

/** Params of `agents/runAction`. */
export type RunActionParams = {
  /** A daemon action's id, from the provider's status or from a row of `agents/tools`. */
  action: string;
  /** Provider id. */
  provider: string;
  /** For a row's action, the row's id (an MCP server's or a plugin's). */
  target?: string | null;
  /** For a row's action, the workspace the row was listed for. */
  workspace?: string | null;
};

/** The agent that started a run. */
export type RunAgent = {
  /** Its session id. */
  session: string;
  /** Its title when it started the run, if it had one. */
  title?: string | null;
};

/** Params of `mods/runCommand`. */
export type RunCommandParams = {
  /** The command's id in its manifest. */
  command: string;
  /** The mod's id. */
  mod: string;
  /** The workspace of the window it runs in, if it has one. */
  workspace?: string | null;
};

/** One run configuration, as a client shows it. */
export type RunConfig = {
  /** The pre-run step, if any. */
  before?: string | null;
  /** The command line, as written (before `${PORT}` is filled in). */
  command: string;
  /** The working directory, relative to the worktree root (`.` for it). */
  cwd: string;
  /** The names of the inline env vars (their values are in `spec`). */
  env?: Array<string>;
  /** The env file, relative to the worktree root. */
  envFile?: string | null;
  /** Its name, unique in the workspace: also its id. */
  name: string;
  /** Whether a run gets a port (`${PORT}` is used, or `port = true`). */
  port?: boolean;
  /** The output pattern that says it is ready, if one. */
  ready?: string | null;
  source: RunSource;
  /** The configuration as written (env values included), for the edit form. */
  spec?: RunConfigSpec | null;
};

/** A configuration as the user writes it, in the add and edit form or a `[[config]]` table. */
export type RunConfigSpec = {
  before?: string | null;
  command: string;
  /** Relative to the root of the worktree it runs in; none for the root. */
  cwd?: string | null;
  /** `${PORT}` and `${WORKTREE}` are filled in. */
  env?: Record<string, unknown>;
  /** Relative to the root of the worktree it runs in. */
  envFile?: string | null;
  name: string;
  /** Give it a port even without `${PORT}`. */
  port?: boolean;
  /** A regular expression the output matches once the service is ready (`run_wait_ready`); without one, ready is the port accepting connections. */
  ready?: string | null;
};

/** Result of [`Configs`]. */
export type RunConfigs = {
  /** The file's first, in file order, then the ones saved in Coqo; one saved in Coqo with a file's one's name replaces it in place (with a problem). */
  configs: Array<RunConfig>;
  /** The file the configurations were read from: `root`'s, the main checkout's (absolute) when `root` has none, or absent. */
  file?: string | null;
  problems?: Array<RunProblem>;
  /** The worktree root the files are read from. */
  root: string;
  /** Present while the shared file holds configurations the user has not trusted (in this content). */
  trust?: TrustRequest | null;
};

/** Result of [`Detect`]. */
export type RunDetected = {
  /** Suggestions in the order found, without the ones the project has already (the same command in the same directory). */
  suggestions: Array<RunSuggestion>;
};

/** An event of [`Changes`]. */
export type RunEvent = {
  kind: "changed";
  run: RunInfo;
} | {
  config: string;
  kind: "removed";
  workspace: WorkspaceId;
};

/** One run. */
export type RunInfo = {
  /** The agent session that started it (an editor tool, `run_start`); none when the user did. */
  agent?: RunAgent | null;
  /** The command it runs, `${PORT}` left as written. */
  command: string;
  /** The configuration's name. */
  config: string;
  /** The absolute directory it runs in. */
  cwd: string;
  /** When it ended, in Unix milliseconds. */
  endedAtMs?: number | null;
  port?: number | null;
  /** When it started, in Unix milliseconds. */
  startedAtMs: number;
  /** The terminal holding its output. */
  terminal: TerminalId;
  workspace: WorkspaceId;
} & ({
  state: "running";
} | {
  code?: number | null;
  state: "exited";
} | {
  state: "stopped";
});

/** Result of [`List`]. */
export type RunList = {
  /** Every run of every workspace (the latest per configuration). */
  runs: Array<RunInfo>;
  /** The `run/changes` seq this list reflects. */
  seq: number;
};

/** Params of [`List`] and [`Changes`] (none yet). */
export type RunListParams = Record<string, unknown>;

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

/** Names one run: a configuration in a workspace. */
export type RunParams2 = {
  /** The configuration's name. */
  config: string;
  workspace: WorkspaceId;
};

/** A problem with a configuration file. */
export type RunProblem = {
  /** The configuration it is about, if one. */
  config?: string | null;
  /** The file, relative to the worktree root (absolute for the main checkout's, read by a checkout without one), or `coqo` for the database. */
  file: string;
  message: string;
};

/** Where a configuration is saved. */
export type RunSource = "file" | "coqo";

/** A configuration Coqo found in the worktree's build files, for the user to accept (saved with [`Save`]). It is never saved or run by itself. */
export type RunSuggestion = {
  /** The file it was found in, relative to the worktree root (`package.json`, `web/package.json`, `Procfile`, ...). */
  from: string;
  /** The configuration it would be, its name unique in the project. */
  spec: RunConfigSpec;
};

/** Params of [`Save`]. */
export type SaveParams = {
  /** The buffer. */
  buffer: BufferId;
  /** Overwrite the file even if it changed on disk since it was last read. */
  force?: boolean;
};

/** Params of [`Save`]. */
export type SaveParams2 = {
  config: RunConfigSpec;
  /** The name of the configuration this replaces, saved in Coqo or in the file (it may be renamed, and move with `toFile`); none for a new one. */
  previous?: string | null;
  /** Save it to the repository's `.coqo/run.toml` instead of Coqo. */
  toFile?: boolean;
  workspace: WorkspaceId;
};

/** Result of [`Save`]. */
export type SaveResult = {
  /** The revision of the save event; the file holds the text as of it. */
  savedRev: number;
};

/** Params of `scratch/saveAs`. */
export type SaveScratchParams = {
  /** The scratch file to forget once the file is written. Need not have been put. */
  id: ScratchId;
  /** `/`-separated path of the new file, relative to the root. */
  path: string;
  /** The root the path is relative to. */
  root: RootId;
  /** What to write: the tab's current text, at most [`MAX_TEXT_BYTES`]. */
  text: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of `scratch/saveAs`. */
export type SavedScratch = {
  /** The new file's path relative to the root, normalised. */
  path: string;
};

/** What a walkthrough covers. */
export type ScopeDraft = {
  /** The git revision the change is against (a commit, branch or tag). Default for `worktree`: `HEAD`. Required for `commits` and `pr`. */
  base?: string | null;
  /** The last revision of the change. Required for `commits` and `pr`; not allowed for `worktree`. */
  head?: string | null;
  /** `worktree` (uncommitted changes; the usual case right after a change), `commits` or `pr`. */
  kind: ScopeKind;
  /** The workspace root (repository) of the change, from `editor_context`. Default: the first root. */
  root?: RootId | null;
};

/** What a walkthrough covers. */
export type ScopeKind = "worktree" | "commits" | "pr";

/** Result of `scratch/delete`. */
export type ScratchDeleted = {
  /** Whether there was such a scratch file. */
  deleted: boolean;
};

/** A scratch file, as `scratch/get` returns it. */
export type ScratchFile = {
  /** Its id. */
  id: ScratchId;
  /** The language it is highlighted as (a `coqo-syntax` language id such as `rust`); `None` for plain text. */
  language?: string | null;
  /** The text. */
  text: string;
  /** The tab's title, such as "Scratch 2". */
  title: string;
  /** When it was last written, in milliseconds since the Unix epoch. */
  updatedAtMs: number;
};

/** A scratch file's id, chosen by the client that makes it: 1 to [`MAX_ID_BYTES`] ASCII letters, digits, `-` and `_` ([`is_valid_id`]). Unique within its workspace. */
export type ScratchId = string;

/** Params of `scratch/get` and `scratch/delete`. */
export type ScratchParams = {
  /** The scratch file. */
  id: ScratchId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** The rows in view, the cursor and the modes: what a client draws. */
export type Screen = {
  /** `None` when hidden or scrolled out of view. */
  cursor?: Cursor | null;
  /** How many lines the viewport is scrolled up into the scrollback. */
  display_offset?: number;
  /** Lines of scrollback above the screen. */
  history_size?: number;
  modes?: Modes;
  /** Exactly `size.rows` rows, top to bottom. */
  rows: Array<Row>;
  size: TermSize;
};

/** Params of [`Scroll`]. */
export type ScrollParams = {
  id: TerminalId;
  scroll: ScrollTo;
};

/** How to move a terminal's viewport through its scrollback. */
export type ScrollTo = "pageUp" | "pageDown" | "top" | "bottom" | {
  lines: number;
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

/** Params of `mods/search`. */
export type SearchParams2 = {
  /** The page, from 1 (30 results a page). Default 1. */
  page?: number | null;
  /** What the user typed; cut at 100 characters. GitHub qualifiers (`user:acme`) are the user's to write. */
  text?: string | null;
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

/** Params of `mods/setSecretSetting`. The value is a [`Secret`]: never logged. */
export type SecretSettingParams = {
  /** The mod. */
  id: string;
  /** The setting's key; a `secret` setting of its manifest. */
  key: string;
  /** The value, not empty. */
  value: Secret;
};

/** Result of `mods/setSecretSetting` and `mods/clearSecretSetting`: never the value. */
export type SecretSettingResult = {
  /** Whether a value is in the keychain now. */
  set: boolean;
};

/** Result of `secrets/status`. */
export type SecretsStatus = {
  /** The keychain the daemon uses. */
  backend: BackendStatus;
  /** The keys asked about, in the order asked. Empty when the keychain is not available. */
  keys: Array<KeyStatus>;
};

/** A section of the settings page, with its fields. */
export type SectionInfo = {
  /** A line under the title. */
  description?: string | null;
  /** Its fields, in the order they were contributed. */
  fields: Array<FieldInfo>;
  /** Section id, the key prefix of its fields (`files`). */
  id: string;
  /** Who contributes the section (the first field's, for a section nobody declared). The wire name `mod` is kept for compatibility. */
  mod: string;
  /** A short note shown beside the title (that a change applies once the daemon restarts, say). Optional and additive: absent means none, and a client that doesn't know it ignores it. */
  notice?: string | null;
  /** Its position as its provider gave it (lowest first); the list is already in order, this places the UI's own pages among the sections. */
  order?: number | null;
  /** Title in the section list. */
  title: string;
};

/** An inbox section: how a change request relates to the user. */
export type SectionKey = "review_requested" | "assigned" | "authored" | "mentioned";

/** A selection or cursor in a tab. */
export type Selection = {
  /** The selected range; empty for a cursor. */
  range: Range;
  /** The selected text, for a non-empty selection, at most [`MAX_SELECTION_TEXT`] bytes. */
  text?: string | null;
  /** Whether `text` was cut short. */
  truncated?: boolean;
};

/** One classified span of a line. */
export type SemanticToken = {
  /** Column (UTF-8 bytes). */
  col: number;
  /** Token type (`class`, `parameter`, `function`, …, or the server's own). */
  kind: string;
  /** Length in UTF-8 bytes. */
  len: number;
  /** Line. */
  line: number;
  /** Modifiers (`declaration`, `static`, `deprecated`, …). */
  modifiers?: Array<string>;
};

/** Params of [`SemanticTokens`]. */
export type SemanticTokensParams = {
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** Only this range (the visible lines); the whole document otherwise. */
  range?: TextRange | null;
  /** The buffer revision `range` refers to. */
  rev?: number | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`SemanticTokens`]. */
export type SemanticTokensResult = {
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
  /** The server that classified (the first that can). */
  server?: string | null;
  /** The tokens, in document order. */
  tokens: Array<SemanticToken>;
};

/** Params of [`SendBack`]. */
export type SendBackSkeletonParams = {
  /** The skeleton. */
  id: SkeletonId;
  /** What to change, about the skeleton as a whole (markdown). The pending feedback items go with it. */
  note?: string | null;
  /** The revision under review. */
  revision: number;
};

/** Params of [`SendReview`]. */
export type SendReviewParams = {
  /** Only comments on threads started in this diff. */
  diff?: string | null;
  /** The agent session to send them to: one of the workspace's, not in a turn. */
  session: SessionId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`SendReview`]. */
export type SentReview = {
  /** How many comments were sent (no longer pending). */
  count: number;
  /** The session it went to. */
  session: SessionId;
  /** Their threads, oldest first. */
  threads: Array<ThreadId>;
  /** The turn it started. */
  turn: number;
};

/** A language server Coqo knows. */
export type ServerInfo = {
  /** How it would run. */
  command: CommandInfo;
  /** Started in this workspace ([`Start`]). */
  enabled: boolean;
  /** Its id (`vtsls`, `jdtls`, `kotlin-lsp`). */
  id: string;
  /** How Coqo can install it, if it can. */
  install?: InstallInfo | null;
  /** Its processes in this workspace. */
  instances: Array<InstanceInfo>;
  /** The language ids it serves. */
  languages: Array<string>;
  /** Its name. */
  name: string;
};

/** Params of [`Start`] and [`Stop`]. */
export type ServerParams = {
  /** The server's id. */
  server: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params naming one server. */
export type ServerParams2 = {
  /** The server's id. */
  server: string;
};

/** A server that could not answer its part of a request. The others' answers are still in the result. */
export type ServerProblem = {
  /** What went wrong. */
  message: string;
  /** The server's id. */
  server: string;
};

/** How far a language's server was when a map was made (#1264). */
export type ServerReadiness = "ready" | "loading" | "off" | "notInstalled" | "none";

/** The state of one running (or wanted) server. */
export type ServerState = "missing" | "starting" | "indexing" | "ready" | "restarting" | "failed" | "stopped";

/** An event of [`Changes`]. */
export type ServersChanged = {
  /** The server that changed. */
  server?: string | null;
};

/** Params of [`Servers`]. */
export type ServersParams = {
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`Servers`]. */
export type ServersResult = {
  /** Every known server, in registry order. */
  servers: Array<ServerInfo>;
};

/** One session that changed some of the files asked about. */
export type SessionChange = {
  /** When the latest of those changes was recorded, Unix milliseconds. */
  at: number;
  /** Whether the session was closed. */
  closed: boolean;
  /** The files asked about whose last change is this session's, sorted. */
  paths: Array<string>;
  /** Its provider id. */
  provider: string;
  /** The session. */
  session: SessionId;
  /** The strongest evidence among them. */
  strength: ChangeStrength;
  /** Its title, if it has one. */
  title?: string | null;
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

/** How many files one session changed (`agents/changedSince`). */
export type SessionFiles = {
  /** How many files it changed last. */
  files: number;
  /** The session. */
  session: SessionId;
};

/** Identifies an agent session. Generated by the daemon; stable forever. */
export type SessionId = string;

/** A session, as listed. */
export type SessionInfo = {
  /** Whether it was closed. */
  closed: boolean;
  /** Created, Unix milliseconds. */
  createdAt: number;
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

/** Where a session started from: another session's transcript, through one update. */
export type SessionOrigin = {
  /** The session. */
  session: SessionId;
  /** The seq of its last update the context includes. */
  through: number;
  /** Its title then, if it had one. */
  title?: string | null;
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

/** A secret that authenticates a connection: the daemon's per-boot token, or a token scoped to one workspace and agent session.  It is a string on the wire. `Debug` prints `SessionToken(<redacted>)` and equality is constant-time, so the token neither leaks into logs nor through comparison timing. Use [`SessionToken::expose`] only to send or store it. */
export type SessionToken = string;

/** One entry of a session's transcript: an event of `sessions/updates`.  Updates from the agent mirror ACP `session/update`; the rest are written by the daemon (prompts, turns, permissions, state). */
export type SessionUpdate = {
  /** The prompt. */
  content: Array<ContentBlock>;
  /** Where it came from, when the user didn't type it in the chat: the chat shows a command sent from Settings as one compact row, not as a bubble. */
  from?: PromptSource | null;
  update: "user_message";
} | {
  /** The chunk. */
  content: ContentBlock;
  update: "user_message_chunk";
} | {
  /** The chunk. */
  content: ContentBlock;
  update: "agent_message_chunk";
} | {
  /** The chunk. */
  content: ContentBlock;
  update: "agent_thought_chunk";
} | ToolCall & {
  update: "tool_call";
} | ToolCallUpdate & {
  update: "tool_call_update";
} | {
  /** Every entry. */
  entries: Array<PlanEntry>;
  update: "plan";
} | {
  /** Every command. */
  commands: Array<AvailableCommand>;
  update: "available_commands";
} | SessionModes & {
  update: "modes";
} | {
  /** The new mode's id. */
  modeId: string;
  update: "current_mode";
} | {
  /** Every option, in the agent's order. */
  configOptions: Array<SessionConfigOption>;
  update: "config_options";
} | Usage & {
  update: "usage";
} | AuthStatus & {
  update: "auth_status";
} | PermissionRequest & {
  update: "permission_requested";
} | {
  /** The workspace rule that answered it without asking. It follows its `permission_requested` at once; the state stays `working`. */
  byRule?: PermissionRule | null;
  /** The answer. */
  outcome: PermissionOutcome;
  /** The rule the user's answer created ("remember for this workspace"). */
  remembered?: PermissionRule | null;
  /** The request. */
  requestId: PermissionRequestId;
  update: "permission_resolved";
} | {
  /** Why, for `error`, `blocked` and `needs_input`. */
  reason?: string | null;
  /** The new state. */
  state: AgentState;
  update: "state";
} | {
  /** Turn number, from 1. */
  turn: number;
  update: "turn_started";
} | {
  /** The error, for `stop_reason: error`. */
  error?: string | null;
  /** Why. */
  stopReason: StopReason;
  /** Turn number. */
  turn: number;
  update: "turn_ended";
} | Question & {
  update: "question";
} | WalkthroughSummary & {
  update: "walkthrough";
} | SkeletonSummary & {
  update: "skeleton";
} | {
  update: "closed";
} | {
  update: "reopened";
} | {
  /** Why, from the agent. */
  reason: string;
  update: "ended";
} | SessionOrigin & {
  update: "started_from";
} | Handoff & {
  update: "handoff";
};

/** Params of [`SetAppearance`]: the rail button's colour and icon, both set at once (absent clears one). */
export type SetAppearanceParams = {
  /** A tab group colour's name ([`WorkspaceInfo::color`]); absent for the default. 1–32 lowercase ASCII letters. */
  color?: string | null;
  /** A bundled icon's Lucide name ([`WorkspaceInfo::icon`]); absent for the initials. 1–64 bytes, no whitespace or control characters. */
  icon?: string | null;
  /** The workspace. */
  id: WorkspaceId;
};

/** Params of `sessions/setConfigOption`. */
export type SetConfigOptionParams = {
  /** The option's id, from the session's config options. */
  configId: string;
  /** The session. */
  session: SessionId;
  /** The new value: a select entry's `value`, or a boolean for a toggle. */
  value: ConfigValue;
};

/** Params of `sessions/setMode`. */
export type SetModeParams = {
  /** The mode id, from the session's modes. */
  modeId: string;
  /** The session. */
  session: SessionId;
};

/** Params of [`Set`]. */
export type SetParams = {
  /** The language's key (`kotlin`). */
  language: string;
  /** On (start its server) or off (stop it and free its memory). */
  on: boolean;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of `secrets/set`. Its `Debug` never shows the value. */
export type SetParams2 = {
  /** The key, `<namespace>:<name>`. */
  key: string;
  /** The value. Must not be empty. */
  value: Secret;
};

/** Params of [`Set`]. */
export type SetParams3 = {
  /** The full key, such as `files.auto_reveal`. */
  key: string;
  /** The new value; `null` (or absent) removes the key from the file, so the next layer's value applies. */
  value?: unknown;
  /** Write the workspace's `.coqo/settings.toml` instead of the user's file. */
  workspace?: WorkspaceId | null;
};

/** Result of [`Set`]. */
export type SetResult = {
  /** The generation after the write. */
  generation: number;
};

/** Params of [`SetSettings`]: what to change. */
export type SetSettingsParams = {
  /** Turn do-not-disturb on or off. */
  doNotDisturb?: boolean | null;
  /** Mute these sources. */
  mute?: Array<string>;
  /** Unmute these sources. */
  unmute?: Array<string>;
};

/** Params of `sessions/setSkeletonMode`. */
export type SetSkeletonModeParams = {
  /** Its own skeleton mode; absent clears it, so the `skeleton.mode` setting applies again. */
  mode?: SkeletonMode | null;
  /** The session. */
  session: SessionId;
};

/** Params of [`SetState`]. */
export type SetStateParams = {
  /** The workspace. */
  id: WorkspaceId;
  /** The entry to set (1–128 characters). */
  key: string;
  /** The new value; `null` removes the entry. */
  value: unknown;
};

/** Params of `sessions/setStatus`. */
export type SetStatusParams = {
  /** Progress (`total` at least 1; `current` is capped at `total`). */
  progress?: StatusProgress | null;
  /** The session. */
  session: SessionId;
  /** The state the agent claims: `working` clears an earlier `blocked`, `blocked` asks for the user (the status says why), `done` marks the task finished (the session is `done` once the turn ends). */
  state?: StatusState | null;
  /** One short line (whitespace is collapsed; cut at [`MAX_STATUS_CHARS`]). Must not be empty. */
  status: string;
};

/** Params of [`SetStepState`]. */
export type SetStepStateParams = {
  /** The walkthrough. */
  id: WalkthroughId;
  /** Where the reader is with it. */
  state: StepState;
  /** The step's id. */
  step: string;
};

/** Params of `codehosts/setToken`. Its `Debug` never shows the token. */
export type SetTokenParams = {
  /** `github.com`. */
  host: string;
  /** `github`. */
  provider: string;
  /** The personal access token. */
  token: Secret;
};

/** Params of `sessions/setWalkthroughMode`. */
export type SetWalkthroughModeParams = {
  /** Its own walkthrough mode; absent clears it, so the `walkthrough.mode` setting applies again. */
  mode?: WalkthroughMode | null;
  /** The session. */
  session: SessionId;
};

/** Params of `mods/clearSecretSetting`. */
export type SettingKeyParams = {
  /** The mod. */
  id: string;
  /** The setting's key; a `secret` setting of its manifest. */
  key: string;
};

/** One event of [`Changes`]: something changed; [`Get`] again. */
export type SettingsChanged = {
  /** The new generation. */
  generation: number;
};

/** Something wrong in a settings file. */
export type SettingsProblem = {
  /** The setting it is about; absent for the whole file (not valid TOML, cannot be read). */
  key?: string | null;
  /** The 1-based line, when known. */
  line?: number | null;
  /** What is wrong, for the user: "`appearance.theme`: `blue` is not one of system, dark, light". */
  message: string;
};

/** How important a note is. */
export type Severity = "info" | "warning";

/** How bad a diagnostic is. */
export type Severity2 = "error" | "warning" | "information" | "hint";

/** Params of `daemon/shutdown`. */
export type ShutdownParams = {
  /** Stop even if work is busy. */
  force?: boolean;
};

/** Result of `daemon/shutdown`. */
export type ShutdownResult = {
  /** When not stopping: the busy work that kept it running. */
  busy: Array<string>;
  /** Whether the daemon is stopping. It closes every connection and exits shortly after answering. */
  stopping: boolean;
};

/** One signature of a callable. */
export type Signature = {
  /** The parameter being typed, if it differs from the help's. */
  activeParameter?: number | null;
  /** Its documentation. */
  documentation?: Markup | null;
  /** The signature's text. */
  label: string;
  /** Its parameters. */
  parameters: Array<SignatureParameter>;
};

/** Help with the call being typed. */
export type SignatureHelp = {
  /** The parameter being typed. */
  activeParameter?: number | null;
  /** The one to show. */
  activeSignature: number;
  /** The server. */
  server: string;
  /** The overloads. */
  signatures: Array<Signature>;
};

/** Result of [`SignatureHelpInfo`]. */
export type SignatureHelpResult = {
  /** The help, from the first server that had any. */
  help?: SignatureHelp | null;
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The revision. */
  rev: number;
};

/** One parameter of a [`Signature`]. */
export type SignatureParameter = {
  /** Its documentation. */
  documentation?: Markup | null;
  /** Its text. */
  label: string;
  /** Its UTF-8 byte span in the signature's label, when it is found there. */
  span?: [number, number] | null;
};

/** One revision of a proposed skeleton: a map with steps (ADR 0064). */
export type Skeleton = {
  /** The boxes of the change, in the agent's order. Empty only in a row stored by an older Coqo (the code form), which cannot be approved. */
  boxes?: Array<MapBox>;
  /** Proposed, Unix milliseconds. */
  createdAt: number;
  /** Who proposed it. */
  createdBy: SkeletonAuthor;
  /** The user's choices, with their answers. */
  decisions?: Array<Decision>;
  /** What changed against the revision before, by id; absent for revision 1. */
  delta?: RevisionDelta | null;
  /** What the user said about this revision (`skeletons/feedback`), pending until sent back or approved with. */
  feedback?: Array<FeedbackItem>;
  /** A refresh of the graph the user took (`skeletons/refreshGraph`, #1268); absent: the review shows [`proposed_graph`](Self::proposed_graph). */
  graph?: ComputedGraph | null;
  /** The skeleton, the same for every revision. */
  id: SkeletonId;
  /** The agent's planned and removed links. */
  links?: Array<PlannedLink>;
  /** How it ended; absent while it is proposed. */
  outcome?: SkeletonOutcome | null;
  /** Coqo's graph around the touched boxes as computed when the revision was stored and checked against. It never changes; the drift check (#1272) works from the approved record. */
  proposedGraph?: ComputedGraph | null;
  /** The agent's answers to the feedback the revision before was sent back with, one per item. */
  responses?: Array<ResponseDraft>;
  /** This revision, from 1. */
  revision: number;
  /** The session's mode (its ACP mode id, e.g. `plan`) when this revision was proposed, so approving knows what the session ran in; absent for a provider without modes. */
  sessionMode?: string | null;
  /** Where it is. */
  state: SkeletonState;
  /** The intent: the change and its approach (markdown). */
  summary: string;
  /** The change, in a few words. */
  title: string;
  /** What the checks noticed without refusing the draft (the tool result lists them after "Proposed"). */
  warnings?: Array<string>;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Who proposed a skeleton. */
export type SkeletonAuthor = {
  /** Its provider (`claude-code`), or `agent` if the session is unknown. */
  agent: string;
  /** The agent session. */
  session: SessionId;
};

/** An event of [`Changes`]. */
export type SkeletonChange = {
  /** What happened. */
  kind: SkeletonChangeKind;
  /** The revision as it is now. */
  summary: SkeletonSummary;
};

/** What happened to a skeleton revision. */
export type SkeletonChangeKind = "proposed" | "reviewed" | "resolved";

/** Params of the [`Changes`] topic. */
export type SkeletonChangesParams = {
  /** Only this workspace's skeletons. */
  workspace?: WorkspaceId | null;
};

/** A skeleton as a **map with steps** (ADR 0064): the existing symbols the change touches, the new ones it adds, how they call each other, and the logic of each as numbered steps in plain words. No code except signatures (and a new type's members). Coqo computes who calls the touched symbols and what they call from its code graph; give only what the graph cannot know. Ids are `[a-z0-9][a-z0-9-]{0,31}`: box, link and decision ids are unique across the skeleton; part, step and failure ids are unique within their box (every box may have its `s1`). The same thing keeps its id in the next revision. Call the graph tool (`map_symbols`) first, for the symbols you touch. Nothing is written when the user approves it; then build it keeping each box's name, place and signature, and if the code needs another box, signature or call, propose a new revision first. */
export type SkeletonDraft = {
  /** The change: 1 to 40 boxes, each an existing symbol it touches or a new one it adds. */
  boxes: Array<BoxDraft>;
  /** The choices that are the user's, each at the box (and step) where it arises; at most 20. The user answers every one before approving. */
  decisions?: Array<DecisionDraft>;
  /** Calls the change adds (`planned`) or takes away (`removed`); at most 120. Calls that exist and stay are Coqo's to compute: leave them out. */
  links?: Array<LinkDraft>;
  /** From revision 2 on: one answer to every feedback item the user sent back with the revision before, by its id (`f1`, …). */
  responses?: Array<ResponseDraft>;
  /** The intent: the change and its approach in a few sentences (markdown, at most 16 KiB). */
  summary: string;
  /** The change, in a few words ("Partial refunds"); at most 200 characters. */
  title: string;
};

/** Identifies a skeleton across its revisions: a slug of its first title and a random suffix, e.g. `refund-limits-3f2a9c1b`. Assigned by the daemon. */
export type SkeletonId = string;

/** Result of [`List`]. */
export type SkeletonList = {
  /** Newest first. */
  skeletons: Array<SkeletonSummary>;
};

/** Params of [`List`]. */
export type SkeletonListParams = {
  /** Every revision, not only each skeleton's latest. */
  allRevisions?: boolean;
  /** Only this session's. */
  session?: SessionId | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** The `skeleton.mode` setting and a session's own choice: when the agent proposes a skeleton (PLAN §7.11). */
export type SkeletonMode = "always" | "auto" | "never";

/** Event of [`ModeChanged`]: some session's mode, or the setting, may have changed; ask again. */
export type SkeletonModeChanged = Record<string, unknown>;

/** Params of [`GetMode`]. */
export type SkeletonModeParams = {
  /** The agent session. */
  session: SessionId;
};

/** Result of [`GetMode`]. */
export type SkeletonModeResult = {
  /** The mode in effect: the session's own choice, else the setting's. */
  mode: SkeletonMode;
};

/** How a proposal ended, and what the user said: what the agent hears with the session's next prompt. Approving and sending back produce it; the daemon also makes one when a revision is superseded or abandoned. The decisions' answers are on the skeleton itself. */
export type SkeletonOutcome = {
  /** Approved: the record the agent builds from and the drift check compares the build with. Nothing is written. */
  approved?: ApprovedSkeleton | null;
  /** When, Unix milliseconds. */
  at: number;
  /** The feedback items it ended with: sent back (state `sent`; the next revision answers each in `responses`), or approved with (state `applied`: edits and removals applied to [`approved`](Self::approved), comments its `notes`). */
  feedback?: Array<FeedbackItem>;
  /** Approved: the mode the session goes on in (its ACP mode id), set with `session/set_mode` before the agent heard of the approval; absent when the mode was left as it was. */
  mode?: string | null;
  /** What the user said about the skeleton as a whole (sending it back: what to change). */
  note?: string | null;
  /** Superseded: the revision that replaced it. */
  supersededBy?: number | null;
  /** How it ended. */
  verdict: SkeletonVerdict;
};

/** Params of [`Get`]. */
export type SkeletonParams = {
  /** The skeleton. */
  id: SkeletonId;
  /** The revision. Default: the latest. */
  revision?: number | null;
};

/** Where on a skeleton a user's thread is (ADR 0064 §7): a box, or a step of a box, of one revision. */
export type SkeletonPlace = {
  /** The revision asked about. */
  revision: number;
  /** The skeleton. */
  skeleton: SkeletonId;
  /** The box (and step). */
  target: Target;
};

/** One thing wrong with a draft. */
export type SkeletonProblem = {
  /** What is wrong and how to fix it. */
  message: string;
  /** Where, as a JSON path into the draft: `boxes[2].steps[0].text` (empty for the whole draft). */
  path: string;
};

/** The `data` of [`INVALID_SKELETON`](super::codes::INVALID_SKELETON). */
export type SkeletonProblems = {
  /** Every problem found, in document order. */
  problems: Array<SkeletonProblem>;
};

/** Where a skeleton revision is. */
export type SkeletonState = "proposed" | "changes_requested" | "approved" | "superseded" | "abandoned";

/** A skeleton revision in a list, the transcript and change events. */
export type SkeletonSummary = {
  /** How many of them are answered. */
  answered?: number;
  /** How many boxes ("4 boxes · 16 steps · 2 decisions"). */
  boxes?: number;
  /** Proposed, Unix milliseconds. */
  createdAt: number;
  /** How many decisions. */
  decisions?: number;
  /** Feedback items not sent yet ("Send back · n", "Approve · n notes"). */
  feedback?: number;
  /** The skeleton. */
  id: SkeletonId;
  /** When it ended, Unix milliseconds. */
  resolvedAt?: number | null;
  /** The revision, from 1. */
  revision: number;
  /** The proposing session. */
  session: SessionId;
  /** Where it is. */
  state: SkeletonState;
  /** How many steps, in every box at every level. */
  steps?: number;
  /** Title. */
  title: string;
  /** How it ended, once it has. */
  verdict?: SkeletonVerdict | null;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** How a proposal ended. */
export type SkeletonVerdict = "approved" | "changes_requested" | "superseded" | "abandoned";

/** A session a chat command wasn't sent to, and why. */
export type SkippedSession = {
  /** Why, such as that a turn is running in it. */
  reason: string;
  /** The session. */
  session: SessionId;
};

/** A run of cells with one style, starting at column `col`. Each character of `text` takes one cell, or two in a `wide` span (CJK, emoji). Blank default-styled cells are left out. */
export type Span = {
  col: number;
  style?: Style;
  text: string;
  /** Every character is two cells wide. */
  wide?: boolean;
};

/** Params of [`Spawn`]. */
export type SpawnParams = {
  /** Arguments to `program`. */
  args?: Array<string>;
  /** Working directory. Omit for the user's home directory. */
  cwd?: string | null;
  /** Extra environment variables, on top of the daemon's environment. */
  env?: Record<string, unknown>;
  /** The program to run. Omit for the user's login shell. */
  program?: string | null;
  /** Initial size. */
  size?: TermSize;
  /** Tab title until the program sets one. Defaults to the program name. */
  title?: string | null;
};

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

/** The transcript a new session starts from. */
export type StartFrom = {
  /** The session (open, closed or ended). */
  session: SessionId;
  /** The seq of its last update to include; all of it if absent. To fork before a prompt, give the seq just before that prompt's `user_message`. */
  through?: number | null;
};

/** A stash entry, in [`StashListResult`]. */
export type Stash = {
  /** `n` of `stash@{n}`. */
  index: number;
  /** As `git stash list` shows it: `On main: message`. */
  message: string;
  /** The stash commit. */
  oid: string;
  /** When it was made, in Unix seconds. */
  time: number;
};

/** Result of [`StashList`]. */
export type StashListResult = {
  /** Newest (`stash@{0}`) first. */
  stashes: Array<Stash>;
};

/** Params of [`StashPop`], [`StashApply`] and [`StashDrop`]. */
export type StashParams = {
  /** `n` of `stash@{n}`. */
  index: number;
  /** The stash commit the caller saw at `index`. When given, the daemon refuses the call if `stash@{index}` is no longer that commit (the list shifted since it was shown). */
  oid?: string | null;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of [`StashPush`]. */
export type StashPushParams = {
  /** Stash untracked files too. */
  includeUntracked?: boolean;
  /** A message (default: git's `WIP on …`). */
  message?: string | null;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`StashPush`]. */
export type StashPushResult = {
  /** `false` if there was nothing to stash. */
  created: boolean;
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

/** Params of `secrets/status`. */
export type StatusParams2 = {
  /** The keys to check. Empty asks only about the keychain. */
  keys?: Array<string>;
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

/** Which end of the status bar. */
export type StatusSide = "start" | "end";

/** The state an agent claims with its status (`set_status`). */
export type StatusState = "working" | "blocked" | "done";

/** One step of a stored walkthrough. */
export type Step = {
  /** The code, at least one location. */
  anchors: Array<StepAnchor>;
  /** Steps (ids) to read first. */
  dependsOn?: Array<string>;
  /** Unique within the walkthrough. */
  id: string;
  /** What it is about. */
  kind: StepKind;
  /** What could go wrong. */
  risks?: Array<Risk>;
  /** The approved skeleton's boxes, parts or steps it explains (`b1`, `b1/p1`, `b1/s2`). */
  skeletonRefs?: Array<string>;
  /** The step in a few words. */
  title: string;
  /** What the code does (markdown). */
  what: string;
  /** Why it is done this way (markdown). */
  why: string;
};

/** One step, as stored. Its number (5, 6.1) is computed from the order. */
export type Step2 = {
  /** The call this step makes. */
  call?: StepCall | null;
  /** Unique within its box. */
  id: string;
  /** Its branches. */
  steps?: Array<Step2>;
  /** One line. */
  text: string;
};

/** One code location of a step. */
export type StepAnchor = {
  /** The code as published (ADR 0013). */
  anchor: CodeAnchor;
  /** Where it is now: set by [`Get`], absent elsewhere (and in committed files). */
  resolution?: AnchorResolution | null;
};

/** The call a step makes. */
export type StepCall = {
  link: string;
} | {
  computed: string;
};

/** One step of a walkthrough: code to read, and what, why and the risks. */
export type StepDraft = {
  /** The code the step is about: 1 to 16 line ranges. */
  anchors: Array<AnchorDraft>;
  /** Steps (ids) to read before this one. */
  depends_on?: Array<string>;
  /** Unique within the walkthrough (letters, digits, `.`, `_`, `-`; at most 32), for `depends_on`: `s1`, `discount-rule`. */
  id: string;
  /** What the step is about. */
  kind: StepKind;
  /** What could go wrong here. */
  risks?: Array<Risk>;
  /** After building an approved skeleton: the boxes, parts or steps this step explains, a box by its id (`b1`, all its steps) and a part or step with its box (`b1/p1`, `b1/s2`; a step covers its branches too): step ids repeat across boxes. Anchor the step inside the definition the box became: every approved step must be covered so. */
  skeleton_refs?: Array<string>;
  /** The step in a few words. */
  title: string;
  /** What this code does (markdown). */
  what: string;
  /** Why it is done this way: the reasoning, the alternatives turned down. */
  why: string;
};

/** One step in plain words. */
export type StepDraft2 = {
  /** This step is that call: a link id of the draft (`"l4"`), or `{ "symbol": … }` for a call its touched box already makes today. */
  call?: CallRefDraft | null;
  /** Unique within its box (`s1`, `s2`, … in every box). A step reworded keeps its id. */
  id: string;
  /** Its branches ("If the payment has line items:" holds 6.1, 6.2): at most 7, nested at most 3 levels deep. */
  steps?: Array<StepDraft2>;
  /** One line, at most 300 characters. */
  text: string;
};

/** What a step is about, so the reader knows where they are. */
export type StepKind = "entry_point" | "flow" | "data_model" | "logic" | "edge_case" | "test" | "config" | "migration";

/** Where the reader is with one step (the player's progress). */
export type StepState = "unread" | "understood" | "question";

/** Why a turn ended (ACP `StopReason`, plus Coqo's own). */
export type StopReason = "end_turn" | "max_tokens" | "max_turn_requests" | "refusal" | "cancelled" | "error" | "interrupted";

/** Where a walkthrough is kept. */
export type StorageMode = "local" | "committed" | "pr";

/** How a run of cells is drawn. */
export type Style = {
  bg?: Color;
  fg?: Color;
  /** Bits from [`flags`]. */
  flags?: number;
};

/** Params of [`SubmitReview`]. */
export type SubmitReviewParams = {
  /** The review's summary, in markdown. Needed for `comment` and `request_changes` when nothing is pending. */
  body?: string | null;
  /** The change request. */
  id: ChangeRef;
  /** The verdict. */
  verdict: PrVerdict;
};

/** Params of `coqo/subscribe`. */
export type SubscribeParams = {
  /** Topic-specific params (`null` if none). */
  params?: unknown;
  /** Resume after this sequence number; omit for live events only. */
  since?: number | null;
  /** Topic name. */
  topic: string;
};

/** Result of `coqo/subscribe`. */
export type SubscribeResult = {
  /** The source's latest sequence number when the subscription started. */
  head: number;
  /** Id used in `coqo/event` notifications and `coqo/unsubscribe`. */
  subscription: SubscriptionId;
};

/** Params of `coqo/subscriptionEnded`. */
export type SubscriptionEndedParams = {
  /** Why, if it ended abnormally. */
  error?: ErrorObject | null;
  /** The subscription that ended. */
  subscription: SubscriptionId;
};

/** Identifies a subscription on one connection. */
export type SubscriptionId = number;

/** Params of [`SwitchBranch`]. */
export type SwitchBranchParams = {
  /** A local branch, or a remote branch's name without the remote (git then creates a tracking branch). */
  name: string;
  /** The root. */
  root: RootId;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A named definition: a function, method, type, module, heading, key, … */
export type Symbol = {
  /** Names of the symbols that contain this one, outermost first: a method `area` in `impl Circle` inside `mod shapes` has `["shapes", "Circle"]`. */
  container?: Array<string>;
  /** Last line of the definition (0-based, inclusive). */
  endLine: number;
  /** What it is. */
  kind: SymbolKind;
  /** The name, with runs of whitespace collapsed to one space. */
  name: string;
  /** The name. */
  nameRange: ByteRange;
  /** The whole definition. */
  range: ByteRange;
  /** First line of the definition (0-based). */
  startLine: number;
};

/** What a symbol is. */
export type SymbolKind = "module" | "class" | "interface" | "trait" | "struct" | "enum" | "enumMember" | "typeAlias" | "impl" | "function" | "method" | "constructor" | "field" | "constant" | "variable" | "macro" | "heading" | "key" | "table" | "element" | "rule";

/** What a symbol is (LSP's symbol kinds). */
export type SymbolKind2 = "file" | "module" | "namespace" | "package" | "class" | "method" | "property" | "field" | "constructor" | "enum" | "interface" | "function" | "variable" | "constant" | "string" | "number" | "boolean" | "array" | "object" | "key" | "null" | "enumMember" | "struct" | "event" | "operator" | "typeParameter" | "other";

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

/** An existing symbol, by its file and name. */
export type SymbolRefDraft = {
  /** The 1-based first line of its declaration: picks one among overloads or same-named definitions. */
  line?: number | null;
  /** Its name with its containers, dotted: `RefundService.refund`. */
  name: string;
  /** The file it is defined in, relative to the root or absolute inside the workspace. */
  path: string;
  /** Root id from `editor_context`. Default: the first root, or the root an absolute path is in. */
  root?: RootId | null;
};

/** Where a symbol came from. */
export type SymbolSource = "index" | "buffer" | "lsp";

/** Result of [`Symbols`]. */
export type SymbolsResult = {
  /** The language id (`rust`, `tsx`, …), or `null` for plain text. */
  language?: string | null;
  /** The revision the symbols describe. */
  rev: number;
  /** Every symbol, in document order (a container before what it holds). */
  symbols: Array<Symbol>;
};

/** Params of every `syntax/*` method. */
export type SyntaxParams = {
  /** An open buffer ([`buffer/open`](super::buffer::Open)). */
  buffer: BufferId;
};

/** What a feedback item, a delta entry or a drift item is about. Exactly one shape: `{ box, field? }`, `{ box, step }`, `{ box, part }`, `{ link }` or `{ decision }`. */
export type Target = {
  /** The box (id). */
  box?: string | null;
  /** A decision (id). */
  decision?: string | null;
  /** With `box` only: its `note` (the default) or its `signature`. */
  field?: BoxField | null;
  /** A planned or removed link (id). */
  link?: string | null;
  /** A part of the box (id; unique within the box only). */
  part?: string | null;
  /** A step of the box (id; step ids are unique within their box only). */
  step?: string | null;
};

/** Where a location is. */
export type Target2 = {
  kind: "workspace";
  /** `/`-separated path relative to the root. */
  path: string;
  /** The root. */
  root: RootId;
} | {
  kind: "external";
  /** Absolute path. */
  path: string;
} | {
  /** The archive it is in, when the URI says (an absolute jar path). */
  archive?: string | null;
  /** The fully qualified name of the class it shows, when the URI says (`java.lang.String`): the key to map it back to a source file in another language (#83). */
  binaryName?: string | null;
  /** Whether the daemon can fetch its text (the server, or Coqo, can read this scheme). */
  fetchable: boolean;
  kind: "virtual";
  /** A short display name (`String.class`, `List.kt`). */
  name: string;
  /** The URI scheme (`jdt`, `jar`, …). */
  scheme: string;
};

/** A terminal's size in cells. */
export type TermSize = {
  cols: number;
  rows: number;
};

/** An event of [`Output`]. */
export type TerminalEvent = Frame & {
  type: "frame";
} | {
  title: string;
  type: "title";
} | {
  cwd: string;
  type: "cwd";
} | {
  code?: number | null;
  type: "commandFinished";
} | {
  type: "bell";
} | {
  code?: number | null;
  type: "exited";
};

/** Identifies a terminal for the lifetime of the daemon. */
export type TerminalId = number;

/** What the daemon knows about a terminal. */
export type TerminalInfo = {
  /** The working directory: as reported by the shell (OSC 7), else the process's own (where the OS can tell), else the spawn directory. */
  cwd?: string | null;
  id: TerminalId;
  /** Exit code of the last shell command, if the shell reports it (OSC 133;D). */
  last_command_exit?: number | null;
  /** Process id of the program (also its process group). */
  pid?: number | null;
  /** The program that was started. */
  program: string;
  size: TermSize;
  status: TerminalStatus;
  /** The title: set by the program (OSC 0/2), else the spawn title. */
  title: string;
};

/** Names one terminal. */
export type TerminalRef = {
  id: TerminalId;
};

/** The result of [`Snapshot`]. */
export type TerminalSnapshot = {
  info: TerminalInfo;
  screen: Screen;
  /** The [`Output`] seq this snapshot reflects: subscribe with `since: seq`. */
  seq: number;
};

/** Whether a terminal's process is still running. */
export type TerminalStatus = {
  state: "running";
} | {
  code?: number | null;
  state: "exited";
};

/** Replace the bytes `start..end` with `text`. */
export type TextEdit = {
  /** One past the last byte replaced; `start` for a pure insert. */
  end: number;
  /** First byte replaced (UTF-8 offset, on a character boundary). */
  start: number;
  /** The replacement. */
  text: string;
};

/** The file's text encoding. Only UTF-8 is supported for now; other files fail to open with [`UNSUPPORTED_ENCODING`](super::codes::UNSUPPORTED_ENCODING). */
export type TextEncoding = "utf8" | "utf8Bom";

/** A range between two positions (`end` exclusive). */
export type TextRange = {
  /** One past the last position. */
  end: Pos;
  /** First position. */
  start: Pos;
};

/** A comment thread. */
export type Thread = {
  /** The code it is about. */
  anchor: ThreadAnchor;
  /** Where it lives besides Coqo. */
  backend: Backend;
  /** The comments, oldest first; at least one. */
  comments: Array<Comment>;
  /** Started, Unix milliseconds. */
  createdAt: number;
  /** The diff it was started in (a diff source's identity, such as `git:0:index..worktree`), if any. */
  diff?: string | null;
  /** The code host's side of a [`Backend::Host`] thread. */
  host?: HostThread | null;
  /** Id. */
  id: ThreadId;
  /** Resolved, Unix milliseconds. */
  resolvedAt?: number | null;
  /** The `threads/changes` seq of this state. */
  seq: number;
  /** Open or resolved. */
  status: ThreadStatus;
  /** Last changed, Unix milliseconds. */
  updatedAt: number;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** The code a thread is about. */
export type ThreadAnchor = {
  /** The lines as they were when the thread was started; absent for a thread on the whole file. */
  code?: CodeAnchor | null;
  /** The lines now, 1-based; as they were when orphaned. Absent for a thread on the whole file. */
  lines?: ThreadLines | null;
  /** `/`-separated path of the file, relative to the root. */
  path: string;
  /** Where `code` is in `version` now (absent with `code`). Its range is never in an open buffer: it is in the version as git sees it. */
  resolution?: AnchorResolution | null;
  /** The root `path` is relative to. */
  root: RootId;
  /** The diff side it was started on. */
  side: ThreadSide;
  /** The version of the file the lines are in: `worktree` for the new side of unstaged changes, `index` for their old side, `{"rev": "HEAD"}`, … A diff shows the thread on whichever side shows this version. */
  version: DiffSide;
};

/** An event of [`Changes`]. */
export type ThreadEvent = {
  /** The thread. */
  thread: Thread;
  type: "changed";
} | {
  /** Its id. */
  id: ThreadId;
  type: "deleted";
  /** Its workspace. */
  workspace: WorkspaceId;
};

/** Identifies a thread. Assigned by the daemon, never reused. */
export type ThreadId = number;

/** Lines of a file, 1-based, `end` inclusive (as diffs number them). */
export type ThreadLines = {
  /** The last line. */
  end: number;
  /** The first line. */
  start: number;
};

/** Result of [`List`]. */
export type ThreadList = {
  /** The `threads/changes` seq this list reflects; subscribe with `since: seq` to keep it current. */
  seq: number;
  /** The threads, oldest first, open and resolved. */
  threads: Array<Thread>;
};

/** One message the user sent in a thread ([`Ask`], [`Reply`]). */
export type ThreadMessage = {
  /** Sent, Unix milliseconds. */
  at: number;
  /** The message, markdown. */
  text: string;
  /** The session turn it started: the agent's reply is that turn. */
  turn: number;
};

/** Params of [`Get`], [`Resolve`] and [`Reopen`]. */
export type ThreadParams = {
  /** The thread. */
  id: ThreadId;
};

/** The side of a diff a thread was started on. */
export type ThreadSide = "old" | "new";

/** Whether a thread still needs attention. */
export type ThreadStatus = "open" | "resolved";

/** Where a host's token comes from. */
export type TokenOrigin = "keychain" | "gh";

/** How a node's text or badge is coloured. The theme decides what each means: `ok` is sage, `warn` sand, `error` rose and `info` blue. */
export type Tone = "default" | "muted" | "ok" | "warn" | "error" | "info";

/** A tool call, as first reported. */
export type ToolCall = {
  /** When the daemon recorded this report, in milliseconds since the Unix epoch (the daemon's clock). Set by Coqo, never by the agent: elapsed times come from it. */
  at?: number | null;
  /** Output or proposed changes. */
  content?: Array<ToolCallContent>;
  /** Id, unique within the session. */
  id: ToolCallId;
  /** Tool kind. */
  kind?: ToolKind;
  /** Files it touches. */
  locations?: Array<ToolCallLocation>;
  /** The MCP server and tool the call is to, when the agent's provider says (its ACP extension reads the agent's own shape, #1051). Left out otherwise: shared code never guesses it from a name or title. */
  mcp?: McpToolRef | null;
  /** The tool's name as the agent calls it, if the agent says (`Read`; an MCP tool in the agent's own naming). The Claude adapter sends it as `_meta.claudeCode.toolName`. Tool-use stats count by it. */
  name?: string | null;
  /** The command's output, when the agent shows it as a terminal: present, maybe empty, from the call's first report. */
  output?: ToolOutput | null;
  /** The tool call this one runs under, such as the call that started a subagent. Left out when the agent doesn't say. */
  parent?: ToolCallId | null;
  /** The tool's raw input, provider-specific. */
  rawInput?: unknown;
  /** The tool's raw output, provider-specific. */
  rawOutput?: unknown;
  /** Status. */
  status?: ToolCallStatus;
  /** Human-readable title, such as `Write pong.txt`. */
  title: string;
};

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

/** A tool the daemon runs. */
export type ToolInfo = {
  /** What it does, for the agent. */
  description: string;
  /** JSON Schema of the arguments (an object schema). */
  inputSchema: Record<string, unknown>;
  /** Who provides it (the wire name `mod` is kept for compatibility). */
  mod: string;
  /** The name agents see: 1 to 64 of `A-Z a-z 0-9 _ -`. */
  name: string;
  /** Whether it only reads. */
  readOnly?: boolean;
  /** Display name. */
  title?: string | null;
};

/** What kind of tool a call is, for icons and grouping (ACP `ToolKind`). */
export type ToolKind = "read" | "edit" | "delete" | "move" | "search" | "execute" | "think" | "fetch" | "switch_mode" | "other";

/** What a command printed, for a tool call whose agent runs the command itself and shows its output (a display terminal, not a daemon one). The chat shows it as a terminal block, live while the command runs. */
export type ToolOutput = {
  /** Set once the command ended. */
  exit?: ToolExit | null;
  /** The output so far. It may hold ANSI escape sequences. */
  text?: string;
};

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

/** One event of [`ToolsChanged`]: the set of tools changed; list again. */
export type ToolsChangedEvent = {
  /** How many times the set changed since the daemon started. */
  generation: number;
};

/** Params of `agents/tools`. */
export type ToolsParams = {
  /** Provider id. */
  provider: string;
  /** The workspace: its roots are where the agent's project settings live, and its open chats are where chat commands go. */
  workspace: string;
};

/** Params of [`Tools`] and the [`ToolsChanged`] topic. */
export type ToolsParams2 = {
  /** The workspace the tools are for. */
  workspace: WorkspaceId;
};

/** Result of [`Tools`]. */
export type ToolsResult = {
  /** The tools, by name. */
  tools: Array<ToolInfo>;
};

/** What happens to a touched symbol. */
export type TouchChange = "modify" | "remove";

/** An untracked file [`Discard`] moved to the trash. */
export type TrashedFile = {
  /** Why it can't be restored, for the user. */
  noRestore?: string | null;
  /** Repository-relative, as given. */
  path: string;
  /** What `fs/restore` takes to bring it back (undo), while this daemon runs; absent when it can't be, and `noRestore` says why. */
  restore?: string | null;
  /** Root-relative: what `fs/restore` takes as `path`. */
  rootPath: string;
};

/** A changed hunk the agent marked as needing no explanation. */
export type TrivialHunk = {
  /** The hunk's lines in the new file, 0-based, `end` inclusive; absent for the whole file. */
  lines?: LineRange | null;
  /** `/`-separated path relative to the root. */
  path: string;
  /** Why it is trivial. */
  reason?: string | null;
  /** The root `path` is relative to. */
  root: RootId;
};

/** A changed hunk that needs no explanation. */
export type TrivialHunkDraft = {
  /** Last line, inclusive. Default: `start_line`. */
  end_line?: number | null;
  /** The file, relative to the root or absolute inside the workspace. It may be deleted. */
  path: string;
  /** Why it is trivial ("formatting", "import order"). */
  reason?: string | null;
  /** Root id. Default: the scope's root, or the root an absolute path is in. */
  root?: RootId | null;
  /** First line of the hunk (1-based, in the new file). Default: the whole file. */
  start_line?: number | null;
};

/** One configuration's commands, for the trust prompt. */
export type TrustCommand = {
  before?: string | null;
  command: string;
  name: string;
};

/** Params of [`Trust`]. */
export type TrustParams = {
  /** [`TrustRequest::hash`], as the user saw it. */
  hash: string;
  workspace: WorkspaceId;
};

/** What trusting the shared file means: its content's hash and the commands it holds, to show the user before any of them runs. */
export type TrustRequest = {
  /** Every configuration of the file, in its order. */
  commands: Array<TrustCommand>;
  /** SHA-256 of the file's bytes, in lowercase hex: pass it to [`Trust`]. */
  hash: string;
};

/** Result of [`Supertypes`] and [`Subtypes`]. */
export type TypeHierarchyResult = {
  /** The super- or subtypes. */
  items: Array<HierarchyItem>;
};

/** A changed hunk no step covers and no trivial hunk lists. */
export type UncoveredHunk = {
  /** Lines added. */
  added: number;
  /** The first changed lines, `+` added and `-` removed, a few at most. */
  excerpt: string;
  /** Where it is in the new file, 0-based, `end` inclusive: its lines, or for lines only removed, the line before them (the first line when they were at the top). This is where to open it; `{0, 0}` for a deleted file. */
  newRange: LineRange;
  /** The removed lines in the old file, 0-based, `end` inclusive; absent when lines were only added. */
  oldRange?: LineRange | null;
  /** `/`-separated path relative to the root (the new path of a rename). */
  path: string;
  /** Lines removed. */
  removed: number;
  /** The old path of a rename. */
  renamedFrom?: string | null;
  /** The root. */
  root: RootId;
  /** Set when the hunk is a whole file (added, deleted, binary, renamed). */
  wholeFile?: WholeFile | null;
};

/** Params of `coqo/unsubscribe`. */
export type UnsubscribeParams = {
  /** The subscription to stop. */
  subscription: SubscriptionId;
};

/** Result of [`Untracked`]. */
export type UntrackedFiles = {
  /** The files in the folder, repository-relative, sorted. */
  files: Array<string>;
  /** There were more than [`UNTRACKED_LIST_CAP`]. */
  truncated?: boolean;
};

/** Params of `mods/update`. */
export type UpdateParams = {
  /** The commit the plan showed, 40 hex digits. */
  commit: string;
  /** The plan's consent hash, when it said `needsConsent`. */
  consentSha256?: string | null;
  /** The mod. */
  id: string;
};

/** Params of `mods/updatePlan`. */
export type UpdatePlanParams = {
  /** The commit to go to, 40 hex digits; the upstream head (or the highest newer tag's commit) when none. */
  commit?: string | null;
  /** The mod. */
  id: string;
};

/** Result of [`UpdateWorktree`]. */
export type UpdateResult = {
  /** The commit it is at now. */
  headSha: string;
  /** The commit it was at. */
  previousSha: string;
  /** The worktree. */
  worktree: PrWorktree;
};

/** Where the updater is. */
export type UpdateState = {
  kind: "off";
  /** The same, for people. */
  message: string;
  /** Why. */
  reason: OffReason;
} | {
  /** When the last check answered, in ms since the Unix epoch. */
  checkedAtMs?: number | null;
  kind: "upToDate";
} | {
  kind: "checking";
} | {
  kind: "downloading";
  /** Its version. */
  version: string;
} | {
  kind: "ready";
  /** The release. */
  release: ReleaseInfo;
} | {
  kind: "installed";
  /** The version installed. */
  version: string;
} | {
  /** When GitHub answered, in ms since the Unix epoch. */
  checkedAtMs: number;
  kind: "limited";
  /** What happened, for people. */
  message: string;
  /** When the daemon checks again, in ms since the Unix epoch. */
  retryAtMs: number;
} | {
  /** When, in ms since the Unix epoch. */
  checkedAtMs: number;
  kind: "failed";
  /** Why, for people. */
  message: string;
  /** The release it was about, if one was found. */
  version?: string | null;
};

/** Result of `update/status`, `update/check` and `update/install`. */
export type UpdateStatus = {
  /** The daemon's version. */
  current: string;
  /** Set while the daemon waits to restart (after an install, or `daemon/restartWhenIdle`). */
  restart?: RestartPending | null;
  /** The last update that was rolled back, and why. */
  rolledBack?: RolledBack | null;
  /** Where the updater is. */
  state: UpdateState;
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

/** Params of `mods/view`. */
export type ViewParams = {
  /** Whether it is a tab or a pane. */
  kind: ViewKind;
  /** The mod's id. */
  mod: string;
  /** A tab's params (`open_tab`'s); `null` if none. Part of what makes an instance: the same tab with other params is another instance. */
  params?: unknown;
  /** The tab's or pane's id in its manifest. */
  view: string;
  /** The workspace it shows. */
  workspace: string;
};

/** A view's state, in `mods/view`. */
export type ViewState = "loading" | "ready" | "off" | "stopped" | "crashed" | "failed" | "needs_consent" | "missing";

/** An event of `mods/view`: the instance's whole current state. */
export type ViewUpdate = {
  /** The instance, for `mods/event`. */
  instance: number;
  /** Why, for `crashed`, `failed` and `needs_consent`. */
  message?: string | null;
  /** How the view is. */
  state: ViewState;
  /** The title the mod last rendered (a tab's); the manifest's until then. */
  title?: string | null;
  /** The view tree, when `ready` (ADR 0055, "The view tree"). Parse it with `coqo_protocol::modview::parse_tree`. */
  tree?: unknown;
};

/** Params of [`VirtualDocument`]. */
export type VirtualDocumentParams = {
  /** The server that produced it ([`Location::server`]). */
  server: string;
  /** [`Location::uri`] of a [`Target::Virtual`]. */
  uri: string;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Result of [`VirtualDocument`]: read-only text. */
export type VirtualDocumentResult = {
  /** The language id, when known (`java`). */
  language?: string | null;
  /** The text. Positions of locations into it are in this text. */
  text: string;
  /** The URI. */
  uri: string;
};

/** A published walkthrough. */
export type Walkthrough = {
  /** How much of the scope's diff the steps cover. Computed when published, and again by `get` for a worktree scope (the work tree changes); absent from walkthroughs published before it existed. */
  coverage?: WalkthroughCoverage | null;
  /** Published (last published again), Unix milliseconds. */
  createdAt: number;
  /** Who published it. */
  createdBy: WalkthroughAuthor;
  /** How the change compares with the session's approved skeleton, as computed when published (ADR 0064 §8); absent when the session has no approved skeleton. `skeletons/drift` computes it again. */
  drift?: DriftReport | null;
  /** The agent's explanations of drift items, by item id: the ones it gave, and those it gave before (published again) that it did not give again. */
  driftNotes?: Array<DriftNote>;
  /** Id. */
  id: WalkthroughId;
  /** The change request it walks through, when it was published in that change request's local worktree or imported from it (#109). */
  pr?: WalkthroughPr | null;
  /** How many times it was published again, replacing itself in place: 0 the first time. */
  revision?: number;
  /** What it covers. */
  scope: WalkthroughScope;
  /** The reader's progress by step id; a step not listed is unread. Never written to committed files. */
  stepStates?: Record<string, unknown>;
  /** The steps, in reading order. */
  steps: Array<Step>;
  /** Where it is kept. */
  storage?: WalkthroughStorage;
  /** The change in a few sentences (markdown). */
  summary: string;
  /** What changed, in a few words. */
  title: string;
  /** Hunks that need no explanation. */
  trivialHunks?: Array<TrivialHunk>;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Who published a walkthrough. */
export type WalkthroughAuthor = {
  /** Its provider (`claude-code`), or `agent` if the session is unknown. */
  agent: string;
  /** The agent session. */
  session: SessionId;
};

/** An event of [`Changes`]. */
export type WalkthroughChange = {
  /** The walkthrough's id. */
  id: WalkthroughId;
  /** What happened. */
  kind: ChangeKind;
  /** It as it is now; absent when deleted. */
  summary?: WalkthroughSummary | null;
  /** Its workspace. */
  workspace: WorkspaceId;
};

/** How much of a walkthrough scope's diff its steps cover.  Every changed hunk of the scope (`git diff` without context, so each run of changed lines is one hunk; untracked files count for a worktree scope) is **covered** when a step's anchor overlaps its lines in the new file (lines only removed: an anchor on the line before or after them), else **trivial** when `trivial_hunks` lists it (by the same overlap, or the whole file), else **uncovered**. */
export type WalkthroughCoverage = {
  /** Hunks a step's anchor covers. */
  covered: number;
  /** Changed hunks in the scope. */
  total: number;
  /** Hunks `trivial_hunks` lists (and no step covers). */
  trivial: number;
  /** Why the diff could not be computed (not a git repository, git unavailable, no commits yet); the counts are 0 then. */
  unavailable?: string | null;
  /** The uncovered hunks (`total - covered - trivial` of them), at most [`MAX_UNCOVERED`] (a summary: [`SUMMARY_UNCOVERED`]). */
  uncovered?: Array<UncoveredHunk>;
};

/** A code walkthrough as an agent publishes it with `publish_walkthrough`: the change in the order a reader should follow it (entry point → flow → data → logic → edge cases → tests), every step anchored to code. Coqo fills in the id, the author and the time. Lines are 1-based. */
export type WalkthroughDraft = {
  /** After building an approved skeleton: one line per drift item (`publish_walkthrough`'s result lists them, `DRIFT: n items`) that you leave as it is, saying why the code differs from the skeleton. Kept by item id when you publish again; fix the code instead where the skeleton was right. */
  drift_notes?: Array<DriftNote>;
  /** The id of this session's walkthrough this one replaces (publishing it again after a fix). Default: the session's latest walkthrough with the same title and scope is replaced, if there is one; otherwise this is a new walkthrough. */
  replaces?: string | null;
  /** Refuse to publish while a changed hunk of the scope is neither in a step's anchors nor in `trivial_hunks` (each is listed). Default: publish, and list the uncovered hunks in the result and to the reader. */
  require_coverage?: boolean;
  /** What the walkthrough covers. */
  scope: ScopeDraft;
  /** The steps, in reading order: 1 to 100. */
  steps: Array<StepDraft>;
  /** The change in two to five sentences (markdown): what it does and why. */
  summary: string;
  /** What changed, in a few words ("Volume discount for bulk orders"). */
  title: string;
  /** Changed hunks no step needs to explain (formatting, imports, renames), so the coverage check does not flag them. */
  trivial_hunks?: Array<TrivialHunkDraft>;
};

/** Identifies a walkthrough: a slug of its title and a random suffix, e.g. `volume-discount-3f2a9c1b`. Assigned by the daemon; also the committed file's name. */
export type WalkthroughId = string;

/** Result of [`List`]. */
export type WalkthroughList = {
  /** Newest first. */
  walkthroughs: Array<WalkthroughSummary>;
};

/** A file location, for opening a walkthrough where it starts. */
export type WalkthroughLocation = {
  /** The anchored lines when published, 0-based, `end` inclusive. */
  lines: LineRange;
  /** `/`-separated path relative to the root. */
  path: string;
  /** The root. */
  root: RootId;
};

/** The `walkthrough.mode` setting and a session's own choice: when the agent publishes a walkthrough (ADR 0062). */
export type WalkthroughMode = "always" | "auto" | "never";

/** Event of [`ModeChanged`]: some session's mode, or the setting, may have changed; ask again. */
export type WalkthroughModeChanged = Record<string, unknown>;

/** Params of [`GetMode`]. */
export type WalkthroughModeParams = {
  /** The agent session. */
  session: SessionId;
};

/** Result of [`GetMode`]. */
export type WalkthroughModeResult = {
  /** The mode in effect: the session's own choice, else the setting's. */
  mode: WalkthroughMode;
};

/** Params of [`Get`]. */
export type WalkthroughParams = {
  /** The walkthrough. */
  id: WalkthroughId;
};

/** The change request a walkthrough is of (a GitHub pull request), and the head commit it was made for: a newer head makes it outdated (#109). */
export type WalkthroughPr = {
  /** Its head commit when the walkthrough was made. */
  headSha: string;
  /** The change request. */
  id: ChangeRef;
};

/** One thing wrong with a draft. */
export type WalkthroughProblem = {
  /** What is wrong and how to fix it. */
  message: string;
  /** Where, as a JSON path into the draft: `steps[2].anchors[0].end_line` (empty for the whole draft). */
  path: string;
};

/** The `data` of [`INVALID_WALKTHROUGH`](super::codes::INVALID_WALKTHROUGH). */
export type WalkthroughProblems = {
  /** Every problem found, in document order. */
  problems: Array<WalkthroughProblem>;
};

/** What a stored walkthrough covers, with its revisions resolved. */
export type WalkthroughScope = {
  /** The base revision as the agent named it (`HEAD`, `main`). */
  base?: string | null;
  /** The base commit when published (absent outside a git repository). */
  baseCommit?: string | null;
  /** The head revision as named; absent for the working tree. */
  head?: string | null;
  /** The head commit when published; absent for the working tree. */
  headCommit?: string | null;
  /** Worktree, commits or a pull request. */
  kind: ScopeKind;
  /** The workspace root (repository) of the change. */
  root: RootId;
};

/** Where a walkthrough is kept. */
export type WalkthroughStorage = {
  /** Why the committed file could not be written, or the comment could not be posted; the walkthrough is kept locally anyway. */
  error?: string | null;
  /** Local, or committed too. */
  mode: StorageMode;
  /** The committed file, relative to the scope's root (`.coqo/walkthroughs/<id>.json`), or the PR comment's URL. */
  path?: string | null;
  /** The change request it will be posted to as soon as the user confirms ([`Attach`]): the repository's first post asks first. */
  pending_pr?: ChangeRef | null;
};

/** A walkthrough in a list, the transcript and change events. */
export type WalkthroughSummary = {
  /** How much of the diff the steps cover, with at most [`SUMMARY_UNCOVERED`] of the uncovered hunks listed. */
  coverage?: WalkthroughCoverage | null;
  /** Published (last published again), Unix milliseconds. */
  createdAt: number;
  /** Its drift report in numbers, when the session has an approved skeleton (ADR 0064 §8). */
  drift?: DriftCounts | null;
  /** Id. */
  id: WalkthroughId;
  /** How many are marked with a question. */
  questions?: number;
  /** How many times it was published again: 0 the first time. */
  revision?: number;
  /** Worktree, commits or a pull request. */
  scope: ScopeKind;
  /** The publishing session. */
  session: SessionId;
  /** The first step's first anchor, where a reader starts. */
  start?: WalkthroughLocation | null;
  /** How many steps. */
  steps: number;
  /** Local or committed. */
  storage: StorageMode;
  /** Title. */
  title: string;
  /** How many are marked understood. */
  understood?: number;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** Params of the [`Watch`] topic. */
export type WatchParams = {
  /** The question. */
  id: QuestionId;
  /** The watching agent session: the one that asked. */
  session: string;
  /** The watching session's workspace. */
  workspace: WorkspaceId;
};

/** Params of [`Watch`]. */
export type WatchSkeletonParams = {
  /** The skeleton. */
  id: SkeletonId;
  /** The revision. Default: the latest. */
  revision?: number | null;
  /** The proposing agent session. */
  session: string;
  /** The proposing session's workspace. */
  workspace: WorkspaceId;
};

/** Result of `coqo/hello`, sent by the server. */
export type Welcome = {
  /** The server's build id. Equal builds are compatible by definition; different builds are compatible when the protocol versions are. */
  build: string;
  /** A server-assigned id for this connection, unique per server process. */
  connection: number;
  /** The encoding both sides use from the next frame on. */
  encoding: Encoding;
  /** The negotiated version for this connection. */
  negotiated: ProtocolVersion;
  /** The server's protocol version. */
  protocol: ProtocolVersion;
  /** What the server is, e.g. `coqod`. */
  server: string;
};

/** A changed file a hunk stands for as a whole. */
export type WholeFile = "added" | "deleted" | "binary" | "renamed";

/** One window's editor context for the workspace it shows. */
export type WindowContext = {
  /** Whether the window has the keyboard focus. */
  focused?: boolean;
  /** Its file tabs, in tab order. */
  tabs: Array<EditorTab>;
};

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

/** One event of the [`Events`] topic. */
export type WorkspaceEvent = {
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
} | {
  /** The workspace. */
  id: WorkspaceId;
  /** The entry. */
  key: string;
  type: "stateChanged";
  /** The new value; `null` if it was removed. */
  value: unknown;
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

/** Params of `agents/permissionRules`. */
export type WorkspaceRulesParams = {
  /** The workspace id. */
  workspace: string;
};

/** A workspace's own settings file. */
export type WorkspaceSettings = {
  /** Its `.coqo/settings.toml`, in its first root. */
  file: FileSettings;
  /** The workspace. */
  workspace: WorkspaceId;
};

/** A workspace's persisted state document, e.g. `tabs`, `layout`, `settings`. The keys and values belong to the UI; the daemon only stores them. */
export type WorkspaceState = {
  /** State entries by key. */
  entries: Record<string, unknown>;
  /** The event-log `seq` this snapshot reflects (see [`ListResult::seq`]). */
  seq: number;
};

/** A symbol somewhere in the workspace (or its dependencies). */
export type WorkspaceSymbol = {
  /** The symbol containing it (a class, a package). */
  container?: string | null;
  /** What it is. */
  kind: SymbolKind2;
  /** The name. */
  name: string;
  /** Its range, unless the server left it for later. */
  range?: TextRange | null;
  /** The server that found it. */
  server: string;
  /** Where it is. */
  target: Target2;
  /** The server's URI for it. */
  uri: string;
};

/** Params of [`WorkspaceSymbols`]. */
export type WorkspaceSymbolsParams = {
  /** At most this many symbols (default 200). */
  limit?: number | null;
  /** What to look for (servers match fuzzily). */
  query: string;
  /** The workspace: every running server of it is asked. */
  workspace: WorkspaceId;
};

/** Result of [`WorkspaceSymbols`]. */
export type WorkspaceSymbolsResult = {
  /** Servers that failed. */
  problems?: Array<ServerProblem>;
  /** The symbols, merged across servers. */
  symbols: Array<WorkspaceSymbol>;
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

/** Requests: method name → params and result. */
export interface Requests {
  /** Handshake. Always the first request, always JSON. (client→server) */
  "coqo/hello": { params: Hello; result: Welcome };
  /** Start a subscription to a topic. (client→server) */
  "coqo/subscribe": { params: SubscribeParams; result: SubscribeResult };
  /** Stop a subscription. Result is true if it existed. (client→server) */
  "coqo/unsubscribe": { params: UnsubscribeParams; result: boolean };
  /** Daemon version, pid, uptime, attached clients, busy work and idle policy. (client→server) */
  "daemon/status": { params: null; result: DaemonStatus };
  /** Stop the daemon. Refused while work is busy unless `force` is set. (client→server) */
  "daemon/shutdown": { params: ShutdownParams; result: ShutdownResult };
  /** Exit once no agent turn runs (or now), so the next client starts the installed daemon. (client→server) */
  "daemon/restartWhenIdle": { params: RestartParams; result: RestartResult };
  /** Where the in-app updater is. (client→server) */
  "update/status": { params: null; result: UpdateStatus };
  /** Check GitHub Releases now; download and verify a newer release. (client→server) */
  "update/check": { params: null; result: UpdateStatus };
  /** Swap the verified release in and restart the daemon once agents are idle. (client→server) */
  "update/install": { params: InstallParams; result: UpdateStatus };
  /** Fetch a theme file shared on the web (https only, at most 256 KiB of text). (client→server) */
  "themes/download": { params: DownloadParams; result: DownloadResult };
  /** Open (creating if needed) the workspace for a folder, or reopen one by id. (client→server) */
  "workspace/open": { params: OpenParams; result: WorkspaceInfo };
  /** Every known workspace, with the event-log seq the snapshot reflects. (client→server) */
  "workspace/list": { params: null; result: ListResult };
  /** One workspace. (client→server) */
  "workspace/get": { params: WorkspaceParams; result: WorkspaceInfo };
  /** Close a workspace (stops its watchers). (client→server) */
  "workspace/close": { params: WorkspaceParams; result: WorkspaceInfo };
  /** Forget a workspace and its daemon-side data. Result is true if it existed. (client→server) */
  "workspace/remove": { params: WorkspaceParams; result: boolean };
  /** Add a folder root to a workspace. (client→server) */
  "workspace/addRoot": { params: AddRootParams; result: WorkspaceInfo };
  /** Remove a folder root from a workspace. (client→server) */
  "workspace/removeRoot": { params: RemoveRootParams; result: WorkspaceInfo };
  /** Rename a workspace. (client→server) */
  "workspace/rename": { params: RenameParams; result: WorkspaceInfo };
  /** Set the colour and icon of a workspace's rail button (every client follows the Changed event). (client→server) */
  "workspace/setAppearance": { params: SetAppearanceParams; result: WorkspaceInfo };
  /** Set the workspace rail's order (every client follows the Changed events). (client→server) */
  "workspace/reorder": { params: ReorderParams; result: null };
  /** A workspace's persisted state document (tabs, layout, settings overrides). (client→server) */
  "workspace/getState": { params: WorkspaceParams; result: WorkspaceState };
  /** Set (or, with null, remove) one workspace state entry. (client→server) */
  "workspace/setState": { params: SetStateParams; result: null };
  /** List a directory in a workspace root. (client→server) */
  "fs/list": { params: PathParams; result: ListDirResult };
  /** Metadata of one path in a workspace root. (client→server) */
  "fs/stat": { params: PathParams; result: FileStat };
  /** Read a file in a workspace root, up to a size limit. (client→server) */
  "fs/read": { params: ReadParams; result: ReadResult };
  /** Create an empty file or a folder in a workspace root (daemon token only). (client→server) */
  "fs/create": { params: CreateParams; result: EntryResult };
  /** Rename or move an entry within a workspace root; open buffers follow it (daemon token only). (client→server) */
  "fs/rename": { params: RenameParams2; result: EntryResult };
  /** Copy a file or folder within a workspace root, naming the copy ' copy', ' copy 2' where the name is taken (daemon token only). (client→server) */
  "fs/copy": { params: CopyParams; result: EntryResult };
  /** Move an entry to the OS trash, or delete it for good with permanent (daemon token only). (client→server) */
  "fs/delete": { params: DeleteParams; result: DeleteResult };
  /** Bring back an entry fs/delete deleted, from the OS trash or Coqo's copy (daemon token only). (client→server) */
  "fs/restore": { params: RestoreParams; result: EntryResult };
  /** Fuzzy-find files in an open workspace from the daemon's file index (daemon token only). (client→server) */
  "fs/find": { params: FindParams; result: FindResult };
  /** Every agent provider, with whether it is available. (client→server) */
  "agents/providers": { params: null; result: Array<ProviderInfo> };
  /** Run a provider's daemon action at the user's request: a setup action (such as installing its adapter), or a row's action from agents/tools with its target. (client→server) */
  "agents/runAction": { params: RunActionParams; result: ProviderInfo };
  /** A provider's MCP servers and plugins in a workspace, with their actions (null lists: not reported). (client→server) */
  "agents/tools": { params: ToolsParams; result: AgentTools };
  /** Send a provider action's chat command as a prompt to the workspace's open chats of that provider (marked from: settings). (client→server) */
  "agents/chatCommand": { params: ChatCommandParams; result: ChatCommandResult };
  /** Agent sessions, with the sessions/changes seq the list reflects. (client→server) */
  "sessions/list": { params: ListSessionsParams; result: SessionList };
  /** One session's folded state and the seq of its last update. (client→server) */
  "sessions/get": { params: SessionParams; result: SessionSnapshot };
  /** Start an agent session with a provider. (client→server) */
  "sessions/create": { params: CreateSessionParams; result: SessionInfo };
  /** Start a turn; it runs in the daemon and streams on sessions/updates. (client→server) */
  "sessions/prompt": { params: PromptParams; result: PromptResult };
  /** The bytes of an image a prompt carried, by its coqo-blob: hash. (client→server) */
  "agents/image": { params: ImageParams; result: ImageResult };
  /** Cancel the running turn. Result is true if one was running. (client→server) */
  "sessions/cancel": { params: SessionParams; result: boolean };
  /** Answer a pending permission request. (client→server) */
  "sessions/respondPermission": { params: RespondPermissionParams; result: null };
  /** Switch a session's mode. (client→server) */
  "sessions/setMode": { params: SetModeParams; result: null };
  /** Set (or clear) a session's own skeleton mode: always, auto or never. (client→server) */
  "sessions/setSkeletonMode": { params: SetSkeletonModeParams; result: null };
  /** Set (or clear) a session's own walkthrough mode: always, auto or never. (client→server) */
  "sessions/setWalkthroughMode": { params: SetWalkthroughModeParams; result: null };
  /** Change one of a session's config options (model, effort, a toggle, …). (client→server) */
  "sessions/setConfigOption": { params: SetConfigOptionParams; result: null };
  /** The agent's status line, progress and claimed state (session tokens: own session). (client→server) */
  "sessions/setStatus": { params: SetStatusParams; result: SessionInfo };
  /** Give a session the user's title (kept across restarts; the agent's title no longer replaces it). (client→server) */
  "sessions/rename": { params: RenameParams3; result: SessionInfo };
  /** Reopen a closed session; its next prompt resumes the agent's session. (client→server) */
  "sessions/reopen": { params: SessionParams; result: SessionInfo };
  /** Send the session's last prompt again, as a new turn. (client→server) */
  "sessions/retry": { params: SessionParams; result: PromptResult };
  /** Move a session to its agent's own CLI in a daemon terminal, between turns. (client→server) */
  "sessions/openInTerminal": { params: OpenInTerminalParams; result: TerminalId };
  /** Bring a session that runs in its agent's CLI back to the chat. (client→server) */
  "sessions/backToChat": { params: SessionParams; result: boolean };
  /** End a session; its transcript stays readable. Result is true if it was open. (client→server) */
  "sessions/close": { params: SessionParams; result: boolean };
  /** A workspace's permission rules (auto-approve and auto-reject), oldest first. (client→server) */
  "agents/permissionRules": { params: WorkspaceRulesParams; result: Array<PermissionRule> };
  /** Delete a permission rule. Result is true if it existed. (client→server) */
  "agents/deletePermissionRule": { params: RuleParams; result: boolean };
  /** Which agent sessions last changed files of a workspace, most recent first (with each one's title and provider). (client→server) */
  "agents/changedBy": { params: ChangedByParams; result: ChangedByResult };
  /** How many files agent sessions changed since a time (every workspace, or one), in all and by session. (client→server) */
  "agents/changedSince": { params: ChangedSinceParams; result: ChangedSinceResult };
  /** Open (or join) the buffer of a file: text, rev and a replica id. (client→server) */
  "buffer/open": { params: OpenParams2; result: OpenResult };
  /** Undo one change (typically an agent's), transformed past later changes. (client→server) */
  "buffer/revertChange": { params: RevertParams; result: RevertResult };
  /** Write the buffer to its file atomically. (client→server) */
  "buffer/save": { params: SaveParams; result: SaveResult };
  /** A replica is done with a buffer; it unloads once unsubscribed. (client→server) */
  "buffer/close": { params: CloseParams; result: null };
  /** Every symbol of an open buffer (tree-sitter tags), flat, with container paths. (client→server) */
  "syntax/symbols": { params: SyntaxParams; result: SymbolsResult };
  /** The symbols of an open buffer as a tree. (client→server) */
  "syntax/outline": { params: SyntaxParams; result: OutlineResult };
  /** The foldable line ranges of an open buffer. (client→server) */
  "syntax/folding": { params: SyntaxParams; result: FoldingResult };
  /** Every language server Coqo knows, how it would run, and its instances in the workspace. (client→server) */
  "lsp/servers": { params: ServersParams; result: ServersResult };
  /** Run a language server in the workspace (the bolt switched on). (client→server) */
  "lsp/start": { params: ServerParams; result: ServerInfo };
  /** Shut a language server down in the workspace (the bolt switched off). (client→server) */
  "lsp/stop": { params: ServerParams; result: ServerInfo };
  /** Where the symbol at a position is defined. (client→server) */
  "lsp/definition": { params: AtParams; result: NavResult };
  /** Where the symbol at a position is declared. (client→server) */
  "lsp/declaration": { params: AtParams; result: NavResult };
  /** Where the type of the symbol at a position is defined. (client→server) */
  "lsp/typeDefinition": { params: AtParams; result: NavResult };
  /** Implementations and overrides of the symbol at a position. (client→server) */
  "lsp/implementation": { params: AtParams; result: NavResult };
  /** Every use of the symbol at a position. (client→server) */
  "lsp/references": { params: ReferencesParams; result: NavResult };
  /** The symbol's occurrences in its document. (client→server) */
  "lsp/highlights": { params: AtParams; result: HighlightsResult };
  /** A document's outline, from its language servers. (client→server) */
  "lsp/documentSymbols": { params: DocParams; result: DocumentSymbolsResult };
  /** Symbols matching a query, from every running server of the workspace. (client→server) */
  "lsp/workspaceSymbols": { params: WorkspaceSymbolsParams; result: WorkspaceSymbolsResult };
  /** The type at a position, to expand into a type hierarchy. (client→server) */
  "lsp/prepareTypeHierarchy": { params: AtParams; result: PrepareHierarchyResult };
  /** The types a hierarchy item extends or implements. (client→server) */
  "lsp/supertypes": { params: HierarchyParams; result: TypeHierarchyResult };
  /** The types extending or implementing a hierarchy item. (client→server) */
  "lsp/subtypes": { params: HierarchyParams; result: TypeHierarchyResult };
  /** The callable at a position, to expand into a call hierarchy. (client→server) */
  "lsp/prepareCallHierarchy": { params: AtParams; result: PrepareHierarchyResult };
  /** Who calls a hierarchy item. (client→server) */
  "lsp/incomingCalls": { params: HierarchyParams; result: CallsResult };
  /** What a hierarchy item calls. (client→server) */
  "lsp/outgoingCalls": { params: HierarchyParams; result: CallsResult };
  /** Navigation from a document outside the workspace, asked of the server that showed it. (client→server) */
  "lsp/navigateOutside": { params: OutsideAtParams; result: NavResult };
  /** The read-only text of a virtual location (a class in a jar, decompiled sources). (client→server) */
  "lsp/virtualDocument": { params: VirtualDocumentParams; result: VirtualDocumentResult };
  /** What the servers say about the symbol at a position. (client→server) */
  "lsp/hover": { params: AtParams; result: HoverResult };
  /** The signature of the call being typed. (client→server) */
  "lsp/signatureHelp": { params: AtParams; result: SignatureHelpResult };
  /** Completions at the cursor. (client→server) */
  "lsp/completion": { params: CompletionParams; result: CompletionResult };
  /** A completion's lazily computed details. (client→server) */
  "lsp/resolveCompletion": { params: ResolveParams; result: CompletionItem };
  /** Whether, and what, can be renamed at a position. (client→server) */
  "lsp/prepareRename": { params: AtParams; result: PrepareRenameResult };
  /** Rename a symbol everywhere, optionally applying the edit through the buffers. (client→server) */
  "lsp/rename": { params: RenameParams4; result: EditResult };
  /** Fixes and refactorings for a range. (client→server) */
  "lsp/codeActions": { params: CodeActionsParams; result: CodeActionsResult };
  /** Apply a code action: its edit, then its command. (client→server) */
  "lsp/applyCodeAction": { params: ApplyCodeActionParams; result: EditResult };
  /** Inline hints for a range. (client→server) */
  "lsp/inlayHints": { params: RangeParams; result: InlayHintsResult };
  /** Semantic classification of a document or range. (client→server) */
  "lsp/semanticTokens": { params: SemanticTokensParams; result: SemanticTokensResult };
  /** Format a document or range, optionally applying it. (client→server) */
  "lsp/format": { params: FormatParams; result: FormatResult };
  /** A document's diagnostics now. (client→server) */
  "lsp/diagnostics": { params: DocParams; result: DiagnosticsResult };
  /** The ⚡ bolt's languages in a workspace: on or off and why, their server's state and memory (starts what should be on). (client→server) */
  "intellisense/list": { params: ListParams; result: ListResult2 };
  /** Switch a language's server on or off in a workspace, and remember it. (client→server) */
  "intellisense/set": { params: SetParams; result: LanguageInfo };
  /** Install a language's missing server, in the background (fails when Coqo can't install it here). (client→server) */
  "intellisense/install": { params: InstallParams2; result: LanguageInfo };
  /** Answer the one-click question a language's row asks (trust a Gradle wrapper); its server restarts. (client→server) */
  "intellisense/answer": { params: AnswerParams; result: LanguageInfo };
  /** Every language server: what runs it (the user's or Coqo's), Coqo's installs, updates and what an install fetches. (client→server) */
  "langservers/list": { params: ListParams2; result: ListResult3 };
  /** Install or update a server to its pinned version under Coqo's data folder, in the background. (client→server) */
  "langservers/install": { params: ServerParams2; result: ManagedServer };
  /** Stop a running server install. (client→server) */
  "langservers/cancel": { params: ServerParams2; result: ManagedServer };
  /** Delete Coqo's installs of a server. (client→server) */
  "langservers/remove": { params: ServerParams2; result: ManagedServer };
  /** Use the previous version of a server Coqo kept. (client→server) */
  "langservers/rollback": { params: ServerParams2; result: ManagedServer };
  /** Start a program (or the login shell) in a new daemon-owned PTY. (client→server) */
  "terminal/spawn": { params: SpawnParams; result: TerminalInfo };
  /** Every terminal, running or exited. (client→server) */
  "terminal/list": { params: null; result: Array<TerminalInfo> };
  /** A terminal's screen and the terminal/output seq it reflects. (client→server) */
  "terminal/snapshot": { params: TerminalRef; result: TerminalSnapshot };
  /** Write to a terminal's PTY. Send the next one after this one's response. (client→server) */
  "terminal/input": { params: InputParams; result: null };
  /** Resize a terminal, in cells. (client→server) */
  "terminal/resize": { params: ResizeParams; result: null };
  /** Move a terminal's viewport through its scrollback. (client→server) */
  "terminal/scroll": { params: ScrollParams; result: null };
  /** Kill a terminal's process group and forget it. True if it existed. (client→server) */
  "terminal/close": { params: TerminalRef; result: boolean };
  /** What the windows showing a workspace have open, focused window first. (client→server) */
  "editor/getContext": { params: GetContextParams; result: EditorContext };
  /** Ask the UI to open a file and select a range. (client→server) */
  "editor/reveal": { params: RevealParams; result: RevealResult };
  /** The MCP tools the daemon runs, as the coqo-editor bridge offers them. (client→server) */
  "mcp/tools": { params: ToolsParams2; result: ToolsResult };
  /** Call one of the daemon's MCP tools for an agent session. (client→server) */
  "mcp/call": { params: CallParams; result: CallResult };
  /** A workspace's questions and notes, anchors resolved now, with the changes seq. (client→server) */
  "questions/list": { params: ListParams3; result: QuestionList };
  /** One question, anchors resolved now. (client→server) */
  "questions/get": { params: QuestionParams; result: Question };
  /** Answer an open question. (client→server) */
  "questions/answer": { params: AnswerParams2; result: Question };
  /** Close a question without an answer, or a note. (client→server) */
  "questions/dismiss": { params: QuestionParams; result: Question };
  /** The user asks an agent session about code: a thread pinned to it. (client→server) */
  "questions/ask": { params: AskParams; result: Question };
  /** A follow-up in a thread the user started. (client→server) */
  "questions/reply": { params: ReplyParams; result: Question };
  /** An agent asks a question or adds a note pinned to code. (client→server) */
  "questions/create": { params: CreateParams2; result: Question };
  /** A root's repository: branch and changed paths. (client→server) */
  "git/status": { params: StatusParams; result: StatusResult };
  /** The files of one untracked folder, listed on demand. (client→server) */
  "git/untracked": { params: FolderParams; result: UntrackedFiles };
  /** Add an untracked folder to the repository's .gitignore. (client→server) */
  "git/ignore": { params: FolderParams; result: null };
  /** One file's hunks between two sides (work tree, index, a revision). (client→server) */
  "git/diff": { params: DiffParams; result: FileDiff };
  /** The files that differ between two sides, with line counts. (client→server) */
  "git/diffFiles": { params: DiffFilesParams; result: DiffFilesResult };
  /** Stage whole files, or chosen lines of one file. (client→server) */
  "git/stage": { params: StageParams; result: null };
  /** Unstage whole files, or chosen lines of one file. (client→server) */
  "git/unstage": { params: StageParams; result: null };
  /** Throw away unstaged changes: files or lines back to the index version, untracked files to the trash. (client→server) */
  "git/discard": { params: DiscardParams; result: DiscardResult };
  /** Commit what is staged, or amend. (client→server) */
  "git/commit": { params: CommitParams; result: CommitResult };
  /** Local and remote branches. (client→server) */
  "git/branches": { params: RepoParams; result: BranchesResult };
  /** Switch to a branch. (client→server) */
  "git/switchBranch": { params: SwitchBranchParams; result: null };
  /** Create a branch, and optionally switch to it. (client→server) */
  "git/createBranch": { params: CreateBranchParams; result: null };
  /** The stash, newest first. (client→server) */
  "git/stashList": { params: RepoParams; result: StashListResult };
  /** Stash the changes. (client→server) */
  "git/stashPush": { params: StashPushParams; result: StashPushResult };
  /** Apply a stash and drop it. (client→server) */
  "git/stashPop": { params: StashParams; result: null };
  /** Apply a stash and keep it. (client→server) */
  "git/stashApply": { params: StashParams; result: null };
  /** Drop a stash. (client→server) */
  "git/stashDrop": { params: StashParams; result: null };
  /** Which commit last changed each line of a file. (client→server) */
  "git/blame": { params: BlameParams; result: BlameResult };
  /** One commit in full: message, author, committer, parents, refs. (client→server) */
  "git/commitDetails": { params: CommitDetailsParams; result: CommitDetailsResult };
  /** Commits newest first, a page at a time, with graph lanes. (client→server) */
  "git/log": { params: LogParams; result: LogResult };
  /** Fetch from the current branch's remote (or all), with the user's git; never prompts. (client→server) */
  "git/fetch": { params: FetchParams; result: FetchResult };
  /** Pull the current branch: fast-forward only unless a mode says rebase or merge. (client→server) */
  "git/pull": { params: PullParams; result: PullResult };
  /** Push the current branch (-u when it has no upstream); never forced. (client→server) */
  "git/push": { params: RepoParams; result: PushResult };
  /** Clone a repository into a new folder with the user's git; never prompts. (client→server) */
  "git/clone": { params: CloneParams; result: CloneResult };
  /** Every worktree of a root's repository, with its branch and change count. (client→server) */
  "git/worktrees": { params: WorktreesParams; result: WorktreesResult };
  /** Check a branch out in a new worktree and open a workspace on it. (client→server) */
  "git/addWorktree": { params: AddWorktreeParams; result: AddWorktreeResult };
  /** Remove a worktree (never forced, never the main one) and forget its workspaces. (client→server) */
  "git/removeWorktree": { params: RemoveWorktreeParams; result: RemoveWorktreeResult };
  /** The alerts not dismissed, newest first, with the changes seq. (client→server) */
  "alerts/list": { params: ListParams4; result: AlertList };
  /** Mark alerts (or an agent session's) read. (client→server) */
  "alerts/markRead": { params: MarkReadParams; result: AlertsChanged };
  /** Hide alerts. (client→server) */
  "alerts/dismiss": { params: DismissParams; result: AlertsChanged };
  /** Hide every alert, or a workspace's. (client→server) */
  "alerts/dismissAll": { params: DismissAllParams; result: AlertsChanged };
  /** Do-not-disturb and the alert sources, muted or not. (client→server) */
  "alerts/settings": { params: null; result: AlertSettingsInfo };
  /** Change do-not-disturb or mute sources. (client→server) */
  "alerts/setSettings": { params: SetSettingsParams; result: AlertSettingsInfo };
  /** A workspace's walkthroughs, newest first. (client→server) */
  "walkthroughs/list": { params: ListParams5; result: WalkthroughList };
  /** One walkthrough, anchors resolved against the files as they are now. (client→server) */
  "walkthroughs/get": { params: WalkthroughParams; result: Walkthrough };
  /** Forget a walkthrough (and optionally its committed file). (client→server) */
  "walkthroughs/delete": { params: DeleteParams2; result: boolean };
  /** Mark a step unread, understood or with a question. (client→server) */
  "walkthroughs/setStepState": { params: SetStepStateParams; result: WalkthroughSummary };
  /** An agent publishes a walkthrough; every problem of a bad draft is reported at once. (client→server) */
  "walkthroughs/create": { params: CreateParams3; result: Walkthrough };
  /** The walkthrough mode in effect for a session: its own choice, else the walkthrough.mode setting. (client→server) */
  "walkthroughs/mode": { params: WalkthroughModeParams; result: WalkthroughModeResult };
  /** A workspace's comment threads, anchors resolved now, with the changes seq. (client→server) */
  "threads/list": { params: ListParams6; result: ThreadList };
  /** One thread, anchors resolved now. (client→server) */
  "threads/get": { params: ThreadParams; result: Thread };
  /** Start a thread on lines of a file version (or the whole file). (client→server) */
  "threads/create": { params: CreateParams4; result: Thread };
  /** Add the user's comment to a thread. (client→server) */
  "threads/reply": { params: ReplyParams2; result: Thread };
  /** Change one of the user's comments. (client→server) */
  "threads/editComment": { params: EditCommentParams; result: Thread };
  /** Delete one of the user's comments; an empty thread goes with it. (client→server) */
  "threads/deleteComment": { params: CommentParams; result: DeleteCommentResult };
  /** Mark a thread resolved. (client→server) */
  "threads/resolve": { params: ThreadParams; result: Thread };
  /** Open a resolved thread again. (client→server) */
  "threads/reopen": { params: ThreadParams; result: Thread };
  /** The user's pending review: the comments not sent yet. (client→server) */
  "review/pending": { params: ReviewParams; result: PendingReview };
  /** Delete the pending review's comments. (client→server) */
  "review/discard": { params: ReviewParams; result: DiscardResult2 };
  /** Send the pending review to an agent session in one prompt, then clear pending. (client→server) */
  "review/send": { params: SendReviewParams; result: SentReview };
  /** An agent session replies in a review thread of its workspace, optionally resolving it. (client→server) */
  "review/reply": { params: AgentReplyParams; result: Thread };
  /** Replace a search's matches in chosen files: open buffers are edited, other files written. (client→server) */
  "search/replace": { params: ReplaceParams; result: ReplaceResult };
  /** Definitions across a workspace by fuzzy name (the tree-sitter symbol index), with kind and path filters. (client→server) */
  "symbols/search": { params: SearchParams; result: SearchResult };
  /** The approximate definition of the identifier at a position, with no language server. (client→server) */
  "symbols/definitionAt": { params: PositionParams; result: DefinitionResult };
  /** The approximate references of the identifier at a position, with no language server. (client→server) */
  "symbols/referencesAt": { params: ReferencesParams2; result: ReferencesResult };
  /** The code host providers and every host: who is signed in, from where (Coqo's keychain or gh), scopes, problems. (client→server) */
  "codehosts/list": { params: ListParams7; result: CodeHostsList };
  /** Add a code host (a GitHub Enterprise Server) by its address. (client→server) */
  "codehosts/add": { params: AddParams; result: HostStatus };
  /** Remove a code host and Coqo's token for it. (client→server) */
  "codehosts/remove": { params: HostParams; result: null };
  /** Start the OAuth device flow for a host: the code to enter; the daemon waits for the approval. (client→server) */
  "codehosts/signIn": { params: HostParams; result: PendingSignIn };
  /** Stop a host's device flow. (client→server) */
  "codehosts/cancelSignIn": { params: HostParams; result: HostStatus };
  /** Check a pasted personal access token with its host and keep it in the keychain. (client→server) */
  "codehosts/setToken": { params: SetTokenParams; result: HostStatus };
  /** Use gh's login for a host, forgetting Coqo's own token for it. (client→server) */
  "codehosts/useGh": { params: HostParams; result: HostStatus };
  /** Forget Coqo's token for a host and stop using gh's; gh stays logged in. (client→server) */
  "codehosts/signOut": { params: HostParams; result: HostStatus };
  /** The PR Inbox as last polled: each code-host account's state and the sections' rows. (client→server) */
  "inbox/get": { params: null; result: InboxSnapshot };
  /** Poll the code-host accounts now (one, or every one) and return the inbox. (client→server) */
  "inbox/refresh": { params: RefreshParams; result: InboxSnapshot };
  /** The inbox is on screen (poll faster) or not. (client→server) */
  "inbox/focus": { params: FocusParams; result: null };
  /** The user opened a change request: its row is read until it changes again. (client→server) */
  "inbox/markRead": { params: MarkReadParams2; result: null };
  /** Check a change request out locally: fetch its head and make its one worktree (idempotent). Fails with 1608 when the repository is not cloned. (client→server) */
  "prs/checkout": { params: CheckoutParams; result: CheckoutResult };
  /** Where a change request's local worktree stands: none, ready, behind or dirty. (client→server) */
  "prs/localState": { params: PrParams; result: LocalState };
  /** Fast-forward a change request's worktree to its new head; refused (1609) while it has work in it. (client→server) */
  "prs/updateWorktree": { params: PrParams; result: UpdateResult };
  /** A change request from its code host: header, description, checks, reviews, merge base and the host's capabilities. (client→server) */
  "prs/get": { params: PrParams2; result: PrOverview };
  /** The files a change request changes, without their contents. (client→server) */
  "prs/files": { params: PrParams2; result: PrFiles };
  /** One file of a change request at the merge base or the head, as of the last prs/get. (client→server) */
  "prs/file": { params: PrFileParams; result: PrFileContent };
  /** A change request's review threads, imported into the thread store: unified threads with their host side. (client→server) */
  "prs/threads": { params: PrParams2; result: PrThreads };
  /** Start a thread on a change request's line, range or file, in the user's pending review on the host (nothing is posted). (client→server) */
  "prs/createThread": { params: CreateThreadParams; result: Thread };
  /** Submit the user's pending review with a verdict and summary: the only route that posts their review comments. (client→server) */
  "prs/submitReview": { params: SubmitReviewParams; result: PrSubmitted };
  /** Throw away the user's pending review and its comments on the host. (client→server) */
  "prs/discardReview": { params: PrParams2; result: PrThreads };
  /** A change request's comments and timeline events, oldest first. (client→server) */
  "prs/conversation": { params: PrParams2; result: PrConversation };
  /** Where a change request from a root's current branch would go: host repository, head, base, merge base, pushed or not, and any open one already there. (client→server) */
  "prs/target": { params: PrTargetParams; result: PrTarget };
  /** Open a change request from a root's current branch (pushed to the remote at HEAD) with a title and description. (client→server) */
  "prs/create": { params: PrCreateParams; result: PrCreated };
  /** A change request's walkthrough: stored in Coqo for it (outdated when its head moved), committed in it at its head, or none. (client→server) */
  "prs/walkthrough": { params: PrParams2; result: FindResult2 };
  /** Store a walkthrough committed in a change request in its local worktree's workspace, linked to it (1610 before prs/checkout). (client→server) */
  "prs/importWalkthrough": { params: ImportParams; result: ImportResult };
  /** A workspace's run configurations (the project's, saved in Coqo, and the repository's .coqo/run.toml), the file's problems, and its trust request while it is not trusted. (client→server) */
  "run/configs": { params: ConfigsParams; result: RunConfigs };
  /** Run a configuration in a workspace, in a daemon terminal (a running one is returned unchanged; 2902 while the shared file is not trusted). (client→server) */
  "run/start": { params: RunParams2; result: RunInfo };
  /** Stop a run (SIGTERM, then SIGKILL after a grace period); answers once it has exited. (client→server) */
  "run/stop": { params: RunParams2; result: RunInfo };
  /** Stop a run if it runs, then start its configuration again, read afresh, in a new terminal. (client→server) */
  "run/restart": { params: RunParams2; result: RunInfo };
  /** Empty a run's screen and scrollback. (client→server) */
  "run/clear": { params: RunParams2; result: null };
  /** Trust a workspace's shared run configurations file in the content with the given hash, for its project. (client→server) */
  "run/trust": { params: TrustParams; result: null };
  /** Add or change a run configuration of the project, in Coqo or the repository's file. (client→server) */
  "run/save": { params: SaveParams2; result: RunConfigs };
  /** Move a run configuration between Coqo and the repository's file. (client→server) */
  "run/move": { params: MoveParams; result: RunConfigs };
  /** Remove a run configuration saved in Coqo. (client→server) */
  "run/delete": { params: RunParams2; result: RunConfigs };
  /** Run configurations the worktree's build files suggest; reads only. (client→server) */
  "run/detect": { params: ConfigsParams; result: RunDetected };
  /** Every run of every workspace, with the run/changes seq. (client→server) */
  "run/list": { params: RunListParams; result: RunList };
  /** A scratch file of a workspace: its title, text and language (1004 if unknown). (client→server) */
  "scratch/get": { params: ScratchParams; result: ScratchFile };
  /** Create a scratch file or replace its title, text and language (the UI's untitled note tabs). (client→server) */
  "scratch/put": { params: PutScratchParams; result: null };
  /** Forget a scratch file: its tab was closed. (client→server) */
  "scratch/delete": { params: ScratchParams; result: ScratchDeleted };
  /** Write a scratch file's text to a new file in the workspace, then forget the scratch file. (client→server) */
  "scratch/saveAs": { params: SaveScratchParams; result: SavedScratch };
  /** Which keychain the daemon uses, whether it works, and which keys are set (never their values). (client→server) */
  "secrets/status": { params: StatusParams2; result: SecretsStatus };
  /** Store a secret in the OS keychain under a namespaced key (daemon token only). (client→server) */
  "secrets/set": { params: SetParams2; result: null };
  /** Delete a secret from the OS keychain (daemon token only). (client→server) */
  "secrets/delete": { params: KeyParams; result: DeleteResult2 };
  /** Every installed mod: source, pin, state, problems, what it asks for and adds (daemon token only). (client→server) */
  "mods/list": { params: ListParams8; result: ModsList };
  /** GitHub repositories with the topic coqo-mods matching a text, with the installed mod each is the source of. Discovery only (daemon token only). (client→server) */
  "mods/search": { params: SearchParams2; result: ModSearchResults };
  /** What installing a mod source would do: its manifest, problems, permissions and consent hash. Runs nothing. (client→server) */
  "mods/inspect": { params: InspectParams; result: ModPlan };
  /** Install a mod (a local folder is recorded and run in place); turn it on when the consent hash matches. (client→server) */
  "mods/install": { params: InstallParams3; result: ModInfo };
  /** Turn a mod on with the consent hash the user saw; refused when the manifest changed since. (client→server) */
  "mods/enable": { params: EnableParams; result: ModInfo };
  /** Turn a mod off and stop it. (client→server) */
  "mods/disable": { params: IdParams; result: ModInfo };
  /** Stop a mod, forget it, and delete its data unless kept. (client→server) */
  "mods/remove": { params: RemoveParams; result: null };
  /** Stop a mod and start it again, reading its manifest again; clears crashed. (client→server) */
  "mods/restart": { params: IdParams; result: ModInfo };
  /** Look at how far upstream is ahead of a git mod's pin (or every one's), now. Changes nothing installed. (client→server) */
  "mods/checkUpdates": { params: CheckUpdatesParams; result: ModsList };
  /** What updating a git mod to a commit (the upstream head by default) or rolling it back changes: the diffs, the repository check, warnings and the consent hash. Changes nothing installed. (client→server) */
  "mods/updatePlan": { params: UpdatePlanParams; result: ModUpdatePlan };
  /** Pin a git mod to a commit the user reviewed, keeping the old pin for roll back; needs the consent hash when what it runs or may do changed. (client→server) */
  "mods/update": { params: UpdateParams; result: ModInfo };
  /** Swap a git mod's pin with its previous one; needs the consent hash only when that differs from the current grant. (client→server) */
  "mods/rollback": { params: RollbackParams; result: ModInfo };
  /** A click, submit or change in a mod's view, for the mod; the answer may carry an action for the window. (client→server) */
  "mods/event": { params: ViewEventParams; result: ActionResult };
  /** Run a mod's palette command; the answer may carry an action for the window. (client→server) */
  "mods/runCommand": { params: RunCommandParams; result: ActionResult };
  /** Put a value for a mod's secret setting into the OS keychain; nothing reads it back (daemon token only). (client→server) */
  "mods/setSecretSetting": { params: SecretSettingParams; result: SecretSettingResult };
  /** Remove a mod's secret setting from the OS keychain (daemon token only). (client→server) */
  "mods/clearSecretSetting": { params: SettingKeyParams; result: SecretSettingResult };
  /** One proposed edit: each file's text now and as proposed while it is open, or its outcome. (client→server) */
  "mods/proposal": { params: ProposalParams; result: ProposalDetail };
  /** Accept (write every file, or nothing when one changed since) or reject a proposed edit; the mod hears the outcome. (client→server) */
  "mods/resolveProposal": { params: ResolveProposalParams; result: ProposalDetail };
  /** The settings schema (sections and fields), the user's file and workspaces' files. (client→server) */
  "settings/get": { params: GetParams; result: GetResult };
  /** Write one setting to the user's or a workspace's settings.toml, keeping comments. (client→server) */
  "settings/set": { params: SetParams3; result: SetResult };
  /** A workspace's skeletons, newest first: each one's latest revision, or every revision. (client→server) */
  "skeletons/list": { params: SkeletonListParams; result: SkeletonList };
  /** One skeleton revision, as stored. (client→server) */
  "skeletons/get": { params: SkeletonParams; result: Skeleton };
  /** The user approves a skeleton whose decisions are answered: the session leaves plan mode before the agent hears of it; nothing is written, the outcome carries the approved record. (client→server) */
  "skeletons/approve": { params: ApproveSkeletonParams; result: Skeleton };
  /** The user sends a skeleton back with a note and its pending feedback items; nothing is written. (client→server) */
  "skeletons/sendBack": { params: SendBackSkeletonParams; result: Skeleton };
  /** The user comments on, edits or removes a part of a skeleton under review, or changes or discards an item not sent yet. (client→server) */
  "skeletons/feedback": { params: FeedbackParams; result: Skeleton };
  /** A session's latest approved skeleton: the agent's instructions (the MCP resource coqo://skeletons/approved). (client→server) */
  "skeletons/approved": { params: ApprovedParams; result: ApprovedResult };
  /** Compute a skeleton revision's code graph again and say how it differs from the one shown; with apply, store it (the proposed graph stays). (client→server) */
  "skeletons/refreshGraph": { params: RefreshGraphParams; result: GraphRefresh };
  /** How the code compares with an approved skeleton: what differs, what can't be confirmed, and the steps no walkthrough step covers. A report, never a gate. (client→server) */
  "skeletons/drift": { params: DriftParams; result: DriftReport };
  /** The user answered a decision of a skeleton under review. (client→server) */
  "skeletons/answer": { params: AnswerDecisionParams; result: SkeletonSummary };
  /** An agent proposes a skeleton (its next revision); every problem of a bad draft is reported at once. (client→server) */
  "skeletons/create": { params: CreateSkeletonParams; result: Skeleton };
  /** The skeleton mode in effect for a session: its own choice, else the skeleton.mode setting. (client→server) */
  "skeletons/mode": { params: SkeletonModeParams; result: SkeletonModeResult };
}

/** Notifications: method name → params. */
export interface Notifications {
  /** One event of a subscription. (server→client) */
  "coqo/event": { params: EventParams };
  /** The server ended a subscription, with an error if abnormal. (server→client) */
  "coqo/subscriptionEnded": { params: SubscriptionEndedParams };
  /** A replica's change against base_rev; acknowledged by its own buffer/changes event. (client→server) */
  "buffer/edit": { params: EditParams };
  /** A buffer/edit the daemon could not apply; reopen the buffer. (server→client) */
  "buffer/editRejected": { params: EditRejectedParams };
  /** A UI window's editor context (tabs, selections, visible lines) for its workspace. (client→server) */
  "editor/context": { params: PublishContextParams };
}

/** Topics (`coqo/subscribe`): topic name → params and event. */
export interface Topics {
  /** Workspace changes, from the persistent event log (resumable with since). */
  "workspace/events": { params: EventsParams; event: WorkspaceEvent };
  /** Workspaces opening, closing, changing and being removed, without their state (what a mod may follow). */
  "workspace/lifecycle": { params: LifecycleParams; event: WorkspaceLifecycle };
  /** Debounced file-system changes in an open workspace (live only). */
  "fs/changes": { params: ChangesParams; event: FsChanges };
  /** One session's persisted transcript (resumable with since; seqs per session). */
  "sessions/updates": { params: SessionParams; event: SessionUpdate };
  /** The latest info of each session whose state, title or mode changed (resumable). */
  "sessions/changes": { params: ChangesParams2; event: SessionInfo };
  /** Every committed change of a buffer; seq is the buffer rev (resumable with since). */
  "buffer/changes": { params: ChangesParams3; event: BufferChange };
  /** Language servers' state, progress, messages and pushed diagnostics in a workspace. */
  "lsp/events": { params: EventsParams2; event: LspEvent };
  /** A workspace's bolt languages changed; list them again (live only). */
  "intellisense/changes": { params: ListParams; event: LanguagesChanged };
  /** A server's install changed (progress, finished, removed); list again (live only). */
  "langservers/changes": { params: ListParams2; event: ServersChanged };
  /** A terminal's changed rows (batched at ~60 Hz), title, cwd and exit. */
  "terminal/output": { params: TerminalRef; event: TerminalEvent };
  /** Reveal requests for UIs to act on (live only). */
  "editor/reveals": { params: RevealsParams; event: RevealEvent };
  /** The daemon's MCP tools changed; list them again (live only). */
  "mcp/toolsChanged": { params: ToolsParams2; event: ToolsChangedEvent };
  /** Questions whose state changed, as their latest state (resumable). */
  "questions/changes": { params: ChangesParams4; event: Question };
  /** One question for the agent that asked: its state now, then every change. */
  "questions/watch": { params: WatchParams; event: Question };
  /** A root's repository may have changed: work tree, index, HEAD, refs or stash (live only). */
  "git/changes": { params: ChangesParams5; event: GitChanges };
  /** Alerts whose state changed, as their latest state (resumable). */
  "alerts/changes": { params: ChangesParams6; event: Alert };
  /** Walkthroughs published, updated or deleted (live only). */
  "walkthroughs/changes": { params: ChangesParams7; event: WalkthroughChange };
  /** A session's walkthrough mode or the setting changed; ask again (live only). */
  "walkthroughs/modeChanged": { params: WalkthroughModeParams; event: WalkthroughModeChanged };
  /** Threads whose state changed, as their latest state, and deleted ones (resumable). */
  "threads/changes": { params: ChangesParams8; event: ThreadEvent };
  /** Search a workspace: batches of files with matches as they are searched, then a summary; unsubscribe to cancel. */
  "search/run": { params: RunParams; event: SearchEvent };
  /** Code hosts or sign-ins changed; list again (live only). */
  "codehosts/changes": { params: ListParams7; event: CodeHostsChanged };
  /** The whole inbox each time it changes (live, resumable). */
  "inbox/changes": { params: null; event: InboxChanged };
  /** What the daemon is doing to change requests' worktrees (live only). */
  "prs/progress": { params: null; event: ProgressEvent };
  /** Runs starting, ending and going away (resumable). */
  "run/changes": { params: RunListParams; event: RunEvent };
  /** The installed mods or a mod's state changed; list again (live only). */
  "mods/changes": { params: ListParams8; event: ModsChanged };
  /** A mod's log lines: the last 2,000 kept first, then each new one. */
  "mods/log": { params: IdParams; event: ModLogLine };
  /** A mod's tab or pane for a workspace: its state and tree, the current one first, at most one update per 50 ms. */
  "mods/view": { params: ViewParams; event: ViewUpdate };
  /** What the running mods' status items show: the current set first, then each change, at most one per 50 ms. */
  "mods/statusItems": { params: ListParams8; event: ModStatusItems };
  /** The edits mods proposed that wait for the user, the current list first, then the whole list after each change. */
  "mods/proposals": { params: ListParams8; event: ModProposals };
  /** The settings changed (a file, a write, the schema); get them again (live only). */
  "settings/changes": { params: ChangesParams9; event: SettingsChanged };
  /** An agent waits for its proposal: the revision now, then each change until it ends. */
  "skeletons/watch": { params: WatchSkeletonParams; event: Skeleton };
  /** Skeleton revisions proposed, reviewed or resolved (live only). */
  "skeletons/changes": { params: SkeletonChangesParams; event: SkeletonChange };
  /** A session's skeleton mode or the setting changed; ask again (live only). */
  "skeletons/modeChanged": { params: SkeletonModeParams; event: SkeletonModeChanged };
}

/** Encode one frame: u32 big-endian length, then the JSON payload. */
export function encodeFrame(message: Message): Uint8Array {
  const body = new TextEncoder().encode(JSON.stringify(message));
  const frame = new Uint8Array(4 + body.length);
  new DataView(frame.buffer).setUint32(0, body.length, false);
  frame.set(body, 4);
  return frame;
}
