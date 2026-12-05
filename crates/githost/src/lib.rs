// SPDX-License-Identifier: Apache-2.0

//! `coqo-githost`: Coqo's git hosting abstraction (issue #103, ADR 0039).
//!
//! [`GitHost`] is what the PR inbox (PLAN §7.8) needs from one signed-in
//! account on a provider: list the change requests the user is involved in
//! across every repository on that host (cloned or not), then lazily, per
//! opened change request, its details, files, raw files, review threads,
//! reviews, checks and conversation; and the review writes (a pending
//! review, threads, replies, resolving, submitting a verdict, conversation
//! comments).
//!
//! It is provider-neutral by design, so GitLab, Bitbucket or Gitea can be
//! added later:
//!
//! - The model names concepts ([`ChangeRequest`], [`ReviewThread`],
//!   [`Review`], [`Check`], [`Comment`], [`Account`]), not GitHub types.
//!   Ids are [`ChangeRef`]s (provider, host, repository and number) and the
//!   provider's opaque [`ThreadId`]/[`CommentId`]/[`ReviewId`].
//! - Providers differ, so each says what it can do ([`Capabilities`]) and
//!   the UI hides the rest; extras only one provider has go in
//!   `provider_data` ([`ProviderData`]).
//! - The inbox's scope is the signed-in accounts: one [`GitHost`] per
//!   `(provider, host)`, kept in a [`registry::HostRegistry`]. Git remotes
//!   are only used to match a change request to local code
//!   ([`remote::RemoteKey`]), never to find providers.
//!
//! The one implementation is [`github::GitHub`] (github.com and Enterprise
//! Server). Tokens come from a [`TokenSource`], keyed by provider and host,
//! so this crate never signs in or stores a secret: GitHub auth (#102)
//! implements it.
//!
//! - [`model`]: the data model.
//! - [`error`]: what can go wrong ([`GitHostError`]).
//! - [`auth`]: the token seam ([`TokenSource`], from `coqo-host-auth`).
//! - [`remote`]: git remote URLs normalised, to match change requests to
//!   local clones.
//! - [`registry`]: the signed-in accounts' hosts.
//! - [`github`]: the GitHub implementation.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

use std::fmt;

use futures_util::future::BoxFuture;

pub mod auth;
pub mod error;
pub mod github;
pub mod links;
pub mod model;
pub mod registry;
pub mod remote;
mod time;

pub use auth::{AuthError, HostInfo, Secret, TokenSource};
pub use error::{GitHostError, RateLimitKind};
pub use links::{blob_url, commit_url, compare_url, known_host};
pub use model::*;

/// What [`GitHost`] methods return.
pub type Result<T, E = GitHostError> = std::result::Result<T, E>;

/// One signed-in account on a git hosting provider: GitHub, later GitLab,
/// Bitbucket or Gitea.
///
/// Reads are cheap to repeat (an implementation caches what it can and
/// tracks the provider's rate limits; see [`GitHost::rate_limit`]). Writes
/// are never retried by the implementation: a failed write may have gone
/// through, so the caller decides.
///
/// Nothing here posts on its own. Where [`Capabilities::pending_reviews`]
/// holds, review comments go into a pending review
/// ([`GitHost::start_review`]) that only its author sees until
/// [`GitHost::submit_review`]; [`GitHost::reply`] without a review and
/// [`GitHost::post_comment`] post at once.
///
/// A method the provider cannot do returns [`GitHostError::Unsupported`];
/// check [`GitHost::capabilities`] first. A [`RepoRef`] of another
/// provider or host is [`GitHostError::NotFound`].
pub trait GitHost: Send + Sync + fmt::Debug {
    /// Which provider and host this is.
    fn provider(&self) -> &Provider;

    /// What this provider can do.
    fn capabilities(&self) -> Capabilities;

    /// The rate limits as last reported, and any backoff in force. Never
    /// makes a request.
    fn rate_limit(&self) -> RateLimitState;

