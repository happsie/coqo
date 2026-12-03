// SPDX-License-Identifier: Apache-2.0

//! A scripted [`GitHost`] for tests of the PR view (the daemon's routes and
//! the UI against an in-process daemon): change requests, files, file
//! contents, threads, reviews, checks and a conversation set up front, and
//! a log of every call. No network.
//!
//! The review writes act on the script like a host would (#257, #107): one
//! pending review per change request, threads and replies added to it as
//! pending comments, edits, deletions, resolving, submitting (the review's
//! comments become submitted) and discarding (they go). Each is logged, so
//! a test can assert that nothing others can see
//! ([`Call::is_visible_write`]) was sent before the user submitted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use coqo_githost::{
    Account, AccountKind, Capabilities, ChangeDetails, ChangeRef, ChangeRequest, ChangeSearch,
    ChangeState, ChangedFile, Checks, CloneUrls, Comment, CommentId, CommentState, Cursor, GitHost,
    GitHostError, MergeState, Mergeable, NewChange, NewThread, Page, Provider, ProviderKind,
    RateLimitState, RepoRef, Review, ReviewId, ReviewState, ReviewThread, ThreadComment, ThreadId,
    TimelineEvent, TimelineItem, Verdict,
};
use futures_util::future::BoxFuture;

/// One call the host received, for asserting what was fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// `change_details` of these.
    Details(Vec<ChangeRef>),
    /// `merge_base(base, head)`.
    MergeBase(String, String),
    /// `files`.
    Files,
    /// `file_at(path, sha)`.
    FileAt(String, String),
    /// `threads`.
    Threads,
    /// `reviews`.
    Reviews,
    /// `checks`.
    Checks,
    /// `conversation`.
    Conversation,
    /// `pending_review` (a read).
    PendingReview,
    /// `start_review`: a pending review, seen by the user only.
    StartReview,
    /// `add_thread` into a pending review.
    AddThread { review: String, thread: NewThread },
    /// `reply`, into `review` when given (else posted at once).
    Reply {
        thread: String,
        review: Option<String>,
        body: String,
    },
    /// `edit_review_comment`; `pending`: the comment was in the pending
    /// review when the call came.
    EditReviewComment {
        comment: String,
        body: String,
        pending: bool,
    },
    /// `delete_review_comment`; `pending` as for an edit.
    DeleteReviewComment { comment: String, pending: bool },
    /// `set_thread_resolved`: takes effect at once.
    SetResolved { thread: String, resolved: bool },
    /// `submit_review`: posts the review.
    SubmitReview {
        review: String,
        verdict: Verdict,
        body: Option<String>,
    },
    /// `discard_review`.
    DiscardReview { review: String },
    /// `post_comment(body)`: posted at once, visible to everyone.
    PostComment(String),
    /// `edit_comment(id, body)`.
    EditComment(String, String),
    /// A search in one repository, with its extra terms.
    Search(String),
    /// `create_change`: opens a change request, visible to everyone.
    CreateChange(NewChange),
    /// A conversation write: the PR view must make none.
    Other(&'static str),
}

impl Call {
    /// Whether the call changes something others on the host can see: a
    /// post, an edit of a posted comment, resolving, submitting. Reads,
    /// and everything in the user's pending review, are not.
    pub fn is_visible_write(&self) -> bool {
        match self {
            Call::Details(_)
            | Call::MergeBase(..)
            | Call::Files
            | Call::FileAt(..)
            | Call::Threads
            | Call::Reviews
            | Call::Checks
            | Call::Conversation
            | Call::PendingReview
            | Call::Search(_)
            | Call::StartReview
            | Call::AddThread { .. }
            | Call::DiscardReview { .. } => false,
            Call::Reply { review, .. } => review.is_none(),
            Call::EditReviewComment { pending, .. } | Call::DeleteReviewComment { pending, .. } => {
                !pending
            }
            Call::SetResolved { .. }
            | Call::SubmitReview { .. }
            | Call::PostComment(_)
            | Call::EditComment(..)
            | Call::CreateChange(_)
            | Call::Other(_) => true,
        }
    }
}

