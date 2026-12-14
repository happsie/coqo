// SPDX-License-Identifier: Apache-2.0

//! `inbox/*`: the PR Inbox (PLAN §7.8, issue #104, ADR 0039).
//!
//! The inbox is **account-wide**: every change request (a GitHub pull
//! request, later a GitLab merge request) the user is involved in, on each
//! signed-in code-host account, whether or not its repository is cloned or
//! open in Coqo. The daemon polls each account in the background, so the
//! inbox and its alerts work with the UI closed, and keeps the last
//! snapshot in `coqo.db`, so it shows at once after a restart.
//!
//! # For the UI
//!
//! 1. [`Get`] (`inbox/get`): the [`InboxSnapshot`]: each account's state,
//!    then the sections (review requested, assigned, authored, mentioned)
//!    with their rows.
//! 2. Follow [`Changes`] (`inbox/changes`): each change is the whole new
//!    snapshot ([`InboxChanged`]); a few hundred rows are small enough.
//! 3. [`Refresh`] polls now; [`Focus`] asks for faster polling while the
//!    inbox is on screen; [`MarkRead`] clears a row's unread dot when the
//!    user opens it.
//!
//! **Ids.** A change request is a [`ChangeRef`]: its repository
//! ([`RepoRef`]: provider, host, owner and name) and number. It never
//! collides across accounts and survives restarts.
//!
//! **Local code.** Each row says where it is checked out, if anywhere
//! ([`LocalMatch`]): the workspaces with a clone of its repository (by
//! normalised git remote), and a worktree on its head branch. `None` means
//! not cloned: offer to clone it ([`InboxRow::clone_urls`]).
//!
//! **Access:** every route takes the daemon token.

use serde::{Deserialize, Serialize};

use super::workspace::{RootId, WorkspaceId};
use crate::method::{Method, Topic};

/// A repository on a code host: `owner/name` on `host` of `provider`.
/// The same JSON as `coqo-githost`'s `RepoRef`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RepoRef {
    /// The provider id: `github` (later `gitlab`, `bitbucket`, `gitea`).
    pub provider: String,
    /// The host: `github.com`, or an Enterprise host.
    pub host: String,
    /// The owner (user or organisation), or a GitLab namespace path.
    pub owner: String,
    /// The repository's name.
    pub name: String,
}

impl std::fmt::Display for RepoRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// A change request: its repository and number. The same JSON as
/// `coqo-githost`'s `ChangeRef`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ChangeRef {
    /// The repository it targets.
    pub repo: RepoRef,
    /// Its number there.
    pub number: u64,
}

impl std::fmt::Display for ChangeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

/// What a code host can do, as `coqo-githost`'s `Capabilities` (the same
/// JSON, snake_case). The UI hides what a host cannot do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct HostCapabilities {
    /// Review comments wait in a pending review until submitted.
    pub pending_reviews: bool,
    /// A review can carry a verdict.
    pub review_verdicts: bool,
    /// "Request changes" exists.
    pub request_changes: bool,
    /// Threads can be resolved.
    pub resolvable_threads: bool,
    /// Threads can span lines.
    pub multi_line_threads: bool,
    /// Threads can be on a whole file.
    pub file_threads: bool,
    /// Suggested changes in comments.
    pub suggestions: bool,
    /// Comments can be edited.
    pub edit_comments: bool,
    /// Review comments can be deleted.
    pub delete_comments: bool,
    /// Checks and statuses are reported.
    pub checks: bool,
    /// Change requests can be drafts.
    pub drafts: bool,
    /// Several searches go in one request.
    pub batched_search: bool,
}

/// How an account's polling stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccountState {
    /// Polled; the rows are current as of `refreshedAt`.
    Ok,
    /// No token for this host: it is not polled. Sign in from Settings →
    /// Code hosts.
    SignedOut,
    /// The host's rate limit ran out: the next poll is at `resetAt`. The
    /// rows are the last ones fetched.
    #[serde(rename_all = "camelCase")]
    RateLimited {
        /// When polling resumes, Unix milliseconds.
        reset_at: i64,
    },
    /// The last poll failed (the host is unreachable, the token lacks
    /// access, the provider is not supported yet). It is tried again.
    Error {
        /// What went wrong, for the user (never a token).
        message: String,
    },
}

/// One code-host account the inbox covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InboxAccount {
    /// The provider id (`github`).
    pub provider: String,
    /// The host.
    pub host: String,
    /// The signed-in user's login, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// How polling stands.
    pub state: AccountState,
    /// When it was last polled successfully, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refreshed_at: Option<i64>,
    /// What the host can do; absent while it is not open (signed out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<HostCapabilities>,
}

