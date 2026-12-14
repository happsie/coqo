// SPDX-License-Identifier: Apache-2.0

//! The provider-neutral data model of [`GitHost`](crate::GitHost).
//!
//! Ids are of two kinds:
//!
//! - **Human ids**, stable and meaningful anywhere: a repository is
//!   [`RepoRef`] (provider, host and `owner/name`), a change request is
//!   [`ChangeRef`] (the repository plus its number). They survive
//!   restarts and never collide across accounts, so the daemon can key its
//!   store on them.
//! - **Remote ids**, the host's own opaque ids for things that have no
//!   human id: [`ThreadId`], [`CommentId`], [`ReviewId`] (GitHub's GraphQL
//!   node ids). They are stable for the life of the object on the host and
//!   are only ever passed back to the same host.
//!
//! Names are the concepts, not GitHub's: a [`ChangeRequest`] is a GitHub
//! pull request or a GitLab merge request, an [`Account`] a user or bot.
//! What only one provider has goes in a `provider_data` JSON field
//! ([`ProviderData`]), never in the shared fields.
//!
//! Timestamps are Unix milliseconds, as in Coqo's protocol.

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! remote_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// The host's id, as it sent it.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }
    };
}

remote_id!(
    /// A review thread on the host (GitHub: a `PullRequestReviewThread` node id).
    ThreadId
);
remote_id!(
    /// A comment on the host: a review comment or a conversation comment
    /// (GitHub: a `PullRequestReviewComment` or `IssueComment` node id).
    CommentId
);
remote_id!(
    /// A review on the host (GitHub: a `PullRequestReview` node id).
    ReviewId
);
remote_id!(
    /// An opaque page cursor: pass it back as `after` for the next page.
    Cursor
);

/// Which kind of provider. Only [`ProviderKind::Github`] is implemented;
/// the others are named so remotes can be recognised (and the UI can say
/// "not supported yet") before they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProviderKind {
    /// github.com or GitHub Enterprise Server.
    Github,
    /// gitlab.com or a self-managed GitLab.
    Gitlab,
    /// Bitbucket Cloud or Data Center.
    Bitbucket,
    /// Gitea or Forgejo.
    Gitea,
}

impl ProviderKind {
    /// The lowercase name, as in settings and logs: `github`, `gitlab`, …
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Gitlab => "gitlab",
            Self::Bitbucket => "bitbucket",
            Self::Gitea => "gitea",
        }
    }

    /// The kind called `name` ([`ProviderKind::as_str`]).
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Github, Self::Gitlab, Self::Bitbucket, Self::Gitea]
            .into_iter()
            .find(|k| k.as_str() == name)
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The provider and host an implementation talks to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provider {
    /// Which kind.
    pub kind: ProviderKind,
    /// The host name the user knows it by: `github.com`, or a self-hosted
    /// host such as `ghe.example.com`. Tokens are looked up by
    /// `(kind, host)`.
    pub host: String,
    /// The web UI's base URL, e.g. `https://github.com`.
    pub web_url: String,
}

/// What a provider can do. Providers differ, so the UI hides what one
/// cannot do instead of calling it and failing; a call to something
/// unsupported returns [`GitHostError::Unsupported`](crate::GitHostError::Unsupported).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// Review comments can be held in a pending review that only its author
    /// sees until submitted ([`GitHost::start_review`](crate::GitHost::start_review)).
    /// Without it every comment posts at once, so the UI keeps drafts
    /// itself until the user submits.
    pub pending_reviews: bool,
    /// A review can be submitted with a verdict. Without it, only
    /// [`Verdict::Comment`] is accepted.
    pub review_verdicts: bool,
    /// [`Verdict::RequestChanges`] exists (some providers only approve).
    pub request_changes: bool,
    /// Threads can be resolved and unresolved.
    pub resolvable_threads: bool,
    /// Threads can span a range of lines.
    pub multi_line_threads: bool,
    /// Threads can be on a whole file.
    pub file_threads: bool,
    /// ```` ```suggestion ```` blocks in a comment are offered to the author
    /// as a one-click change ([`suggestion`](crate::suggestion)).
    pub suggestions: bool,
    /// The user's comments can be edited.
    pub edit_comments: bool,
    /// The user's review comments can be deleted.
    pub delete_comments: bool,
    /// Check runs and statuses are reported ([`GitHost::checks`](crate::GitHost::checks)).
    pub checks: bool,
    /// Change requests can be drafts.
    pub drafts: bool,
    /// [`GitHost::search_changes`](crate::GitHost::search_changes) answers
    /// several searches in one round trip.
    pub batched_search: bool,
    /// Change requests can be opened from a pushed branch
    /// ([`GitHost::create_change`](crate::GitHost::create_change)).
    pub create_changes: bool,
}

