// SPDX-License-Identifier: Apache-2.0

//! The mod API (ADR 0055, "Trust and permissions"): which protocol methods
//! and topics a mod may ask Coqo for over its stdio channel, and which
//! permission each needs.
//!
//! [`ALLOWLIST`] is the one table of api 1. coqod answers a mod's request
//! whose name is in it, and whose permission the user granted, as the
//! daemon would answer the UI; everything else is
//! [`MOD_FORBIDDEN`](crate::methods::codes::MOD_FORBIDDEN) before any
//! handler runs. The table is public API for mod authors: the schema test
//! writes each entry's params and result into
//! `protocol/schema/coqo-mod.schema.json`, so a change to one shows in that
//! file's diff, and coqod pins that every entry is a real route of its kind
//! and none is on [`never_allowlisted`]'s list.
//!
//! Besides protocol methods, a mod has methods of its own (`mod/…`,
//! [`AllowedKind::Mod`]), which coqod serves itself: the keychain
//! ([`SecretGet`], [`SecretSet`], [`SecretDelete`]), writing a file
//! through the buffers ([`WriteFile`]), questions ([`CreateQuestion`],
//! [`CloseQuestion`]), alerts ([`RaiseAlert`], [`ResolveAlert`]) and
//! proposed edits the user reviews ([`ProposeEdit`],
//! [`WithdrawProposal`]).
//!
//! **Writes** (#938) are each behind their own permission. Every path a
//! write names must stay inside the workspace's root after symlinks, with
//! no `..` and no component in [`PROTECTED_NAMES`]; coqod checks that
//! before any handler runs. `fs/delete` with `permanent` and `git/commit`
//! with `amend` are refused. Direct writes never name a file in
//! [`HARNESS_FILES`] (a proposal may), and no read reaches under
//! [`UNREADABLE_NAMES`] (#1025).

use serde::{Deserialize, Serialize};

use crate::method::{Method, Topic};
use crate::methods::alerts::AlertKind;
use crate::methods::mods::ProposalId;
use crate::methods::questions::{NewAnchor, NewOption, QuestionId, QuestionKind, Severity};
use crate::methods::workspace::{RootId, WorkspaceId};
use crate::methods::{agents, editor, fs, git, search, symbols, workspace};
use crate::secret::Secret;

/// What an allowlist entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AllowedKind {
    /// A request the daemon's router serves.
    Method,
    /// A topic the daemon's router serves, through `coqo/subscribe`.
    Topic,
    /// A mod-only request (`mod/…`) the mod API serves itself.
    Mod,
}

/// One entry of the allowlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Allowed {
    /// The method or topic name.
    pub name: &'static str,
    /// Method, topic, or mod-only method.
    pub kind: AllowedKind,
    /// The permission it needs, by id (`git.read`), as in a manifest's
    /// `[permissions] coqo`.
    pub permission: &'static str,
}

impl Allowed {
    /// The router's method `M`, with `permission`.
    pub const fn method<M: Method>(permission: &'static str) -> Self {
        Self {
            name: M::NAME,
            kind: AllowedKind::Method,
            permission,
        }
    }

    /// The router's topic `T`, with `permission`.
    pub const fn topic<T: Topic>(permission: &'static str) -> Self {
        Self {
            name: T::NAME,
            kind: AllowedKind::Topic,
            permission,
        }
    }

    /// The mod-only method `M`, with `permission`.
    pub const fn own<M: Method>(permission: &'static str) -> Self {
        Self {
            name: M::NAME,
            kind: AllowedKind::Mod,
            permission,
        }
    }
}

