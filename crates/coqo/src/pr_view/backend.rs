// SPDX-License-Identifier: Apache-2.0

//! Where the PR view reads a change request from: [`PrBackend`], over the
//! daemon's `prs/*` routes ([`DaemonBackend`]), or fixed data in tests and
//! screenshots ([`StaticBackend`]).

use std::rc::Rc;

use coqo_protocol::ErrorObject;
use coqo_protocol::methods::ai_review::{
    self as arm, AcceptDraftParams, AcceptDraftResult, DraftId, DraftParams, DraftsResult,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::pr_worktree::{
    self as pw, CheckoutParams, CheckoutReason, CheckoutResult, UpdateResult, WorktreeBusy,
};
use coqo_protocol::methods::prs::{
    self as pm, ChangeRef, CreateThreadParams, PrConversation, PrFileContent, PrFileParams,
    PrFiles, PrOverview, PrParams, PrSubmitted, PrThreads, RateLimited, SubmitReviewParams,
};
use coqo_protocol::methods::threads::{
    self as tm, CommentId, CommentParams, EditCommentParams, ReplyParams, Thread, ThreadId,
    ThreadParams,
};
use coqo_ui::gpui::App;
use futures::future::BoxFuture;

use crate::daemon::{Daemon, DaemonError};

/// Why a read failed, as the PR view shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrError {
    /// No account signed in to the host (or its token was rejected): sign
    /// in from Settings → Code hosts.
    SignedOut {
        /// The host.
        host: String,
        /// The token was rejected, not missing.
        rejected: bool,
    },
    /// The host's rate limit ran out until `reset_at` (Unix ms).
    RateLimited { reset_at: i64 },
    /// The host refused: a scope, or SAML single sign-on.
    Forbidden(String),
    /// No such change request, or the account cannot see it.
    NotFound,
    /// No connection to the daemon.
    NotConnected,
    /// Anything else, as the daemon said it.
    Other(String),
}

impl PrError {
    /// The daemon's error for a request about `id`.
    pub fn from_daemon(err: DaemonError, id: &ChangeRef) -> Self {
        match err {
            DaemonError::NotConnected => PrError::NotConnected,
            DaemonError::Rpc(e) => Self::from_rpc(&e, id),
            DaemonError::Protocol(m) => PrError::Other(m),
        }
    }

    fn from_rpc(e: &ErrorObject, id: &ChangeRef) -> Self {
        match e.code {
            codes::CODE_HOST_SIGNED_OUT => PrError::SignedOut {
                host: id.repo.host.clone(),
                rejected: false,
            },
            codes::CODE_HOST_AUTH_FAILED => PrError::SignedOut {
                host: id.repo.host.clone(),
                rejected: true,
            },
            codes::CODE_HOST_RATE_LIMITED => PrError::RateLimited {
                reset_at: e
                    .data
                    .clone()
                    .and_then(|d| serde_json::from_value::<RateLimited>(d).ok())
                    .map_or(0, |r| r.reset_at),
            },
            codes::CODE_HOST_FORBIDDEN => PrError::Forbidden(e.message.clone()),
            codes::CHANGE_REQUEST_NOT_FOUND => PrError::NotFound,
            codes::PR_NOT_CLONED => PrError::Other(format!(
                "{}/{} isn't cloned here",
                id.repo.owner, id.repo.name
            )),
            codes::PR_WORKTREE_BUSY => {
                let busy: WorktreeBusy = e
                    .data
                    .clone()
                    .and_then(|d| serde_json::from_value(d).ok())
                    .unwrap_or_default();
                let why: Vec<&str> = [
                    (busy.dirty, "it has changes of its own"),
                    (busy.agent_running, "an agent is working in it"),
                    (busy.unsaved_buffers, "a file in it has unsaved edits"),
                ]
                .into_iter()
                .filter_map(|(on, why)| on.then_some(why))
                .collect();
                PrError::Other(if why.is_empty() {
                    "The worktree is busy".to_owned()
                } else {
                    format!("Not updated: {}", why.join(", "))
                })
            }
            _ => PrError::Other(e.message.clone()),
        }
    }