/// Provider-specific extras that are not part of the shared model, as JSON
/// (`null` when there are none). Shared code must not depend on them; a
/// provider's own code (its thread backend, say) may. GitHub's keys are
/// listed on [`GitHub`](crate::github::GitHub).
pub type ProviderData = serde_json::Value;

/// A repository on a provider's host: `owner/name` there.
///
/// It names the provider and host, so ids from several signed-in accounts
/// never collide. For hosts with nested namespaces (GitLab groups),
/// `owner` is the whole namespace path (`group/subgroup`). To find a local
/// clone of it, compare [`RepoRef::remote_key`] with
/// [`RemoteKey::parse`](crate::remote::RemoteKey::parse) of the clone's
/// remotes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RepoRef {
    /// The provider.
    pub provider: ProviderKind,
    /// The host, e.g. `github.com` or `ghe.example.com`.
    pub host: String,
    /// The owner (user or organisation), or the namespace path.
    pub owner: String,
    /// The repository's name.
    pub name: String,
}

impl RepoRef {
    /// `owner/name` on `host` of `provider`.
    pub fn new(
        provider: ProviderKind,
        host: impl Into<String>,
        owner: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            host: host.into(),
            owner: owner.into(),
            name: name.into(),
        }
    }

    /// `owner/name` on github.com.
    pub fn github(owner: impl Into<String>, name: impl Into<String>) -> Self {
        Self::new(ProviderKind::Github, "github.com", owner, name)
    }

    /// The key a git remote of a clone of it normalises to.
    pub fn remote_key(&self) -> crate::remote::RemoteKey {
        crate::remote::RemoteKey::new(&self.host, &format!("{}/{}", self.owner, self.name))
    }
}

impl fmt::Display for RepoRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// Where a repository can be cloned from, so the UI can offer a clone or
/// match it to a local one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CloneUrls {
    /// `https://host/owner/name.git`.
    pub https: Option<String>,
    /// `git@host:owner/name.git`.
    pub ssh: Option<String>,
}

/// A change request (GitHub: a pull request; GitLab: a merge request): its
/// repository and number.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ChangeRef {
    /// The repository it targets.
    pub repo: RepoRef,
    /// Its number in that repository.
    pub number: u64,
}

impl ChangeRef {
    /// Change request `number` in `repo`.
    pub fn new(repo: RepoRef, number: u64) -> Self {
        Self { repo, number }
    }
}

impl fmt::Display for ChangeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

/// One page of a longer list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    /// This page's items, in the host's order.
    pub items: Vec<T>,
    /// The cursor of the next page, or `None` on the last.
    pub next: Option<Cursor>,
    /// The whole list's size, when the host says.
    pub total: Option<u64>,
}

impl<T> Page<T> {
    /// Whether more pages follow.
    pub fn has_more(&self) -> bool {
        self.next.is_some()
    }
}

// ---- people ----------------------------------------------------------------

/// What kind of account an [`Account`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    /// A person.
    User,
    /// An app or bot account.
    Bot,
    /// Anything else (an organisation, an imported "mannequin", …).
    Other,
}

/// A user, bot or other account.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Account {
    /// Login, e.g. `octo-reviewer`.
    pub login: String,
    /// What kind of account.
    pub kind: AccountKind,
}

