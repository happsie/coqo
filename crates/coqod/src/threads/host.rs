// SPDX-License-Identifier: Apache-2.0

//! A change request's review threads on its code host: the `host` thread
//! backend (#257, ADR 0022 and 0039, PLAN §7.8).
//!
//! A change request's threads are ordinary [`Thread`]s in the thread store,
//! so the PR view shows them with the same model and protocol as local
//! ones: `threads/reply`, `threads/editComment`, `threads/deleteComment`,
//! `threads/resolve`, `threads/reopen` and `threads/changes` work on them.
//! They differ in three ways:
//!
//! - **Scope.** They are kept in the change request's scope
//!   ([`tm::change_scope`]) instead of a workspace, so a change request in a
//!   repository that is not cloned has threads too. Their backend is
//!   [`Backend::Host`] and they carry a [`HostThread`]: the change request,
//!   the host's id, outdated, the permissions.
//! - **The host is the record.** A write goes to the host first, through
//!   the account's [`GitHost`] (`DaemonContext::git_hosts`); the store then
//!   takes what the host answered, with its ids (global migration 21:
//!   `review_threads.remote_id`/`remote`, `review_comments.remote_id`). A
//!   write the host refuses changes nothing here. [`HostBackend`]'s
//!   [`ThreadBackend::mirror`] has nothing left to do.
//! - **Import.** `prs/threads` reads every thread from the host and brings
//!   the store in step ([`ThreadService::sync_change`]): new threads and
//!   comments are added with stable Coqo ids, changed ones updated, ones
//!   gone from the host removed. The inbox's poller keeps imported change
//!   requests in step ([`follow_inbox`]).
//!
//! **The mapping** is provider-neutral; githost's GitHub implementation
//! turns it into GitHub's API:
//!
//! | Coqo | `GitHost` | GitHub |
//! |---|---|---|
//! | `anchor.side` `old` / `new` | `DiffSide::Left` / `Right` | `LEFT` / `RIGHT` |
//! | `anchor.lines` | `start_line`, `line` | `startLine`, `line` |
//! | no lines | `ThreadSubject::File` | `subjectType: FILE` |
//! | a new thread, a reply | `add_thread`, `reply` with the pending review | `addPullRequestReviewThread`, `addPullRequestReviewThreadReply` |
//! | an edit, a deletion | `edit_review_comment`, `delete_review_comment` | `updatePullRequestReviewComment`, `deletePullRequestReviewComment` |
//! | resolve, reopen | `set_thread_resolved` | `resolveReviewThread`, `unresolveReviewThread` |
//! | outdated | `ReviewThread::outdated` | `isOutdated`: an orphaned anchor, shown on the file |
//! | the comment's author | `Account::login`; the viewer's are [`Author::User`] | `author.login` |
//!
//! **Nothing posts before the user submits.** Every comment Coqo writes to
//! a host goes into the user's pending review there (found with
//! `pending_review`, else started): threads and replies are added to it,
//! and only comments still in it can be edited or deleted from Coqo. A host
//! without pending reviews is refused (`UNSUPPORTED`) rather than posting
//! at once. Resolving and reopening are the exception: hosts apply them at
//! once, and the UI says so. Only `prs/submitReview`
//! ([`ThreadService::submit_review`], #107) posts the review, with its
//! verdict; `prs/discardReview` throws it away.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use coqo_githost::registry::HostRegistry;
use coqo_githost::{
    ChangeRef, CommentState, DiffSide as HostSide_, GitHost, NewThread as HostNewThread, ReviewId,
    ReviewThread, ThreadId as HostThreadId, ThreadSubject, Verdict,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::git::DiffSide;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::prs::{
    self as pm, CreateThreadParams, PrParams, PrReview, PrSubmitted, PrThreads, PrVerdict,
    SubmitReviewParams,
};
use coqo_protocol::methods::threads::{
    self as tm, Author, Backend, CommentId, DeleteCommentResult, HostThread, ListParams, Thread,
    ThreadEvent, ThreadLines, ThreadSide, ThreadStatus,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_protocol::{Access, ErrorObject, Router, Sequenced};
use coqo_storage::Timestamp;
use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use super::backend::{Mirror, ThreadBackend};
use super::store::{NewComment, NewThread, Record, StoredAnchor};
use super::{
    Inner, MAX_COMMENT, MAX_THREAD_LINES, ThreadService, check_body, invalid, lock, not_yours,
    storage_error, unknown, unknown_comment, wire,
};
use crate::inbox::InboxService;
use crate::pr_view::{actor, all_pages, githost_change, host_error, review_state};

/// The `host` backend: writes go to the host first (see the module docs),
/// so there is nothing to mirror after the store has them.
#[derive(Debug, Default)]
pub struct HostBackend;

impl ThreadBackend for HostBackend {
    fn kind(&self) -> Backend {
        Backend::Host
    }

    fn mirror(&self, _: Mirror<'_>) -> BoxFuture<'static, Result<(), ErrorObject>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// What the thread service keeps for the code hosts.
#[derive(Default)]
pub(crate) struct HostSide {
    /// The signed-in accounts' hosts (the daemon's registry).
    hosts: OnceLock<Arc<HostRegistry>>,
    /// The inbox, polled again after a review is submitted.
    inbox: OnceLock<Arc<InboxService>>,
    /// The user's pending review per change scope, once known. The host
    /// keeps it, so after a restart it is found again (`pending_review`).
    reviews: Mutex<HashMap<String, ReviewId>>,
    /// Held while a pending review is looked up or started, so comments
    /// sent together (the PR view does not wait for one before the next)
    /// start one review, not one each.
    finding: tokio::sync::Mutex<()>,
    /// When each scope was last brought in step with its host, by the
    /// daemon's clock (Unix ms).
    synced: Mutex<HashMap<String, i64>>,
}

impl std::fmt::Debug for HostSide {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostSide")
            .field("hosts", &self.hosts.get().is_some())
            .field("inbox", &self.inbox.get().is_some())
            .field("reviews", &self.reviews)
            .field("synced", &self.synced)
            .finish()
    }
}

fn unsupported(what: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::UNSUPPORTED, what.into())
}

/// The user's login on `host`, if it answers.
async fn viewer(host: &dyn GitHost) -> Option<String> {
    match host.viewer().await {
        Ok(a) => Some(a.login),
        Err(e) => {
            tracing::debug!(host = %host.provider().host, error = %e, "no viewer login");
            None
        }
    }
}

/// A host thread as the store keeps it.
struct Shape {
    anchor: StoredAnchor,
    remote: HostThread,
    status: ThreadStatus,
    /// Each comment, with its edit time.
    comments: Vec<(NewComment, Option<i64>)>,
}

/// `t` (of `change`, on `provider`) as the store keeps it; the comments by
/// `viewer` are the user's.
fn shape(change: &im::ChangeRef, viewer: Option<&str>, t: &ReviewThread) -> Shape {
    let side = match t.side {
        HostSide_::Left => ThreadSide::Old,
        HostSide_::Right => ThreadSide::New,
    };
    let range = |end: u32, start: Option<u32>| ThreadLines {
        start: start.filter(|s| *s <= end).unwrap_or(end),
        end,
    };
    let start_here = t
        .start_line
        .filter(|_| t.start_side.is_none_or(|s| s == t.side));
    // A line thread the host no longer places on the head is outdated too.
    let outdated = t.outdated || (t.subject == ThreadSubject::Line && t.line.is_none());
    let lines = match t.subject {
        ThreadSubject::File => None,
        ThreadSubject::Line if outdated => t
            .original_line
            .or(t.line)
            .map(|end| range(end, t.original_start_line.or(start_here))),
        ThreadSubject::Line => t.line.map(|end| range(end, start_here)),
    };
    let first = t.comments.first();
    let commit = first
        .and_then(|c| {
            if outdated {
                c.original_commit_sha.clone()
            } else {
                c.commit_sha
                    .clone()
                    .or_else(|| c.original_commit_sha.clone())
            }
        })
        .unwrap_or_else(|| "HEAD".to_owned());
    let provider = change.repo.provider.clone();
    let comments = t
        .comments
        .iter()
        .map(|c| {
            let author = match c.author.as_ref() {
                Some(a) if Some(a.login.as_str()) == viewer => Author::User,
                Some(a) => Author::Host {
                    provider: provider.clone(),
                    login: a.login.clone(),
                },
                None => Author::Host {
                    provider: provider.clone(),
                    login: "ghost".to_owned(),
                },
            };
            (
                NewComment {
                    // Only the user's comments can wait in their review.
                    pending: c.state == CommentState::Pending && author == Author::User,
                    author,
                    body: c.body.clone(),
                    created_at: c.created_at,
                    remote_id: Some(c.id.0.clone()),
                },
                c.edited_at,
            )
        })
        .collect();
    Shape {
        anchor: StoredAnchor {
            root: RootId(0),
            path: t.path.clone(),
            side,
            version: DiffSide::Rev(commit),
            anchor: None,
            current: None,
            lines,
        },
        remote: HostThread {
            change: change.clone(),
            id: t.id.0.clone(),
            outdated,
            resolved_by: t.resolved_by.as_ref().map(|a| a.login.clone()),
            can_reply: t.can_reply,
            can_resolve: t.can_resolve || t.can_unresolve,
            diff_hunk: first.and_then(|c| c.diff_hunk.clone()),
            comments_truncated: t.comments_truncated,
        },
        status: if t.resolved {
            ThreadStatus::Resolved
        } else {
            ThreadStatus::Open
        },
        comments,
    }
}

/// Whether two states of a thread show the same (seq and times aside).
fn same(a: &Record, b: &Record) -> bool {
    a.anchor == b.anchor
        && a.remote == b.remote
        && a.status == b.status
        && a.comments == b.comments
        && a.deleted == b.deleted
}

impl ThreadService {
    /// Use `hosts` for change requests' threads (the daemon's registry).
    pub fn attach_hosts(&self, hosts: Arc<HostRegistry>) {
        let _ = self.host.hosts.set(hosts);
    }

    /// `id`'s id on its host, and the signed-in account's host for it.
    fn code_host(&self, id: &im::ChangeRef) -> Result<(ChangeRef, Arc<dyn GitHost>), ErrorObject> {
        let change = githost_change(id)?;
        let host = self
            .host
            .hosts
            .get()
            .and_then(|hosts| hosts.for_repo(&change.repo))
            .ok_or_else(|| {
                ErrorObject::new(
                    codes::CODE_HOST_SIGNED_OUT,
                    format!(
                        "not signed in to {}; sign in from Settings → Code hosts",
                        id.repo.host
                    ),
                )
            })?;
        Ok((change, host))
    }

    fn host_of(&self, record: &Record) -> Result<HostThread, ErrorObject> {
        record
            .remote
            .clone()
            .ok_or_else(|| ErrorObject::internal(format!("thread {} has no host", record.id)))
    }

    /// The user's pending review on `change` (`scope`): the one they have,
    /// else a new one. Comments go only into it.
    async fn pending_review(
        &self,
        scope: &WorkspaceId,
        change: &ChangeRef,
        host: &dyn GitHost,
    ) -> Result<ReviewId, ErrorObject> {
        if !host.capabilities().pending_reviews {
            return Err(unsupported(format!(
                "{} cannot hold comments in a pending review, so Coqo does not write them",
                host.provider().host
            )));
        }
        if let Some(id) = super::lock(&self.host.reviews).get(&scope.0) {
            return Ok(id.clone());
        }
        let _finding = self.host.finding.lock().await;
        // Another write may have found or started it while this one waited.
        if let Some(id) = super::lock(&self.host.reviews).get(&scope.0) {
            return Ok(id.clone());
        }
        let review = match host.pending_review(change).await.map_err(host_error)? {
            Some(r) => r.id,
            None => {
                host.start_review(change, None)
                    .await
                    .map_err(host_error)?
                    .id
            }
        };
        super::lock(&self.host.reviews).insert(scope.0.clone(), review.clone());
        Ok(review)
    }

    /// Forget `scope`'s pending review (after a failed write it may be
    /// gone: submitted or discarded elsewhere).
    pub(crate) fn forget_review(&self, scope: &WorkspaceId) {
        super::lock(&self.host.reviews).remove(&scope.0);
    }

    /// Bring the store's thread for `t` in step with it, publish a change
    /// if it changed, and return it as served. `None` for a thread with no
    /// comments.
    fn upsert(
        &self,
        inner: &mut Inner,
        scope: &WorkspaceId,
        change: &im::ChangeRef,
        viewer: Option<&str>,
        t: &ReviewThread,
    ) -> Result<Option<Thread>, ErrorObject> {
        let Shape {
            anchor,
            remote,
            status,
            comments,
        } = shape(change, viewer, t);
        let Some(((first, first_edited), rest)) = comments.split_first() else {
            return Ok(None);
        };
        let store = &inner.store;
        let now = Timestamp::now().0;
        let existing = store
            .by_remote(scope, &t.id.0)
            .map_err(|e| storage_error(&e))?;
        let (id, before) = match existing {
            Some(id) => {
                let before = store
                    .get(id)
                    .map_err(|e| storage_error(&e))?
                    .ok_or_else(|| unknown(id))?;
                let by_remote: HashMap<String, CommentId> = store
                    .remote_comments(id)
                    .map_err(|e| storage_error(&e))?
                    .into_iter()
                    .map(|(c, r)| (r, c))
                    .collect();
                let mut keep = HashSet::new();
                for (c, edited) in &comments {
                    let remote_id = c.remote_id.clone().unwrap_or_default();
                    match by_remote.get(&remote_id) {
                        Some(&cid) => {
                            keep.insert(cid);
                            let was = before.comments.iter().find(|x| x.id == cid);
                            if was.is_none_or(|w| {
                                w.body != c.body || w.edited_at != *edited || w.pending != c.pending
                            }) {
                                store
                                    .sync_comment(cid, &c.body, *edited, c.pending)
                                    .map_err(|e| storage_error(&e))?;
                            }
                        }
                        None => {
                            let added = store.add_comment(id, c).map_err(|e| storage_error(&e))?;
                            if edited.is_some() {
                                store
                                    .sync_comment(added.id, &c.body, *edited, c.pending)
                                    .map_err(|e| storage_error(&e))?;
                            }
                        }
                    }
                }
                // Gone from the host (or never there: a write that failed
                // half-way). The host is the record.
                let gone: Vec<CommentId> = before
                    .comments
                    .iter()
                    .map(|c| c.id)
                    .filter(|c| !keep.contains(c))
                    .collect();
                if !gone.is_empty() {
                    store
                        .delete_comments(&gone)
                        .map_err(|e| storage_error(&e))?;
                }
                (id, Some(before))
            }
            None => {
                let new = NewThread {
                    workspace: scope.clone(),
                    backend: Backend::Host,
                    diff: None,
                    anchor: anchor.clone(),
                    created_at: first.created_at,
                    remote: Some(remote.clone()),
                };
                let seq = inner.head + 1;
                let created = store
                    .create(&new, first, seq)
                    .map_err(|e| storage_error(&e))?;
                inner.head = seq;
                if first_edited.is_some() {
                    store
                        .sync_comment(
                            created.comments[0].id,
                            &first.body,
                            *first_edited,
                            first.pending,
                        )
                        .map_err(|e| storage_error(&e))?;
                }
                for (c, edited) in rest {
                    let added = store
                        .add_comment(created.id, c)
                        .map_err(|e| storage_error(&e))?;
                    if edited.is_some() {
                        store
                            .sync_comment(added.id, &c.body, *edited, c.pending)
                            .map_err(|e| storage_error(&e))?;
                    }
                }
                (created.id, None)
            }
        };
        let mut record = store
            .get(id)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| unknown(id))?;
        record.anchor = anchor;
        record.remote = Some(remote);
        record.resolved_at = match status {
            ThreadStatus::Resolved => record.resolved_at.or(Some(now)),
            ThreadStatus::Open => None,
        };
        record.status = status;
        if let Some(before) = &before
            && same(before, &record)
        {
            return Ok(Some(wire(&record, None)));
        }
        record.updated_at = now;
        let seq = if before.is_some() {
            inner.head + 1
        } else {
            record.seq
        };
        store.bump(&record, seq).map_err(|e| storage_error(&e))?;
        inner.head = inner.head.max(seq);
        record.seq = seq;
        let thread = wire(&record, None);
        let _ = self.changes.send(Sequenced {
            seq,
            event: ThreadEvent::Changed {
                thread: Box::new(thread.clone()),
            },
        });
        Ok(Some(thread))
    }

    /// Bring `scope`'s threads in step with `threads` from the host;
    /// with `complete`, the ones the host no longer has go.
    fn import(
        &self,
        scope: &WorkspaceId,
        change: &im::ChangeRef,
        viewer: Option<&str>,
        threads: &[ReviewThread],
        complete: bool,
    ) -> Result<(), ErrorObject> {
        let mut inner = lock(&self.inner);
        let mut seen = HashSet::new();
        for t in threads {
            if let Some(thread) = self.upsert(&mut inner, scope, change, viewer, t)? {
                seen.insert(thread.id);
            }
        }
        if !complete {
            return Ok(());
        }
        let stale: Vec<Record> = inner
            .store
            .list(scope)
            .map_err(|e| storage_error(&e))?
            .into_iter()
            .filter(|r| r.remote.is_some() && !seen.contains(&r.id))
            .collect();
        for mut record in stale {
            let ids: Vec<CommentId> = record.comments.iter().map(|c| c.id).collect();
            inner
                .store
                .delete_comments(&ids)
                .map_err(|e| storage_error(&e))?;
            record.comments.clear();
            record.deleted = true;
            record.updated_at = Timestamp::now().0;
            let seq = inner.head + 1;
            inner
                .store
                .bump(&record, seq)
                .map_err(|e| storage_error(&e))?;
            inner.head = seq;
            let _ = self.changes.send(Sequenced {
                seq,
                event: ThreadEvent::Deleted {
                    id: record.id,
                    workspace: scope.clone(),
                },
            });
        }
        Ok(())
    }

    /// `prs/threads`: read `id`'s threads from its host, bring the store in
    /// step, and list them.
    pub async fn sync_change(&self, id: &im::ChangeRef) -> Result<PrThreads, ErrorObject> {
        let (change, host) = self.code_host(id)?;
        let (threads, truncated) = all_pages(|after| {
            let (host, change) = (Arc::clone(&host), change.clone());
            Box::pin(async move { host.threads(&change, after.as_ref()).await })
        })
        .await
        .map_err(host_error)?;
        let viewer = viewer(host.as_ref()).await;
        let scope = tm::change_scope(id);
        self.import(&scope, id, viewer.as_deref(), &threads, !truncated)?;
        super::lock(&self.host.synced).insert(scope.0.clone(), Timestamp::now().0);
        self.scope_threads(scope, truncated).await
    }

    /// The store's threads of `scope`, as `prs/threads` serves them.
    async fn scope_threads(
        &self,
        scope: WorkspaceId,
        truncated: bool,
    ) -> Result<PrThreads, ErrorObject> {
        let list = self
            .list(ListParams {
                workspace: scope,
                root: None,
                path: None,
                diff: None,
            })
            .await?;
        Ok(PrThreads {
            threads: list.threads,
            truncated,
            seq: list.seq,
        })
    }

    /// `prs/threads` again after a review was submitted or discarded: the
    /// host has changed, but the write is done, so a failed read falls
    /// back to the store.
    async fn resync(&self, id: &im::ChangeRef) -> Result<PrThreads, ErrorObject> {
        match self.sync_change(id).await {
            Ok(t) => Ok(t),
            Err(e) => {
                tracing::warn!(error = %e.message, "reading the threads again failed");
                self.scope_threads(tm::change_scope(id), false).await
            }
        }
    }

    /// `prs/submitReview`: post the user's pending review with a verdict.
    /// The only call that posts their review comments.
    pub async fn submit_review(&self, p: SubmitReviewParams) -> Result<PrSubmitted, ErrorObject> {
        let (change, host) = self.code_host(&p.id)?;
        let caps = host.capabilities();
        let name = &host.provider().host;
        let verdict = match p.verdict {
            PrVerdict::Comment => Verdict::Comment,
            PrVerdict::Approve if caps.review_verdicts => Verdict::Approve,
            PrVerdict::RequestChanges if caps.review_verdicts && caps.request_changes => {
                Verdict::RequestChanges
            }
            PrVerdict::Approve => return Err(unsupported(format!("{name} has no approvals"))),
            PrVerdict::RequestChanges => {
                return Err(unsupported(format!("{name} has no requests for changes")));
            }
        };
        let body = p.body.as_deref().map(str::trim).filter(|b| !b.is_empty());
        if body.is_some_and(|b| b.len() > MAX_COMMENT) {
            return Err(invalid(format!(
                "the summary is longer than {MAX_COMMENT} bytes"
            )));
        }
        let scope = tm::change_scope(&p.id);
        let pending = self
            .scope_threads(scope.clone(), false)
            .await?
            .threads
            .iter()
            .flat_map(|t| t.pending())
            .count();
        if pending == 0 && body.is_none() && verdict != Verdict::Approve {
            return Err(invalid(
                "there is nothing to submit: add a comment or write a summary",
            ));
        }
        let review = self.pending_review(&scope, &change, host.as_ref()).await?;
        let submitted = host
            .submit_review(&review, verdict, body)
            .await
            .map_err(|e| {
                self.forget_review(&scope);
                host_error(e)
            })?;
        self.forget_review(&scope);
        tracing::info!(change = %scope.0, ?verdict, pending, "review submitted");
        let threads = self.resync(&p.id).await?;
        self.refresh_inbox(&p.id);
        Ok(PrSubmitted {
            review: PrReview {
                id: submitted.id.0,
                author: submitted.author.as_ref().map(actor),
                state: review_state(submitted.state),
                body: submitted.body,
                submitted_at: submitted.submitted_at,
                url: submitted.url,
            },
            threads,
        })
    }

    /// `prs/discardReview`: throw away the user's pending review and its
    /// comments on the host.
    pub async fn discard_review(&self, id: &im::ChangeRef) -> Result<PrThreads, ErrorObject> {
        let (change, host) = self.code_host(id)?;
        if !host.capabilities().pending_reviews {
            return Err(unsupported(format!(
                "{} has no pending reviews",
                host.provider().host
            )));
        }
        let scope = tm::change_scope(id);
        let known = super::lock(&self.host.reviews).get(&scope.0).cloned();
        let review = match known {
            Some(r) => Some(r),
            None => host
                .pending_review(&change)
                .await
                .map_err(host_error)?
                .map(|r| r.id),
        };
        if let Some(review) = review {
            let discarded = host.discard_review(&review).await;
            self.forget_review(&scope);
            discarded.map_err(host_error)?;
            tracing::info!(change = %scope.0, "pending review discarded");
        }
        self.resync(id).await
    }

    /// Poll `id`'s account again, so its inbox row shows the review.
    fn refresh_inbox(&self, id: &im::ChangeRef) {
        let Some(inbox) = self.host.inbox.get().cloned() else {
            return;
        };
        let params = im::RefreshParams {
            provider: Some(id.repo.provider.clone()),
            host: Some(id.repo.host.clone()),
        };
        tokio::spawn(async move {
            inbox.refresh(&params).await;
        });
    }

    /// `prs/createThread`: a new thread in the user's pending review.
    pub async fn create_host_thread(&self, p: CreateThreadParams) -> Result<Thread, ErrorObject> {
        let path = p.path.trim_start_matches("./").to_owned();
        if path.is_empty() {
            return Err(invalid("the path is empty"));
        }
        let (change, host) = self.code_host(&p.id)?;
        let caps = host.capabilities();
        let body = match p.suggestion.as_deref() {
            None => check_body(&p.body)?,
            Some(_) if !caps.suggestions => {
                return Err(unsupported(format!(
                    "{} has no suggested changes",
                    host.provider().host
                )));
            }
            Some(_) if p.side != ThreadSide::New || p.lines.is_none() => {
                return Err(invalid("a suggested change replaces lines of the head"));
            }
            // The host's own block (GitHub's ```suggestion), fenced longer
            // than any fence in the replacement.
            Some(replacement) => check_body(&coqo_githost::suggestion(&p.body, replacement))?,
        };
        let (subject, line, start_line) = match p.lines {
            None if !caps.file_threads => {
                return Err(unsupported(format!(
                    "{} has no comments on a whole file",
                    host.provider().host
                )));
            }
            None => (ThreadSubject::File, None, None),
            Some(ThreadLines { start, end }) => {
                if start == 0 || end < start {
                    return Err(invalid("lines are 1-based and end after they start"));
                }
                if end - start >= MAX_THREAD_LINES {
                    return Err(invalid(format!(
                        "comment on at most {MAX_THREAD_LINES} lines"
                    )));
                }
                if start < end && !caps.multi_line_threads {
                    return Err(unsupported(format!(
                        "{} has no comments on a range of lines",
                        host.provider().host
                    )));
                }
                (
                    ThreadSubject::Line,
                    Some(end),
                    (start < end).then_some(start),
                )
            }
        };
        let side = match p.side {
            ThreadSide::Old => HostSide_::Left,
            ThreadSide::New => HostSide_::Right,
        };
        let scope = tm::change_scope(&p.id);
        let review = self.pending_review(&scope, &change, host.as_ref()).await?;
        let new = HostNewThread {
            path,
            subject,
            side,
            line,
            start_line,
            start_side: start_line.map(|_| side),
            body,
        };
        let added = host.add_thread(&review, &new).await.map_err(|e| {
            self.forget_review(&scope);
            host_error(e)
        })?;
        let viewer = viewer(host.as_ref()).await;
        let mut inner = lock(&self.inner);
        self.upsert(&mut inner, &scope, &p.id, viewer.as_deref(), &added)?
            .ok_or_else(|| ErrorObject::internal("the host returned a thread without comments"))
    }

    /// A reply to host thread `record`, in the user's pending review.
    pub(crate) async fn host_reply(
        &self,
        record: Record,
        body: String,
    ) -> Result<Thread, ErrorObject> {
        let remote = self.host_of(&record)?;
        if !remote.can_reply {
            return Err(invalid("you cannot reply to this thread on its host"));
        }
        let (change, host) = self.code_host(&remote.change)?;
        let scope = record.workspace.clone();
        let review = self.pending_review(&scope, &change, host.as_ref()).await?;
        let c = host
            .reply(&HostThreadId(remote.id.clone()), Some(&review), &body)
            .await
            .map_err(|e| {
                self.forget_review(&scope);
                host_error(e)
            })?;
        let comment = NewComment {
            author: Author::User,
            body: c.body,
            pending: c.state == CommentState::Pending,
            created_at: c.created_at,
            remote_id: Some(c.id.0),
        };
        let (thread, _) = self
            .change(record.id, |store, _| {
                store
                    .add_comment(record.id, &comment)
                    .map_err(|e| storage_error(&e))
            })
            .await?;
        thread.ok_or_else(|| unknown(record.id))
    }

    /// The host's id of `comment`, one of the user's comments in their
    /// pending review on `record`'s host.
    fn own_pending(&self, record: &Record, comment: CommentId) -> Result<String, ErrorObject> {
        let c = record
            .comments
            .iter()
            .find(|c| c.id == comment)
            .ok_or_else(|| unknown_comment(comment))?;
        if c.author != Author::User {
            return Err(not_yours(comment));
        }
        if !c.pending {
            return Err(invalid(
                "only comments in your pending review can be changed from Coqo; this one is posted",
            ));
        }
        lock(&self.inner)
            .store
            .remote_comments(record.id)
            .map_err(|e| storage_error(&e))?
            .remove(&comment)
            .ok_or_else(|| unknown_comment(comment))
    }

    /// An edit of one of the user's pending comments on a host thread.
    pub(crate) async fn host_edit(
        &self,
        record: Record,
        comment: CommentId,
        body: String,
    ) -> Result<Thread, ErrorObject> {
        let remote_id = self.own_pending(&record, comment)?;
        let remote = self.host_of(&record)?;
        let (_, host) = self.code_host(&remote.change)?;
        if !host.capabilities().edit_comments {
            return Err(unsupported(format!(
                "{} cannot edit comments",
                host.provider().host
            )));
        }
        let c = host
            .edit_review_comment(&coqo_githost::CommentId(remote_id), &body)
            .await
            .map_err(host_error)?;
        let (thread, ()) = self
            .change(record.id, |store, _| {
                store
                    .edit_comment(
                        comment,
                        &c.body,
                        c.edited_at.unwrap_or_else(|| Timestamp::now().0),
                    )
                    .map_err(|e| storage_error(&e))
            })
            .await?;
        thread.ok_or_else(|| unknown(record.id))
    }

    /// A deletion of one of the user's pending comments on a host thread.
    pub(crate) async fn host_delete(
        &self,
        record: Record,
        comment: CommentId,
    ) -> Result<DeleteCommentResult, ErrorObject> {
        let remote_id = self.own_pending(&record, comment)?;
        let remote = self.host_of(&record)?;
        let (_, host) = self.code_host(&remote.change)?;
        if !host.capabilities().delete_comments {
            return Err(unsupported(format!(
                "{} cannot delete comments",
                host.provider().host
            )));
        }
        host.delete_review_comment(&coqo_githost::CommentId(remote_id))
            .await
            .map_err(host_error)?;
        let (thread, ()) = self
            .change(record.id, |store, _| {
                store
                    .delete_comments(&[comment])
                    .map_err(|e| storage_error(&e))
            })
            .await?;
        Ok(DeleteCommentResult { thread })
    }

    /// Resolving or reopening a host thread: the host does it at once.
    pub(crate) async fn host_status(
        &self,
        record: Record,
        status: ThreadStatus,
    ) -> Result<Thread, ErrorObject> {
        let remote = self.host_of(&record)?;
        let (_, host) = self.code_host(&remote.change)?;
        if !host.capabilities().resolvable_threads || !remote.can_resolve {
            return Err(unsupported(format!(
                "this thread cannot be {} on {}",
                if status == ThreadStatus::Resolved {
                    "resolved"
                } else {
                    "reopened"
                },
                host.provider().host
            )));
        }
        let resolved = status == ThreadStatus::Resolved;
        host.set_thread_resolved(&HostThreadId(remote.id.clone()), resolved)
            .await
            .map_err(host_error)?;
        let by = if resolved {
            viewer(host.as_ref()).await
        } else {
            None
        };
        let (thread, ()) = self
            .change(record.id, |_, r| {
                r.status = status;
                r.resolved_at = resolved.then(|| Timestamp::now().0);
                if let Some(h) = &mut r.remote {
                    h.resolved_by = by;
                }
                Ok(())
            })
            .await?;
        thread.ok_or_else(|| unknown(record.id))
    }

    /// After a poll: bring in step every change request whose threads were
    /// imported and that changed on its host since it was last synced
    /// (at most [`MAX_SYNCS_PER_POLL`] a poll). Returns how many it synced.
    pub async fn sync_polled(&self, rows: &[(im::ChangeRef, i64)]) -> usize {
        let imported: HashSet<WorkspaceId> = match lock(&self.inner).store.host_scopes() {
            Ok(scopes) => scopes.into_iter().collect(),
            Err(e) => {
                tracing::warn!(error = %e, "cannot list imported change requests");
                return 0;
            }
        };
        if imported.is_empty() {
            return 0;
        }
        let mut due: Vec<(i64, im::ChangeRef)> = Vec::new();
        let mut seen = HashSet::new();
        for (id, updated_at) in rows {
            let scope = tm::change_scope(id);
            if !imported.contains(&scope) || !seen.insert(scope.0.clone()) {
                continue;
            }
            let synced = super::lock(&self.host.synced).get(&scope.0).copied();
            if synced.is_none_or(|at| *updated_at > at) {
                due.push((*updated_at, id.clone()));
            }
        }
        due.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        let mut n = 0;
        for (_, id) in due.into_iter().take(MAX_SYNCS_PER_POLL) {
            match self.sync_change(&id).await {
                Ok(_) => n += 1,
                Err(e) => tracing::debug!(change = %id, error = %e.message, "threads not synced"),
            }
        }
        n
    }
}

/// Most change requests [`ThreadService::sync_polled`] reads a poll.
pub const MAX_SYNCS_PER_POLL: usize = 10;

/// Keep imported change requests' threads in step with the inbox's poller:
/// after each round of polling, [`ThreadService::sync_polled`].
pub fn follow_inbox(
    threads: Arc<ThreadService>,
    inbox: Arc<InboxService>,
    shutdown: CancellationToken,
) {
    let _ = threads.host.inbox.set(Arc::clone(&inbox));
    tokio::spawn(async move {
        let mut polls = inbox.polls();
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                changed = polls.changed() => if changed.is_err() { return },
            }
            let rows: Vec<(im::ChangeRef, i64)> = inbox
                .snapshot()
                .sections
                .into_iter()
                .flat_map(|s| s.rows)
                .map(|r| (r.id, r.updated_at))
                .collect();
            threads.sync_polled(&rows).await;
        }
    });
}

/// Register `prs/threads`, `prs/createThread`, `prs/submitReview` and
/// `prs/discardReview` on `router`.
pub fn register(router: Router, svc: Arc<ThreadService>) -> Router {
    let threads = Arc::clone(&svc);
    let create = Arc::clone(&svc);
    let submit = Arc::clone(&svc);
    let discard = svc;
    router
        .method_with::<pm::SubmitReview, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&submit);
            async move { svc.submit_review(p).await }
        })
        .method_with::<pm::DiscardReview, _, _>(Access::daemon(), move |_, p: PrParams| {
            let svc = Arc::clone(&discard);
            async move { svc.discard_review(&p.id).await }
        })
        .method_with::<pm::Threads, _, _>(Access::daemon(), move |_, p: PrParams| {
            let svc = Arc::clone(&threads);
            async move { svc.sync_change(&p.id).await }
        })
        .method_with::<pm::CreateThread, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&create);
            async move { svc.create_host_thread(p).await }
        })
}
