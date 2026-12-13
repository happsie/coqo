// SPDX-License-Identifier: Apache-2.0

//! Application methods served by the daemon, grouped by prefix.
//!
//! Each module declares its methods and topics as types implementing
//! [`Method`](crate::Method) / [`Topic`](crate::Topic), so the UI, the CLI and
//! `coqod` share one definition. The daemon implements them; clients call
//! them with [`Client::request`](crate::Client::request) and
//! [`Client::subscribe`](crate::Client::subscribe).
//!
//! - [`workspace`]: `workspace/*`, workspaces (folder roots) and their state.
//! - [`fs`]: `fs/*`, file-system access inside a workspace (listing,
//!   reading, and the file tree's create, rename and delete) and live change
//!   events.
//! - [`agents`]: `agents/*` and `sessions/*`, agent providers and the
//!   daemon-owned agent sessions (`coqo.agents@1`, PLAN §7.3).
//! - [`buffer`]: `buffer/*`, replicated text buffers (open, edit, save).
//! - [`terminal`]: `terminal/*`, daemon-owned PTYs.
//! - [`syntax`]: `syntax/*`, symbols, outline and folding of open buffers
//!   (tree-sitter, always on).
//! - [`lsp`]: `lsp/*`, language intelligence from the language servers the
//!   daemon runs: navigation, hierarchies, completion, hover, rename, code
//!   actions, formatting, diagnostics (ADR 0042).
//! - [`langservers`]: `langservers/*`, the language servers Coqo installs
//!   for the user: pinned, verified, updatable (#452, ADR 0045).
//! - [`intellisense`]: `intellisense/*`, the ⚡ bolt: which languages'
//!   servers run in a workspace, their state and memory (#48).
//! - [`editor`]: `editor/*`, what the user's editor windows show (open tabs,
//!   selections, visible lines) and reveal requests, for agents.
//! - [`mcp`]: `mcp/*`, the MCP tools the daemon runs, for `coqod mcp`.
//! - [`questions`]: `questions/*`, questions and notes agents pin to code,
//!   and the user's answers.
//! - [`alerts`]: `alerts/*`, what needs the user across workspaces (the
//!   alert center).
//! - [`git`]: `git/*`, status, diffs, staging, commits, branches, stash,
//!   blame and log of a root's repository (the `coqo.git` service).
//! - [`walkthroughs`]: `walkthroughs/*`, code walkthroughs agents publish
//!   after a change, and the reader's progress.
//! - [`skeletons`]: `skeletons/*`, the skeleton an agent proposes before it
//!   writes a change (Coqo's plan mode), its revisions and review.
//! - [`threads`]: `threads/*` and `review/*`, comment threads on diff lines
//!   and the user's pending review.
//! - [`search`]: `search/*`, project search and replace (the `coqo.search`
//!   service).
//! - [`run`]: `run/*`, run configurations (`.coqo/run.toml`) and their
//!   runs, per worktree, in daemon terminals (ADR 0066).
//! - [`scratch`]: `scratch/*`, scratch files: untitled note tabs the daemon
//!   keeps in the workspace's own database until they are closed or saved.
//! - [`symbols`]: `symbols/*`, the workspace symbol index: search by name,
//!   and approximate definition and references with no language server.
//! - [`update`]: `update/*`, the in-app updater (ADR 0031).
//! - [`themes`]: `themes/*`, fetching a theme file shared on the web for
//!   the UI (#813).
//! - [`settings`]: `settings/*`, the user's and the workspaces'
//!   `settings.toml`, and the schema built-in features contribute.
//! - [`codehosts`]: `codehosts/*`, signing in to code hosts (GitHub and
//!   GitHub Enterprise): the keychain, gh's login, the device flow.
//! - [`secrets`]: `secrets/*`, tokens and keys in the OS keychain (daemon
//!   token only; values are never read back).
//! - [`inbox`]: `inbox/*`, the PR Inbox: every change request the user is
//!   involved in on each signed-in code-host account.
//! - [`pr_worktree`]: `prs/*`, a change request's local worktree, made on
//!   demand (check out, state, update).
//! - [`prs`]: `prs/*`, one change request read from its code host for the
//!   PR view: details, files, file contents, review threads, conversation.
//! - [`mods`]: `mods/*`, the user's installed mods: the list, consent,
//!   turning them on and off (ADR 0055).