/// Who a review was requested from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reviewer {
    /// A user (or bot).
    User {
        /// Login.
        login: String,
    },
    /// A team: `org/slug`.
    Team {
        /// The organisation.
        org: String,
        /// The team's slug.
        slug: String,
    },
}

/// A label.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Label {
    /// Name.
    pub name: String,
    /// Colour, six hex digits without `#`.
    pub color: String,
}

// ---- listing change requests ------------------------------------------------------

/// How a change request relates to the signed-in user, for the inbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeFilter {
    /// A review is requested from the user or a team they are on.
    ReviewRequested,
    /// The user opened it.
    Authored,
    /// It is assigned to the user.
    Assigned,
    /// The user is @-mentioned in it.
    Mentioned,
    /// Any of the above, or the user commented or reviewed.
    Involved,
    /// The user has submitted a review of it, whether or not one is still
    /// requested. The inbox uses it to find changes that moved on after
    /// the user's review ([`ChangeRequest::needs_re_review`]).
    ReviewedByMe,
    /// No relation to the user: every change request (use with a repository).
    #[default]
    Any,
}

/// Which states to list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeStateFilter {
    /// Open, drafts included.
    #[default]
    Open,
    /// Closed without merging.
    Closed,
    /// Merged.
    Merged,
    /// All of them.
    All,
}

/// A list of change requests, as the inbox asks for it. Results are newest
/// update first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChangeQuery {
    /// The relation to the user.
    pub filter: ChangeFilter,
    /// Only this repository.
    pub repo: Option<RepoRef>,
    /// Which states.
    pub state: ChangeStateFilter,
    /// Extra search terms in the host's own syntax (a saved search), e.g.
    /// `label:security`. Appended as they are.
    pub terms: Option<String>,
}

impl ChangeQuery {
    /// Open change requests with this relation to the user.
    pub fn open(filter: ChangeFilter) -> Self {
        Self {
            filter,
            ..Self::default()
        }
    }

    /// Open change requests in `repo`.
    pub fn repo(repo: RepoRef) -> Self {
        Self {
            repo: Some(repo),
            ..Self::default()
        }
    }
}

/// One page of one [`ChangeQuery`]. [`GitHost::search_changes`](crate::GitHost::search_changes)
/// takes several, so the inbox's sections cost one request.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChangeSearch {
    /// What to list.
    pub query: ChangeQuery,
    /// Page size, 1 to [`ChangeSearch::MAX_PAGE`].
    pub first: u32,
    /// The page after this cursor, or the first page.
    pub after: Option<Cursor>,
}

impl ChangeSearch {
    /// The largest page a host returns.
    pub const MAX_PAGE: u32 = 100;
    /// The page size the inbox uses by default.
    pub const DEFAULT_PAGE: u32 = 50;

    /// The first page of `query`, at the default size.
    pub fn first_page(query: ChangeQuery) -> Self {
        Self {
            query,
            first: Self::DEFAULT_PAGE,
            after: None,
        }
    }

    /// The page of `query` after `cursor`.
    pub fn after(query: ChangeQuery, cursor: Cursor) -> Self {
        Self {
            query,
            first: Self::DEFAULT_PAGE,
            after: Some(cursor),
        }
    }
}

/// A change request's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    /// Open (a draft is open too; see `draft`).
    Open,
    /// Closed without merging.
    Closed,
    /// Merged.
    Merged,
}

/// The reviews' verdict so far, as the host's branch rules see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    /// Approved.
    Approved,
    /// Changes requested.
    ChangesRequested,
    /// A review is required and none approved yet.
    ReviewRequired,
}

/// The combined state of a commit's checks and statuses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    /// All passed (or were skipped or neutral).
    Success,
    /// Some are queued or running, none failed.
    Pending,
    /// One failed, was cancelled or timed out.
    Failure,
    /// One errored.
    Error,
    /// Waiting for something outside the checks (an approval, a deploy).
    Expected,
}

/// How many of a commit's checks and statuses are in each state: what an
/// inbox row's "2 of 14 failing" shows. Counted by the host, so it costs
/// no list of checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CheckCounts {
    /// Every check and status.
    pub total: u64,
    /// Passed, neutral or skipped.
    pub passing: u64,
    /// Failed, errored, cancelled, timed out or needing action.
    pub failing: u64,
    /// Queued, running or waiting.
    pub pending: u64,
}