/// What the mock answers with.
#[derive(Debug, Default)]
pub struct Script {
    /// Details by change request.
    pub details: Vec<ChangeDetails>,
    /// The merge base it answers.
    pub merge_base: String,
    /// Files per change request number.
    pub files: HashMap<u64, Vec<ChangedFile>>,
    /// Page size of `files` (default 100).
    pub files_page: Option<usize>,
    /// Contents by `(path, sha)`.
    pub contents: HashMap<(String, String), Vec<u8>>,
    /// Threads per change request number.
    pub threads: HashMap<u64, Vec<ReviewThread>>,
    /// Reviews per change request number.
    pub reviews: HashMap<u64, Vec<Review>>,
    /// Checks per change request number.
    pub checks: HashMap<u64, Checks>,
    /// Conversation per change request number.
    pub conversation: HashMap<u64, Vec<TimelineItem>>,
    /// Every call fails with this, while set.
    pub fail: Option<GitHostError>,
    /// The user's pending review per change request number.
    pub pending: HashMap<u64, Review>,
    /// The signed-in login (default `me`).
    pub login: Option<String>,
    /// `pending_review` yields before it answers, as a host's round trip
    /// would: concurrent writes interleave there.
    pub slow_lookup: bool,
    /// Ids handed out so far.
    pub ids: u64,
}

impl Script {
    fn viewer(&self) -> String {
        self.login.clone().unwrap_or_else(|| "me".into())
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.ids += 1;
        format!("{prefix}_{}", self.ids)
    }

    /// The change request number of a pending review.
    fn review_change(&self, review: &ReviewId) -> coqo_githost::Result<u64> {
        self.pending
            .iter()
            .find(|(_, r)| r.id == *review)
            .map(|(n, _)| *n)
            .ok_or_else(|| GitHostError::NotFound {
                what: review.0.clone(),
            })
    }

    /// A new comment by the user; pending in `review`.
    fn new_comment(&mut self, review: Option<&ReviewId>, body: &str) -> ThreadComment {
        let id = self.next_id("PRRC");
        ThreadComment {
            id: CommentId(id),
            author: Some(user(&self.viewer())),
            body: body.into(),
            created_at: 1_795_945_000_000 + i64::try_from(self.ids).unwrap_or(0),
            edited_at: None,
            url: String::new(),
            review: review.cloned(),
            state: if review.is_some() {
                CommentState::Pending
            } else {
                CommentState::Submitted
            },
            commit_sha: Some("head0000".into()),
            original_commit_sha: Some("head0000".into()),
            diff_hunk: None,
            reply_to: None,
            provider_data: serde_json::Value::Null,
        }
    }

    fn thread_mut(&mut self, id: &ThreadId) -> coqo_githost::Result<&mut ReviewThread> {
        self.threads
            .values_mut()
            .flatten()
            .find(|t| t.id == *id)
            .ok_or_else(|| GitHostError::NotFound { what: id.0.clone() })
    }

    fn comment_mut(&mut self, id: &CommentId) -> coqo_githost::Result<&mut ThreadComment> {
        self.threads
            .values_mut()
            .flatten()
            .flat_map(|t| t.comments.iter_mut())
            .find(|c| c.id == *id)
            .ok_or_else(|| GitHostError::NotFound { what: id.0.clone() })
    }

    fn comment_pending(&mut self, id: &CommentId) -> bool {
        self.comment_mut(id)
            .is_ok_and(|c| c.state == CommentState::Pending)
    }
}

/// The scripted host. See the module docs.
#[derive(Debug)]
pub struct MockHost {
    provider: Provider,
    script: Mutex<Script>,
    calls: Mutex<Vec<Call>>,
}

impl MockHost {
    /// A GitHub host named `host`.
    pub fn new(host: &str) -> Arc<Self> {
        Arc::new(Self {
            provider: Provider {
                kind: ProviderKind::Github,
                host: host.into(),
                web_url: format!("https://{host}"),
            },
            script: Mutex::new(Script::default()),
            calls: Mutex::new(Vec::new()),
        })
    }

    /// What it answers with.
    pub fn script(&self) -> MutexGuard<'_, Script> {
        self.script.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every call so far.
    pub fn calls(&self) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The `file_at` calls so far, as `(path, sha)`.
    pub fn file_reads(&self) -> Vec<(String, String)> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::FileAt(p, s) => Some((p, s)),
                _ => None,
            })
            .collect()
    }

    fn log(&self, call: Call) -> Result<(), GitHostError> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
        match &self.script().fail {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    fn ready<'a, T: Send + 'a>(
        r: coqo_githost::Result<T>,
    ) -> BoxFuture<'a, coqo_githost::Result<T>> {
        Box::pin(async move { r })
    }
}