/// `workspace.read`: workspace files.
pub const WORKSPACE_READ: &str = "workspace.read";
/// `git.read`: git.
pub const GIT_READ: &str = "git.read";
/// `agents.read`: agent chats.
pub const AGENTS_READ: &str = "agents.read";
/// `editor.read`: open files and the selection.
pub const EDITOR_READ: &str = "editor.read";
/// `keychain`: the mod's own keys in the OS keychain.
pub const KEYCHAIN: &str = "keychain";
/// `edits.propose`: propose changes the user accepts or rejects (#939).
pub const EDITS_PROPOSE: &str = "edits.propose";
/// `workspace.write`: change workspace files.
pub const WORKSPACE_WRITE: &str = "workspace.write";
/// `git.write`: stage, unstage and commit.
pub const GIT_WRITE: &str = "git.write";
/// `questions.write`: questions and notes in the user's code.
pub const QUESTIONS_WRITE: &str = "questions.write";
/// `alerts.raise`: alerts.
pub const ALERTS_RAISE: &str = "alerts.raise";

/// The permissions that let a mod change something.
pub const WRITE_PERMISSIONS: &[&str] = &[
    EDITS_PROPOSE,
    WORKSPACE_WRITE,
    GIT_WRITE,
    QUESTIONS_WRITE,
    ALERTS_RAISE,
];

/// Folder and file names no mod write may have as a path component (ADR
/// 0055): git's own (`.git`, the folder or a worktree's `.git` file),
/// Coqo's workspace settings and run configs (`.coqo`), and the harness's
/// project config (`.claude`), so a mod can't add Claude Code hooks or
/// settings through Coqo. Compared ignoring ASCII case and trailing dots
/// and spaces, which some file systems ignore.
pub const PROTECTED_NAMES: &[&str] = &[".git", ".coqo", ".claude"];

/// The protected name `component` is, if it is one ([`PROTECTED_NAMES`]).
pub fn protected_name(component: &str) -> Option<&'static str> {
    let trimmed = component.trim_end_matches(['.', ' ']);
    PROTECTED_NAMES
        .iter()
        .find(|p| p.eq_ignore_ascii_case(trimmed))
        .copied()
}

/// File names that steer agents (ADR 0055, #1025): Claude Code's and other
/// harnesses' instructions (`CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`)
/// and MCP server configs (`.mcp.json`, and `.claude.json`, which holds a
/// user's own in the home folder). A mod's direct writes never name one,
/// anywhere in the tree; a mod changes them only through a proposal the
/// user accepts (`mod/proposeEdit`). Compared as [`PROTECTED_NAMES`] are.
pub const HARNESS_FILES: &[&str] = &[
    "CLAUDE.md",
    "CLAUDE.local.md",
    "AGENTS.md",
    ".mcp.json",
    ".claude.json",
];

/// The harness file `component` is, if it is one ([`HARNESS_FILES`]).
pub fn harness_file(component: &str) -> Option<&'static str> {
    let trimmed = component.trim_end_matches(['.', ' ']);
    HARNESS_FILES
        .iter()
        .find(|p| p.eq_ignore_ascii_case(trimmed))
        .copied()
}

/// Names a mod may never read under, whatever its root (ADR 0055, #1025):
/// the harness's own folder (`~/.claude`, with Claude Code's credentials,
/// and `.claude/` in any project) and its config file (`~/.claude.json`).
/// Compared as [`PROTECTED_NAMES`] are.
pub const UNREADABLE_NAMES: &[&str] = &[".claude", ".claude.json"];

/// The unreadable name `component` is, if it is one ([`UNREADABLE_NAMES`]).
pub fn unreadable_name(component: &str) -> Option<&'static str> {
    let trimmed = component.trim_end_matches(['.', ' ']);
    UNREADABLE_NAMES
        .iter()
        .find(|p| p.eq_ignore_ascii_case(trimmed))
        .copied()
}

/// Most questions and notes a mod may have open at once.
pub const MAX_MOD_QUESTIONS: usize = 50;
/// Most alerts a mod may have open (not resolved) at once.
pub const MAX_MOD_ALERTS: usize = 20;
/// Most alerts a mod may raise in a minute (replacing one counts).
pub const MAX_MOD_RAISES_PER_MINUTE: usize = 10;
/// Longest alert key, in bytes.
pub const MAX_ALERT_KEY: usize = 256;
/// Most proposed edits a mod may have open at once.
pub const MAX_MOD_PROPOSALS: usize = 10;
/// Most files in one proposed edit.
pub const MAX_PROPOSAL_FILES: usize = 50;
/// Most bytes of proposed text in one proposed edit.
pub const MAX_PROPOSAL_BYTES: usize = 4 * 1024 * 1024;
/// Longest proposal title, in characters.
pub const MAX_PROPOSAL_TITLE: usize = 200;