/// A submitted review, in brief: who and which verdict.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReviewBrief {
    /// Who reviewed (`None` for a deleted account).
    pub author: Option<Account>,
    /// The verdict.
    pub state: ReviewState,
}

/// How much conversation a change request has, counted by the host: so a
/// poller sees a new comment or review without listing them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChangeActivity {
    /// Conversation comments.
    pub comments: u64,
    /// Who wrote the newest conversation comment.
    pub last_commenter: Option<Account>,
    /// Reviews (GitHub counts a reply in a thread as a review too).
    pub reviews: u64,
    /// The newest review.
    pub last_review: Option<ReviewBrief>,
    /// The signed-in user's own latest review, if they have submitted one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_review: Option<ViewerReview>,
}

/// The signed-in user's latest review of a change request: enough to tell
/// whether the change moved on after it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ViewerReview {
    /// The verdict.
    pub state: ReviewState,
    /// The head commit the review was made on, when the host says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
}

/// A change request as the inbox list shows it: small, so a page of 100 is
/// cheap. [`ChangeDetails`] has the rest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRequest {
    /// Repository and number.
    pub id: ChangeRef,
    /// Title.
    pub title: String,
    /// The web page.
    pub url: String,
    /// Open, closed or merged.
    pub state: ChangeState,
    /// A draft.
    pub draft: bool,
    /// Who opened it (`None` for a deleted account).
    pub author: Option<Account>,
    /// Opened, Unix milliseconds.
    pub created_at: i64,
    /// Last changed in any way (a push, a comment, a review…), Unix
    /// milliseconds. The inbox's unread tracking compares this.
    pub updated_at: i64,
    /// Lines added.
    pub additions: u64,
    /// Lines removed.
    pub deletions: u64,
    /// Files changed.
    pub changed_files: u64,
    /// The head commit.
    pub head_sha: String,
    /// The reviews' verdict, when the repository requires reviews.
    pub review_decision: Option<ReviewDecision>,
    /// The head commit's checks combined, `None` without any.
    pub checks: Option<CheckState>,
    /// How many of the head commit's checks are in each state, when the
    /// host counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_counts: Option<CheckCounts>,
    /// Comment and review counts, when the host counts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<ChangeActivity>,
    /// Reviews still requested (the first ten).
    pub review_requests: Vec<Reviewer>,
    /// Where the target repository clones from: to match it to a local
    /// clone ([`RepoRef::remote_key`] is the key) or offer to clone it.
    pub clone_urls: CloneUrls,
    /// Provider-specific extras ([`ProviderData`]).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub provider_data: ProviderData,
}

impl ChangeRequest {
    /// The signed-in user reviewed it, and its head moved on since (new
    /// commits after their latest review), so it needs another look. A
    /// pending (unsubmitted) review does not count, nor does a review whose
    /// commit the host did not report.
    pub fn needs_re_review(&self) -> bool {
        self.state == ChangeState::Open
            && self
                .activity
                .as_ref()
                .and_then(|a| a.viewer_review.as_ref())
                .is_some_and(|r| {
                    r.state != ReviewState::Pending
                        && r.commit_sha.as_deref().is_some_and(|c| c != self.head_sha)
                })
    }
}

/// Whether a change request merges cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mergeable {
    /// It merges cleanly.
    Mergeable,
    /// It conflicts with its base.
    Conflicting,
    /// Not computed yet (the host computes it in the background).
    Unknown,
}

/// Whether the merge button would be enabled, and why not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeState {
    /// Mergeable, checks passing.
    Clean,
    /// Mergeable, but non-required checks fail.
    Unstable,
    /// Branch rules block it (reviews, required checks).
    Blocked,
    /// The head branch is behind its base.
    Behind,
    /// Conflicts.
    Dirty,
    /// A draft.
    Draft,
    /// Mergeable, with pre-receive hooks.
    HasHooks,
    /// Not known yet.
    Unknown,
}

