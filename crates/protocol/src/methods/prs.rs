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
//! 4. [`Threads`] (`prs/threads`): the review threads, with their lines.
//! 5. [`Conversation`] (`prs/conversation`): comments and a few timeline
//!    events.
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

/// Which side of a diff a thread's line is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PrDiffSide {
    /// The base: a removed or unchanged line, numbered at the merge base.
    Left,
    /// The head: an added or unchanged line, numbered at the head.
    Right,
}

/// A comment in a review thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrThreadComment {
    /// The host's id.
    pub id: String,
    /// Who.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<PrActor>,
    /// In markdown.
    pub body: String,
    /// Written, Unix milliseconds.
    pub created_at: i64,
    /// Last edited, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<i64>,
    /// The web page.
    pub url: String,
    /// In the user's pending review: only they can see it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
    /// The diff hunk it was written on, ending at its line, when the host
    /// gives it: what an outdated thread shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_hunk: Option<String>,
}

/// A review thread: comments on a line, a range of lines or a file.
///
/// Lines are 1-based file lines on `side` (the base's at the merge base,
/// the head's at the head). `line` is absent for a file thread, and for an
/// outdated one whose line is gone at the head (`original_line` has it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PrThread {
    /// The host's id.
    pub id: String,
    /// The file, at the head.
    pub path: String,
    /// On the whole file, not on lines.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_file: bool,
    /// The side of `line`.
    pub side: PrDiffSide,
    /// The last line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The first line of a range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u32>,
    /// The side of `start_line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_side: Option<PrDiffSide>,
    /// The last line at the commit it was written on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_line: Option<u32>,
    /// The first line of a range there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_start_line: Option<u32>,
    /// The code it was written on changed since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outdated: bool,
    /// Resolved.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved: bool,
    /// Who resolved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    /// The user may reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_reply: bool,
    /// The user may resolve or unresolve it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_resolve: bool,
    /// Its comments, oldest first (the first 100).
    pub comments: Vec<PrThreadComment>,
    /// It has more than `comments`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub comments_truncated: bool,
}

/// Result of [`Threads`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PrThreads {
    /// Every thread, in the host's order.
    pub threads: Vec<PrThread>,
    /// The host has more than the daemon fetched ([`MAX_PAGES`] pages).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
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

/// `prs/threads`: a change request's review threads.
#[derive(Debug)]
pub enum Threads {}
impl Method for Threads {
    const NAME: &'static str = "prs/threads";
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
        let thread = PrThread {
            id: "T".into(),
            path: "a.rs".into(),
            on_file: false,
            side: PrDiffSide::Left,
            line: Some(4),
            start_line: None,
            start_side: None,
            original_line: Some(4),
            original_start_line: None,
            outdated: false,
            resolved: false,
            resolved_by: None,
            can_reply: true,
            can_resolve: false,
            comments: vec![],
            comments_truncated: false,
        };
        assert_eq!(
            serde_json::to_value(&thread).unwrap(),
            json!({"id": "T", "path": "a.rs", "side": "left", "line": 4, "originalLine": 4, "canReply": true, "comments": []})
        );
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
