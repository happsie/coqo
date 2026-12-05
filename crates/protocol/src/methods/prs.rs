// SPDX-License-Identifier: Apache-2.0

//! `prs/*`: one change request (a GitHub pull request, later a GitLab merge
//! request) opened in the PR view (PLAN §7.8, issue #106, ADR 0039).
//!
//! The PR view reads a change request **remotely**, from the code host, so
//! it works for repositories that are not cloned. Nothing here creates a
//! worktree, fetches into a clone or changes a branch (that is
//! `prs/checkout`, #108).
//!
//! # For the UI
//!
//! 1. [`Get`] (`prs/get`): the header, description, checks, reviews, the
//!    merge base and what the host can do ([`PrOverview`]). Call it first:
//!    [`File`] reads the commits it returned.
//! 2. [`Files`] (`prs/files`): the changed files, without their contents.
//! 3. [`File`] (`prs/file`): one file's text at the base (the merge base)
//!    or the head, **only when the file is shown**. The host's answer is
//!    cached (ETags), so showing it again is cheap.
//! 4. [`Threads`] (`prs/threads`): the review threads, as the unified
//!    thread model's [`Thread`]s (#257). Reply, edit, delete, resolve and
//!    reopen them with `threads/*`; start one with [`CreateThread`]. Every
//!    comment goes into the user's pending review on the host.
//! 6. [`SubmitReview`] (`prs/submitReview`) posts that review with a
//!    verdict and a summary (#107); [`DiscardReview`] throws it away.
//!    Nothing else posts review comments; resolving and reopening threads
//!    take effect at once.
//! 5. [`Conversation`] (`prs/conversation`): comments and a few timeline
//!    events.
//!
//! # Opening a change request (#755)
//!
//! From the branch a workspace root is on (a worktree branched from
//! `main`, say):
//!
//! 1. [`Target`] (`prs/target`): where it would go ([`PrTarget`]): the host
//!    repository the branch is pushed to, its name there, the base (the
//!    remote's default branch unless asked for another), the merge base and
//!    the commits ahead, whether the remote has `HEAD`, and an open change
//!    request already there for this head and base. Only local git state
//!    and one search on the host: nothing is fetched or pushed.
//! 2. Push the branch with `git/push` when [`PrTarget::pushed`] is false
//!    (the user's own git and credentials, ADR 0034).
//! 3. [`Create`] (`prs/create`): open it, with a title and a description.
//!    The daemon works out the repository and head itself and refuses a
//!    branch the remote doesn't have at `HEAD`.
//!
//! Forks are not supported yet: the change request goes to the repository
//! the branch is pushed to.
//!
//! **Which account.** The daemon answers with the signed-in account of the
//! change request's `(provider, host)`. Without one the error is
//! [`codes::CODE_HOST_SIGNED_OUT`](super::codes::CODE_HOST_SIGNED_OUT);
//! sign in from Settings → Code hosts.
//!
//! **Errors** (besides those of every route):
//! [`CODE_HOST_SIGNED_OUT`](super::codes::CODE_HOST_SIGNED_OUT),
//! [`CODE_HOST_AUTH_FAILED`](super::codes::CODE_HOST_AUTH_FAILED),
//! [`CODE_HOST_FORBIDDEN`](super::codes::CODE_HOST_FORBIDDEN),
//! [`CODE_HOST_RATE_LIMITED`](super::codes::CODE_HOST_RATE_LIMITED) (with
//! [`RateLimited`] as `data`),
//! [`CHANGE_REQUEST_NOT_FOUND`](super::codes::CHANGE_REQUEST_NOT_FOUND),
//! [`CODE_HOST_REJECTED`](super::codes::CODE_HOST_REJECTED),
//! [`CODE_HOST_UNREACHABLE`](super::codes::CODE_HOST_UNREACHABLE) and
//! [`UNSUPPORTED`](super::codes::UNSUPPORTED) (a provider Coqo cannot talk
//! to yet).
//!
//! **Access:** every route takes the daemon token.

use serde::{Deserialize, Serialize};

pub use super::inbox::{
    ChangeRef, ChangeState, ChecksState, CloneUrls, HostCapabilities, RepoRef, ReviewDecision,
    ReviewRequest,
};
pub use super::threads::{Thread, ThreadLines, ThreadSide};
use super::workspace::{RootId, WorkspaceId};
use crate::method::Method;

/// A user, bot or other account on the host.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrActor {
    /// Login, e.g. `sara-l`.
    pub login: String,
    /// An app or bot account.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bot: bool,
}

/// A label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrLabel {
    /// Name.
    pub name: String,
    /// Colour, `rrggbb`.
    pub color: String,
}