/// A change request with everything the PR view's header and description
/// need. Threads, files, checks and the conversation are fetched apart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeDetails {
    /// What the list shows.
    pub summary: ChangeRequest,
    /// The description, in markdown.
    pub body: String,
    /// The branch it merges into, e.g. `main`.
    pub base_ref: String,
    /// The branch it merges from.
    pub head_ref: String,
    /// The base branch's commit as the host last saw it. The diff is
    /// against the merge base ([`GitHost::merge_base`](crate::GitHost::merge_base)),
    /// which is this or an ancestor of it.
    pub base_sha: String,
    /// The repository the head branch lives in, when it is a fork (`None`
    /// when it is the same repository, or the fork was deleted).
    pub head_repo: Option<RepoRef>,
    /// Whether it merges cleanly.
    pub mergeable: Mergeable,
    /// Whether it can be merged now.
    pub merge_state: MergeState,
    /// Labels (the first 20).
    pub labels: Vec<Label>,
    /// Assignees (the first 10).
    pub assignees: Vec<Account>,
    /// Closed, Unix milliseconds.
    pub closed_at: Option<i64>,
    /// Merged, Unix milliseconds.
    pub merged_at: Option<i64>,
    /// Provider-specific extras ([`ProviderData`]).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub provider_data: ProviderData,
}

// ---- files ----------------------------------------------------------------

/// How a file changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    /// Added.
    Added,
    /// Changed in place.
    Modified,
    /// Removed.
    Removed,
    /// Renamed (perhaps also changed).
    Renamed,
    /// Copied.
    Copied,
    /// Its mode or type changed.
    Changed,
    /// Listed but unchanged.
    Unchanged,
}

/// A file changed by a change request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    /// The path at the head.
    pub path: String,
    /// The path at the base, for a rename or copy.
    pub previous_path: Option<String>,
    /// How it changed.
    pub status: FileStatus,
    /// Lines added.
    pub additions: u64,
    /// Lines removed.
    pub deletions: u64,
    /// The unified diff's hunks (no file header), or `None` for a binary
    /// file or one too large for the host to diff.
    pub patch: Option<String>,
}

// ---- review threads -----------------------------------------------------------

/// Which side of a diff a line is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    /// The old (base) side: a removed or unchanged line.
    Left,
    /// The new (head) side: an added or unchanged line.
    Right,
}

/// What a thread is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadSubject {
    /// One line or a range.
    Line,
    /// The whole file.
    File,
}

/// A review comment's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentState {
    /// In the user's pending review: only they can see it.
    Pending,
    /// Posted.
    Submitted,
}

/// A comment in a review thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadComment {
    /// Id.
    pub id: CommentId,
    /// Who wrote it (`None` for a deleted account).
    pub author: Option<Account>,
    /// The comment, in markdown. Suggestions are ```` ```suggestion ````
    /// blocks in it ([`suggestion`](crate::suggestion)).
    pub body: String,
    /// Written, Unix milliseconds.
    pub created_at: i64,
    /// Last edited, Unix milliseconds.
    pub edited_at: Option<i64>,
    /// The web page.
    pub url: String,
    /// The review it belongs to.
    pub review: Option<ReviewId>,
    /// Pending or posted.
    pub state: CommentState,
    /// The commit it is on now (`None` when outdated).
    pub commit_sha: Option<String>,
    /// The commit it was written on.
    pub original_commit_sha: Option<String>,
    /// The diff hunk it was written on, ending at its line, when the
    /// provider gives it (it helps show an outdated comment).
    pub diff_hunk: Option<String>,
    /// The comment it replies to.
    pub reply_to: Option<CommentId>,
    /// Provider-specific extras ([`ProviderData`]).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub provider_data: ProviderData,
}