    /// The ref a clone fetches to get the head of `change` as the host
    /// keeps it, even when its branch lives in a fork or was deleted:
    /// GitHub's `refs/pull/<n>/head`, GitLab's
    /// `refs/merge-requests/<n>/head`. `None` when this provider has none
    /// (or `change` is of another provider or host): then the change
    /// cannot be checked out locally from here. Never makes a request.
    ///
    /// The local worktree per change request (#108) is built on it, so the
    /// daemon never hard-codes a provider's ref layout.
    fn head_refspec(&self, change: &ChangeRef) -> Option<String> {
        let _ = change;
        None
    }

    /// The signed-in user.
    fn viewer(&self) -> BoxFuture<'_, Result<Account>>;

    // ---- reads -------------------------------------------------------------

    /// One page of each search, across every repository the account can
    /// see, in one round trip where the provider allows it
    /// ([`Capabilities::batched_search`]; GitHub: one GraphQL request for
    /// all of them). The inbox lists its sections (review requested,
    /// authored, assigned, mentioned) with one call, then pages through a
    /// section with more.
    ///
    /// Results are in the order of `searches`, newest update first, and
    /// are summaries: nothing per change request is fetched (no N+1).
    fn search_changes<'a>(
        &'a self,
        searches: &'a [ChangeSearch],
    ) -> BoxFuture<'a, Result<Vec<Page<ChangeRequest>>>>;

    /// Details of each change request, in as few round trips as the
    /// provider allows (GitHub: one GraphQL request per 20). One that is
    /// missing is an `Err` in its slot; the outer `Err` is for the whole
    /// request.
    fn change_details<'a>(
        &'a self,
        changes: &'a [ChangeRef],
    ) -> BoxFuture<'a, Result<Vec<Result<ChangeDetails>>>>;

    /// The merge base of `base_sha` and `head_sha` in `repo`: the commit a
    /// change request's diff is against (the old side of the shared diff).
    /// Commits are immutable, so the answer is cached.
    fn merge_base<'a>(
        &'a self,
        repo: &'a RepoRef,
        base_sha: &'a str,
        head_sha: &'a str,
    ) -> BoxFuture<'a, Result<String>>;

    /// One page of the files the change request changes, with patches.
    fn files<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<ChangedFile>>>;

    /// A file's bytes at a commit, for the shared diff; `None` when the
    /// file does not exist there (an added file at the base).
    fn file_at<'a>(
        &'a self,
        repo: &'a RepoRef,
        path: &'a str,
        sha: &'a str,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>>>;

    /// One page of the change request's review threads, each with its
    /// comments, positions and resolved state.
    fn threads<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<ReviewThread>>>;

    /// One page of the change request's reviews, oldest first.
    fn reviews<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<Review>>>;

    /// One page of the head commit's check runs and statuses.
    fn checks<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Checks>>;

    /// One page of the conversation: comments plus a few timeline events
    /// (reviews, pushes, force pushes, review requests, draft changes,
    /// merge, close and reopen), oldest first.
    fn conversation<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<TimelineItem>>>;

    /// The user's pending review on the change request, if they have one
    /// (a provider keeps at most one per user and change request).
    fn pending_review<'a>(&'a self, change: &'a ChangeRef)
    -> BoxFuture<'a, Result<Option<Review>>>;

    // ---- writes ------------------------------------------------------------

    /// Start a pending review on the change request, at `commit_sha`
    /// (default: the head). Fails when the user already has one: use
    /// [`GitHost::pending_review`].
    fn start_review<'a>(
        &'a self,
        change: &'a ChangeRef,
        commit_sha: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Review>>;

    /// Add a thread to a pending review. It stays pending until submitted.
    fn add_thread<'a>(
        &'a self,
        review: &'a ReviewId,
        thread: &'a NewThread,
    ) -> BoxFuture<'a, Result<ReviewThread>>;

    /// Reply to a thread. With `review` the reply is part of that pending
    /// review; without, it is posted at once.
    fn reply<'a>(
        &'a self,
        thread: &'a ThreadId,
        review: Option<&'a ReviewId>,
        body: &'a str,
    ) -> BoxFuture<'a, Result<ThreadComment>>;

    /// Edit one of the user's review comments.
    fn edit_review_comment<'a>(
        &'a self,
        comment: &'a CommentId,
        body: &'a str,
    ) -> BoxFuture<'a, Result<ThreadComment>>;

    /// Delete one of the user's review comments.
    fn delete_review_comment<'a>(&'a self, comment: &'a CommentId) -> BoxFuture<'a, Result<()>>;

    /// Resolve (`true`) or unresolve (`false`) a thread. Takes effect at
    /// once.
    fn set_thread_resolved<'a>(
        &'a self,
        thread: &'a ThreadId,
        resolved: bool,
    ) -> BoxFuture<'a, Result<()>>;

    /// Submit a pending review with a verdict and an optional summary.
    fn submit_review<'a>(
        &'a self,
        review: &'a ReviewId,
        verdict: Verdict,
        body: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Review>>;

    /// Throw away a pending review and its comments.
    fn discard_review<'a>(&'a self, review: &'a ReviewId) -> BoxFuture<'a, Result<()>>;

    /// Post a conversation comment. Posted at once.
    fn post_comment<'a>(
        &'a self,
        change: &'a ChangeRef,
        body: &'a str,
    ) -> BoxFuture<'a, Result<Comment>>;

    /// Edit one of the user's conversation comments.
    fn edit_comment<'a>(
        &'a self,
        comment: &'a CommentId,
        body: &'a str,
    ) -> BoxFuture<'a, Result<Comment>>;

    /// Open a change request in `repo` from a branch already pushed there
    /// ([`Capabilities::create_changes`]). Posted at once. A provider that
    /// can't is [`GitHostError::Unsupported`]; one that refuses (an open
    /// change request for that head already exists, say) is
    /// [`GitHostError::Rejected`] with its reason.
    fn create_change<'a>(
        &'a self,
        repo: &'a RepoRef,
        change: &'a NewChange,
    ) -> BoxFuture<'a, Result<ChangeRequest>> {
        let _ = (repo, change);
        Box::pin(async move {
            Err(GitHostError::Unsupported {
                provider: self.provider().kind.as_str().to_owned(),
                what: "opening change requests".into(),
            })
        })
    }

    // ---- conveniences ------------------------------------------------------

    /// One page of one query.
    fn list_changes<'a>(
        &'a self,
        query: &'a ChangeQuery,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, Result<Page<ChangeRequest>>> {
        Box::pin(async move {
            let search = ChangeSearch {
                query: query.clone(),
                first: ChangeSearch::DEFAULT_PAGE,
                after: after.cloned(),
            };
            let mut pages = self.search_changes(std::slice::from_ref(&search)).await?;
            pages.pop().ok_or_else(|| GitHostError::Protocol {
                host: self.provider().host.clone(),
                message: "no result for the search".into(),
            })
        })
    }

    /// One change request's details.
    fn change<'a>(&'a self, change: &'a ChangeRef) -> BoxFuture<'a, Result<ChangeDetails>> {
        Box::pin(async move {
            self.change_details(std::slice::from_ref(change))
                .await?
                .pop()
                .unwrap_or_else(|| {
                    Err(GitHostError::NotFound {
                        what: change.to_string(),
                    })
                })
        })
    }
}