pub mod agents;
pub mod alerts;
pub mod buffer;
pub mod codehosts;
pub mod editor;
pub mod fs;
pub mod git;
pub mod inbox;
pub mod intellisense;
pub mod langservers;
pub mod lsp;
pub mod mcp;
pub mod mods;
pub mod pr_walkthrough;
pub mod pr_worktree;
pub mod prs;
pub mod questions;
pub mod run;
pub mod scratch;
pub mod search;
pub mod secrets;
pub mod settings;
pub mod skeletons;
pub mod symbols;
pub mod syntax;
pub mod terminal;
pub mod themes;
pub mod threads;
pub mod update;
pub mod walkthroughs;
pub mod workspace;

/// Error codes of the application methods.
///
/// They live outside JSON-RPC's reserved range `-32768..=-32000`.
pub mod codes {
    /// No workspace has the given id.
    pub const UNKNOWN_WORKSPACE: i64 = 1001;
    /// The workspace has no root with the given id.
    pub const UNKNOWN_ROOT: i64 = 1002;
    /// The path is not a valid workspace-relative path, or it resolves
    /// (through `..` or a symlink) outside the workspace's roots.
    pub const PATH_OUTSIDE_WORKSPACE: i64 = 1003;
    /// The path does not exist.
    pub const NOT_FOUND: i64 = 1004;
    /// The file is larger than the read limit. `data` is
    /// [`FileTooLarge`](super::fs::FileTooLarge).
    pub const FILE_TOO_LARGE: i64 = 1005;
    /// A directory was expected.
    pub const NOT_A_DIRECTORY: i64 = 1006;
    /// A regular file was expected.
    pub const NOT_A_FILE: i64 = 1007;
    /// The operation needs an open workspace.
    pub const WORKSPACE_CLOSED: i64 = 1008;
    /// A file-system error (I/O).
    pub const IO_ERROR: i64 = 1009;
    /// Something is already at the path (`fs/create`, `fs/rename`).
    pub const ALREADY_EXISTS: i64 = 1010;
    /// The operating system refused: no permission for the path.
    pub const PERMISSION_DENIED: i64 = 1011;
    /// The entry could not be moved to the OS trash (no trash on that file
    /// system, say). It was left alone: delete it with `permanent` instead.
    pub const TRASH_FAILED: i64 = 1012;
    /// No agent session has the given id.
    pub const UNKNOWN_SESSION: i64 = 1101;
    /// No agent provider has the given id, or it is not available.
    pub const UNKNOWN_PROVIDER: i64 = 1102;
    /// The session is already running a turn. Wait for it to end, or
    /// `sessions/cancel` it.
    pub const SESSION_BUSY: i64 = 1103;
    /// The session was closed; its transcript can still be read.
    pub const SESSION_CLOSED: i64 = 1104;
    /// The session has no pending permission request with the given id, or
    /// the option is not one of the request's options.
    pub const UNKNOWN_PERMISSION_REQUEST: i64 = 1105;
    /// The provider does not support this operation (e.g. session modes).
    pub const UNSUPPORTED: i64 = 1106;
    /// The agent needs the user to sign in, in the agent's own tool (for
    /// Claude: run `claude` and `/login`). Coqo never handles the login.
    pub const AUTH_REQUIRED: i64 = 1107;
    /// The provider failed (process died, protocol error, …).
    pub const PROVIDER_ERROR: i64 = 1108;
    /// Reading or writing the session store failed.
    pub const STORAGE_ERROR: i64 = 1109;
    /// The agent's session can't be resumed, so the session takes no more
    /// prompts (its `ended` update says why). Start a new chat with its
    /// context: `sessions/create` with `from`.
    pub const SESSION_ENDED: i64 = 1110;
    /// The session runs in its agent's own CLI in a terminal
    /// (`sessions/openInTerminal`): bring it back with `sessions/backToChat`,
    /// or quit the CLI.
    pub const SESSION_IN_TERMINAL: i64 = 1111;

    /// No open buffer has the given id (it was unloaded, or the daemon
    /// restarted): open it again by path.
    pub const UNKNOWN_BUFFER: i64 = 1201;
    /// The file is not valid UTF-8; other encodings are not supported yet.
    pub const UNSUPPORTED_ENCODING: i64 = 1202;
    /// The revision is no longer in the buffer's log (an edit's `base_rev`,
    /// or a change to revert): reopen the buffer.
    pub const REVISION_GONE: i64 = 1203;
    /// Edits that are unsorted, overlapping, out of range or not on
    /// character boundaries.
    pub const INVALID_EDIT: i64 = 1204;
    /// The file changed on disk since it was read. The change was merged
    /// into the buffer; review it and save again, or save with `force`.
    pub const SAVE_CONFLICT: i64 = 1205;
    /// Edits computed against a revision the buffer has moved past (a
    /// language server's rename while you typed): compute them again.
    pub const STALE_EDIT: i64 = 1206;