/// The mod API, api 1: every method and topic a mod may use, with the
/// permission each needs (ADR 0055's permission table). Only additive
/// changes within api 1.
pub const ALLOWLIST: &[Allowed] = &[
    // workspace.read
    Allowed::method::<workspace::List>(WORKSPACE_READ),
    Allowed::method::<workspace::Get>(WORKSPACE_READ),
    Allowed::method::<fs::ListDir>(WORKSPACE_READ),
    Allowed::method::<fs::Stat>(WORKSPACE_READ),
    Allowed::method::<fs::ReadFile>(WORKSPACE_READ),
    Allowed::method::<fs::Find>(WORKSPACE_READ),
    Allowed::topic::<workspace::Lifecycle>(WORKSPACE_READ),
    Allowed::topic::<fs::Changes>(WORKSPACE_READ),
    Allowed::topic::<search::Run>(WORKSPACE_READ),
    Allowed::method::<symbols::Search>(WORKSPACE_READ),
    // git.read
    Allowed::method::<git::Status>(GIT_READ),
    Allowed::method::<git::Untracked>(GIT_READ),
    Allowed::method::<git::Diff>(GIT_READ),
    Allowed::method::<git::DiffFiles>(GIT_READ),
    Allowed::method::<git::Log>(GIT_READ),
    Allowed::method::<git::Branches>(GIT_READ),
    Allowed::method::<git::Blame>(GIT_READ),
    Allowed::method::<git::CommitDetails>(GIT_READ),
    Allowed::method::<git::Worktrees>(GIT_READ),
    Allowed::topic::<git::Changes>(GIT_READ),
    // agents.read
    Allowed::method::<agents::List>(AGENTS_READ),
    Allowed::method::<agents::Get>(AGENTS_READ),
    Allowed::topic::<agents::Changes>(AGENTS_READ),
    // editor.read
    Allowed::method::<editor::GetContext>(EDITOR_READ),
    // keychain
    Allowed::own::<SecretGet>(KEYCHAIN),
    Allowed::own::<SecretSet>(KEYCHAIN),
    Allowed::own::<SecretDelete>(KEYCHAIN),
    // edits.propose: nothing is written without the user
    Allowed::own::<ProposeEdit>(EDITS_PROPOSE),
    Allowed::own::<WithdrawProposal>(EDITS_PROPOSE),
    // workspace.write: deletes to the trash only, every path checked
    Allowed::method::<fs::Create>(WORKSPACE_WRITE),
    Allowed::method::<fs::Rename>(WORKSPACE_WRITE),
    Allowed::method::<fs::CopyEntry>(WORKSPACE_WRITE),
    Allowed::method::<fs::Delete>(WORKSPACE_WRITE),
    Allowed::method::<fs::Restore>(WORKSPACE_WRITE),
    Allowed::own::<WriteFile>(WORKSPACE_WRITE),
    // git.write: not `amend`
    Allowed::method::<git::Stage>(GIT_WRITE),
    Allowed::method::<git::Unstage>(GIT_WRITE),
    Allowed::method::<git::Commit>(GIT_WRITE),
    // questions.write
    Allowed::own::<CreateQuestion>(QUESTIONS_WRITE),
    Allowed::own::<CloseQuestion>(QUESTIONS_WRITE),
    // alerts.raise
    Allowed::own::<RaiseAlert>(ALERTS_RAISE),
    Allowed::own::<ResolveAlert>(ALERTS_RAISE),
];

/// The allowlist entry named `name`, if there is one.
pub fn allowed(name: &str) -> Option<&'static Allowed> {
    ALLOWLIST.iter().find(|a| a.name == name)
}