/// An inbox section: how a change request relates to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SectionKey {
    /// A review is requested from the user or one of their teams.
    ReviewRequested,
    /// Assigned to the user.
    Assigned,
    /// Opened by the user.
    Authored,
    /// The user is @-mentioned.
    Mentioned,
}

impl SectionKey {
    /// Every section, in the order the inbox shows them.
    pub const ALL: [SectionKey; 4] = [
        SectionKey::ReviewRequested,
        SectionKey::Assigned,
        SectionKey::Authored,
        SectionKey::Mentioned,
    ];
}

/// Open, closed or merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    /// Open (a draft is open too).
    Open,
    /// Closed without merging.
    Closed,
    /// Merged.
    Merged,
}

/// The reviews' verdict so far, where the repository requires reviews.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    /// Approved.
    Approved,
    /// Changes requested.
    ChangesRequested,
    /// A review is required and none approved yet.
    ReviewRequired,
}

/// The head commit's checks, combined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ChecksState {
    /// All passed.
    Passing,
    /// One failed or errored.
    Failing,
    /// Some are still running, none failed.
    Pending,
    /// No checks.
    None,
}

/// A row's checks: "2 of 14 failing".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ChecksSummary {
    /// Combined.
    pub state: ChecksState,
    /// How many failed (0 when the host does not count them).
    pub failing: u64,
    /// How many there are (0 when the host does not count them).
    pub total: u64,
}

/// Who a review is requested from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewRequest {
    /// A user.
    User {
        /// Login.
        login: String,
    },
    /// A team, `org/slug`.
    Team {
        /// The organisation.
        org: String,
        /// The team's slug.
        slug: String,
    },
}

/// Where a repository clones from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CloneUrls {
    /// `https://host/owner/name.git`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https: Option<String>,
    /// `git@host:owner/name.git`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
}

/// A workspace root with a clone of the row's repository.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LocalProject {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// Its root in the repository.
    pub root: RootId,
}

/// A worktree of a clone, on the row's head branch.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LocalWorktree {
    /// The workspace open on it; absent for a worktree made outside Coqo
    /// that is not a workspace yet (open it with `workspace/open`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
    /// Its folder, absolute.
    pub path: String,
    /// Its branch: the change request's head branch (`pr/<number>-<slug>`
    /// for the one Coqo made for it).
    pub branch: String,
    /// Where the worktree Coqo made for this change request stands
    /// (`prs/checkout`); absent for one made outside Coqo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<super::pr_worktree::LocalState>,
}

/// Where a row's repository is checked out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LocalMatch {
    /// The workspaces with a clone (a remote of the repository), the main
    /// worktree's first.
    pub projects: Vec<LocalProject>,
    /// A worktree on the head branch, if one exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<LocalWorktree>,
}

/// One change request in the inbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct InboxRow {
    /// Its id.
    pub id: ChangeRef,
    /// Its repository (as in `id`).
    pub repo: RepoRef,
    /// Its number (as in `id`).
    pub number: u64,
    /// Title.
    pub title: String,
    /// The web page.
    pub url: String,
    /// The author's login (absent for a deleted account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// A draft.
    pub draft: bool,
    /// Open, closed or merged.
    pub state: ChangeState,
    /// Last changed in any way, Unix milliseconds.
    pub updated_at: i64,
    /// Lines added.
    pub additions: u64,
    /// Lines removed.
    pub deletions: u64,
    /// The head commit's checks.
    pub checks: ChecksSummary,
    /// The reviews' verdict, where the repository requires reviews.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<ReviewDecision>,
    /// Reviews still requested.
    #[serde(default)]
    pub review_requests: Vec<ReviewRequest>,
    /// Every section it is in (a row is in each of them, the same row).
    pub sections: Vec<SectionKey>,
    /// In [`SectionKey::ReviewRequested`] because it has new commits after
    /// the user's own latest review (which ended the request), not only
    /// because a review is requested.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub re_review: bool,
    /// Changed since the user last opened it in Coqo ([`MarkRead`]).
    pub unread: bool,
    /// Its head branch, once the daemon has fetched its details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_ref: Option<String>,
    /// Where its repository clones from.
    pub clone_urls: CloneUrls,
    /// Where it is checked out; absent when it is not cloned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<LocalMatch>,
}

/// One section of the inbox, across every account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct InboxSection {
    /// Which.
    pub key: SectionKey,
    /// How many the hosts say there are (the rows may stop short of it
    /// for a very long section).
    pub total: u64,
    /// The rows, most recently updated first.
    pub rows: Vec<InboxRow>,
}

/// Result of [`Get`] and [`Refresh`], and the event of [`Changes`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct InboxSnapshot {
    /// Every code-host account, signed in or not.
    pub accounts: Vec<InboxAccount>,
    /// The sections, in [`SectionKey::ALL`] order.
    pub sections: Vec<InboxSection>,
}