/// Whether a change request merges cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Mergeable {
    /// Merges cleanly.
    Mergeable,
    /// Conflicts with its base.
    Conflicting,
    /// Not computed yet.
    Unknown,
}

/// A change request's header and description.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrDetails {
    /// Its id.
    pub id: ChangeRef,
    /// The web page.
    pub url: String,
    /// Title.
    pub title: String,
    /// The description, in markdown.
    pub body: String,
    /// Open, closed or merged.
    pub state: ChangeState,
    /// A draft.
    pub draft: bool,
    /// Who opened it (absent for a deleted account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<PrActor>,
    /// Opened, Unix milliseconds.
    pub created_at: i64,
    /// Last changed, Unix milliseconds.
    pub updated_at: i64,
    /// Lines added.
    pub additions: u64,
    /// Lines removed.
    pub deletions: u64,
    /// Files changed.
    pub changed_files: u64,
    /// The branch it merges into (`main`).
    pub base_ref: String,
    /// The branch it merges from.
    pub head_ref: String,
    /// The base branch's tip, as the host last saw it.
    pub base_sha: String,
    /// The head commit.
    pub head_sha: String,
    /// The commit the diff is against: the merge base of the base branch
    /// and the head. `prs/file` with `side: base` reads files there.
    pub merge_base: String,
    /// The repository the head branch is in, for one from a fork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_repo: Option<RepoRef>,
    /// The reviews' verdict, where the repository requires reviews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<ReviewDecision>,
    /// Reviews still requested.
    #[serde(default)]
    pub review_requests: Vec<ReviewRequest>,
    /// Labels.
    #[serde(default)]
    pub labels: Vec<PrLabel>,
    /// Assignees' logins.
    #[serde(default)]
    pub assignees: Vec<String>,
    /// Whether it merges cleanly.
    pub mergeable: Mergeable,
    /// Merged, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<i64>,
    /// Closed, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<i64>,
    /// Where its repository clones from: "Clone owner/repo…" when it is
    /// not cloned (#109).
    #[serde(default)]
    pub clone_urls: CloneUrls,
}

/// How one check stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    /// Passed.
    Passed,
    /// Failed, errored, timed out, was cancelled or needs action.
    Failed,
    /// Queued or running.
    Pending,
    /// Skipped, neutral or stale: neither passed nor failed.
    Skipped,
}

/// A check run or a commit status of the head commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrCheck {
    /// Its name (`test (ubuntu-latest)`) or status context (`ci/jenkins`).
    pub name: String,
    /// The workflow or app it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    /// How it stands.
    pub outcome: CheckOutcome,
    /// Branch rules require it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// Its page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// The head commit's checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrChecks {
    /// Combined.
    pub state: ChecksState,
    /// The checks (the first page: up to 100).
    pub checks: Vec<PrCheck>,
    /// The host has more than `checks`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// A review's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PrReviewState {
    /// Not submitted: only its author sees it.
    Pending,
    /// A comment without a verdict.
    Commented,
    /// Approved.
    Approved,
    /// Changes requested.
    ChangesRequested,
    /// Dismissed.
    Dismissed,
}

/// A review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrReview {
    /// The host's id.
    pub id: String,
    /// Who.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<PrActor>,
    /// Its state.
    pub state: PrReviewState,
    /// The summary comment, in markdown (may be empty).
    pub body: String,
    /// Submitted, Unix milliseconds (absent while pending).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submitted_at: Option<i64>,
    /// The web page.
    pub url: String,
}

/// Result of [`Get`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrOverview {
    /// The header and description.
    pub details: PrDetails,
    /// The head commit's checks; absent when the host has none
    /// (`capabilities.checks`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<PrChecks>,
    /// The reviews, oldest first.
    pub reviews: Vec<PrReview>,
    /// What the host can do: the UI hides the rest.
    pub capabilities: HostCapabilities,
    /// The signed-in user's login on the host, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
}

/// How a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PrFileStatus {
    /// Added.
    Added,
    /// Changed in place (or its mode changed).
    Modified,
    /// Removed.
    Removed,
    /// Renamed (perhaps also changed).
    Renamed,
    /// Copied.
    Copied,
}

/// A file the change request changes, without its contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrFile {
    /// The path at the head.
    pub path: String,
    /// The path at the base, for a rename or copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
    /// How it changed.
    pub status: PrFileStatus,
    /// Lines added.
    pub additions: u64,
    /// Lines removed.
    pub deletions: u64,
    /// The host shows no line diff for it and counts no lines: a binary
    /// file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
}