/// What no api may ever allowlist (ADR 0055): a name ending in `/` stands
/// for every method under it. Agent sessions are covered by
/// [`SESSION_READS`]: every other `sessions/…` method drives one.
pub const NEVER_ALLOWLISTED: &[&str] = &[
    "secrets/",
    "codehosts/",
    "settings/set",
    "update/",
    "sessions/prompt",
    "questions/ask",
    "questions/reply",
    "agents/",
    "terminal/",
    "mcp/",
    "buffer/",
];

/// The only `sessions/…` names a mod may ever be allowed: they read.
pub const SESSION_READS: &[&str] = &["sessions/list", "sessions/get", "sessions/changes"];

/// Whether `name` is one no api may ever allowlist: on
/// [`NEVER_ALLOWLISTED`], or a `sessions/…` method other than
/// [`SESSION_READS`].
pub fn never_allowlisted(name: &str) -> bool {
    let listed = NEVER_ALLOWLISTED.iter().any(|never| {
        if never.ends_with('/') {
            name.starts_with(never)
        } else {
            name == *never
        }
    });
    listed || (name.starts_with("sessions/") && !SESSION_READS.contains(&name))
}

/// The `data` of a [`MOD_FORBIDDEN`](crate::methods::codes::MOD_FORBIDDEN)
/// answer to a mod.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModForbidden {
    /// The method or topic it asked for.
    pub method: String,
    /// The permission it needs, when it is in the mod API; absent when a
    /// mod may not call it at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
}

/// Longest keychain name a mod may use, in bytes.
pub const MAX_SECRET_NAME: usize = 64;

/// Why `name` isn't a keychain name a mod may use, or `None` when it is:
/// `^[a-z0-9_.-]{1,64}$`, and no `..`.
pub fn secret_name_problem(name: &str) -> Option<String> {
    let shown = name.escape_debug();
    if name.is_empty() || name.len() > MAX_SECRET_NAME {
        return Some(format!(
            "`{shown}` isn't a keychain name: it has 1 to {MAX_SECRET_NAME} characters"
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-'))
    {
        return Some(format!(
            "`{shown}` isn't a keychain name: it may only have lowercase letters, digits, `_`, `.` and `-`"
        ));
    }
    if name.contains("..") {
        return Some(format!("`{shown}` isn't a keychain name: it has `..`"));
    }
    None
}

/// `mod/secretGet`, mod → coqod, with `keychain`: the value the mod stored
/// under `name`, or `null`.
#[derive(Debug)]
pub enum SecretGet {}
impl Method for SecretGet {
    const NAME: &'static str = "mod/secretGet";
    type Params = SecretNameParams;
    type Result = SecretGetResult;
}

/// `mod/secretSet`, mod → coqod, with `keychain`: store `value` under
/// `name`, replacing what was there.
#[derive(Debug)]
pub enum SecretSet {}
impl Method for SecretSet {
    const NAME: &'static str = "mod/secretSet";
    type Params = SecretSetParams;
    type Result = SecretSetResult;
}

/// `mod/secretDelete`, mod → coqod, with `keychain`: delete `name`'s value.
#[derive(Debug)]
pub enum SecretDelete {}
impl Method for SecretDelete {
    const NAME: &'static str = "mod/secretDelete";
    type Params = SecretNameParams;
    type Result = SecretDeleteResult;
}

/// Params of `mod/secretGet` and `mod/secretDelete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretNameParams {
    /// The mod's own name for it: `^[a-z0-9_.-]{1,64}$`, without `..`.
    pub name: String,
}

/// Result of `mod/secretGet`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretGetResult {
    /// The value, or `null` when nothing is stored under the name.
    pub value: Option<Secret>,
}

/// Params of `mod/secretSet`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretSetParams {
    /// The mod's own name for it: `^[a-z0-9_.-]{1,64}$`, without `..`.
    pub name: String,
    /// The value. Must not be empty: delete the name instead.
    pub value: Secret,
}

