// SPDX-License-Identifier: Apache-2.0

//! GitHub's JSON, as the queries in [`super::queries`] and the REST
//! endpoints return it, and its conversion to the shared model. GitHub's
//! names stay in here.

use serde::Deserialize;
use serde_json::json;

use crate::model::*;

/// An RFC 3339 timestamp, as Unix milliseconds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ts(pub i64);

impl<'de> Deserialize<'de> for Ts {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        crate::time::parse_rfc3339(&s)
            .map(Ts)
            .ok_or_else(|| serde::de::Error::custom(format!("not an RFC 3339 time: {s}")))
    }
}

fn ts(t: Option<Ts>) -> Option<i64> {
    t.map(|t| t.0)
}

#[derive(Debug, Deserialize)]
pub(crate) struct Nodes<T> {
    #[serde(default = "Vec::new")]
    pub nodes: Vec<Option<T>>,
}

impl<T> Nodes<T> {
    pub fn into_vec(self) -> Vec<T> {
        self.nodes.into_iter().flatten().collect()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PageInfo {
    #[serde(default)]
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
}

impl PageInfo {
    pub fn next(&self) -> Option<Cursor> {
        self.has_next_page
            .then(|| self.end_cursor.clone().map(Cursor))
            .flatten()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Connection<T> {
    pub total_count: Option<u64>,
    pub page_info: PageInfo,
    #[serde(default = "Vec::new")]
    pub nodes: Vec<Option<T>>,
}

impl<T> Connection<T> {
    pub fn into_page<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page {
            next: self.page_info.next(),
            total: self.total_count,
            items: self.nodes.into_iter().flatten().map(f).collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawActor {
    #[serde(rename = "__typename", default)]
    pub typename: String,
    pub login: String,
}

pub(crate) fn account(a: Option<RawActor>) -> Option<Account> {
    a.map(|a| Account {
        kind: match a.typename.as_str() {
            "User" | "" => AccountKind::User,
            "Bot" => AccountKind::Bot,
            _ => AccountKind::Other,
        },
        login: a.login,
    })
}

#[derive(Debug, Deserialize)]
pub(crate) struct Login {
    pub login: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Oid {
    pub oid: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Id {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawRepo {
    pub name: String,
    pub owner: Login,
    pub url: Option<String>,
    pub ssh_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawReviewer {
    #[serde(rename = "__typename", default)]
    pub typename: String,
    pub login: Option<String>,
    pub slug: Option<String>,
    pub organization: Option<Login>,
}

pub(crate) fn reviewer(r: RawReviewer) -> Option<Reviewer> {
    match r.typename.as_str() {
        "Team" => Some(Reviewer::Team {
            org: r.organization.map(|o| o.login).unwrap_or_default(),
            slug: r.slug?,
        }),
        _ => Some(Reviewer::User { login: r.login? }),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawReviewRequest {
    pub requested_reviewer: Option<RawReviewer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawRollup {
    pub state: String,
    pub contexts: Option<RawContextCounts>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawStateCount {
    pub state: String,
    #[serde(default)]
    pub count: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawContextCounts {
    #[serde(default)]
    pub check_run_count: u64,
    #[serde(default)]
    pub check_run_counts_by_state: Option<Vec<RawStateCount>>,
    #[serde(default)]
    pub status_context_count: u64,
    #[serde(default)]
    pub status_context_counts_by_state: Option<Vec<RawStateCount>>,
}

impl RawContextCounts {
    pub fn into_model(self) -> CheckCounts {
        let mut c = CheckCounts {
            total: self.check_run_count + self.status_context_count,
            ..CheckCounts::default()
        };
        for s in self.check_run_counts_by_state.unwrap_or_default() {
            match s.state.as_str() {
                "SUCCESS" | "NEUTRAL" | "SKIPPED" | "COMPLETED" | "STALE" => c.passing += s.count,
                "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE" => {
                    c.failing += s.count
                }
                _ => c.pending += s.count,
            }
        }
        for s in self.status_context_counts_by_state.unwrap_or_default() {
            match s.state.as_str() {
                "SUCCESS" => c.passing += s.count,
                "FAILURE" | "ERROR" => c.failing += s.count,
                _ => c.pending += s.count,
            }
        }
        c
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawAuthored {
    pub author: Option<RawActor>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawReviewBrief {
    pub state: String,
    pub author: Option<RawActor>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawViewerReview {
    pub state: String,
    pub commit: Option<RawCommitOid>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawCommitOid {
    pub oid: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawCounted<T> {
    #[serde(default)]
    pub total_count: u64,
    #[serde(default = "Vec::new")]
    pub nodes: Vec<Option<T>>,
}

impl<T> RawCounted<T> {
    fn last(self) -> (u64, Option<T>) {
        (self.total_count, self.nodes.into_iter().flatten().last())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawRollupCommit {
    pub status_check_rollup: Option<RawRollup>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawCommitNode {
    pub commit: RawRollupCommit,
}

pub(crate) fn check_state(s: &str) -> CheckState {
    match s {
        "SUCCESS" => CheckState::Success,
        "FAILURE" => CheckState::Failure,
        "ERROR" => CheckState::Error,
        "EXPECTED" => CheckState::Expected,
        _ => CheckState::Pending,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawSummary {
    pub id: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
    pub created_at: Ts,
    pub updated_at: Ts,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    #[serde(default)]
    pub changed_files: u64,
    pub review_decision: Option<String>,
    pub head_ref_oid: String,
    pub repository: RawRepo,
    pub author: Option<RawActor>,
    pub commits: Nodes<RawCommitNode>,
    pub comments: Option<RawCounted<RawAuthored>>,
    pub reviews: Option<RawCounted<RawReviewBrief>>,
    #[serde(default)]
    pub viewer_latest_review: Option<RawViewerReview>,
    pub review_requests: Option<Nodes<RawReviewRequest>>,
}

impl RawSummary {
    pub fn into_model(self, host: &str) -> ChangeRequest {
        let repo = RepoRef::new(
            ProviderKind::Github,
            host,
            self.repository.owner.login,
            self.repository.name,
        );
        let rollup = self
            .commits
            .into_vec()
            .pop()
            .and_then(|c| c.commit.status_check_rollup);
        let checks = rollup.as_ref().map(|r| check_state(&r.state));
        let check_counts = rollup
            .and_then(|r| r.contexts)
            .map(RawContextCounts::into_model);
        let viewer_review = self.viewer_latest_review.map(|r| ViewerReview {
            state: review_state(&r.state),
            commit_sha: r.commit.map(|c| c.oid),
        });
        let activity = match (self.comments, self.reviews) {
            (None, None) if viewer_review.is_none() => None,
            (comments, reviews) => {
                let (comments, last_comment) = comments.map(RawCounted::last).unwrap_or_default();
                let (reviews, last_review) = reviews.map(RawCounted::last).unwrap_or_default();
                Some(ChangeActivity {
                    comments,
                    last_commenter: last_comment.and_then(|c| account(c.author)),
                    reviews,
                    last_review: last_review.map(|r| ReviewBrief {
                        state: review_state(&r.state),
                        author: account(r.author),
                    }),
                    viewer_review,
                })
            }
        };
        ChangeRequest {
            id: ChangeRef::new(repo, self.number),
            title: self.title,
            url: self.url,
            state: match self.state.as_str() {
                "MERGED" => ChangeState::Merged,
                "CLOSED" => ChangeState::Closed,
                _ => ChangeState::Open,
            },
            draft: self.is_draft,
            author: account(self.author),
            created_at: self.created_at.0,
            updated_at: self.updated_at.0,
            additions: self.additions,
            deletions: self.deletions,
            changed_files: self.changed_files,
            head_sha: self.head_ref_oid,
            review_decision: self.review_decision.as_deref().and_then(|d| match d {
                "APPROVED" => Some(ReviewDecision::Approved),
                "CHANGES_REQUESTED" => Some(ReviewDecision::ChangesRequested),
                "REVIEW_REQUIRED" => Some(ReviewDecision::ReviewRequired),
                _ => None,
            }),
            checks,
            check_counts,
            activity,
            review_requests: self
                .review_requests
                .map(Nodes::into_vec)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|r| r.requested_reviewer.and_then(reviewer))
                .collect(),
            clone_urls: CloneUrls {
                https: self.repository.url.map(|u| format!("{u}.git")),
                ssh: self.repository.ssh_url,
            },
            provider_data: json!({ "node_id": self.id }),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawLabel {
    pub name: String,
    #[serde(default)]
    pub color: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawRepoShort {
    pub name: String,
    pub owner: Login,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawDetails {
    #[serde(flatten)]
    pub summary: RawSummary,
    #[serde(default)]
    pub body: String,
    pub base_ref_name: String,
    pub head_ref_name: String,
    pub base_ref_oid: String,
    pub mergeable: Option<String>,
    pub merge_state_status: Option<String>,
    pub closed_at: Option<Ts>,
    pub merged_at: Option<Ts>,
    #[serde(default)]
    pub is_cross_repository: bool,
    pub head_repository: Option<RawRepoShort>,
    pub labels: Option<Nodes<RawLabel>>,
    pub assignees: Option<Nodes<RawActor>>,
}

impl RawDetails {
    pub fn into_model(self, host: &str) -> ChangeDetails {
        let node_id = self.summary.id.clone();
        let cross = self.is_cross_repository;
        let head_repo = self
            .head_repository
            .filter(|_| cross)
            .map(|r| RepoRef::new(ProviderKind::Github, host, r.owner.login, r.name));
        ChangeDetails {
            summary: self.summary.into_model(host),
            body: self.body,
            base_ref: self.base_ref_name,
            head_ref: self.head_ref_name,
            base_sha: self.base_ref_oid,
            head_repo,
            mergeable: match self.mergeable.as_deref() {
                Some("MERGEABLE") => Mergeable::Mergeable,
                Some("CONFLICTING") => Mergeable::Conflicting,
                _ => Mergeable::Unknown,
            },
            merge_state: match self.merge_state_status.as_deref() {
                Some("CLEAN") => MergeState::Clean,
                Some("UNSTABLE") => MergeState::Unstable,
                Some("BLOCKED") => MergeState::Blocked,
                Some("BEHIND") => MergeState::Behind,
                Some("DIRTY") => MergeState::Dirty,
                Some("DRAFT") => MergeState::Draft,
                Some("HAS_HOOKS") => MergeState::HasHooks,
                _ => MergeState::Unknown,
            },
            labels: self
                .labels
                .map(Nodes::into_vec)
                .unwrap_or_default()
                .into_iter()
                .map(|l| Label {
                    name: l.name,
                    color: l.color,
                })
                .collect(),
            assignees: self
                .assignees
                .map(Nodes::into_vec)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|a| account(Some(a)))
                .collect(),
            closed_at: ts(self.closed_at),
            merged_at: ts(self.merged_at),
            provider_data: json!({ "node_id": node_id, "is_cross_repository": cross }),
        }
    }
}

// ---- threads ---------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawThreadComment {
    pub id: String,
    pub author: Option<RawActor>,
    pub body: String,
    pub created_at: Ts,
    pub last_edited_at: Option<Ts>,
    pub url: String,
    pub state: String,
    pub diff_hunk: Option<String>,
    pub pull_request_review: Option<Id>,
    pub commit: Option<Oid>,
    pub original_commit: Option<Oid>,
    pub reply_to: Option<Id>,
}

impl RawThreadComment {
    pub fn into_model(self) -> ThreadComment {
        ThreadComment {
            id: CommentId(self.id),
            author: account(self.author),
            body: self.body,
            created_at: self.created_at.0,
            edited_at: ts(self.last_edited_at),
            url: self.url,
            review: self.pull_request_review.map(|r| ReviewId(r.id)),
            state: if self.state == "PENDING" {
                CommentState::Pending
            } else {
                CommentState::Submitted
            },
            commit_sha: self.commit.map(|c| c.oid),
            original_commit_sha: self.original_commit.map(|c| c.oid),
            diff_hunk: self.diff_hunk,
            reply_to: self.reply_to.map(|r| CommentId(r.id)),
            provider_data: serde_json::Value::Null,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawThreadComments {
    pub page_info: PageInfo,
    #[serde(default = "Vec::new")]
    pub nodes: Vec<Option<RawThreadComment>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawThread {
    pub id: String,
    pub path: String,
    pub subject_type: Option<String>,
    pub diff_side: Option<String>,
    pub start_diff_side: Option<String>,
    pub line: Option<u32>,
    pub start_line: Option<u32>,
    pub original_line: Option<u32>,
    pub original_start_line: Option<u32>,
    #[serde(default)]
    pub is_outdated: bool,
    #[serde(default)]
    pub is_resolved: bool,
    pub resolved_by: Option<RawActor>,
    #[serde(default)]
    pub viewer_can_reply: bool,
    #[serde(default)]
    pub viewer_can_resolve: bool,
    #[serde(default)]
    pub viewer_can_unresolve: bool,
    pub comments: RawThreadComments,
}

fn side(s: &str) -> DiffSide {
    if s == "LEFT" {
        DiffSide::Left
    } else {
        DiffSide::Right
    }
}

pub(crate) fn side_name(s: DiffSide) -> &'static str {
    match s {
        DiffSide::Left => "LEFT",
        DiffSide::Right => "RIGHT",
    }
}

impl RawThread {
    pub fn into_model(self) -> ReviewThread {
        ReviewThread {
            id: ThreadId(self.id),
            path: self.path,
            subject: if self.subject_type.as_deref() == Some("FILE") {
                ThreadSubject::File
            } else {
                ThreadSubject::Line
            },
            side: self.diff_side.as_deref().map_or(DiffSide::Right, side),
            line: self.line,
            start_line: self.start_line,
            start_side: self.start_diff_side.as_deref().map(side),
            original_line: self.original_line,
            original_start_line: self.original_start_line,
            outdated: self.is_outdated,
            resolved: self.is_resolved,
            resolved_by: account(self.resolved_by),
            can_reply: self.viewer_can_reply,
            can_resolve: self.viewer_can_resolve,
            can_unresolve: self.viewer_can_unresolve,
            comments_truncated: self.comments.page_info.has_next_page,
            comments: self
                .comments
                .nodes
                .into_iter()
                .flatten()
                .map(RawThreadComment::into_model)
                .collect(),
            provider_data: serde_json::Value::Null,
        }
    }
}

// ---- reviews -----------------------------------------------------------------------

pub(crate) fn review_state(s: &str) -> ReviewState {
    match s {
        "PENDING" => ReviewState::Pending,
        "APPROVED" => ReviewState::Approved,
        "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
        "DISMISSED" => ReviewState::Dismissed,
        _ => ReviewState::Commented,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawReview {
    pub id: String,
    pub author: Option<RawActor>,
    pub state: String,
    #[serde(default)]
    pub body: String,
    pub submitted_at: Option<Ts>,
    #[serde(default)]
    pub url: String,
    pub commit: Option<Oid>,
}

impl RawReview {
    pub fn into_model(self) -> Review {
        Review {
            id: ReviewId(self.id),
            author: account(self.author),
            state: review_state(&self.state),
            body: self.body,
            submitted_at: ts(self.submitted_at),
            commit_sha: self.commit.map(|c| c.oid),
            url: self.url,
        }
    }
}

// ---- checks ------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct Named {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RawWorkflowRun {
    pub workflow: Named,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawCheckSuite {
    pub app: Option<Named>,
    pub workflow_run: Option<RawWorkflowRun>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawCheck {
    #[serde(rename = "__typename")]
    pub typename: String,
    // CheckRun
    pub name: Option<String>,
    pub status: Option<String>,
    pub conclusion: Option<String>,
    pub details_url: Option<String>,
    pub started_at: Option<Ts>,
    pub completed_at: Option<Ts>,
    pub check_suite: Option<RawCheckSuite>,
    // StatusContext
    pub context: Option<String>,
    pub state: Option<String>,
    pub description: Option<String>,
    pub target_url: Option<String>,
    pub created_at: Option<Ts>,
    // both
    #[serde(default)]
    pub is_required: bool,
}

impl RawCheck {
    pub fn into_model(self) -> Option<Check> {
        match self.typename.as_str() {
            "CheckRun" => Some(Check::Run {
                name: self.name?,
                suite: self.check_suite.and_then(|s| {
                    s.workflow_run
                        .map(|w| w.workflow.name)
                        .or(s.app.map(|a| a.name))
                }),
                status: match self.status.as_deref() {
                    Some("COMPLETED") => RunStatus::Completed,
                    Some("IN_PROGRESS") => RunStatus::InProgress,
                    _ => RunStatus::Queued,
                },
                conclusion: self.conclusion.as_deref().and_then(|c| {
                    Some(match c {
                        "SUCCESS" => RunConclusion::Success,
                        "FAILURE" => RunConclusion::Failure,
                        "NEUTRAL" => RunConclusion::Neutral,
                        "CANCELLED" => RunConclusion::Cancelled,
                        "SKIPPED" => RunConclusion::Skipped,
                        "TIMED_OUT" => RunConclusion::TimedOut,
                        "ACTION_REQUIRED" => RunConclusion::ActionRequired,
                        "STALE" => RunConclusion::Stale,
                        "STARTUP_FAILURE" => RunConclusion::StartupFailure,
                        _ => return None,
                    })
                }),
                required: self.is_required,
                url: self.details_url,
                started_at: ts(self.started_at),
                completed_at: ts(self.completed_at),
            }),
            "StatusContext" => Some(Check::Status {
                context: self.context?,
                state: check_state(self.state.as_deref().unwrap_or("PENDING")),
                description: self.description,
                required: self.is_required,
                url: self.target_url,
                created_at: ts(self.created_at).unwrap_or(0),
            }),
            _ => None,
        }
    }
}

// ---- conversation --------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawComment {
    pub id: String,
    pub author: Option<RawActor>,
    pub body: String,
    pub created_at: Ts,
    pub last_edited_at: Option<Ts>,
    pub url: String,
}

impl RawComment {
    pub fn into_model(self) -> Comment {
        Comment {
            id: CommentId(self.id),
            author: account(self.author),
            body: self.body,
            created_at: self.created_at.0,
            edited_at: ts(self.last_edited_at),
            url: self.url,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawGitActor {
    pub user: Option<RawActor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawCommit {
    pub oid: String,
    #[serde(default)]
    pub message_headline: String,
    pub committed_date: Option<Ts>,
    pub author: Option<RawGitActor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawTimelineItem {
    #[serde(rename = "__typename")]
    pub typename: String,
    pub id: Option<String>,
    pub author: Option<RawActor>,
    pub actor: Option<RawActor>,
    pub body: Option<String>,
    pub created_at: Option<Ts>,
    pub last_edited_at: Option<Ts>,
    pub submitted_at: Option<Ts>,
    pub url: Option<String>,
    pub state: Option<String>,
    pub commit: Option<RawCommit>,
    pub merge_commit: Option<Oid>,
    pub before_commit: Option<Oid>,
    pub after_commit: Option<Oid>,
    pub requested_reviewer: Option<RawReviewer>,
}

impl RawTimelineItem {
    pub fn into_model(self) -> Option<TimelineItem> {
        let id = self.id.clone().unwrap_or_default();
        let at = ts(self.created_at);
        let (actor, at, event) = match self.typename.as_str() {
            "IssueComment" => {
                let comment = Comment {
                    id: CommentId(id.clone()),
                    author: account(self.author),
                    body: self.body.unwrap_or_default(),
                    created_at: at?,
                    edited_at: ts(self.last_edited_at),
                    url: self.url.unwrap_or_default(),
                };
                (comment.author.clone(), at?, TimelineEvent::Comment(comment))
            }
            "PullRequestReview" => (
                account(self.author),
                ts(self.submitted_at).or(at)?,
                TimelineEvent::Reviewed {
                    review: ReviewId(id.clone()),
                    state: review_state(self.state.as_deref().unwrap_or("COMMENTED")),
                    body: self.body.unwrap_or_default(),
                },
            ),
            "PullRequestCommit" => {
                let c = self.commit?;
                (
                    account(c.author.and_then(|a| a.user)),
                    ts(c.committed_date).unwrap_or(0),
                    TimelineEvent::Committed {
                        sha: c.oid,
                        headline: c.message_headline,
                    },
                )
            }
            other => {
                let event = match other {
                    "HeadRefForcePushedEvent" => TimelineEvent::ForcePushed {
                        before: self.before_commit.map(|c| c.oid),
                        after: self.after_commit.map(|c| c.oid),
                    },
                    "ReviewRequestedEvent" => TimelineEvent::ReviewRequested {
                        reviewer: self.requested_reviewer.and_then(reviewer),
                    },
                    "ReadyForReviewEvent" => TimelineEvent::ReadyForReview,
                    "ConvertToDraftEvent" => TimelineEvent::ConvertedToDraft,
                    "MergedEvent" => TimelineEvent::Merged {
                        sha: self.merge_commit.map(|c| c.oid),
                    },
                    "ClosedEvent" => TimelineEvent::Closed,
                    "ReopenedEvent" => TimelineEvent::Reopened,
                    _ => return None,
                };
                (account(self.actor), at?, event)
            }
        };
        Some(TimelineItem {
            id,
            actor,
            at,
            event,
        })
    }
}

// ---- REST ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub(crate) struct RestFile {
    pub filename: String,
    pub previous_filename: Option<String>,
    pub status: String,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    pub patch: Option<String>,
}

impl RestFile {
    pub fn into_model(self) -> ChangedFile {
        ChangedFile {
            status: match self.status.as_str() {
                "added" => FileStatus::Added,
                "removed" => FileStatus::Removed,
                "renamed" => FileStatus::Renamed,
                "copied" => FileStatus::Copied,
                "changed" => FileStatus::Changed,
                "unchanged" => FileStatus::Unchanged,
                _ => FileStatus::Modified,
            },
            path: self.filename,
            previous_path: self.previous_filename,
            additions: self.additions,
            deletions: self.deletions,
            patch: self.patch,
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RestCompare {
    pub merge_base_commit: RestSha,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RestSha {
    pub sha: String,
}