fn page<T: Clone>(all: &[T], after: Option<&Cursor>, size: usize) -> Page<T> {
    let start: usize = after.map_or(0, |c| c.as_str().parse().unwrap_or(0));
    let items: Vec<T> = all.iter().skip(start).take(size).cloned().collect();
    let end = start + items.len();
    Page {
        next: (end < all.len()).then(|| Cursor(end.to_string())),
        total: Some(all.len() as u64),
        items,
    }
}

/// A user account.
pub fn user(login: &str) -> Account {
    Account {
        login: login.into(),
        kind: AccountKind::User,
    }
}

/// An open change request's details, on `repo`, with sensible defaults.
pub fn details(repo: &RepoRef, number: u64, title: &str) -> ChangeDetails {
    ChangeDetails {
        summary: ChangeRequest {
            id: ChangeRef::new(repo.clone(), number),
            title: title.into(),
            url: format!(
                "https://{}/{}/{}/pull/{number}",
                repo.host, repo.owner, repo.name
            ),
            state: ChangeState::Open,
            draft: false,
            author: Some(user("jonas-b")),
            created_at: 1_795_900_000_000,
            updated_at: 1_795_940_000_000,
            additions: 0,
            deletions: 0,
            changed_files: 0,
            head_sha: "head0000".into(),
            review_decision: None,
            checks: None,
            check_counts: None,
            activity: None,
            review_requests: Vec::new(),
            clone_urls: CloneUrls::default(),
            provider_data: serde_json::Value::Null,
        },
        body: String::new(),
        base_ref: "main".into(),
        head_ref: "feature/volume-discount".into(),
        base_sha: "base0000".into(),
        head_repo: None,
        mergeable: Mergeable::Mergeable,
        merge_state: MergeState::Clean,
        labels: Vec::new(),
        assignees: Vec::new(),
        closed_at: None,
        merged_at: None,
        provider_data: serde_json::Value::Null,
    }
}