    /// No terminal has the given id.
    pub const NO_SUCH_TERMINAL: i64 = 1301;
    /// The PTY or the process could not be started.
    pub const SPAWN_FAILED: i64 = 1302;

    /// No MCP tool has the given name : list the tools again.
    pub const UNKNOWN_TOOL: i64 = 1401;

    /// No question has the given id, or it is not this agent session's.
    pub const UNKNOWN_QUESTION: i64 = 1501;
    /// The question was already answered or dismissed.
    pub const QUESTION_CLOSED: i64 = 1502;
    /// The root is not in a git work tree (or the repository is bare), or
    /// the git service is not registered.
    pub const NOT_A_REPOSITORY: i64 = 1601;
    /// The chosen lines are not in the file's current diff: it changed since
    /// it was shown. Fetch the diff again.
    pub const STALE_SELECTION: i64 = 1602;
    /// `git` ran and failed (a hook, a conflict, nothing to commit); the
    /// message is what it said.
    pub const GIT_FAILED: i64 = 1603;
    /// A fast-forward-only pull found that the branch and its upstream have
    /// diverged; the message has both counts. Pull with rebase or merge.
    pub const GIT_DIVERGED: i64 = 1604;
    /// A fetch, pull or push couldn't sign in to the remote: no credential
    /// helper or SSH key that works (Coqo never prompts).
    pub const GIT_AUTH_FAILED: i64 = 1605;
    /// The remote rejected the push as not a fast-forward: pull first.
    /// Coqo never forces a push.
    pub const GIT_PUSH_REJECTED: i64 = 1606;
    /// A merge, rebase, cherry-pick or revert is in progress, or there are
    /// unmerged paths: finish or abort it first.
    pub const GIT_IN_PROGRESS: i64 = 1607;
    /// The change request's repository is not cloned (no workspace has a
    /// clone of it): there is nothing to check out until the user clones it
    /// ("Clone owner/repo…", the row's `cloneUrls`). `data` is the
    /// [`RepoRef`](super::inbox::RepoRef).
    pub const PR_NOT_CLONED: i64 = 1608;
    /// A change request's worktree can't be updated now: it has
    /// uncommitted changes, an agent is running in it, or a buffer has
    /// unsaved edits. `data` is
    /// [`WorktreeBusy`](super::pr_worktree::WorktreeBusy).
    pub const PR_WORKTREE_BUSY: i64 = 1609;
    /// The change request has no local worktree yet (`prs/checkout` makes
    /// one).
    pub const PR_NO_WORKTREE: i64 = 1610;

    /// No walkthrough has the given id (it was deleted).
    pub const UNKNOWN_WALKTHROUGH: i64 = 1701;
    /// The walkthrough draft has problems; `data` is
    /// [`WalkthroughProblems`](super::walkthroughs::WalkthroughProblems),
    /// every problem with its JSON path.
    pub const INVALID_WALKTHROUGH: i64 = 1702;

    /// No comment thread has the given id (it was deleted).
    pub const UNKNOWN_THREAD: i64 = 1801;
    /// No comment has the given id (it was deleted).
    pub const UNKNOWN_COMMENT: i64 = 1802;
    /// The comment is not the caller's to change: an agent's reply, or one
    /// from GitHub.
    pub const NOT_YOUR_COMMENT: i64 = 1803;
    /// No AI review draft has the given id (it was discarded).
    pub const UNKNOWN_DRAFT: i64 = 1804;
    /// The AI review draft was made for an older head of its change
    /// request, or was already accepted: it can't be added to the review.
    /// Discard it, or run the review again.
    pub const DRAFT_NOT_ACCEPTABLE: i64 = 1805;

    // 1901 and 1902 were `commands/*` (removed in #490); not reused.

    /// The search's pattern or a glob does not parse, or the pattern is
    /// empty; the message says what is wrong.
    pub const INVALID_QUERY: i64 = 2001;
    /// Search is not available: the `coqo.search` service is not registered.
    pub const SEARCH_UNAVAILABLE: i64 = 2002;