/// A review thread: comments on a line, a range or a file.
///
/// Positions are file line numbers (1-based) on `side`; `start_line` and
/// `start_side` are set for a range. `line` is `None` for a file-level
/// thread, and for an outdated one whose line is gone at the head (then
/// `original_line` has it, at the comment's original commit).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewThread {
    /// Id.
    pub id: ThreadId,
    /// The file.
    pub path: String,
    /// A line (or range) or the whole file.
    pub subject: ThreadSubject,
    /// The side of `line`.
    pub side: DiffSide,
    /// The last line, at the head.
    pub line: Option<u32>,
    /// The first line of a range, at the head.
    pub start_line: Option<u32>,
    /// The side of `start_line`.
    pub start_side: Option<DiffSide>,
    /// The last line, at the original commit.
    pub original_line: Option<u32>,
    /// The first line of a range, at the original commit.
    pub original_start_line: Option<u32>,
    /// The code it was written on has changed since.
    pub outdated: bool,
    /// Resolved.
    pub resolved: bool,
    /// Who resolved it.
    pub resolved_by: Option<Account>,
    /// The user may reply.
    pub can_reply: bool,
    /// The user may resolve it.
    pub can_resolve: bool,
    /// The user may unresolve it.
    pub can_unresolve: bool,
    /// Its comments, oldest first (the first 100).
    pub comments: Vec<ThreadComment>,
    /// It has more than `comments`.
    pub comments_truncated: bool,
    /// Provider-specific extras ([`ProviderData`]).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub provider_data: ProviderData,
}

/// A change request to open ([`GitHost::create_change`](crate::GitHost::create_change)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewChange {
    /// The branch it merges into, in the target repository (`main`).
    pub base: String,
    /// The branch it merges from. It must already be pushed to the target
    /// repository (forks are not supported yet).
    pub head: String,
    /// Title.
    pub title: String,
    /// The description, in markdown.
    pub body: String,
    /// Open it as a draft ([`Capabilities::drafts`]).
    pub draft: bool,
}

/// Where a new thread goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewThread {
    /// The file, at the head.
    pub path: String,
    /// A line (or range), or the whole file (then the lines are ignored).
    pub subject: ThreadSubject,
    /// The side of `line`.
    pub side: DiffSide,
    /// The last line. Must be in the diff.
    pub line: Option<u32>,
    /// The first line of a range.
    pub start_line: Option<u32>,
    /// The side of `start_line` (default: `side`).
    pub start_side: Option<DiffSide>,
    /// The first comment, in markdown.
    pub body: String,
}

impl NewThread {
    /// A thread on one line.
    pub fn line(
        path: impl Into<String>,
        side: DiffSide,
        line: u32,
        body: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            subject: ThreadSubject::Line,
            side,
            line: Some(line),
            start_line: None,
            start_side: None,
            body: body.into(),
        }
    }

    /// A thread on the whole file.
    pub fn file(path: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            subject: ThreadSubject::File,
            side: DiffSide::Right,
            line: None,
            start_line: None,
            start_side: None,
            body: body.into(),
        }
    }
}

// ---- reviews ----------------------------------------------------------------

/// A review's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    /// Not submitted: only its author sees it.
    Pending,
    /// Submitted as a comment.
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
pub struct Review {
    /// Id.
    pub id: ReviewId,
    /// Who.
    pub author: Option<Account>,
    /// Its state.
    pub state: ReviewState,
    /// The summary comment, in markdown (may be empty).
    pub body: String,
    /// Submitted, Unix milliseconds (`None` while pending).
    pub submitted_at: Option<i64>,
    /// The commit it reviewed.
    pub commit_sha: Option<String>,
    /// The web page.
    pub url: String,
}

/// The verdict of a submitted review.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Comment without a verdict.
    Comment,
    /// Approve.
    Approve,
    /// Request changes.
    RequestChanges,
}

// ---- checks -----------------------------------------------------------------

/// Where a check run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Queued (or waiting, requested, pending).
    Queued,
    /// Running.
    InProgress,
    /// Finished: see the conclusion.
    Completed,
}

/// How a finished check run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunConclusion {
    /// Passed.
    Success,
    /// Failed.
    Failure,
    /// Neither (informational).
    Neutral,
    /// Cancelled.
    Cancelled,
    /// Skipped.
    Skipped,
    /// Timed out.
    TimedOut,
    /// Needs a person to act.
    ActionRequired,
    /// Superseded by a newer run.
    Stale,
    /// Failed at startup.
    StartupFailure,
}