/// Result of `mod/secretSet`: `{}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SecretSetResult {}

/// Result of `mod/secretDelete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretDeleteResult {
    /// Whether there was a value to delete.
    pub deleted: bool,
}

/// `mod/writeFile`, mod → coqod, with `workspace.write`: make `text` the
/// whole of a file of the workspace, creating it (and its folders) when
/// it isn't there. An open buffer of the file gets it as a tracked,
/// revertible change made by the mod, and is saved; a buffer with unsaved
/// edits, or a file changed on disk since its buffer read it, is
/// `SAVE_CONFLICT` and nothing changes. A file that isn't open is written
/// atomically, keeping its encoding.
#[derive(Debug)]
pub enum WriteFile {}
impl Method for WriteFile {
    const NAME: &'static str = "mod/writeFile";
    type Params = WriteFileParams;
    type Result = WriteFileResult;
}

/// Params of `mod/writeFile`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WriteFileParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root a relative `path` is relative to; the workspace's first
    /// root when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// The file: `/`-separated and relative to the root, or absolute and
    /// inside one of the workspace's roots. No `..`, and no `.git`,
    /// `.coqo` or `.claude` in it.
    pub path: String,
    /// The file's whole new text.
    pub text: String,
}

/// Result of `mod/writeFile`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WriteFileResult {
    /// The file's path relative to its root, `/`-separated.
    pub path: String,
    /// Whether an open buffer took the change (else the file was written).
    pub buffer: bool,
}

/// `mod/proposeEdit`, mod → coqod, with `edits.propose`: propose new text
/// for one or more files of a workspace, or their deletion, for the user
/// to review in Coqo's diff view. Nothing is written unless the user
/// accepts; the mod hears what became of it as `edit/resolved`. Proposed
/// in answer to a click (`view/event`, `command/run`), it opens when the
/// mod answers with `open_proposal`; otherwise Coqo raises its own alert,
/// which opens it. Every path is checked as `mod/writeFile`'s are. At most
/// [`MAX_MOD_PROPOSALS`] open per mod (`MOD_BUSY`), [`MAX_PROPOSAL_FILES`]
/// files and [`MAX_PROPOSAL_BYTES`] of text each.
#[derive(Debug)]
pub enum ProposeEdit {}
impl Method for ProposeEdit {
    const NAME: &'static str = "mod/proposeEdit";
    type Params = ProposeEditParams;
    type Result = ProposeEditResult;
}

/// Params of `mod/proposeEdit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposeEditParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root the files' paths are relative to; the workspace's first
    /// root when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<RootId>,
    /// What it does and why, one line (at most 200 characters): the
    /// review's title.
    pub title: String,
    /// The files: 1 to 50, each named once.
    pub files: Vec<ProposedFile>,
}

/// A file of a proposed edit: its whole new `text`, or `delete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposedFile {
    /// `/`-separated, relative to the root. No `..`, and no `.git`,
    /// `.coqo` or `.claude` in it.
    pub path: String,
    /// The file's whole new text (creating it when it isn't there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Delete the file (to the trash) instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delete: bool,
}

/// Result of `mod/proposeEdit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ProposeEditResult {
    /// The proposal's id, as `open_proposal` and `edit/resolved` name it.
    pub proposal: ProposalId,
}

/// `mod/withdrawProposal`, mod → coqod, with `edits.propose`: take back
/// one of the mod's own open proposals; the mod hears `edit/resolved`
/// with `withdrawn`. Another mod's is `MOD_FORBIDDEN`.
#[derive(Debug)]
pub enum WithdrawProposal {}
impl Method for WithdrawProposal {
    const NAME: &'static str = "mod/withdrawProposal";
    type Params = WithdrawProposalParams;
    type Result = WithdrawProposalResult;
}

/// Params of `mod/withdrawProposal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WithdrawProposalParams {
    /// The proposal.
    pub proposal: ProposalId,
}