    /// The update could not be installed: none is ready, the install is not
    /// the caller's, or the swap failed. The message says why.
    pub const UPDATE_FAILED: i64 = 2101;
    /// No settings section has a field with the given key.
    pub const UNKNOWN_SETTING: i64 = 2201;
    /// The value is not valid for the setting (wrong type, not one of the
    /// choices, out of bounds), or the setting is user-only and was written
    /// to a workspace; the message says why.
    pub const INVALID_SETTING: i64 = 2202;
    /// The settings file is not valid TOML, so it was not written over: fix
    /// it by hand first. The message names the line.
    pub const SETTINGS_FILE_INVALID: i64 = 2203;

    /// No skeleton has the given id, or no such revision, or it is not this
    /// agent session's.
    pub const UNKNOWN_SKELETON: i64 = 2301;
    /// The skeleton draft has problems; `data` is
    /// [`SkeletonProblems`](super::skeletons::SkeletonProblems), every
    /// problem with its JSON path. Nothing was stored.
    pub const INVALID_SKELETON: i64 = 2302;
    /// The skeleton revision is no longer under review: it was approved,
    /// sent back, superseded or abandoned (the message says which).
    pub const SKELETON_CLOSED: i64 = 2303;
    /// The skeleton revision cannot be approved yet: a decision is not
    /// answered or an element not seen. `data` is
    /// [`ReviewGaps`](super::skeletons::ReviewGaps).
    pub const SKELETON_NOT_REVIEWED: i64 = 2304;
    /// The skeleton cannot be written as approved: a file it changes
    /// changed since the proposal (or one it adds is there now), or has
    /// unsaved changes in an editor. Nothing was written and the revision
    /// is still under review; `data` is
    /// [`SkeletonConflicts`](super::skeletons::SkeletonConflicts).
    pub const SKELETON_CONFLICT: i64 = 2305;

    /// There is no keychain to keep secrets in: no Secret Service on Linux
    /// (GNOME Keyring, KWallet, KeePassXC), or an unsupported platform.
    /// Coqo never falls back to a file; the message says what to install
    /// or start.
    pub const SECRETS_UNAVAILABLE: i64 = 2401;
    /// The keychain is locked, or the user refused Coqo access to it.
    pub const SECRETS_LOCKED: i64 = 2402;
    /// The key is not `<namespace>:<name>`, or the value is empty; the
    /// message says why (never the value).
    pub const INVALID_SECRET_KEY: i64 = 2403;
    /// The keychain failed otherwise; the message says how (never the
    /// value).
    pub const SECRETS_FAILED: i64 = 2404;

    /// No code host has the given provider and host (add it first), or no
    /// provider has the id.
    pub const UNKNOWN_CODE_HOST: i64 = 2501;
    /// The host's address is not valid, it is already added, or it can't
    /// be removed (github.com); the message says why.
    pub const INVALID_CODE_HOST: i64 = 2502;
    /// The host refused the token (revoked, expired, mistyped). It was not
    /// kept.
    pub const TOKEN_REJECTED: i64 = 2503;
    /// The device flow can't sign in to this host: no OAuth app is set up
    /// for it, or the app doesn't allow the device flow. Paste a token or
    /// use gh's login instead.
    pub const DEVICE_FLOW_UNAVAILABLE: i64 = 2504;
    /// The host didn't answer, or answered something unexpected.
    pub const CODE_HOST_UNREACHABLE: i64 = 2505;
    /// gh is not installed, not logged in to the host, or failed; the
    /// message says which.
    pub const GH_UNAVAILABLE: i64 = 2506;
    /// No account is signed in to the change request's code host (its
    /// provider and host): sign in from Settings → Code hosts.
    pub const CODE_HOST_SIGNED_OUT: i64 = 2510;
    /// The code host rejected the account's token (revoked or expired):
    /// sign in again.
    pub const CODE_HOST_AUTH_FAILED: i64 = 2511;
    /// Signed in, but the host does not allow it: a missing scope, or an
    /// organisation's SAML single sign-on not authorised for the token.
    /// The message is the host's.
    pub const CODE_HOST_FORBIDDEN: i64 = 2512;
    /// The host's rate limit ran out, or it asked to slow down. Nothing was
    /// done; `data` is [`RateLimited`](super::prs::RateLimited) with when
    /// to try again.
    pub const CODE_HOST_RATE_LIMITED: i64 = 2513;
    /// The change request (or its repository, or a file of it) does not
    /// exist, or the account cannot see it.
    pub const CHANGE_REQUEST_NOT_FOUND: i64 = 2514;
    /// The host refused the request, or answered with more than Coqo
    /// accepts; the message says why.
    pub const CODE_HOST_REJECTED: i64 = 2515;