// ---- suggestions -------------------------------------------------------------

/// A suggested change, as a comment body: ```` ```suggestion ```` with
/// `replacement` (the new text of the thread's lines; empty deletes them),
/// after an optional `note`. The fence is longer than any backtick run in
/// the replacement, so code containing fences survives. GitHub and GitLab
/// both read this form ([`Capabilities::suggestions`]).
pub fn suggestion(note: &str, replacement: &str) -> String {
    let longest = replacement
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let mut body = String::new();
    if !note.trim().is_empty() {
        body.push_str(note.trim_end());
        body.push_str("\n\n");
    }
    body.push_str(&fence);
    body.push_str("suggestion\n");
    body.push_str(replacement);
    if !replacement.is_empty() && !replacement.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&fence);
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestion_blocks() {
        assert_eq!(
            suggestion("", "let x = 1;"),
            "```suggestion\nlet x = 1;\n```"
        );
        assert_eq!(
            suggestion("Add a timeout.", "call(timeout)\n"),
            "Add a timeout.\n\n```suggestion\ncall(timeout)\n```"
        );
        assert_eq!(suggestion("", ""), "```suggestion\n```");
        // A replacement with a fence of its own gets a longer one.
        assert_eq!(
            suggestion("", "```rust\nx\n```"),
            "````suggestion\n```rust\nx\n```\n````"
        );
    }
}
