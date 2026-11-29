// SPDX-License-Identifier: Apache-2.0

//! Where a thread lives besides Coqo's store: the [`ThreadBackend`] seam.
//!
//! Every thread is kept in `coqo.db` whatever its backend, so the diff view,
//! the pending review and restarts work the same for all. A backend mirrors
//! what the user does to a thread somewhere else, after the store has it:
//!
//! - [`LocalBackend`] (`local`): nowhere else. A local thread is a review
//!   of an agent's change; `review/send` delivers the pending review to the
//!   agent and the agent replies with `reply_to_review` (#95).
//! - [`HostBackend`](super::host::HostBackend) (`host`, #257): a change
//!   request's review threads on its code host (a GitHub pull request's).
//!   The host is the record, so a write goes **to the host first** and the
//!   store takes what it answered, with its ids; there is nothing left to
//!   mirror. The mapping onto `GitHost` (and GitHub) is in [`super::host`]:
//!   `side` `old`/`new` → `LEFT`/`RIGHT`, `lines` → `startLine`/`line`, a
//!   file thread → `subjectType: FILE`, every comment into the user's
//!   pending review, resolve and reopen at once, outdated → an orphaned
//!   anchor, others' comments as
//!   [`Author::Host`](coqo_protocol::methods::threads::Author).

use coqo_protocol::ErrorObject;
use coqo_protocol::methods::threads::{Backend, Comment, CommentId, Thread};
use futures_util::future::BoxFuture;

/// A change to mirror, after the store has it.
#[derive(Clone, Copy, Debug)]
pub enum Mirror<'a> {
    /// A thread was started (with its first comment).
    Created(&'a Thread),
    /// A comment was added to a thread.
    Commented(&'a Thread, &'a Comment),
    /// One of the user's comments was edited.
    Edited(&'a Thread, &'a Comment),
    /// One of the user's comments was deleted; `None` when the thread went
    /// with it.
    Deleted(Option<&'a Thread>, CommentId),
    /// A thread was resolved or reopened.
    Status(&'a Thread),
    /// These pending comments of the user's were sent to an agent session
    /// (`review/send`, #95): they are not pending any more.
    Sent(&'a Thread, &'a [CommentId]),
}

/// Where threads of one [`Backend`] are mirrored. See the module docs.
pub trait ThreadBackend: Send + Sync + std::fmt::Debug {
    /// Which backend it is.
    fn kind(&self) -> Backend;

    /// Mirror `change`. An error is reported to the caller; the store keeps
    /// the change (a remote failure must not lose the user's comment).
    fn mirror(&self, change: Mirror<'_>) -> BoxFuture<'static, Result<(), ErrorObject>>;
}

/// Threads kept in Coqo only.
#[derive(Debug, Default)]
pub struct LocalBackend;

impl ThreadBackend for LocalBackend {
    fn kind(&self) -> Backend {
        Backend::Local
    }

    fn mirror(&self, _: Mirror<'_>) -> BoxFuture<'static, Result<(), ErrorObject>> {
        Box::pin(std::future::ready(Ok(())))
    }
}