    /// A short line for a failed file in the diff.
    pub fn message(&self) -> String {
        match self {
            PrError::SignedOut { host, .. } => format!("Not signed in to {host}"),
            PrError::RateLimited { .. } => "Rate limited; try again later".to_owned(),
            PrError::Forbidden(m) | PrError::Other(m) => m.clone(),
            PrError::NotFound => "Not found on the host".to_owned(),
            PrError::NotConnected => "Not connected to coqod".to_owned(),
        }
    }
}

/// A read's result.
pub type PrResult<T> = BoxFuture<'static, Result<T, PrError>>;

/// What the PR view reads. Every call is one daemon request; nothing is
/// fetched per file until [`PrBackend::file`] is asked.
pub trait PrBackend: 'static {
    fn get(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrOverview>;
    fn files(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrFiles>;
    fn file(&self, params: &PrFileParams, cx: &mut App) -> PrResult<PrFileContent>;
    fn threads(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrThreads>;
    fn conversation(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrConversation>;
    /// Make (or find) the change request's local worktree (#108).
    fn checkout(&self, id: &ChangeRef, cx: &mut App) -> PrResult<CheckoutResult>;
    /// Fast-forward its worktree to the change's head (#108).
    fn update_worktree(&self, id: &ChangeRef, cx: &mut App) -> PrResult<UpdateResult>;

    // ---- the review (#107): every comment goes into the pending review ----

    /// Start a thread (`prs/createThread`).
    fn create_thread(&self, params: CreateThreadParams, cx: &mut App) -> PrResult<Thread>;
    /// Reply to a thread (`threads/reply`).
    fn reply(
        &self,
        id: &ChangeRef,
        thread: ThreadId,
        body: String,
        cx: &mut App,
    ) -> PrResult<Thread>;
    /// Edit one of the user's pending comments (`threads/editComment`).
    fn edit_comment(
        &self,
        id: &ChangeRef,
        comment: CommentId,
        body: String,
        cx: &mut App,
    ) -> PrResult<Thread>;
    /// Delete one of the user's pending comments; `None` when its thread
    /// went with it (`threads/deleteComment`).
    fn delete_comment(
        &self,
        id: &ChangeRef,
        comment: CommentId,
        cx: &mut App,
    ) -> PrResult<Option<Thread>>;
    /// Resolve or reopen a thread, at once (`threads/resolve`, `reopen`).
    fn set_resolved(
        &self,
        id: &ChangeRef,
        thread: ThreadId,
        resolved: bool,
        cx: &mut App,
    ) -> PrResult<Thread>;
    /// Submit the pending review (`prs/submitReview`).
    fn submit_review(&self, params: SubmitReviewParams, cx: &mut App) -> PrResult<PrSubmitted>;
    /// Throw the pending review away (`prs/discardReview`).
    fn discard_review(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrThreads>;

    // ---- AI review drafts (#110): kept by coqod, never on the host ----

    /// The change request's AI drafts (`prs/drafts`).
    fn drafts(&self, id: &ChangeRef, cx: &mut App) -> PrResult<DraftsResult>;
    /// Add a draft to the pending review, edited first or as it is
    /// (`prs/acceptDraft`): one pending thread, like the composer's.
    fn accept_draft(
        &self,
        id: &ChangeRef,
        params: AcceptDraftParams,
        cx: &mut App,
    ) -> PrResult<AcceptDraftResult>;
    /// Throw a draft away (`prs/discardDraft`).
    fn discard_draft(&self, id: &ChangeRef, draft: DraftId, cx: &mut App) -> PrResult<()>;
}

/// The daemon's `prs/*` routes.
#[derive(Debug, Default)]
pub struct DaemonBackend;

fn call<M>(params: M::Params, id: &ChangeRef, cx: &mut App) -> PrResult<M::Result>
where
    M: coqo_protocol::Method,
    M::Params: Send + 'static,
    M::Result: Send + 'static,
{
    let id = id.clone();
    let Some(daemon) = Daemon::global(cx) else {
        return Box::pin(async { Err(PrError::NotConnected) });
    };
    let call = daemon.read(cx).request::<M>(params);
    Box::pin(async move { call.await.map_err(|e| PrError::from_daemon(e, &id)) })
}

impl PrBackend for DaemonBackend {
    fn get(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrOverview> {
        call::<pm::Get>(PrParams { id: id.clone() }, id, cx)
    }

    fn files(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrFiles> {
        call::<pm::Files>(PrParams { id: id.clone() }, id, cx)
    }

    fn file(&self, params: &PrFileParams, cx: &mut App) -> PrResult<PrFileContent> {
        call::<pm::File>(params.clone(), &params.id, cx)
    }

    fn threads(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrThreads> {
        call::<pm::Threads>(PrParams { id: id.clone() }, id, cx)
    }

    fn conversation(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrConversation> {
        call::<pm::Conversation>(PrParams { id: id.clone() }, id, cx)
    }

    fn checkout(&self, id: &ChangeRef, cx: &mut App) -> PrResult<CheckoutResult> {
        call::<pw::Checkout>(
            CheckoutParams {
                id: id.clone(),
                reason: Some(CheckoutReason::User),
            },
            id,
            cx,
        )
    }

    fn update_worktree(&self, id: &ChangeRef, cx: &mut App) -> PrResult<UpdateResult> {
        call::<pw::UpdateWorktree>(pw::PrParams { id: id.clone() }, id, cx)
    }

    fn create_thread(&self, params: CreateThreadParams, cx: &mut App) -> PrResult<Thread> {
        let id = params.id.clone();
        call::<pm::CreateThread>(params, &id, cx)
    }

    fn reply(
        &self,
        id: &ChangeRef,
        thread: ThreadId,
        body: String,
        cx: &mut App,
    ) -> PrResult<Thread> {
        call::<tm::Reply>(
            ReplyParams {
                thread,
                body,
                pending: true,
            },
            id,
            cx,
        )
    }

    fn edit_comment(
        &self,
        id: &ChangeRef,
        comment: CommentId,
        body: String,
        cx: &mut App,
    ) -> PrResult<Thread> {
        call::<tm::EditComment>(EditCommentParams { comment, body }, id, cx)
    }

    fn delete_comment(
        &self,
        id: &ChangeRef,
        comment: CommentId,
        cx: &mut App,
    ) -> PrResult<Option<Thread>> {
        let call = call::<tm::DeleteComment>(CommentParams { comment }, id, cx);
        Box::pin(async move { call.await.map(|r| r.thread) })
    }

    fn set_resolved(
        &self,
        id: &ChangeRef,
        thread: ThreadId,
        resolved: bool,
        cx: &mut App,
    ) -> PrResult<Thread> {
        let params = ThreadParams { id: thread };
        if resolved {
            call::<tm::Resolve>(params, id, cx)
        } else {
            call::<tm::Reopen>(params, id, cx)
        }
    }

    fn submit_review(&self, params: SubmitReviewParams, cx: &mut App) -> PrResult<PrSubmitted> {
        let id = params.id.clone();
        call::<pm::SubmitReview>(params, &id, cx)
    }

    fn discard_review(&self, id: &ChangeRef, cx: &mut App) -> PrResult<PrThreads> {
        call::<pm::DiscardReview>(PrParams { id: id.clone() }, id, cx)
    }

    fn drafts(&self, id: &ChangeRef, cx: &mut App) -> PrResult<DraftsResult> {
        call::<arm::Drafts>(PrParams { id: id.clone() }, id, cx)
    }

    fn accept_draft(
        &self,
        id: &ChangeRef,
        params: AcceptDraftParams,
        cx: &mut App,
    ) -> PrResult<AcceptDraftResult> {
        call::<arm::AcceptDraft>(params, id, cx)
    }

    fn discard_draft(&self, id: &ChangeRef, draft: DraftId, cx: &mut App) -> PrResult<()> {
        call::<arm::DiscardDraft>(DraftParams { draft }, id, cx)
    }
}

/// A write the PR view asked of a [`StaticBackend`] (tests).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub enum PrWrite {
    CreateThread(CreateThreadParams),
    Reply {
        thread: ThreadId,
        body: String,
    },
    Edit {
        comment: CommentId,
        body: String,
    },
    Delete {
        comment: CommentId,
    },
    Resolve {
        thread: ThreadId,
        resolved: bool,
    },
    Submit(SubmitReviewParams),
    Discard,
    /// An AI draft added to the pending review (a pending thread).
    AcceptDraft(AcceptDraftParams),
    DiscardDraft(DraftId),
}

#[cfg(test)]
impl PrWrite {
    /// It makes the user's review comments visible to others.
    pub fn posts(&self) -> bool {
        matches!(self, PrWrite::Submit(_))
    }
}

/// Fixed answers, for tests and screenshots, with a log of the file reads.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct StaticBackend {
    pub overview: Option<Result<PrOverview, PrError>>,
    pub files: Option<PrFiles>,
    pub contents: std::collections::HashMap<(String, pm::PrSide), PrFileContent>,
    pub threads: Option<PrThreads>,
    pub conversation: Option<PrConversation>,
    pub reads: std::cell::RefCell<Vec<PrFileParams>>,
    pub checkout: Option<Result<CheckoutResult, PrError>>,
    pub checkouts: std::cell::Cell<usize>,
    pub update: Option<Result<UpdateResult, PrError>>,
    pub updates: std::cell::Cell<usize>,
    /// Every write, in order.
    pub writes: std::cell::RefCell<Vec<PrWrite>>,
    /// Writes fail with this, while set.
    pub write_error: std::cell::RefCell<Option<PrError>>,
    /// The threads as the writes left them (from `threads` at the first).
    pub live: std::cell::RefCell<Option<Vec<Thread>>>,
    pub ids: std::cell::Cell<u64>,
    /// The AI drafts, as the writes left them, and the head they are
    /// checked against.
    pub drafts: std::cell::RefCell<Vec<arm::AiDraft>>,
    pub head_sha: String,
}

#[cfg(test)]
impl StaticBackend {
    fn ready<T: Send + 'static>(r: Result<T, PrError>) -> PrResult<T> {
        Box::pin(async move { r })
    }

    /// Log `write`, and act on the live threads like a host's pending
    /// review would.
    fn write<T: Send + 'static>(
        &self,
        write: PrWrite,
        act: impl FnOnce(&mut Vec<Thread>, u64) -> Result<T, PrError>,
    ) -> PrResult<T> {
        self.writes.borrow_mut().push(write);
        if let Some(e) = self.write_error.borrow().clone() {
            return Self::ready(Err(e));
        }
        let mut live = self.live.borrow_mut();
        let threads = live.get_or_insert_with(|| {
            self.threads
                .as_ref()
                .map(|t| t.threads.clone())
                .unwrap_or_default()
        });
        self.ids.set(self.ids.get() + 1);
        Self::ready(act(threads, 1000 + self.ids.get()))
    }

    fn pending(id: u64, body: String) -> tm::Comment {
        tm::Comment {
            id: CommentId(id),
            author: tm::Author::User,
            body,
            pending: true,
            created_at: crate::alerts::now_ms(),
            edited_at: None,
        }
    }

    fn live_threads(&self) -> PrThreads {
        let threads = self.live.borrow().clone().unwrap_or_else(|| {
            self.threads
                .as_ref()
                .map(|t| t.threads.clone())
                .unwrap_or_default()
        });
        PrThreads {
            threads,
            truncated: false,
            seq: self.ids.get(),
        }
    }
}

#[cfg(test)]
fn thread_mut(threads: &mut [Thread], id: ThreadId) -> Result<&mut Thread, PrError> {
    threads
        .iter_mut()
        .find(|t| t.id == id)
        .ok_or_else(|| PrError::Other("no such thread".into()))
}

#[cfg(test)]
fn with_comment(threads: &mut [Thread], id: CommentId) -> Result<&mut Thread, PrError> {
    threads
        .iter_mut()
        .find(|t| t.comments.iter().any(|c| c.id == id))
        .ok_or_else(|| PrError::Other("no such comment".into()))
}

#[cfg(test)]
impl PrBackend for StaticBackend {
    fn get(&self, _: &ChangeRef, _: &mut App) -> PrResult<PrOverview> {
        Self::ready(self.overview.clone().unwrap_or(Err(PrError::NotFound)))
    }

    fn files(&self, _: &ChangeRef, _: &mut App) -> PrResult<PrFiles> {
        Self::ready(self.files.clone().ok_or(PrError::NotFound))
    }

    fn file(&self, params: &PrFileParams, _: &mut App) -> PrResult<PrFileContent> {
        self.reads.borrow_mut().push(params.clone());
        Self::ready(Ok(self
            .contents
            .get(&(params.path.clone(), params.side))
            .cloned()
            .unwrap_or(PrFileContent::Missing)))
    }

    fn threads(&self, _: &ChangeRef, _: &mut App) -> PrResult<PrThreads> {
        match &self.threads {
            Some(_) => Self::ready(Ok(self.live_threads())),
            None => Self::ready(Err(PrError::NotFound)),
        }
    }

    fn conversation(&self, _: &ChangeRef, _: &mut App) -> PrResult<PrConversation> {
        Self::ready(self.conversation.clone().ok_or(PrError::NotFound))
    }

    fn checkout(&self, _: &ChangeRef, _: &mut App) -> PrResult<CheckoutResult> {
        self.checkouts.set(self.checkouts.get() + 1);
        Self::ready(
            self.checkout
                .clone()
                .unwrap_or(Err(PrError::Other("no checkout".into()))),
        )
    }

    fn update_worktree(&self, _: &ChangeRef, _: &mut App) -> PrResult<UpdateResult> {
        self.updates.set(self.updates.get() + 1);
        Self::ready(
            self.update
                .clone()
                .unwrap_or(Err(PrError::Other("no update".into()))),
        )
    }

    fn create_thread(&self, params: CreateThreadParams, _: &mut App) -> PrResult<Thread> {
        let p = params.clone();
        self.write(PrWrite::CreateThread(params), move |threads, n| {
            let body = match &p.suggestion {
                Some(s) => format!("{}\n\n```suggestion\n{s}\n```", p.body),
                None => p.body.clone(),
            };
            let t = Thread {
                id: ThreadId(n),
                workspace: tm::change_scope(&p.id),
                backend: tm::Backend::Host,
                diff: None,
                anchor: tm::ThreadAnchor {
                    root: coqo_protocol::methods::workspace::RootId(0),
                    path: p.path.clone(),
                    side: p.side,
                    version: coqo_protocol::methods::git::DiffSide::Rev("head".into()),
                    code: None,
                    resolution: None,
                    lines: p.lines,
                },
                status: tm::ThreadStatus::Open,
                comments: vec![Self::pending(n, body)],
                created_at: crate::alerts::now_ms(),
                updated_at: crate::alerts::now_ms(),
                resolved_at: None,
                seq: n,
                host: Some(tm::HostThread {
                    change: p.id.clone(),
                    id: format!("PRRT_{n}"),
                    outdated: false,
                    resolved_by: None,
                    can_reply: true,
                    can_resolve: true,
                    diff_hunk: None,
                    comments_truncated: false,
                }),
            };
            threads.push(t.clone());
            Ok(t)
        })
    }

    fn reply(
        &self,
        _: &ChangeRef,
        thread: ThreadId,
        body: String,
        _: &mut App,
    ) -> PrResult<Thread> {
        let text = body.clone();
        self.write(PrWrite::Reply { thread, body }, move |threads, n| {
            let t = thread_mut(threads, thread)?;
            t.comments.push(Self::pending(n, text));
            Ok(t.clone())
        })
    }

    fn edit_comment(
        &self,
        _: &ChangeRef,
        comment: CommentId,
        body: String,
        _: &mut App,
    ) -> PrResult<Thread> {
        let text = body.clone();
        self.write(PrWrite::Edit { comment, body }, move |threads, _| {
            let t = with_comment(threads, comment)?;
            if let Some(c) = t.comments.iter_mut().find(|c| c.id == comment) {
                c.body = text;
                c.edited_at = Some(crate::alerts::now_ms());
            }
            Ok(t.clone())
        })
    }

    fn delete_comment(
        &self,
        _: &ChangeRef,
        comment: CommentId,
        _: &mut App,
    ) -> PrResult<Option<Thread>> {
        self.write(PrWrite::Delete { comment }, move |threads, _| {
            let t = with_comment(threads, comment)?;
            t.comments.retain(|c| c.id != comment);
            let left = (!t.comments.is_empty()).then(|| t.clone());
            threads.retain(|t| !t.comments.is_empty());
            Ok(left)
        })
    }

    fn set_resolved(
        &self,
        _: &ChangeRef,
        thread: ThreadId,
        resolved: bool,
        _: &mut App,
    ) -> PrResult<Thread> {
        self.write(PrWrite::Resolve { thread, resolved }, move |threads, _| {
            let t = thread_mut(threads, thread)?;
            t.status = if resolved {
                tm::ThreadStatus::Resolved
            } else {
                tm::ThreadStatus::Open
            };
            Ok(t.clone())
        })
    }

    fn submit_review(&self, params: SubmitReviewParams, _: &mut App) -> PrResult<PrSubmitted> {
        let p = params.clone();
        let r = self.write(PrWrite::Submit(params), move |threads, n| {
            for c in threads.iter_mut().flat_map(|t| t.comments.iter_mut()) {
                c.pending = false;
            }
            Ok(pm::PrReview {
                id: format!("PRR_{n}"),
                author: None,
                state: match p.verdict {
                    pm::PrVerdict::Comment => pm::PrReviewState::Commented,
                    pm::PrVerdict::Approve => pm::PrReviewState::Approved,
                    pm::PrVerdict::RequestChanges => pm::PrReviewState::ChangesRequested,
                },
                body: p.body.unwrap_or_default(),
                submitted_at: Some(crate::alerts::now_ms()),
                url: String::new(),
            })
        });
        let threads = self.live_threads();
        Box::pin(async move {
            Ok(PrSubmitted {
                review: r.await?,
                threads,
            })
        })
    }

    fn drafts(&self, _: &ChangeRef, _: &mut App) -> PrResult<DraftsResult> {
        let head = self.head_sha.clone();
        let drafts = self
            .drafts
            .borrow()
            .iter()
            .cloned()
            .map(|mut d| {
                d.outdated = d.head_sha != head;
                d
            })
            .collect();
        Self::ready(Ok(DraftsResult {
            drafts,
            head_sha: head,
        }))
    }

    fn accept_draft(
        &self,
        id: &ChangeRef,
        params: AcceptDraftParams,
        cx: &mut App,
    ) -> PrResult<AcceptDraftResult> {
        let draft = self
            .drafts
            .borrow()
            .iter()
            .find(|d| d.id == params.draft)
            .cloned();
        let Some(draft) = draft else {
            self.writes.borrow_mut().push(PrWrite::AcceptDraft(params));
            return Self::ready(Err(PrError::Other("no such draft".into())));
        };
        if draft.state == arm::DraftState::Accepted || draft.head_sha != self.head_sha {
            self.writes.borrow_mut().push(PrWrite::AcceptDraft(params));
            return Self::ready(Err(PrError::Other(
                "The draft was made for an older version of this pull request".into(),
            )));
        }
        let (body, suggestion) = match &params.edit {
            Some(e) => (e.body.clone(), e.suggestion.clone()),
            None => (draft.comment_body(), draft.suggestion.clone()),
        };
        let create = CreateThreadParams {
            id: id.clone(),
            path: draft.path.clone(),
            side: draft.side,
            lines: draft.lines,
            body,
            suggestion,
        };
        // Logged as the accept, not as a thread of the user's own.
        let thread = self.create_thread(create, cx);
        let logged = matches!(self.writes.borrow().last(), Some(PrWrite::CreateThread(_)));
        if logged {
            self.writes.borrow_mut().pop();
        }
        self.writes
            .borrow_mut()
            .push(PrWrite::AcceptDraft(params.clone()));
        let failed = self.write_error.borrow().is_some();
        let mut accepted = draft;
        if !failed {
            accepted.state = arm::DraftState::Accepted;
            accepted.thread = Some(ThreadId(1000 + self.ids.get()));
            if let Some(d) = self
                .drafts
                .borrow_mut()
                .iter_mut()
                .find(|d| d.id == accepted.id)
            {
                *d = accepted.clone();
            }
        }
        Box::pin(async move {
            let thread = thread.await?;
            Ok(AcceptDraftResult {
                thread,
                draft: accepted,
            })
        })
    }

    fn discard_draft(&self, _: &ChangeRef, draft: DraftId, _: &mut App) -> PrResult<()> {
        self.writes.borrow_mut().push(PrWrite::DiscardDraft(draft));
        let before = self.drafts.borrow().len();
        self.drafts.borrow_mut().retain(|d| d.id != draft);
        if self.drafts.borrow().len() == before {
            return Self::ready(Err(PrError::Other("no such draft".into())));
        }
        Self::ready(Ok(()))
    }

    fn discard_review(&self, _: &ChangeRef, _: &mut App) -> PrResult<PrThreads> {
        let r = self.write(PrWrite::Discard, |threads, _| {
            for t in threads.iter_mut() {
                t.comments.retain(|c| !c.pending);
            }
            threads.retain(|t| !t.comments.is_empty());
            Ok(())
        });
        let threads = self.live_threads();
        Box::pin(async move { r.await.map(|()| threads) })
    }
}

/// A shared backend.
pub type Backend = Rc<dyn PrBackend>;
