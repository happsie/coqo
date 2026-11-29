// SPDX-License-Identifier: Apache-2.0

//! Where the PR view reads a change request from: [`PrBackend`], over the
//! daemon's `prs/*` routes ([`DaemonBackend`]), or fixed data in tests and
//! screenshots ([`StaticBackend`]).

use std::rc::Rc;

use coqo_protocol::ErrorObject;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::pr_worktree::{
    self as pw, CheckoutParams, CheckoutReason, CheckoutResult, UpdateResult, WorktreeBusy,
};
use coqo_protocol::methods::prs::{
    self as pm, ChangeRef, PrConversation, PrFileContent, PrFileParams, PrFiles, PrOverview,
    PrParams, PrThreads, RateLimited,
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
}

#[cfg(test)]
impl StaticBackend {
    fn ready<T: Send + 'static>(r: Result<T, PrError>) -> PrResult<T> {
        Box::pin(async move { r })
    }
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
        Self::ready(self.threads.clone().ok_or(PrError::NotFound))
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
}

/// A shared backend.
pub type Backend = Rc<dyn PrBackend>;