/// Result of `mod/withdrawProposal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WithdrawProposalResult {
    /// Whether it was open (else it was resolved already, or Coqo doesn't
    /// know it).
    pub withdrawn: bool,
}

/// `mod/createQuestion`, mod → coqod, with `questions.write`: pin a
/// question or a note to code for the user, as an agent's
/// `ask_question` and `annotate` do. Its card shows the mod's name; the
/// user's answer, or a dismissal, comes back as `question/answered`.
/// At most [`MAX_MOD_QUESTIONS`] open per mod (`MOD_BUSY`).
#[derive(Debug)]
pub enum CreateQuestion {}
impl Method for CreateQuestion {
    const NAME: &'static str = "mod/createQuestion";
    type Params = CreateQuestionParams;
    type Result = CreateQuestionResult;
}

/// Params of `mod/createQuestion`: `questions/create`'s, without the
/// session (the mod asks).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateQuestionParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// What kind of answer it wants; `annotation` for a note.
    pub kind: QuestionKind,
    /// The question or note, in markdown.
    pub body: String,
    /// A decision's options (at least 2). Confirmation and info get
    /// theirs from Coqo; the other kinds take none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<NewOption>,
    /// A note's severity (default `info`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    /// The code it is about: 1 to 8 locations in the workspace.
    pub anchors: Vec<NewAnchor>,
}

/// Result of `mod/createQuestion`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateQuestionResult {
    /// The new question's id, as `question/answered` names it.
    pub question: QuestionId,
}

/// `mod/closeQuestion`, mod → coqod, with `questions.write`: close
/// (dismiss) one of the mod's own open questions. Another's is
/// `MOD_FORBIDDEN`.
#[derive(Debug)]
pub enum CloseQuestion {}
impl Method for CloseQuestion {
    const NAME: &'static str = "mod/closeQuestion";
    type Params = CloseQuestionParams;
    type Result = CloseQuestionResult;
}

/// Params of `mod/closeQuestion`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CloseQuestionParams {
    /// The question.
    pub question: QuestionId,
}

/// Result of `mod/closeQuestion`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CloseQuestionResult {
    /// Whether it was open (else it was answered or closed already).
    pub closed: bool,
}

/// `mod/raiseAlert`, mod → coqod, with `alerts.raise`: raise an alert of
/// the mod's own alert source (`mod.<id>`, titled with its name), or
/// replace the one under `key`. Nothing is raised while the user muted
/// the source. At most [`MAX_MOD_ALERTS`] open and
/// [`MAX_MOD_RAISES_PER_MINUTE`] raised a minute (`MOD_BUSY`).
#[derive(Debug)]
pub enum RaiseAlert {}
impl Method for RaiseAlert {
    const NAME: &'static str = "mod/raiseAlert";
    type Params = RaiseAlertParams;
    type Result = RaiseAlertResult;
}

/// Params of `mod/raiseAlert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RaiseAlertParams {
    /// The mod's own key for it: raising under the same key replaces the
    /// alert. 1 to 256 bytes.
    pub key: String,
    /// The workspace it is about; needed for a file `link`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
    /// How much it wants the user.
    pub level: AlertKind,
    /// One line.
    pub title: String,
    /// More detail, plain text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Where opening it goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<ModAlertLink>,
}

/// Where opening a mod's alert goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModAlertLink {
    /// A file of the alert's workspace.
    File {
        /// The root `path` is relative to.
        root: RootId,
        /// `/`-separated path relative to the root.
        path: String,
        /// The 0-based line, if a line is meant.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
    },
    /// One of the mod's own tabs, by its id in the manifest.
    Tab {
        /// The tab's id.
        tab: String,
        /// The tab's params.
        #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
        params: serde_json::Value,
    },
}

/// Result of `mod/raiseAlert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RaiseAlertResult {
    /// Whether the alert changed (`false` when it was the same, or the
    /// user muted the mod's alerts).
    pub raised: bool,
}