/// A check: a check run (CI app) or a commit status (older integrations).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Check {
    /// A check run.
    Run {
        /// Its name, e.g. `test (ubuntu-latest)`.
        name: String,
        /// The workflow or app it belongs to, e.g. `CI`.
        suite: Option<String>,
        /// Where it is.
        status: RunStatus,
        /// How it ended, once completed.
        conclusion: Option<RunConclusion>,
        /// Branch rules require it.
        required: bool,
        /// Its page.
        url: Option<String>,
        /// Started, Unix milliseconds.
        started_at: Option<i64>,
        /// Finished, Unix milliseconds.
        completed_at: Option<i64>,
    },
    /// A commit status.
    Status {
        /// Its context, e.g. `ci/jenkins`.
        context: String,
        /// Its state (`success`, `pending`, `failure`, `error`, `expected`).
        state: CheckState,
        /// Its one-line description.
        description: Option<String>,
        /// Branch rules require it.
        required: bool,
        /// Its page.
        url: Option<String>,
        /// Reported, Unix milliseconds.
        created_at: i64,
    },
}

/// The head commit's checks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    /// The commit they ran on.
    pub head_sha: String,
    /// Combined, `None` without any.
    pub state: Option<CheckState>,
    /// This page of them.
    pub checks: Page<Check>,
}

// ---- conversation -------------------------------------------------------------

/// A comment in a change request's conversation (not on a line).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    /// Id.
    pub id: CommentId,
    /// Who.
    pub author: Option<Account>,
    /// In markdown.
    pub body: String,
    /// Written, Unix milliseconds.
    pub created_at: i64,
    /// Last edited, Unix milliseconds.
    pub edited_at: Option<i64>,
    /// The web page.
    pub url: String,
}

/// What happened in a [`TimelineItem`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineEvent {
    /// A conversation comment.
    Comment(Comment),
    /// A review was submitted (its line comments are in the threads).
    Reviewed {
        /// The review.
        review: ReviewId,
        /// Its verdict.
        state: ReviewState,
        /// Its summary comment.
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
    ForcePushed {
        /// The head before.
        before: Option<String>,
        /// The head after.
        after: Option<String>,
    },
    /// A review was requested.
    ReviewRequested {
        /// From whom (`None` when the reviewer is gone).
        reviewer: Option<Reviewer>,
    },
    /// Marked ready for review.
    ReadyForReview,
    /// Turned back into a draft.
    ConvertedToDraft,
    /// Merged.
    Merged {
        /// The merge commit.
        sha: Option<String>,
    },
    /// Closed.
    Closed,
    /// Reopened.
    Reopened,
}

/// One entry of a change request's conversation, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineItem {
    /// The host's id for the entry.
    pub id: String,
    /// Who did it (`None` when unknown or deleted).
    pub actor: Option<Account>,
    /// When, Unix milliseconds.
    pub at: i64,
    /// What.
    pub event: TimelineEvent,
}

// ---- rate limits ---------------------------------------------------------------

/// One rate-limit bucket's state, as the host last reported it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quota {
    /// Points (GraphQL) or requests (REST) per window.
    pub limit: u64,
    /// Left in this window.
    pub remaining: u64,
    /// When the window resets, Unix milliseconds.
    pub reset_at: i64,
}

/// What the host's rate limits look like now. Callers (the poller) read it
/// to pace themselves and to log the remaining quota.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitState {
    /// The GraphQL bucket.
    pub graphql: Option<Quota>,
    /// The REST bucket.
    pub rest: Option<Quota>,
    /// The cost of the last GraphQL request, in points.
    pub last_graphql_cost: Option<u64>,
    /// Requests fail fast with [`GitHostError::RateLimited`](crate::GitHostError::RateLimited)
    /// until then, Unix milliseconds: a bucket ran out, or the host asked
    /// to slow down.
    pub backoff_until: Option<i64>,
}