impl GitHost for MockHost {
    fn provider(&self) -> &Provider {
        &self.provider
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            pending_reviews: true,
            review_verdicts: true,
            request_changes: true,
            resolvable_threads: true,
            multi_line_threads: true,
            file_threads: true,
            suggestions: true,
            edit_comments: true,
            delete_comments: true,
            checks: true,
            drafts: true,
            batched_search: true,
            create_changes: true,
        }
    }

    fn rate_limit(&self) -> RateLimitState {
        RateLimitState::default()
    }

    /// GitHub's head ref, so `prs/checkout` can fetch from a local bare
    /// repository standing in for the host (#109's tests).
    fn head_refspec(&self, change: &ChangeRef) -> Option<String> {
        Some(format!("refs/pull/{}/head", change.number))
    }

    fn viewer(&self) -> BoxFuture<'_, coqo_githost::Result<Account>> {
        Self::ready(Ok(user(&self.script().viewer())))
    }

    fn search_changes<'a>(
        &'a self,
        searches: &'a [ChangeSearch],
    ) -> BoxFuture<'a, coqo_githost::Result<Vec<Page<ChangeRequest>>>> {
        // The inbox's poller may search; answer empty pages. A search in
        // one repository (looking for a branch's change request) answers
        // the scripted open ones there, and is logged.
        let mut pages = Vec::new();
        for search in searches {
            let Some(repo) = &search.query.repo else {
                pages.push(Page {
                    items: Vec::new(),
                    next: None,
                    total: Some(0),
                });
                continue;
            };
            if let Err(e) = self.log(Call::Search(search.query.terms.clone().unwrap_or_default())) {
                return Self::ready(Err(e));
            }
            let items: Vec<ChangeRequest> = self
                .script()
                .details
                .iter()
                .filter(|d| d.summary.id.repo == *repo && d.summary.state == ChangeState::Open)
                .map(|d| d.summary.clone())
                .collect();
            pages.push(Page {
                total: Some(items.len() as u64),
                items,
                next: None,
            });
        }
        Self::ready(Ok(pages))
    }

    fn change_details<'a>(
        &'a self,
        changes: &'a [ChangeRef],
    ) -> BoxFuture<'a, coqo_githost::Result<Vec<coqo_githost::Result<ChangeDetails>>>> {
        let r = self.log(Call::Details(changes.to_vec())).map(|()| {
            let s = self.script();
            changes
                .iter()
                .map(|c| {
                    s.details
                        .iter()
                        .find(|d| d.summary.id == *c)
                        .cloned()
                        .ok_or_else(|| GitHostError::NotFound {
                            what: c.to_string(),
                        })
                })
                .collect()
        });
        Self::ready(r)
    }

    fn merge_base<'a>(
        &'a self,
        _: &'a RepoRef,
        base_sha: &'a str,
        head_sha: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<String>> {
        let r = self
            .log(Call::MergeBase(base_sha.into(), head_sha.into()))
            .map(|()| self.script().merge_base.clone());
        Self::ready(r)
    }

    fn files<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<ChangedFile>>> {
        let r = self.log(Call::Files).map(|()| {
            let s = self.script();
            let all = s.files.get(&change.number).cloned().unwrap_or_default();
            page(&all, after, s.files_page.unwrap_or(100))
        });
        Self::ready(r)
    }

    fn file_at<'a>(
        &'a self,
        _: &'a RepoRef,
        path: &'a str,
        sha: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Option<Vec<u8>>>> {
        let r = self.log(Call::FileAt(path.into(), sha.into())).map(|()| {
            self.script()
                .contents
                .get(&(path.into(), sha.into()))
                .cloned()
        });
        Self::ready(r)
    }

    fn threads<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<ReviewThread>>> {
        let r = self.log(Call::Threads).map(|()| {
            let all = self
                .script()
                .threads
                .get(&change.number)
                .cloned()
                .unwrap_or_default();
            page(&all, after, 100)
        });
        Self::ready(r)
    }

    fn reviews<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<Review>>> {
        let r = self.log(Call::Reviews).map(|()| {
            let all = self
                .script()
                .reviews
                .get(&change.number)
                .cloned()
                .unwrap_or_default();
            page(&all, after, 100)
        });
        Self::ready(r)
    }

    fn checks<'a>(
        &'a self,
        change: &'a ChangeRef,
        _: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Checks>> {
        let r = self.log(Call::Checks).map(|()| {
            self.script()
                .checks
                .get(&change.number)
                .cloned()
                .unwrap_or_else(|| Checks {
                    head_sha: String::new(),
                    state: None,
                    checks: Page {
                        items: Vec::new(),
                        next: None,
                        total: Some(0),
                    },
                })
        });
        Self::ready(r)
    }

    fn conversation<'a>(
        &'a self,
        change: &'a ChangeRef,
        after: Option<&'a Cursor>,
    ) -> BoxFuture<'a, coqo_githost::Result<Page<TimelineItem>>> {
        let r = self.log(Call::Conversation).map(|()| {
            let all = self
                .script()
                .conversation
                .get(&change.number)
                .cloned()
                .unwrap_or_default();
            page(&all, after, 100)
        });
        Self::ready(r)
    }

    fn pending_review<'a>(
        &'a self,
        change: &'a ChangeRef,
    ) -> BoxFuture<'a, coqo_githost::Result<Option<Review>>> {
        let logged = self.log(Call::PendingReview);
        let slow = self.script().slow_lookup;
        Box::pin(async move {
            if slow {
                tokio::task::yield_now().await;
            }
            logged.map(|()| self.script().pending.get(&change.number).cloned())
        })
    }

    fn start_review<'a>(
        &'a self,
        change: &'a ChangeRef,
        _: Option<&'a str>,
    ) -> BoxFuture<'a, coqo_githost::Result<Review>> {
        let r = self.log(Call::StartReview).and_then(|()| {
            let mut s = self.script();
            if s.pending.contains_key(&change.number) {
                return Err(GitHostError::Rejected {
                    message: "you already have a pending review".into(),
                });
            }
            let id = s.next_id("PRR");
            let review = Review {
                id: ReviewId(id),
                author: Some(user(&s.viewer())),
                state: ReviewState::Pending,
                body: String::new(),
                submitted_at: None,
                commit_sha: None,
                url: String::new(),
            };
            s.pending.insert(change.number, review.clone());
            Ok(review)
        });
        Self::ready(r)
    }

    fn add_thread<'a>(
        &'a self,
        review: &'a ReviewId,
        thread: &'a NewThread,
    ) -> BoxFuture<'a, coqo_githost::Result<ReviewThread>> {
        let r = self
            .log(Call::AddThread {
                review: review.0.clone(),
                thread: thread.clone(),
            })
            .and_then(|()| {
                let mut s = self.script();
                let number = s.review_change(review)?;
                let id = s.next_id("PRRT");
                let comment = s.new_comment(Some(review), &thread.body);
                let t = ReviewThread {
                    id: ThreadId(id),
                    path: thread.path.clone(),
                    subject: thread.subject,
                    side: thread.side,
                    line: thread.line,
                    start_line: thread.start_line,
                    start_side: thread.start_side,
                    original_line: thread.line,
                    original_start_line: thread.start_line,
                    outdated: false,
                    resolved: false,
                    resolved_by: None,
                    can_reply: true,
                    can_resolve: true,
                    can_unresolve: false,
                    comments: vec![comment],
                    comments_truncated: false,
                    provider_data: serde_json::Value::Null,
                };
                s.threads.entry(number).or_default().push(t.clone());
                Ok(t)
            });
        Self::ready(r)
    }

    fn reply<'a>(
        &'a self,
        thread: &'a ThreadId,
        review: Option<&'a ReviewId>,
        body: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<ThreadComment>> {
        let r = self
            .log(Call::Reply {
                thread: thread.0.clone(),
                review: review.map(|r| r.0.clone()),
                body: body.into(),
            })
            .and_then(|()| {
                let mut s = self.script();
                if let Some(review) = review {
                    s.review_change(review)?;
                }
                let comment = s.new_comment(review, body);
                let t = s.thread_mut(thread)?;
                t.comments.push(comment.clone());
                Ok(comment)
            });
        Self::ready(r)
    }

    fn edit_review_comment<'a>(
        &'a self,
        comment: &'a CommentId,
        body: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<ThreadComment>> {
        let pending = self.script().comment_pending(comment);
        let r = self
            .log(Call::EditReviewComment {
                comment: comment.0.clone(),
                body: body.into(),
                pending,
            })
            .and_then(|()| {
                let mut s = self.script();
                let c = s.comment_mut(comment)?;
                c.body = body.into();
                c.edited_at = Some(c.created_at + 1);
                Ok(c.clone())
            });
        Self::ready(r)
    }

    fn delete_review_comment<'a>(
        &'a self,
        comment: &'a CommentId,
    ) -> BoxFuture<'a, coqo_githost::Result<()>> {
        let pending = self.script().comment_pending(comment);
        let r = self
            .log(Call::DeleteReviewComment {
                comment: comment.0.clone(),
                pending,
            })
            .and_then(|()| {
                let mut s = self.script();
                s.comment_mut(comment)?;
                for threads in s.threads.values_mut() {
                    for t in threads.iter_mut() {
                        t.comments.retain(|c| c.id != *comment);
                    }
                    threads.retain(|t| !t.comments.is_empty());
                }
                Ok(())
            });
        Self::ready(r)
    }

    fn set_thread_resolved<'a>(
        &'a self,
        thread: &'a ThreadId,
        resolved: bool,
    ) -> BoxFuture<'a, coqo_githost::Result<()>> {
        let r = self
            .log(Call::SetResolved {
                thread: thread.0.clone(),
                resolved,
            })
            .and_then(|()| {
                let mut s = self.script();
                let viewer = s.viewer();
                let t = s.thread_mut(thread)?;
                t.resolved = resolved;
                t.resolved_by = resolved.then(|| user(&viewer));
                t.can_resolve = !resolved;
                t.can_unresolve = resolved;
                Ok(())
            });
        Self::ready(r)
    }

    fn submit_review<'a>(
        &'a self,
        review: &'a ReviewId,
        verdict: Verdict,
        body: Option<&'a str>,
    ) -> BoxFuture<'a, coqo_githost::Result<Review>> {
        let r = self
            .log(Call::SubmitReview {
                review: review.0.clone(),
                verdict,
                body: body.map(str::to_owned),
            })
            .and_then(|()| {
                let mut s = self.script();
                let number = s.review_change(review)?;
                let mut done = s
                    .pending
                    .remove(&number)
                    .ok_or_else(|| GitHostError::NotFound {
                        what: review.0.clone(),
                    })?;
                for t in s.threads.values_mut().flatten() {
                    for c in &mut t.comments {
                        if c.review.as_ref() == Some(review) {
                            c.state = CommentState::Submitted;
                        }
                    }
                }
                done.state = match verdict {
                    Verdict::Comment => ReviewState::Commented,
                    Verdict::Approve => ReviewState::Approved,
                    Verdict::RequestChanges => ReviewState::ChangesRequested,
                };
                done.body = body.unwrap_or_default().to_owned();
                done.submitted_at = Some(1_795_950_000_000);
                s.reviews.entry(number).or_default().push(done.clone());
                Ok(done)
            });
        Self::ready(r)
    }

    fn discard_review<'a>(
        &'a self,
        review: &'a ReviewId,
    ) -> BoxFuture<'a, coqo_githost::Result<()>> {
        let r = self
            .log(Call::DiscardReview {
                review: review.0.clone(),
            })
            .and_then(|()| {
                let mut s = self.script();
                let number = s.review_change(review)?;
                s.pending.remove(&number);
                for threads in s.threads.values_mut() {
                    for t in threads.iter_mut() {
                        t.comments.retain(|c| c.review.as_ref() != Some(review));
                    }
                    threads.retain(|t| !t.comments.is_empty());
                }
                Ok(())
            });
        Self::ready(r)
    }

    /// Added to the change request's conversation, as the host would.
    fn post_comment<'a>(
        &'a self,
        change: &'a ChangeRef,
        body: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Comment>> {
        let r = self.log(Call::PostComment(body.into())).map(|()| {
            let mut s = self.script();
            let items = s.conversation.entry(change.number).or_default();
            let n = items.len() + 1;
            let comment = Comment {
                id: CommentId(format!("c-{n}")),
                author: Some(user("me")),
                body: body.into(),
                created_at: 1_795_950_000_000 + n as i64,
                edited_at: None,
                url: format!(
                    "https://{}/{}/{}/pull/{}#issuecomment-{n}",
                    change.repo.host, change.repo.owner, change.repo.name, change.number
                ),
            };
            items.push(TimelineItem {
                id: comment.id.0.clone(),
                actor: comment.author.clone(),
                at: comment.created_at,
                event: TimelineEvent::Comment(comment.clone()),
            });
            comment
        });
        Self::ready(r)
    }

    /// Changes the comment in the conversation, as the host would.
    fn edit_comment<'a>(
        &'a self,
        id: &'a CommentId,
        body: &'a str,
    ) -> BoxFuture<'a, coqo_githost::Result<Comment>> {
        let r = self
            .log(Call::EditComment(id.0.clone(), body.into()))
            .and_then(|()| {
                let mut s = self.script();
                s.conversation
                    .values_mut()
                    .flatten()
                    .find_map(|i| match &mut i.event {
                        TimelineEvent::Comment(c) if c.id == *id => {
                            c.body = body.into();
                            c.edited_at = Some(1_795_960_000_000);
                            Some(c.clone())
                        }
                        _ => None,
                    })
                    .ok_or_else(|| GitHostError::NotFound { what: id.0.clone() })
            });
        Self::ready(r)
    }

    /// Adds an open change request to the script, numbered after the
    /// highest one, as the host would.
    fn create_change<'a>(
        &'a self,
        repo: &'a RepoRef,
        change: &'a NewChange,
    ) -> BoxFuture<'a, coqo_githost::Result<ChangeRequest>> {
        let r = self.log(Call::CreateChange(change.clone())).map(|()| {
            let mut s = self.script();
            let number = s
                .details
                .iter()
                .map(|d| d.summary.id.number)
                .max()
                .unwrap_or(0)
                + 1;
            let mut d = details(repo, number, &change.title);
            d.summary.draft = change.draft;
            d.summary.author = Some(user(&s.viewer()));
            d.body = change.body.clone();
            d.base_ref = change.base.clone();
            d.head_ref = change.head.clone();
            s.details.push(d.clone());
            d.summary
        });
        Self::ready(r)
    }
}