/// `mod/resolveAlert`, mod → coqod, with `alerts.raise`: the condition of
/// the mod's alert under `key` cleared.
#[derive(Debug)]
pub enum ResolveAlert {}
impl Method for ResolveAlert {
    const NAME: &'static str = "mod/resolveAlert";
    type Params = ResolveAlertParams;
    type Result = ResolveAlertResult;
}

/// Params of `mod/resolveAlert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResolveAlertParams {
    /// The key it was raised under.
    pub key: String,
}

/// Result of `mod/resolveAlert`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResolveAlertResult {
    /// Whether an open alert was resolved.
    pub resolved: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_mod_methods_are_under_mod() {
        let mut names: Vec<&str> = ALLOWLIST.iter().map(|a| a.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ALLOWLIST.len(), "an entry is listed twice");
        for entry in ALLOWLIST {
            assert_eq!(
                entry.kind == AllowedKind::Mod,
                entry.name.starts_with("mod/"),
                "{entry:?}"
            );
            assert!(!never_allowlisted(entry.name), "{entry:?}");
        }
    }

    #[test]
    fn the_never_list_covers_prefixes_and_agent_sessions() {
        for name in [
            "secrets/list",
            "secrets/set",
            "codehosts/token",
            "settings/set",
            "update/install",
            "sessions/prompt",
            "sessions/create",
            "sessions/cancel",
            "questions/ask",
            "questions/reply",
            "agents/providers",
            "terminal/write",
            "mcp/call",
            "buffer/open",
        ] {
            assert!(never_allowlisted(name), "{name}");
        }
        for name in [
            "settings/get",
            "sessions/list",
            "sessions/get",
            "sessions/changes",
            "git/status",
            "questions/list",
        ] {
            assert!(!never_allowlisted(name), "{name}");
        }
    }

    #[test]
    fn protected_names_ignore_case_and_trailing_dots() {
        for name in [
            ".git",
            ".GIT",
            ".Git.",
            ".git ",
            ".coqo",
            ".Claude",
            ".claude..",
        ] {
            assert!(protected_name(name).is_some(), "{name}");
        }
        for name in [
            "git",
            ".github",
            ".gitignore",
            ".claude-notes",
            "coqo",
            "a.git",
            "",
        ] {
            assert_eq!(protected_name(name), None, "{name}");
        }
    }

    #[test]
    fn harness_files_and_unreadable_names_ignore_case_and_trailing_dots() {
        for name in [
            "CLAUDE.md",
            "claude.md",
            "AGENTS.md.",
            ".MCP.json",
            "CLAUDE.local.md",
            ".claude.json",
        ] {
            assert!(harness_file(name).is_some(), "{name}");
        }
        for name in ["README.md", "claude", "mcp.json", "AGENTS", ".claude"] {
            assert_eq!(harness_file(name), None, "{name}");
        }
        for name in [".claude", ".Claude.", ".claude.json", ".CLAUDE.JSON "] {
            assert!(unreadable_name(name).is_some(), "{name}");
        }
        for name in ["claude", ".claude-notes", ".claude.json.bak", ".git"] {
            assert_eq!(unreadable_name(name), None, "{name}");
        }
    }

    #[test]
    fn every_write_permission_is_known() {
        for entry in ALLOWLIST {
            let write = WRITE_PERMISSIONS.contains(&entry.permission);
            let read = [WORKSPACE_READ, GIT_READ, AGENTS_READ, EDITOR_READ, KEYCHAIN]
                .contains(&entry.permission);
            assert!(write != read, "{entry:?}");
        }
    }

    #[test]
    fn keychain_names() {
        for good in ["token", "jira.token", "a_b-c.d", "0", &"x".repeat(64)] {
            assert_eq!(secret_name_problem(good), None, "{good}");
        }
        for bad in [
            "",
            "..",
            "a..b",
            "../x",
            "Token",
            "a b",
            "a/b",
            "github:github.com",
            "codehost:github:github.com",
            &"x".repeat(65),
        ] {
            assert!(secret_name_problem(bad).is_some(), "{bad}");
        }
    }
}