/// Result of [`Files`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrFiles {
    /// The files, in the host's order (by path).
    pub files: Vec<PrFile>,
    /// The host lists no more than these (GitHub: 3000).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// Which version of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PrSide {
    /// At the merge base: the diff's old side.
    Base,
    /// At the head commit: the diff's new side.
    Head,
}

/// Params of [`File`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrFileParams {
    /// The change request.
    pub id: ChangeRef,
    /// The path on that side (a renamed file's old path at the base).
    pub path: String,
    /// Which version.
    pub side: PrSide,
    /// Read at this commit instead of the one the daemon last remembered
    /// for the change request. A view that listed the files at one head
    /// passes it, so a later `prs/get` of a newer head can't change what a
    /// lazily loaded file shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// Result of [`File`]: a file's contents at one side.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrFileContent {
    /// The file does not exist on that side (an added file at the base).
    Missing,
    /// UTF-8 text.
    Text {
        /// The text.
        text: String,
    },
    /// Not text (not UTF-8, or it has NUL bytes).
    Binary,
    /// Larger than the PR view shows ([`MAX_FILE_BYTES`]).
    #[serde(rename_all = "camelCase")]
    TooLarge {
        /// Its size in bytes.
        size_bytes: u64,
    },
}

/// The largest file [`File`] returns as text: 4 MiB.
pub const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;

/// Result of [`Threads`]: the change request's review threads, as the
/// unified thread model has them (`threads/*`, ADR 0022): each a
/// [`Thread`] with [`Backend::Host`](super::threads::Backend::Host) and its
/// [`HostThread`](super::threads::HostThread), kept in the change
/// request's scope ([`change_scope`](super::threads::change_scope)).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrThreads {
    /// Every thread, oldest first.
    pub threads: Vec<Thread>,
    /// The host has more than the daemon fetched ([`MAX_PAGES`] pages).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// The `threads/changes` seq the list reflects: follow the scope from
    /// it.
    pub seq: u64,
}

/// Params of [`CreateThread`]: a new thread in the user's pending review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreateThreadParams {
    /// The change request.
    pub id: ChangeRef,
    /// The file, at the head (its old path for a line of a renamed file's
    /// base).
    pub path: String,
    /// `old`: lines of the base (at the merge base); `new`: of the head.
    pub side: ThreadSide,
    /// The lines, 1-based; omit for a comment on the whole file
    /// (`capabilities.fileThreads`). More than one needs
    /// `capabilities.multiLineThreads`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<ThreadLines>,
    /// The comment, in markdown. With `suggestion`, the note above the
    /// suggested change (may be empty).
    pub body: String,
    /// A suggested change: the text to put in place of `lines` of the
    /// head (`side: new`, `capabilities.suggestions`). The daemon writes
    /// it as the host's suggestion block after `body`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

/// A review's verdict, for [`SubmitReview`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PrVerdict {
    /// Comment without a verdict.
    #[default]
    Comment,
    /// Approve (`capabilities.reviewVerdicts`). Not on your own change
    /// request.
    Approve,
    /// Request changes (`capabilities.requestChanges`). Not on your own
    /// change request.
    RequestChanges,
}

/// Params of [`SubmitReview`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SubmitReviewParams {
    /// The change request.
    pub id: ChangeRef,
    /// The verdict.
    pub verdict: PrVerdict,
    /// The review's summary, in markdown. Needed for `comment` and
    /// `request_changes` when nothing is pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// Result of [`SubmitReview`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrSubmitted {
    /// The review as submitted.
    pub review: PrReview,
    /// The threads read again: the comments are posted now.
    pub threads: PrThreads,
}

/// What happened in a [`PrTimelineItem`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrEvent {
    /// A conversation comment.
    #[serde(rename_all = "camelCase")]
    Comment {
        /// The host's id.
        id: String,
        /// In markdown.
        body: String,
        /// Last edited, Unix milliseconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edited_at: Option<i64>,
        /// The web page.
        url: String,
    },
    /// A review was submitted (its line comments are in the threads).
    Reviewed {
        /// Its verdict.
        state: PrReviewState,
        /// Its summary comment (may be empty).
        body: String,
    },
    /// A commit was pushed.
    Committed {
        /// Its sha.
        sha: String,
        /// Its message's first line.
        headline: String,
    },
    /// The head branch was force-pushed.
    ForcePushed,
    /// A review was requested.
    ReviewRequested {
        /// From whom (absent when the reviewer is gone).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reviewer: Option<ReviewRequest>,
    },
    /// Marked ready for review.
    ReadyForReview,
    /// Turned back into a draft.
    ConvertedToDraft,
    /// Merged.
    Merged,
    /// Closed.
    Closed,
    /// Reopened.
    Reopened,
}