/// Params of [`Refresh`]: one account, or every one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RefreshParams {
    /// Only this provider's accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Only this host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// Params of [`Focus`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FocusParams {
    /// Whether the inbox is on screen.
    pub focused: bool,
}

/// Params of [`MarkRead`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct MarkReadParams {
    /// The change request the user opened.
    pub id: ChangeRef,
}

/// The event of [`Changes`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct InboxChanged {
    /// The inbox as it is now.
    pub snapshot: InboxSnapshot,
}

// ---- methods ---------------------------------------------------------------------

/// `inbox/get`: the inbox as last polled (at once, from the store after a
/// restart).
#[derive(Debug)]
pub enum Get {}
impl Method for Get {
    const NAME: &'static str = "inbox/get";
    type Params = ();
    type Result = InboxSnapshot;
}

/// `inbox/refresh`: poll now (one account, or every one), and return the
/// inbox once that poll is done. A rate-limited account is not polled
/// before its reset.
#[derive(Debug)]
pub enum Refresh {}
impl Method for Refresh {
    const NAME: &'static str = "inbox/refresh";
    type Params = RefreshParams;
    type Result = InboxSnapshot;
}

/// `inbox/focus`: the inbox is on screen (poll faster) or not. It falls
/// back to the normal pace when no client is attached.
#[derive(Debug)]
pub enum Focus {}
impl Method for Focus {
    const NAME: &'static str = "inbox/focus";
    type Params = FocusParams;
    type Result = ();
}

/// `inbox/markRead`: the user opened this change request; its row is read
/// until it changes again. An unknown one is ignored.
#[derive(Debug)]
pub enum MarkRead {}
impl Method for MarkRead {
    const NAME: &'static str = "inbox/markRead";
    type Params = MarkReadParams;
    type Result = ();
}

/// `inbox/changes`: the whole inbox each time it changes (a poll brought
/// something new, a row was read, a project was opened or closed, an
/// account signed in or out).
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "inbox/changes";
    type Params = ();
    type Event = InboxChanged;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn wire_shapes() {
        let id = ChangeRef {
            repo: RepoRef {
                provider: "github".into(),
                host: "github.com".into(),
                owner: "acme".into(),
                name: "app".into(),
            },
            number: 7,
        };
        assert_eq!(
            serde_json::to_value(&id).unwrap(),
            json!({"repo": {"provider": "github", "host": "github.com", "owner": "acme", "name": "app"}, "number": 7})
        );
        assert_eq!(id.to_string(), "acme/app#7");
        assert_eq!(
            serde_json::to_value(AccountState::RateLimited { reset_at: 5 }).unwrap(),
            json!({"kind": "rate_limited", "resetAt": 5})
        );
        assert_eq!(
            serde_json::to_value(AccountState::SignedOut).unwrap(),
            json!({"kind": "signed_out"})
        );
        let row = InboxRow {
            id: id.clone(),
            repo: id.repo.clone(),
            number: 7,
            title: "T".into(),
            url: "u".into(),
            author: Some("a".into()),
            draft: false,
            state: ChangeState::Open,
            updated_at: 1,
            additions: 2,
            deletions: 3,
            checks: ChecksSummary {
                state: ChecksState::Failing,
                failing: 1,
                total: 4,
            },
            review_decision: Some(ReviewDecision::ChangesRequested),
            review_requests: vec![ReviewRequest::Team {
                org: "acme".into(),
                slug: "core".into(),
            }],
            sections: vec![SectionKey::ReviewRequested, SectionKey::Mentioned],
            re_review: false,
            unread: true,
            head_ref: None,
            clone_urls: CloneUrls {
                https: Some("https://github.com/acme/app.git".into()),
                ssh: None,
            },
            local: Some(LocalMatch {
                projects: vec![LocalProject {
                    workspace: WorkspaceId("w".into()),
                    root: RootId(1),
                }],
                worktree: None,
            }),
        };
        let v = serde_json::to_value(&row).unwrap();
        assert_eq!(v["updatedAt"], 1);
        assert_eq!(v["reviewDecision"], "changes_requested");
        assert_eq!(
            v["checks"],
            json!({"state": "failing", "failing": 1, "total": 4})
        );
        assert_eq!(
            v["reviewRequests"],
            json!([{"kind": "team", "org": "acme", "slug": "core"}])
        );
        assert_eq!(v["sections"], json!(["review_requested", "mentioned"]));
        assert_eq!(
            v["cloneUrls"],
            json!({"https": "https://github.com/acme/app.git"})
        );
        assert_eq!(
            v["local"],
            json!({"projects": [{"workspace": "w", "root": 1}]})
        );
        let back: InboxRow = serde_json::from_value(v).unwrap();
        assert_eq!(back, row);
    }
}
