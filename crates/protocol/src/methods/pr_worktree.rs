// SPDX-License-Identifier: Apache-2.0

//! `prs/*`: the local worktree of a change request, on demand (PLAN §7.8,
//! issue #108, ADR 0039).
//!
//! Opening, reading and reviewing a pull request never touches git: it
//! uses the code host's API only. A worktree exists only once the user asks
//! for it ("Check out locally"), or a feature that needs the code does
//! (the walkthrough, an AI review draft, running tests or an agent on the
//! change): they all call [`Checkout`].
//!
//! # For the UI
//!
//! 1. [`Checkout`] (`prs/checkout`): idempotent. The first call fetches the
//!    change's head through the user's own git and makes the worktree; later
//!    ones return the same one (`created: false`). It never changes the
//!    branch of any workspace. When the repository is not cloned it fails
//!    with [`PR_NOT_CLONED`](super::codes::PR_NOT_CLONED): offer "Clone
//!    owner/repo…" (the row's `cloneUrls`), then try again.
//! 2. [`LocalStateOf`] (`prs/localState`): `none`, `ready`, `behind` or
//!    `dirty`. The inbox row's `local.worktree.state` carries the same, and
//!    `inbox/changes` fires when it changes.
//! 3. [`UpdateWorktree`] (`prs/updateWorktree`): fast-forwards a `behind`
//!    worktree to the new head. Never automatic: it is refused
//!    ([`PR_WORKTREE_BUSY`](super::codes::PR_WORKTREE_BUSY)) while the
//!    worktree has uncommitted changes, an agent session is running there,
//!    or a buffer has unsaved edits; `data` says which.
//! 4. [`Progress`] (`prs/progress`): "Checking out #123 locally…" and its
//!    outcome, for a toast or the button's busy state.
//!
//! **Cleanup** is the daemon's: a worktree whose change request was merged
//! or closed is removed after `inbox.worktree_grace_h` (default 24 hours),
//! only when it is clean and unlocked. A dirty one is kept and shows as
//! `dirty`.
//!
//! **Access:** every route takes the daemon token.

use serde::{Deserialize, Serialize};

use super::inbox::ChangeRef;
use super::workspace::WorkspaceId;
use crate::method::{Method, Topic};

/// Why a worktree is wanted. Only for the daemon's log and the progress
/// message; it changes nothing about what is made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CheckoutReason {
    /// The user pressed "Check out locally".
    #[default]
    User,
    /// A walkthrough of the change.
    Walkthrough,
    /// A review draft.
    Review,
    /// Running the change's tests.
    Tests,
    /// An agent working on the change.
    Agent,
}

/// The worktree of a change request.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrWorktree {
    /// The workspace open on it, labelled `#<number> <title>`.
    pub workspace: WorkspaceId,
    /// Its folder, absolute: under the daemon's data folder, never inside
    /// the user's repository.
    pub path: String,
    /// Its local branch, `pr/<number>-<slug>`.
    pub branch: String,
}

/// Where a change request's worktree stands.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocalState {
    /// No worktree.
    None,
    /// A worktree at the change's head.
    Ready {
        /// Its folder.
        path: String,
    },
    /// A worktree, and the change has new commits: update it
    /// ([`UpdateWorktree`]).
    #[serde(rename_all = "camelCase")]
    Behind {
        /// Its folder.
        path: String,
        /// The commit the worktree is at.
        local_sha: String,
        /// The change's head as the inbox last polled it.
        head_sha: String,
    },
    /// A worktree with uncommitted changes or commits of its own: Coqo
    /// leaves it alone (no update, no cleanup).
    Dirty {
        /// Its folder.
        path: String,
    },
}

/// Params of [`Checkout`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CheckoutParams {
    /// The change request.
    pub id: ChangeRef,
    /// Why (default `user`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<CheckoutReason>,
}

/// Result of [`Checkout`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CheckoutResult {
    /// The change request's worktree.
    pub worktree: PrWorktree,
    /// Made by this call (`false`: it already existed).
    pub created: bool,
}

/// Params naming one change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrParams {
    /// The change request.
    pub id: ChangeRef,
}

/// Result of [`UpdateWorktree`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct UpdateResult {
    /// The worktree.
    pub worktree: PrWorktree,
    /// The commit it was at.
    pub previous_sha: String,
    /// The commit it is at now.
    pub head_sha: String,
}

/// Why [`UpdateWorktree`] was refused: the `data` of
/// [`PR_WORKTREE_BUSY`](super::codes::PR_WORKTREE_BUSY).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorktreeBusy {
    /// Uncommitted changes (changed files, untracked ones included), or
    /// commits only the worktree has.
    #[serde(default)]
    pub dirty: bool,
    /// An agent session is running in it.
    #[serde(default)]
    pub agent_running: bool,
    /// An open buffer in it has unsaved edits.
    #[serde(default)]
    pub unsaved_buffers: bool,
}

/// How far a [`Progress`] event is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Started: "Checking out #123 locally…".
    Started,
    /// Done: the worktree is ready.
    Done,
    /// Failed; the message says why.
    Failed,
    /// The worktree was updated to the new head.
    Updated,
    /// The worktree was removed (cleanup after a merge or close).
    Removed,
}

/// The event of [`Progress`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ProgressEvent {
    /// The change request.
    pub id: ChangeRef,
    /// How far.
    pub phase: Phase,
    /// For the user, e.g. "Checking out #123 locally…".
    pub message: String,
}

/// `prs/checkout`: the change request's worktree, made on first use.
#[derive(Debug)]
pub enum Checkout {}
impl Method for Checkout {
    const NAME: &'static str = "prs/checkout";
    type Params = CheckoutParams;
    type Result = CheckoutResult;
}

/// `prs/localState`: [`LocalState`] of a change request.
#[derive(Debug)]
pub enum LocalStateOf {}
impl Method for LocalStateOf {
    const NAME: &'static str = "prs/localState";
    type Params = PrParams;
    type Result = LocalState;
}

/// `prs/updateWorktree`: fast-forward a change request's worktree to its
/// head. Refused while it has work in it.
#[derive(Debug)]
pub enum UpdateWorktree {}
impl Method for UpdateWorktree {
    const NAME: &'static str = "prs/updateWorktree";
    type Params = PrParams;
    type Result = UpdateResult;
}

/// `prs/progress`: what the daemon is doing to worktrees (live only).
#[derive(Debug)]
pub enum Progress {}
impl Topic for Progress {
    const NAME: &'static str = "prs/progress";
    type Params = ();
    type Event = ProgressEvent;
}