/// One entry of the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrTimelineItem {
    /// The host's id.
    pub id: String,
    /// Who (absent when unknown or deleted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<PrActor>,
    /// When, Unix milliseconds.
    pub at: i64,
    /// What.
    pub event: PrEvent,
}

/// Result of [`Conversation`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrConversation {
    /// Oldest first.
    pub items: Vec<PrTimelineItem>,
    /// The host has more than the daemon fetched ([`MAX_PAGES`] pages).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// The most pages `prs/threads`, `prs/conversation` and the reviews of
/// `prs/get` read from the host (GitHub: 100 a page).
pub const MAX_PAGES: usize = 10;

/// Params of [`Get`], [`Files`], [`Threads`] and [`Conversation`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrParams {
    /// The change request.
    pub id: ChangeRef,
}

/// The `data` of a
/// [`CODE_HOST_RATE_LIMITED`](super::codes::CODE_HOST_RATE_LIMITED) error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct RateLimited {
    /// When the host takes requests again, Unix milliseconds.
    pub reset_at: i64,
}

// ---- opening a change request ------------------------------------------------------

/// Params of [`Target`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrTargetParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root whose current branch it is.
    pub root: RootId,
    /// The branch to merge into, on the remote (`main`). Default: the
    /// remote's default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// An open change request already there for a branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrExisting {
    /// Its id.
    pub id: ChangeRef,
    /// The web page.
    pub url: String,
    /// Title.
    pub title: String,
    /// A draft.
    pub draft: bool,
}

/// Where a change request from a root's current branch would go: the
/// result of [`Target`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrTarget {
    /// The repository on the host the branch is pushed to.
    pub repo: RepoRef,
    /// The remote it is pushed to, by name (`origin`).
    pub remote: String,
    /// The local branch.
    pub branch: String,
    /// The branch's name on the remote: the change request's head.
    pub head: String,
    /// The branch it merges into (`main`).
    pub base: String,
    /// The base as this clone last saw it on the remote (`origin/main`);
    /// absent when the clone doesn't have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_rev: Option<String>,
    /// The merge base of [`base_rev`](Self::base_rev) and `HEAD`: what the
    /// change request's diff is against. `git/log` with
    /// `hide: [mergeBase]` lists its commits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_base: Option<String>,
    /// Commits of `HEAD` that [`base_rev`](Self::base_rev) lacks (0 without
    /// it).
    pub ahead: u32,
    /// The commit `HEAD` is at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    /// The commit the remote has for the branch, as last fetched or pushed;
    /// absent when it doesn't have the branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_sha: Option<String>,
    /// The remote has the branch at `HEAD`: [`Create`] can open it without
    /// a push first.
    pub pushed: bool,
    /// The host can open it as a draft.
    pub drafts: bool,
    /// An open change request from this head into this base, if the host
    /// has one: open it rather than a second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub existing: Option<PrExisting>,
}

/// Params of [`Create`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrCreateParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root whose current branch it is.
    pub root: RootId,
    /// The branch to merge into, on the remote (`main`).
    pub base: String,
    /// Title; not blank.
    pub title: String,
    /// The description, in markdown.
    #[serde(default)]
    pub body: String,
    /// Open it as a draft (where [`PrTarget::drafts`]).
    #[serde(default)]
    pub draft: bool,
    /// The local branch the caller saw ([`PrTarget::branch`]). When given,
    /// the daemon refuses if the root is on another branch now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit `HEAD` was at when the caller looked
    /// ([`PrTarget::head_sha`]). When given, the daemon refuses if it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
}

/// Result of [`Create`]: the new change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrCreated {
    /// Its id: open it with [`Get`].
    pub id: ChangeRef,
    /// The web page.
    pub url: String,
}

// ---- methods ---------------------------------------------------------------------

/// `prs/get`: a change request's header, description, checks, reviews,
/// merge base and the host's capabilities.
#[derive(Debug)]
pub enum Get {}
impl Method for Get {
    const NAME: &'static str = "prs/get";
    type Params = PrParams;
    type Result = PrOverview;
}

/// `prs/files`: the files a change request changes, without contents.
#[derive(Debug)]
pub enum Files {}
impl Method for Files {
    const NAME: &'static str = "prs/files";
    type Params = PrParams;
    type Result = PrFiles;
}

/// `prs/file`: one file's contents at the merge base or the head, as of
/// the last `prs/get`.
#[derive(Debug)]
pub enum File {}
impl Method for File {
    const NAME: &'static str = "prs/file";
    type Params = PrFileParams;
    type Result = PrFileContent;
}