    /// No running language server serves the file: its servers are not
    /// started in the workspace (the bolt is off). `data` is
    /// `{"servers": [ids]}`, the servers that could ([`lsp/start`] one).
    ///
    /// [`lsp/start`]: super::lsp::Start
    pub const LSP_NOT_RUNNING: i64 = 2601;
    /// No language server Coqo knows serves this kind of file.
    pub const LSP_NO_SERVER: i64 = 2602;
    /// The language server failed the request, crashed meanwhile, or did not
    /// answer in time; the message says which.
    pub const LSP_SERVER_ERROR: i64 = 2603;
    /// A newer request of the same kind from the same connection superseded
    /// this one (the user moved on); the server was told to cancel it.
    pub const LSP_CANCELLED: i64 = 2604;
    /// The handle (a hierarchy item, a completion, a code action) is no
    /// longer known: its server restarted, or it was evicted. Ask again.
    pub const LSP_STALE_HANDLE: i64 = 2605;
    /// The server's command was not found (not on `PATH`, not installed by
    /// Coqo, no `lsp.<server>.command` setting). `data` is
    /// `{"server": id, "tried": [..]}`.
    pub const LSP_SERVER_MISSING: i64 = 2606;
    /// The server can't do this (it has no such capability), or there is
    /// nothing to apply.
    pub const LSP_UNSUPPORTED: i64 = 2607;
    /// Installing a language server failed and nothing was installed: the
    /// download did not match its pinned checksum, was not safe to unpack,
    /// the network or npm or Go failed, or it was cancelled. `data` is
    /// `{"server": id, "reason": "checksum" | "unsafe" | "network" | "tool" |
    /// "cancelled" | "io"}` (#452).
    pub const LSP_INSTALL_FAILED: i64 = 2608;
    /// A language server can't be installed or run here: the runtime it
    /// needs (Node.js, Go, a Java runtime, PHP) is missing or too old, or
    /// there is no pinned download for this platform. The message says
    /// what to install (#452).
    pub const LSP_INSTALL_BLOCKED: i64 = 2609;
    /// `themes/download` got no theme file: not an `https` URL, a network
    /// or HTTP error, too large, or not text. The message says which (#813).
    pub const THEME_DOWNLOAD_FAILED: i64 = 2701;

    /// No installed mod has the given id.
    pub const MOD_UNKNOWN: i64 = 2801;
    /// The mod or the request can't be used: its manifest has errors
    /// (`data` is [`ModProblems`](super::mods::ModProblems)), the source
    /// isn't a folder with a manifest, the lock doesn't parse, or the
    /// source kind isn't supported yet. The message says which.
    pub const MOD_INVALID: i64 = 2802;
    /// The consent hash sent is not the manifest's current one: what the
    /// mod runs or asks for changed since the dialog showed it. Nothing
    /// was turned on; show the dialog again.
    pub const MOD_CONSENT_MISMATCH: i64 = 2803;
    /// The mod is not running.
    pub const MOD_NOT_RUNNING: i64 = 2804;
    /// The mod didn't answer in time.
    pub const MOD_TIMEOUT: i64 = 2805;
    /// Fetching the mod's repository failed; the message is git's.
    pub const MOD_FETCH_FAILED: i64 = 2806;
    /// A mod with this id is installed already.
    pub const MOD_EXISTS: i64 = 2807;
    /// The repository's owner/name now names a different repository: the
    /// update was refused.
    pub const MOD_REPOSITORY_CHANGED: i64 = 2808;
    /// The mod may not call this method: not allowlisted, or its permission
    /// not granted.
    pub const MOD_FORBIDDEN: i64 = 2809;
    /// The mod has too many calls, subscriptions, proposals or alerts open.
    pub const MOD_BUSY: i64 = 2810;

    /// The workspace has no run configuration with this name (ADR 0066).
    pub const RUN_UNKNOWN_CONFIG: i64 = 2901;
    /// The shared run configurations' file is not trusted in its current
    /// content. `data` is a `TrustRequest`: show it, then `run/trust`.
    pub const RUN_UNTRUSTED: i64 = 2902;
    /// The configuration can't run as written: a problem in its file, a
    /// missing env file, or a directory outside the worktree.
    pub const RUN_INVALID_CONFIG: i64 = 2903;
    /// The run's process could not be started.
    pub const RUN_START_FAILED: i64 = 2904;
}