/// `prs/threads`: a change request's review threads, imported from the
/// host into the thread store (so they have stable [`ThreadId`]s and
/// survive restarts) and returned as [`Thread`]s.
///
/// [`ThreadId`]: super::threads::ThreadId
#[derive(Debug)]
pub enum Threads {}
impl Method for Threads {
    const NAME: &'static str = "prs/threads";
    type Params = PrParams;
    type Result = PrThreads;
}

/// `prs/createThread`: start a thread on a line, a range or the whole file,
/// **in the user's pending review** on the host (started if they have
/// none). Nothing is posted: it shows to the user only until they submit
/// the review. Returns the thread.
#[derive(Debug)]
pub enum CreateThread {}
impl Method for CreateThread {
    const NAME: &'static str = "prs/createThread";
    type Params = CreateThreadParams;
    type Result = Thread;
}

/// `prs/submitReview`: submit the user's pending review (starting an empty
/// one first, to approve without comments) with a verdict and a summary.
/// **The only route that posts the user's review comments.** Returns the
/// review and the threads read again.
#[derive(Debug)]
pub enum SubmitReview {}
impl Method for SubmitReview {
    const NAME: &'static str = "prs/submitReview";
    type Params = SubmitReviewParams;
    type Result = PrSubmitted;
}

/// `prs/discardReview`: throw away the user's pending review and every
/// comment in it, on the host. Returns the threads read again.
#[derive(Debug)]
pub enum DiscardReview {}
impl Method for DiscardReview {
    const NAME: &'static str = "prs/discardReview";
    type Params = PrParams;
    type Result = PrThreads;
}

/// `prs/conversation`: a change request's comments and timeline events.
#[derive(Debug)]
pub enum Conversation {}
impl Method for Conversation {
    const NAME: &'static str = "prs/conversation";
    type Params = PrParams;
    type Result = PrConversation;
}

/// `prs/target`: where a change request from a root's current branch
/// would go, and whether one is open there already.
#[derive(Debug)]
pub enum Target {}
impl Method for Target {
    const NAME: &'static str = "prs/target";
    type Params = PrTargetParams;
    type Result = PrTarget;
}

/// `prs/create`: open a change request from a root's current branch, which
/// the remote must have at `HEAD` (push it first). Posted at once.
#[derive(Debug)]
pub enum Create {}
impl Method for Create {
    const NAME: &'static str = "prs/create";
    type Params = PrCreateParams;
    type Result = PrCreated;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn wire_shapes() {
        assert_eq!(
            serde_json::to_value(PrFileContent::TooLarge { size_bytes: 9 }).unwrap(),
            json!({"kind": "too_large", "sizeBytes": 9})
        );
        assert_eq!(
            serde_json::to_value(PrFileContent::Missing).unwrap(),
            json!({"kind": "missing"})
        );
        let params: PrFileParams = serde_json::from_value(json!({
            "id": {"repo": {"provider": "github", "host": "github.com", "owner": "a", "name": "b"}, "number": 3},
            "path": "src/x.rs",
            "side": "base",
        }))
        .unwrap();
        assert_eq!(params.side, PrSide::Base);
        let create: CreateThreadParams = serde_json::from_value(json!({
            "id": {"repo": {"provider": "github", "host": "github.com", "owner": "a", "name": "b"}, "number": 3},
            "path": "src/x.rs",
            "side": "old",
            "lines": {"start": 3, "end": 4},
            "body": "Why?",
        }))
        .unwrap();
        assert_eq!(create.side, ThreadSide::Old);
        assert_eq!(create.lines, Some(ThreadLines { start: 3, end: 4 }));
        assert_eq!(create.suggestion, None);
        let submit: SubmitReviewParams = serde_json::from_value(json!({
            "id": {"repo": {"provider": "github", "host": "github.com", "owner": "a", "name": "b"}, "number": 3},
            "verdict": "request_changes",
            "body": "See the threads.",
        }))
        .unwrap();
        assert_eq!(submit.verdict, PrVerdict::RequestChanges);
        assert_eq!(submit.body.as_deref(), Some("See the threads."));
        assert_eq!(
            serde_json::to_value(PrEvent::Reviewed {
                state: PrReviewState::ChangesRequested,
                body: String::new()
            })
            .unwrap(),
            json!({"kind": "reviewed", "state": "changes_requested", "body": ""})
        );
        assert_eq!(
            serde_json::to_value(RateLimited { reset_at: 5 }).unwrap(),
            json!({"resetAt": 5})
        );
    }
}
