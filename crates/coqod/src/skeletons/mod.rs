// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*`: the skeleton an agent proposes before it writes a change,
//! Coqo's plan mode (PLAN §7.11, ADR 0036, ADR 0064).
//!
//! - **Proposing** ([`SkeletonService::create`], the bridge's
//!   `propose_skeleton`). A skeleton is a map with steps on Coqo's code
//!   graph, with no proposed code (ADR 0064). The draft is checked in full
//!   before anything is stored: its shape and references ([`validate`]),
//!   then against the workspace and the symbol index ([`graph`]), which
//!   also computes the touched symbols' callers and callees, kept with the
//!   revision as `proposedGraph`. Every problem is reported at once with
//!   its JSON path.
//! - **Revisions** ([`store`]). A session has one skeleton; each proposal
//!   is its next revision, every one kept in `coqo.db`. A new proposal
//!   supersedes the open revision (or the approved one). Coqo computes what
//!   changed by id (`delta`) and carries an answer over when its decision
//!   and its step are unchanged. A revision after one sent back must answer
//!   every feedback item it was sent back with (`responses`).
//! - **Waiting.** `skeletons/watch` is how the agent blocks on its
//!   proposal: the revision now, then each change. While a revision is
//!   proposed its session is `needs_input` and the alert engine raises an
//!   `agents.skeleton` alert; each proposal and each outcome is recorded in
//!   the session's transcript.
//! - **Review.** `skeletons/answer` records decisions; `skeletons/feedback`
//!   keeps the user's comments, edits and removals in the revision until
//!   they are sent back or approved with. There is no seen state.
//! - **Ending it.** `skeletons/approve` (gated on open decisions only, then
//!   the hooks: the session's mode, then the result; nothing is written,
//!   the outcome carries the approved record with pending feedback applied
//!   when `withNotes`), `skeletons/sendBack` (always allowed: the pending
//!   items are sent), and abandoning: a revision still proposed when its
//!   session closes is `abandoned`.
//! - **A stopped turn** (#560) stops the agent, not the review: the
//!   revision stays under review and the session waits for it. An outcome
//!   that no tool call of the running turn waits for is kept (`unheard`)
//!   and goes out with the session's next prompt ([`PromptNotes`]); an idle
//!   session gets that prompt at once, a busy one when its turn ends.
//! - **The approved record** (`skeletons/approved`) is the session's latest
//!   approved revision, the MCP resource `coqo://skeletons/approved`.
//!
//! Rows stored by an older Coqo (the code form, ADR 0054) load as
//! revisions without boxes: they can be sent back, not approved.
//!
//! **Access:** a session token may only create and watch skeletons of its
//! own workspace and agent session, and read its own approved one;
//! everything else takes the daemon token.

mod approve;
pub(crate) mod drift;
mod feedback;
pub(crate) mod graph;
pub(crate) mod store;
pub(crate) mod validate;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use coqo_agents::{AgentError, PromptNote, PromptNotes, SessionManager};
use coqo_protocol::methods::agents::{
    AgentState, ContentBlock, SessionId, SessionUpdate, StopReason,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::skeletons::{
    self as skm, AnswerDecisionParams, ApproveSkeletonParams, ApprovedParams, ApprovedResult,
    CreateSkeletonParams, Decision, DecisionAnswer, DriftParams, DriftReport, FeedbackAction,
    FeedbackParams, FeedbackState, GraphChanges, GraphRefresh, MAX_ANSWER, RefreshGraphParams,
    ReviewGaps, SendBackSkeletonParams, Skeleton, SkeletonAuthor, SkeletonChange,
    SkeletonChangeKind, SkeletonChangesParams, SkeletonId, SkeletonList, SkeletonListParams,
    SkeletonOutcome, SkeletonParams, SkeletonProblems, SkeletonState, SkeletonSummary,
    SkeletonVerdict, WatchSkeletonParams,
};
use coqo_protocol::methods::walkthroughs as skm_scope;
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog, Sequenced};
use coqo_storage::Timestamp;
use futures_util::future::BoxFuture;
use futures_util::{StreamExt as _, stream};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

pub use self::approve::Approver;
use self::store::{Store, StoreError};
use crate::change_map::ChangeMaps;
use crate::questions::{InputHold, QuestionService};
use crate::walkthroughs::validate::Problems;
use crate::walkthroughs::{WalkthroughService, slug_id};
use crate::workspace::WorkspaceService;

/// Changes kept for slow subscribers.
const CHANGE_LOG: usize = 64;
/// Revisions buffered for watchers before one falls back to the store.
const WATCH_CHANNEL: usize = 64;
/// Most problems spelled out in the error message (`data` has them all).
const MESSAGE_PROBLEMS: usize = 50;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn storage_error(e: &StoreError) -> ErrorObject {
    ErrorObject::new(codes::STORAGE_ERROR, format!("skeletons store: {e}"))
}

fn unknown(id: &SkeletonId, revision: Option<u32>) -> ErrorObject {
    let what = match revision {
        Some(r) => format!("no skeleton {id} revision {r}"),
        None => format!("no skeleton {id}"),
    };
    ErrorObject::new(codes::UNKNOWN_SKELETON, what)
}

fn closed(s: &Skeleton) -> ErrorObject {
    ErrorObject::new(
        codes::SKELETON_CLOSED,
        format!(
            "skeleton {} revision {} is no longer under review: it is {}",
            s.id,
            s.revision,
            s.state.as_str().replace('_', " ")
        ),
    )
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::invalid_params(message.into())
}

/// The error for a draft with `problems`.
fn rejected(problems: Problems) -> ErrorObject {
    let problems = validate::problems(problems);
    let n = problems.len();
    let mut message = format!(
        "the skeleton was not proposed: {n} problem{}. Fix every one and call propose_skeleton again:",
        if n == 1 { "" } else { "s" }
    );
    for p in problems.iter().take(MESSAGE_PROBLEMS) {
        message.push_str("\n- ");
        message.push_str(&p.to_string());
    }
    if n > MESSAGE_PROBLEMS {
        message.push_str(&format!("\n- … and {} more", n - MESSAGE_PROBLEMS));
    }
    ErrorObject::new(codes::INVALID_SKELETON, message).with_data(SkeletonProblems { problems })
}

/// Why a session waits on `s`, as its state reason.
fn waiting_reason(s: &Skeleton) -> String {
    format!(
        "Waiting for your review of the skeleton \u{201c}{}\u{201d} (revision {})",
        s.title, s.revision
    )
}

/// `text`, trimmed, if it says something; refused above `MAX_ANSWER`.
fn said(text: Option<String>, what: &str) -> Result<Option<String>, ErrorObject> {
    let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if text.as_ref().is_some_and(|t| t.len() > MAX_ANSWER) {
        return Err(invalid(format!(
            "the {what} is longer than {MAX_ANSWER} bytes"
        )));
    }
    Ok(text)
}

/// A daemon-side step that runs when a proposal ends, before its outcome is
/// stored and the agent's tool call returns: approving (#275) switches the
/// session out of the provider's read-only mode here. It may add to the
/// outcome (`mode`). An error leaves the revision proposed and is returned
/// to whoever resolved it.
pub trait ResolveHook: Send + Sync {
    /// Runs for `skeleton` (the revision, still proposed) ending with
    /// `outcome`.
    fn before_resolve<'a>(
        &'a self,
        skeleton: &'a Skeleton,
        outcome: &'a mut SkeletonOutcome,
    ) -> BoxFuture<'a, Result<(), ErrorObject>>;
}

/// A revision under review, for alerts ([`SkeletonService::first_open`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSkeleton {
    /// The skeleton.
    pub id: SkeletonId,
    /// The revision.
    pub revision: u32,
    /// Its title.
    pub title: String,
}

/// The daemon's skeletons.
pub struct SkeletonService {
    store: Mutex<Store>,
    changes: Arc<SeqLog<SkeletonChange>>,
    /// Every change to a revision, as it is now, for watchers.
    revisions: broadcast::Sender<Skeleton>,
    workspaces: Arc<WorkspaceService>,
    /// The code graph, linked once the daemon has built it
    /// ([`SkeletonService::link_graph`]).
    maps: OnceLock<Arc<ChangeMaps>>,
    /// The walkthroughs, for the drift check's step coverage
    /// ([`SkeletonService::link_walkthroughs`]).
    walkthroughs: OnceLock<Weak<WalkthroughService>>,
    /// How long a proposal waits for the symbol index, in milliseconds
    /// ([`graph::INDEX_WAIT`]; shorter in tests).
    index_wait: AtomicU64,
    sessions: Option<SessionManager>,
    questions: Option<Arc<QuestionService>>,
    hooks: Mutex<Vec<Arc<dyn ResolveHook>>>,
    /// Held while a revision ends (its hooks included) or a new one
    /// supersedes it, so two endings cannot both run their hooks.
    ending: tokio::sync::Mutex<()>,
    /// Sessions followed for their turns and a close while they have a
    /// revision under review or an outcome to deliver.
    followed: Mutex<HashSet<SessionId>>,
    /// The agents' tool calls waiting on a revision now (`skeletons/watch`),
    /// by watch.
    waiters: Arc<Mutex<HashMap<u64, Waiter>>>,
    next_waiter: AtomicU64,
    /// Workspaces as last read, for the absolute paths of a prompt note.
    roots: Mutex<HashMap<WorkspaceId, WorkspaceInfo>>,
    /// Held while an outcome is delivered, so two deliveries cannot both
    /// prompt.
    delivering: tokio::sync::Mutex<()>,
    me: Weak<Self>,
}

/// A `skeletons/watch` of an agent session's revision: a tool call
/// waiting for its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Waiter {
    session: SessionId,
    id: SkeletonId,
    revision: u32,
    /// The session's turn when the watch began ([`TurnKey`]).
    turn: TurnKey,
}

/// Which turn a session is in: turns started, and whether the last one
/// still runs. A watch begun in a turn that has ended since waits for
/// nobody: the tool call it served was cancelled with the turn.
type TurnKey = (u64, bool);

/// Unregisters its watch's [`Waiter`] when the watch ends.
struct WaiterGuard {
    waiters: Weak<Mutex<HashMap<u64, Waiter>>>,
    key: u64,
}

impl Drop for WaiterGuard {
    fn drop(&mut self) {
        if let Some(w) = self.waiters.upgrade() {
            lock(&w).remove(&self.key);
        }
    }
}

impl std::fmt::Debug for SkeletonService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkeletonService").finish_non_exhaustive()
    }
}

impl crate::questions::SkeletonPlaces for SkeletonService {
    fn place(
        &self,
        p: &coqo_protocol::methods::questions::SkeletonPlace,
        asking: bool,
    ) -> Result<String, String> {
        let s = self
            .record(&p.skeleton, Some(p.revision))
            .map_err(|e| e.message)?;
        if asking && s.state != SkeletonState::Proposed {
            return Err(format!(
                "revision {} of the skeleton is no longer under review",
                s.revision
            ));
        }
        let t = &p.target;
        let Some(box_id) = t.box_id.as_deref().filter(|_| {
            t.link.is_none() && t.decision.is_none() && t.part.is_none() && t.field.is_none()
        }) else {
            return Err("ask about a box of the skeleton or one of its steps".into());
        };
        let b = s
            .map_box(box_id)
            .ok_or_else(|| format!("the skeleton has no box `{box_id}`"))?;
        let step = match &t.step {
            Some(id) => {
                let (number, step) = b
                    .body
                    .numbered()
                    .into_iter()
                    .find(|(_, st)| st.id == *id)
                    .ok_or_else(|| format!("box `{box_id}` has no step `{id}`"))?;
                Some((number, step.text.clone()))
            }
            None => None,
        };
        Ok(
            coqo_protocol::methods::questions::ThreadPrompt::place_on_skeleton(
                &s.title,
                s.revision,
                &b.qualified(),
                step.as_ref().map(|(n, text)| (n.as_str(), text.as_str())),
            ),
        )
    }
}

impl InputHold for SkeletonService {
    fn waits(&self, session: &SessionId) -> Option<String> {
        self.open_of(session).last().map(waiting_reason)
    }
}

/// What the user did, as the prompt that delivers an outcome no tool call
/// heard says it, in the user's words (#560).
fn user_said(s: &Skeleton) -> String {
    let what = format!(
        "the skeleton \u{201c}{}\u{201d} (revision {})",
        s.title, s.revision
    );
    match s.state {
        SkeletonState::Approved => format!("I approved {what} in Coqo."),
        SkeletonState::ChangesRequested => {
            format!("I sent {what} back with changes requested in Coqo.")
        }
        state => format!("The review of {what} ended: {}.", state.as_str()),
    }
}

/// A session's next prompt tells its agent what it missed of its skeleton
/// (#560): the outcome of a review that ended while no tool call waited for
/// it, as the tool result would have said it, and that a revision is still
/// under review.
impl PromptNotes for SkeletonService {
    fn note(&self, session: &SessionId) -> Option<PromptNote> {
        let unheard = self.unheard_of(session);
        let open = self.open_of(session).pop();
        if unheard.is_empty() && open.is_none() {
            return None;
        }
        let mut parts = Vec::new();
        {
            let roots = lock(&self.roots);
            for s in &unheard {
                parts.push(format!(
                    "[Coqo] The user ended the review of your skeleton while you were not \
                     waiting for it:\n\n{}",
                    coqo_mcp::tools::skeleton::outcome_text(s, roots.get(&s.workspace))
                ));
            }
        }
        if let Some(s) = &open {
            let gaps = s.review_gaps();
            let left = if gaps.is_empty() {
                String::new()
            } else {
                format!(" ({gaps})")
            };
            parts.push(format!(
                "[Coqo] Your skeleton `{id}` revision {rev} \u{201c}{title}\u{201d} is still under \
                 review in Coqo{left}. Do not write that change meanwhile. Answer this message \
                 and end your turn; the review's outcome comes to you once the user ends it.",
                id = s.id,
                rev = s.revision,
                title = s.title,
            ));
        }
        let told: Vec<(SkeletonId, u32)> =
            unheard.iter().map(|s| (s.id.clone(), s.revision)).collect();
        let me = self.me.clone();
        Some(PromptNote {
            text: parts.join("\n\n"),
            sent: Box::new(move || {
                let Some(svc) = me.upgrade() else {
                    return;
                };
                let store = lock(&svc.store);
                for (id, revision) in told {
                    if let Err(e) = store.set_unheard(&id, revision, false) {
                        tracing::warn!(skeleton = %id, revision, error = %e, "cannot mark a skeleton outcome heard");
                    }
                }
            }),
        })
    }
}

impl SkeletonService {
    /// The service over the skeletons in the global database at `db`,
    /// checking drafts against `workspaces`' files and the code graph
    /// ([`Self::link_graph`]), keeping
    /// `sessions` in `needs_input` while a revision waits, and telling
    /// `questions` that it does (so answering a question does not end it).
    pub fn open(
        db: &Path,
        workspaces: Arc<WorkspaceService>,
        sessions: Option<SessionManager>,
        questions: Option<Arc<QuestionService>>,
    ) -> Result<Arc<Self>, StoreError> {
        let store = Store::open(db)?;
        let svc = Arc::new_cyclic(|me| Self {
            store: Mutex::new(store),
            changes: Arc::new(SeqLog::new(CHANGE_LOG)),
            revisions: broadcast::channel(WATCH_CHANNEL).0,
            workspaces,
            maps: OnceLock::new(),
            walkthroughs: OnceLock::new(),
            index_wait: AtomicU64::new(
                u64::try_from(graph::INDEX_WAIT.as_millis()).unwrap_or(u64::MAX),
            ),
            sessions,
            questions,
            hooks: Mutex::default(),
            ending: tokio::sync::Mutex::new(()),
            followed: Mutex::default(),
            waiters: Arc::default(),
            next_waiter: AtomicU64::new(1),
            roots: Mutex::default(),
            delivering: tokio::sync::Mutex::new(()),
            me: me.clone(),
        });
        if let Some(q) = &svc.questions {
            let hold: Weak<dyn InputHold> = Arc::downgrade(&svc) as Weak<dyn InputHold>;
            q.hold_with(hold);
            let places: Weak<dyn crate::questions::SkeletonPlaces> =
                Arc::downgrade(&svc) as Weak<dyn crate::questions::SkeletonPlaces>;
            q.skeletons_with(places);
        }
        if let Some(sessions) = &svc.sessions {
            let notes: Weak<dyn PromptNotes> = Arc::downgrade(&svc) as Weak<dyn PromptNotes>;
            sessions.add_prompt_notes(notes);
        }
        Ok(svc)
    }

    /// Check drafts against `maps` from now on: the symbol index and the
    /// graph computed with it. Proposals before this are refused.
    pub fn link_graph(&self, maps: Arc<ChangeMaps>) {
        let _ = self.maps.set(maps);
    }

    /// Check drift against the walkthroughs of `walkthroughs` from now on
    /// (`skeletons/drift`); they check it at publishing themselves.
    pub fn link_walkthroughs(&self, walkthroughs: &Arc<WalkthroughService>) {
        let _ = self.walkthroughs.set(Arc::downgrade(walkthroughs));
    }

    /// Wait at most `wait` for the symbol index from now on. For tests.
    #[cfg(test)]
    pub(crate) fn set_index_wait(&self, wait: std::time::Duration) {
        self.index_wait.store(
            u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }

    /// Run `hook` whenever a proposal is resolved, before its outcome is
    /// stored and returned to the agent. Hooks run in the order added.
    pub fn on_resolved(&self, hook: Arc<dyn ResolveHook>) {
        lock(&self.hooks).push(hook);
    }

    fn record(&self, id: &SkeletonId, revision: Option<u32>) -> Result<Skeleton, ErrorObject> {
        lock(&self.store)
            .get(id, revision)
            .map_err(|e| storage_error(&e))?
            .ok_or_else(|| unknown(id, revision))
    }

    fn open_of(&self, session: &SessionId) -> Vec<Skeleton> {
        match lock(&self.store).open_of_session(session) {
            Ok(open) => open,
            Err(e) => {
                tracing::warn!(%session, error = %e, "cannot list open skeletons");
                Vec::new()
            }
        }
    }

    /// The revision `session` waits on the user for, if any: its latest one
    /// under review. Cheap, for alerts.
    pub fn first_open(&self, session: &SessionId) -> Option<OpenSkeleton> {
        self.open_of(session).pop().map(|s| OpenSkeleton {
            id: s.id,
            revision: s.revision,
            title: s.title,
        })
    }

    /// Announce `s` changed: on the changes feed and to its watchers.
    fn publish(&self, kind: SkeletonChangeKind, s: &Skeleton) {
        self.changes.publish(SkeletonChange {
            kind,
            summary: s.summary(),
        });
        let _ = self.revisions.send(s.clone());
    }

    /// Tell the proposing session: record `s` in its transcript, then set or
    /// clear `needs_input`.
    fn tell_session(&self, s: &Skeleton, record: bool) {
        let Some(sessions) = &self.sessions else {
            return;
        };
        let session = &s.created_by.session;
        if record && let Err(e) = sessions.record_skeleton(session, s.summary()) {
            tracing::debug!(%session, error = %e, "cannot record a skeleton");
        }
        // A skeleton under review holds the session in `needs_input`; so
        // does an open question. Once neither waits it goes back to work,
        // or is done if its turn has ended meanwhile. A state that is not
        // ours to end (an error, `blocked`, a permission request) is left
        // alone.
        let reason = self.waits(session).or_else(|| {
            self.questions
                .as_ref()
                .and_then(|q| q.waiting_reason_of(session))
        });
        let reported = match reason {
            Some(reason) => sessions
                .report_state(session, AgentState::NeedsInput, Some(reason))
                .map(drop),
            None => match sessions.snapshot(session) {
                Ok(snap) if snap.info.state == AgentState::NeedsInput && !snap.info.closed => {
                    let state = if snap.running {
                        AgentState::Working
                    } else {
                        AgentState::Done
                    };
                    sessions.report_state(session, state, None).map(drop)
                }
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            },
        };
        if let Err(e) = reported {
            tracing::debug!(%session, error = %e, "cannot report the session's state");
        }
    }

    /// The proposing session's provider, mode and the seq of its last update.
    fn session_facts(&self, session: &str) -> SessionFacts {
        let snap = self
            .sessions
            .as_ref()
            .and_then(|s| s.snapshot(&SessionId(session.to_owned())).ok());
        match snap {
            Some(s) => SessionFacts {
                agent: s.info.provider,
                mode: s.modes.map(|m| m.current_mode_id),
                head: Some(s.head),
            },
            None => SessionFacts {
                agent: "agent".to_owned(),
                mode: None,
                head: None,
            },
        }
    }

    /// Follow `session`'s transcript from `since` while it has a revision
    /// under review or an outcome its agent has not heard (#560):
    ///
    /// - a close abandons what is under review;
    /// - a turn that ends cancelled (the user stopped it) keeps it under
    ///   review, and the session waits for the review again (`needs_input`);
    /// - a turn that ends of itself delivers the outcomes nobody heard, as
    ///   the next turn ([`Self::deliver`]).
    fn follow(self: &Arc<Self>, session: SessionId, since: Option<u64>) {
        let Some(sessions) = self.sessions.clone() else {
            return;
        };
        if !lock(&self.followed).insert(session.clone()) {
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut since = since;
            loop {
                let mut events = match sessions.updates(&session, since) {
                    Ok(feed) => feed.events,
                    Err(e) => {
                        tracing::debug!(%session, error = %e.message, "cannot follow a session for its skeleton");
                        break;
                    }
                };
                let mut lagged = false;
                while let Some(event) = events.next().await {
                    let Ok(u) = event else {
                        lagged = true;
                        break;
                    };
                    since = Some(u.seq);
                    let Some(svc) = weak.upgrade() else {
                        return;
                    };
                    match &u.event {
                        SessionUpdate::Closed => {
                            svc.abandon(
                                &session,
                                "The session was closed while the skeleton was under review.",
                            )
                            .await;
                        }
                        SessionUpdate::TurnEnded {
                            stop_reason: StopReason::Error | StopReason::Interrupted,
                            ..
                        } => {}
                        SessionUpdate::TurnEnded { stop_reason, .. } => {
                            // A stopped turn stops the agent, not the
                            // review; nor does a turn about something
                            // else end it: the session waits for it again.
                            if let Some(s) = svc.open_of(&session).pop() {
                                svc.tell_session(&s, false);
                            }
                            if *stop_reason != StopReason::Cancelled {
                                svc.deliver(&session).await;
                            }
                        }
                        _ => {}
                    }
                    if svc.unfollow_if_done(&session) {
                        return;
                    }
                }
                if !lagged {
                    break;
                }
            }
            if let Some(svc) = weak.upgrade() {
                lock(&svc.followed).remove(&session);
            }
        });
    }

    /// Stop following `session` if it has nothing under review and no
    /// outcome to deliver. Returns whether it stopped.
    fn unfollow_if_done(&self, session: &SessionId) -> bool {
        let mut followed = lock(&self.followed);
        if self.open_of(session).is_empty() && self.unheard_of(session).is_empty() {
            followed.remove(session);
            return true;
        }
        false
    }

    /// `session`'s revisions whose outcome its agent has not heard yet.
    fn unheard_of(&self, session: &SessionId) -> Vec<Skeleton> {
        match lock(&self.store).unheard_of_session(session) {
            Ok(unheard) => unheard,
            Err(e) => {
                tracing::warn!(%session, error = %e, "cannot list undelivered skeleton outcomes");
                Vec::new()
            }
        }
    }

    fn set_unheard(&self, s: &Skeleton, unheard: bool) {
        if let Err(e) = lock(&self.store).set_unheard(&s.id, s.revision, unheard) {
            tracing::warn!(skeleton = %s.id, revision = s.revision, error = %e, "cannot mark a skeleton outcome");
        }
    }

    /// Which turn `session` is in now.
    fn turn_of(&self, session: &SessionId) -> Option<TurnKey> {
        let snap = self.sessions.as_ref()?.snapshot(session).ok()?;
        Some((snap.turns, snap.running))
    }

    /// Whether a tool call of `s`'s session's turn now waits on `s`, and so
    /// hears its outcome. A watch from a turn that has ended since does not
    /// count: the user stopped that turn, or its wait ran out.
    fn heard(&self, s: &Skeleton) -> bool {
        if self.sessions.is_none() {
            // No sessions to deliver to (some tests).
            return true;
        }
        let session = &s.created_by.session;
        let now = self.turn_of(session);
        lock(&self.waiters).values().any(|w| {
            &w.session == session && w.id == s.id && w.revision == s.revision && Some(w.turn) == now
        })
    }

    /// An outcome no tool call heard: keep it for the session's next turn
    /// and start that turn now if the session is idle; else the running
    /// turn's end, or the user's next prompt, takes it.
    fn keep_for_next_turn(&self, s: &Skeleton) {
        self.set_unheard(s, true);
        let Some(svc) = self.me.upgrade() else {
            return;
        };
        let session = s.created_by.session.clone();
        let head = self
            .sessions
            .as_ref()
            .and_then(|m| m.snapshot(&session).ok())
            .map(|snap| snap.head);
        svc.follow(session.clone(), head);
        tokio::spawn(async move { svc.deliver(&session).await });
    }

    /// Start `session`'s next turn with the outcomes its agent has not
    /// heard, if it is idle and open. The prompt says what the user did in
    /// a line; the outcomes themselves go with it as its note
    /// ([`PromptNotes`]), out of the transcript.
    async fn deliver(&self, session: &SessionId) {
        let Some(sessions) = &self.sessions else {
            return;
        };
        let _one = self.delivering.lock().await;
        let unheard = self.unheard_of(session);
        if unheard.is_empty() {
            return;
        }
        match sessions.snapshot(session) {
            Ok(snap) if !snap.running && !snap.info.closed => {}
            _ => return,
        }
        for s in &unheard {
            self.remember_workspace(&s.workspace).await;
        }
        let said: Vec<String> = unheard.iter().map(user_said).collect();
        match sessions
            .prompt(session, vec![ContentBlock::text(said.join("\n"))])
            .await
        {
            Ok(_) => tracing::debug!(%session, "skeleton outcome delivered as the next turn"),
            // A turn started meanwhile: its end, or the next prompt, takes it.
            Err(AgentError::Busy(_)) => {}
            Err(e) => {
                tracing::debug!(%session, error = %e, "cannot deliver a skeleton outcome")
            }
        }
    }

    /// Keep `workspace`'s roots for the absolute paths of a prompt note.
    async fn remember_workspace(&self, workspace: &WorkspaceId) {
        if lock(&self.roots).contains_key(workspace) {
            return;
        }
        let info = self
            .workspaces
            .get(WorkspaceParams {
                id: workspace.clone(),
            })
            .await;
        if let Ok(info) = info {
            lock(&self.roots).insert(workspace.clone(), info);
        }
    }

    /// End `session`'s revisions under review as abandoned, saying `why`.
    async fn abandon(&self, session: &SessionId, why: &str) {
        for s in self.open_of(session) {
            let mut o = SkeletonOutcome::new(SkeletonVerdict::Abandoned, Timestamp::now().0);
            o.note = Some(why.to_owned());
            match self.resolve(&s.id, s.revision, o).await {
                Ok(_) => {
                    tracing::debug!(%session, skeleton = %s.id, revision = s.revision, "skeleton abandoned")
                }
                Err(e) => {
                    tracing::debug!(%session, skeleton = %s.id, error = %e.message, "cannot abandon a skeleton")
                }
            }
        }
    }

    // ---- methods ------------------------------------------------------------------

    /// The code graph, once the daemon has linked it.
    fn maps(&self) -> Result<&Arc<ChangeMaps>, ErrorObject> {
        self.maps
            .get()
            .ok_or_else(|| ErrorObject::internal("the code graph is not available yet"))
    }

    /// `skeletons/create`.
    pub async fn create(
        self: &Arc<Self>,
        p: CreateSkeletonParams,
    ) -> Result<Skeleton, ErrorObject> {
        let ws = self
            .workspaces
            .get(WorkspaceParams {
                id: p.workspace.clone(),
            })
            .await?;
        let Some(first) = ws.roots.first() else {
            return Err(invalid("the workspace has no folder roots"));
        };
        let default_root = first.id;
        let session = SessionId(p.session.clone());
        let previous = lock(&self.store)
            .latest_of_session(&session)
            .map_err(|e| storage_error(&e))?;
        // What the revision before was sent back with: answered here.
        let (sent, sent_with) = match &previous {
            Some(prev) if prev.state == SkeletonState::ChangesRequested => (
                prev.outcome
                    .as_ref()
                    .map(|o| o.feedback.clone())
                    .unwrap_or_default(),
                Some(prev.revision),
            ),
            _ => (Vec::new(), None),
        };
        let mut pr = Problems::default();
        let (draft, broken) = validate::parse(&p.skeleton, &mut pr);
        validate::check(&draft, &broken, &sent, sent_with, &mut pr);
        let wait = std::time::Duration::from_millis(self.index_wait.load(Ordering::Relaxed));
        let built = graph::build(
            self.maps()?,
            &ws,
            default_root,
            &draft,
            &broken,
            wait,
            &mut pr,
        )
        .await?;
        let Some(built) = built.filter(|_| pr.is_empty()) else {
            tracing::debug!(session = %p.session, problems = pr.0.len(), "skeleton refused");
            return Err(rejected(pr));
        };
        let SessionFacts { agent, mode, head } = self.session_facts(&p.session);
        let decisions: Vec<Decision> = draft
            .decisions
            .into_iter()
            .map(|d| Decision {
                id: d.id,
                question: d.question,
                options: d.options,
                box_id: Some(d.box_id),
                step: d.step,
                answer: None,
            })
            .collect();
        let now = Timestamp::now().0;
        // Not while a revision of it is ending.
        let ending = self.ending.lock().await;
        let (previous, skeleton) = {
            let store = lock(&self.store);
            let previous = store
                .latest_of_session(&session)
                .map_err(|e| storage_error(&e))?;
            let (id, revision) = match &previous {
                Some(prev) => (prev.id.clone(), prev.revision + 1),
                None => (SkeletonId(slug_id(&draft.title, "skeleton")), 1),
            };
            let mut skeleton = Skeleton {
                id,
                revision,
                workspace: p.workspace.clone(),
                title: draft.title,
                summary: draft.summary,
                boxes: built.boxes,
                links: built.links,
                proposed_graph: Some(built.graph),
                graph: None,
                decisions,
                feedback: Vec::new(),
                responses: draft.responses,
                delta: None,
                warnings: built.warnings,
                state: SkeletonState::Proposed,
                outcome: None,
                created_by: SkeletonAuthor {
                    session: session.clone(),
                    agent,
                },
                session_mode: mode,
                created_at: now,
            };
            if let Some(prev) = &previous {
                skeleton.carry_review(prev);
            }
            // The revision before ends here, unless the user already sent it
            // back (or it ended otherwise).
            let superseded = previous.and_then(|mut prev| {
                match prev.state {
                    SkeletonState::Proposed => {
                        let mut o = SkeletonOutcome::new(SkeletonVerdict::Superseded, now);
                        o.superseded_by = Some(skeleton.revision);
                        prev.outcome = Some(o);
                    }
                    // Approved: the approval stays on record as it was.
                    SkeletonState::Approved => {}
                    _ => return None,
                }
                prev.state = SkeletonState::Superseded;
                Some(prev)
            });
            if let Some(prev) = &superseded {
                store.update(prev).map_err(|e| storage_error(&e))?;
            }
            store.insert(&skeleton).map_err(|e| storage_error(&e))?;
            (superseded, skeleton)
        };
        drop(ending);
        if let Some(prev) = &previous {
            self.publish(SkeletonChangeKind::Resolved, prev);
            if let Some(sessions) = &self.sessions
                && let Err(e) = sessions.record_skeleton(&session, prev.summary())
            {
                tracing::debug!(%session, error = %e, "cannot record a skeleton");
            }
        }
        self.publish(SkeletonChangeKind::Proposed, &skeleton);
        self.tell_session(&skeleton, true);
        self.follow(session, head);
        tracing::debug!(
            skeleton = %skeleton.id,
            revision = skeleton.revision,
            boxes = skeleton.boxes.len(),
            "skeleton proposed"
        );
        Ok(skeleton)
    }

    /// `skeletons/list`.
    pub fn list(&self, p: SkeletonListParams) -> Result<SkeletonList, ErrorObject> {
        let list = lock(&self.store)
            .list(&p.workspace, p.session.as_ref(), p.all_revisions)
            .map_err(|e| storage_error(&e))?;
        Ok(SkeletonList {
            skeletons: list.iter().map(Skeleton::summary).collect(),
        })
    }

    /// `skeletons/get`.
    pub fn get(&self, p: SkeletonParams) -> Result<Skeleton, ErrorObject> {
        self.record(&p.id, p.revision)
    }

    /// `skeletons/approved`: the session's latest approved revision.
    pub fn approved(&self, p: ApprovedParams) -> Result<ApprovedResult, ErrorObject> {
        let session = SessionId(p.session);
        let list = lock(&self.store)
            .list(&p.workspace, Some(&session), true)
            .map_err(|e| storage_error(&e))?;
        Ok(ApprovedResult {
            skeleton: list.into_iter().find(|s| {
                s.outcome
                    .as_ref()
                    .is_some_and(|o| o.verdict == SkeletonVerdict::Approved)
            }),
        })
    }

    /// `session`'s latest approved revision, if it has one.
    pub(crate) fn approved_of(
        &self,
        workspace: &WorkspaceId,
        session: &str,
    ) -> Result<Option<Skeleton>, ErrorObject> {
        self.approved(ApprovedParams {
            workspace: workspace.clone(),
            session: session.to_owned(),
        })
        .map(|r| r.skeleton)
    }

    /// How the code of `scope` compares with `s`, an approved revision
    /// (ADR 0064 §8), with `walk`'s steps for coverage and its notes.
    pub(crate) async fn drift_for(
        &self,
        ws: &WorkspaceInfo,
        s: &Skeleton,
        scope: skm_scope::WalkthroughScope,
        sides: Result<(coqo_git::Side, coqo_git::Side, bool), String>,
        walk: Option<drift::Walk>,
    ) -> DriftReport {
        let unavailable = |why: String| DriftReport {
            skeleton: s.id.clone(),
            revision: s.revision,
            scope: scope.clone(),
            walkthrough: walk.as_ref().map(|w| w.id.clone()),
            computed_at: Timestamp::now().0,
            items: Vec::new(),
            uncovered: Vec::new(),
            sources: Vec::new(),
            unavailable: Some(why),
        };
        let Some(approved) = s.outcome.as_ref().and_then(|o| o.approved.as_deref()) else {
            return unavailable(format!(
                "skeleton {} revision {} has no approved record",
                s.id, s.revision
            ));
        };
        let maps = match self.maps() {
            Ok(m) => m,
            Err(e) => return unavailable(e.message),
        };
        drift::check(
            maps,
            ws,
            drift::Check {
                skeleton: s.id.clone(),
                approved,
                scope: scope.clone(),
                sides,
                walk: walk.clone(),
            },
        )
        .await
    }

    /// `skeletons/drift`: the approved revision against the code now, with
    /// the session's latest walkthrough since the approval.
    pub async fn drift(&self, p: DriftParams) -> Result<DriftReport, ErrorObject> {
        let is_approved = |s: &Skeleton| {
            s.outcome
                .as_ref()
                .is_some_and(|o| o.verdict == SkeletonVerdict::Approved && o.approved.is_some())
        };
        let s = match p.revision {
            Some(r) => {
                let s = self.record(&p.id, Some(r))?;
                if !is_approved(&s) {
                    return Err(invalid(format!(
                        "skeleton {} revision {r} was not approved: drift is checked against an approved revision",
                        p.id
                    )));
                }
                s
            }
            None => {
                let latest = self.record(&p.id, None)?;
                let mut found = None;
                for r in (1..=latest.revision).rev() {
                    let s = self.record(&p.id, Some(r))?;
                    if is_approved(&s) {
                        found = Some(s);
                        break;
                    }
                }
                found.ok_or_else(|| {
                    invalid(format!(
                        "skeleton {} has no approved revision: drift is checked against an approved revision",
                        p.id
                    ))
                })?
            }
        };
        let ws = self
            .workspaces
            .get(WorkspaceParams {
                id: s.workspace.clone(),
            })
            .await?;
        let since = s.outcome.as_ref().map_or(0, |o| o.at);
        let walkthrough = match self.walkthroughs.get().and_then(Weak::upgrade) {
            Some(w) => {
                w.latest_since(&s.workspace, &s.created_by.session, since)
                    .await
            }
            None => None,
        };
        let (scope, sides, walk) = match walkthrough {
            Some(w) => {
                let sides = crate::walkthroughs::scope_sides(&ws, &w.scope).await;
                (
                    w.scope.clone(),
                    sides,
                    Some(crate::walkthroughs::walk_of(&w)),
                )
            }
            None => {
                let root = s
                    .boxes
                    .first()
                    .map(|b| b.file().0)
                    .or_else(|| ws.roots.first().map(|r| r.id))
                    .unwrap_or(coqo_protocol::methods::workspace::RootId(0));
                let scope = skm_scope::WalkthroughScope {
                    kind: skm_scope::ScopeKind::Worktree,
                    root,
                    base: Some("HEAD".to_owned()),
                    head: None,
                    base_commit: None,
                    head_commit: None,
                };
                let sides = Ok((
                    coqo_git::Side::Rev("HEAD".to_owned()),
                    coqo_git::Side::Worktree,
                    true,
                ));
                (scope, sides, None)
            }
        };
        Ok(self.drift_for(&ws, &s, scope, sides, walk).await)
    }

    /// Change revision `id`/`revision` under review with `change`, store it
    /// and announce it.
    fn review(
        &self,
        id: &SkeletonId,
        revision: u32,
        change: impl FnOnce(&mut Skeleton) -> Result<(), ErrorObject>,
    ) -> Result<Skeleton, ErrorObject> {
        let s = {
            let store = lock(&self.store);
            let mut s = store
                .get(id, Some(revision))
                .map_err(|e| storage_error(&e))?
                .ok_or_else(|| unknown(id, Some(revision)))?;
            if !s.state.is_open() {
                return Err(closed(&s));
            }
            change(&mut s)?;
            store.update(&s).map_err(|e| storage_error(&e))?;
            s
        };
        self.publish(SkeletonChangeKind::Reviewed, &s);
        Ok(s)
    }

    /// `skeletons/refreshGraph` (ADR 0064 §3): the revision's graph computed
    /// again and compared with the one shown; with `apply`, stored as its
    /// `graph`. Only a revision under review: an approved one recorded the
    /// graph the user saw.
    pub async fn refresh_graph(&self, p: RefreshGraphParams) -> Result<GraphRefresh, ErrorObject> {
        let s = self.record(&p.id, Some(p.revision))?;
        if !s.state.is_open() {
            return Err(closed(&s));
        }
        let ws = self
            .workspaces
            .get(WorkspaceParams {
                id: s.workspace.clone(),
            })
            .await?;
        let shown = s.shown_graph().cloned().unwrap_or_default();
        let fresh = graph::refresh(self.maps()?, &ws, &s.boxes, &s.links, &shown).await?;
        let changes = GraphChanges::between(&shown, &fresh);
        if !p.apply {
            return Ok(GraphRefresh {
                changes,
                skeleton: None,
            });
        }
        let stored = self.review(&p.id, p.revision, |s| {
            s.graph = Some(fresh);
            Ok(())
        })?;
        Ok(GraphRefresh {
            changes,
            skeleton: Some(Box::new(stored)),
        })
    }

    /// `skeletons/feedback`: add, change or discard one of the user's items
    /// on a revision under review.
    pub async fn feedback(&self, p: FeedbackParams) -> Result<Skeleton, ErrorObject> {
        let s = self.record(&p.id, Some(p.revision))?;
        if !s.state.is_open() {
            return Err(closed(&s));
        }
        // An edit of a link's end is checked as the agent's links are.
        if let (Some(action @ FeedbackAction::Edit { .. }), Some(target)) =
            (&p.action, feedback::target_of(&p, &s))
            && let Some(link) = &target.link
        {
            let ws = self
                .workspaces
                .get(WorkspaceParams {
                    id: s.workspace.clone(),
                })
                .await?;
            let text = action.text().unwrap_or_default();
            graph::resolve_end(self.maps()?, &ws, &s.boxes, text)
                .await
                .map_err(|m| invalid(format!("link `{link}` cannot end at {m}")))?;
        }
        let next = self.next_feedback_id(&s)?;
        let (id, revision) = (p.id.clone(), p.revision);
        self.review(&id, revision, |s| {
            feedback::apply_op(s, p, &next, Timestamp::now().0)
        })
    }

    /// The next feedback item id of `s`'s skeleton: `f<n>`, past every
    /// revision's.
    fn next_feedback_id(&self, s: &Skeleton) -> Result<String, ErrorObject> {
        let store = lock(&self.store);
        let mut most = 0u32;
        for r in 1..=s.revision {
            if let Some(rev) = store.get(&s.id, Some(r)).map_err(|e| storage_error(&e))? {
                for f in &rev.feedback {
                    if let Some(n) = f.id.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                        most = most.max(n);
                    }
                }
            }
        }
        Ok(format!("f{}", most + 1))
    }

    /// `skeletons/approve`: the gate (open decisions; pending feedback only
    /// with `withNotes`), then the hooks (the session's mode), then the
    /// outcome with the approved record. Nothing is written.
    pub async fn approve(&self, p: ApproveSkeletonParams) -> Result<Skeleton, ErrorObject> {
        let mut o = SkeletonOutcome::new(SkeletonVerdict::Approved, Timestamp::now().0);
        o.note = said(p.note, "note")?;
        o.mode = p.mode;
        let s = self.record(&p.id, Some(p.revision))?;
        let pending = s.pending_feedback().count();
        if pending > 0 && !p.with_notes {
            return Err(invalid(format!(
                "skeleton {} revision {} has {pending} feedback item{} not sent yet: approve `withNotes` to take {} along, or discard {}",
                s.id,
                s.revision,
                if pending == 1 { "" } else { "s" },
                if pending == 1 { "it" } else { "them" },
                if pending == 1 { "it" } else { "them" },
            )));
        }
        // Link edits: their new ends, resolved now.
        let mut ends = HashMap::new();
        for f in s.pending_feedback() {
            if let (FeedbackAction::Edit { text }, Some(_)) = (&f.action, &f.target.link) {
                let ws = self
                    .workspaces
                    .get(WorkspaceParams {
                        id: s.workspace.clone(),
                    })
                    .await?;
                let end = graph::resolve_end(self.maps()?, &ws, &s.boxes, text)
                    .await
                    .map_err(|m| {
                        invalid(format!("feedback `{}`: the link cannot end at {m}", f.id))
                    })?;
                ends.insert(f.id.clone(), end);
            }
        }
        let (record, applied) = feedback::approved_record(&s, &ends);
        o.feedback = applied;
        o.approved = Some(Box::new(record));
        self.resolve(&p.id, p.revision, o).await
    }

    /// `skeletons/sendBack`: always allowed; the pending feedback goes with
    /// it.
    pub async fn send_back(&self, p: SendBackSkeletonParams) -> Result<Skeleton, ErrorObject> {
        let mut o = SkeletonOutcome::new(SkeletonVerdict::ChangesRequested, Timestamp::now().0);
        o.note = said(p.note, "note")?;
        self.resolve(&p.id, p.revision, o).await
    }

    /// `skeletons/answer`.
    pub fn answer(&self, p: AnswerDecisionParams) -> Result<SkeletonSummary, ErrorObject> {
        self.review(&p.id, p.revision, |s| {
            let ids: Vec<String> = s.decisions.iter().map(|d| d.id.clone()).collect();
            let Some(d) = s.decisions.iter_mut().find(|d| d.id == p.decision) else {
                return Err(invalid(format!(
                    "skeleton {} has no decision `{}` (its decisions: {})",
                    p.id,
                    p.decision,
                    ids.join(", ")
                )));
            };
            let text = p
                .text
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty());
            if text.as_ref().is_some_and(|t| t.len() > MAX_ANSWER) {
                return Err(invalid(format!(
                    "the answer is longer than {MAX_ANSWER} bytes"
                )));
            }
            if let Some(option) = &p.option
                && !d.options.contains(option)
            {
                return Err(invalid(format!(
                    "decision `{}` has no option `{option}` (its options: {})",
                    d.id,
                    d.options.join(", ")
                )));
            }
            // Neither an option nor words clears the answer (#610).
            d.answer = (p.option.is_some() || text.is_some()).then(|| DecisionAnswer {
                option: p.option,
                text,
                at: Timestamp::now().0,
            });
            Ok(())
        })
        .map(|s| s.summary())
    }

    /// How a proposal ends: approved, sent back or abandoned (a superseded
    /// revision ends in [`Self::create`]). Approving needs every decision
    /// answered ([`codes::SKELETON_NOT_REVIEWED`]) and boxes (a row of an
    /// older Coqo has none). Every [`ResolveHook`] runs first, in order, and
    /// may refuse; then the outcome is stored (sending back marks the
    /// pending feedback `sent`, approving marks it `applied`), the session
    /// told and the agent's wait ends with it.
    pub async fn resolve(
        &self,
        id: &SkeletonId,
        revision: u32,
        mut outcome: SkeletonOutcome,
    ) -> Result<Skeleton, ErrorObject> {
        if outcome.verdict == SkeletonVerdict::Superseded {
            return Err(invalid(
                "a revision is superseded by the agent's next proposal, not resolved as such",
            ));
        }
        let ending = self.ending.lock().await;
        let s = self.record(id, Some(revision))?;
        if !s.state.is_open() {
            return Err(closed(&s));
        }
        if outcome.verdict == SkeletonVerdict::Approved {
            check_reviewed(&s)?;
        }
        let hooks: Vec<_> = lock(&self.hooks).clone();
        for hook in hooks {
            hook.before_resolve(&s, &mut outcome).await?;
        }
        let s = {
            let store = lock(&self.store);
            let mut s = store
                .get(id, Some(revision))
                .map_err(|e| storage_error(&e))?
                .ok_or_else(|| unknown(id, Some(revision)))?;
            if !s.state.is_open() {
                return Err(closed(&s));
            }
            if outcome.verdict == SkeletonVerdict::Approved {
                check_reviewed(&s)?;
            }
            let to = match outcome.verdict {
                SkeletonVerdict::Approved => Some(FeedbackState::Applied),
                SkeletonVerdict::ChangesRequested => Some(FeedbackState::Sent),
                _ => None,
            };
            if let Some(to) = to {
                for f in &mut s.feedback {
                    if f.state == FeedbackState::Pending {
                        f.state = to;
                    }
                }
                if outcome.verdict == SkeletonVerdict::ChangesRequested {
                    outcome.feedback = s
                        .feedback
                        .iter()
                        .filter(|f| f.state == FeedbackState::Sent)
                        .cloned()
                        .collect();
                }
            }
            s.state = outcome.verdict.state();
            s.outcome = Some(outcome);
            store.update(&s).map_err(|e| storage_error(&e))?;
            s
        };
        // Before the watchers hear it and let go: does a tool call of the
        // running turn wait for it? An abandoned revision's session is gone.
        let unheard = matches!(
            s.state,
            SkeletonState::Approved | SkeletonState::ChangesRequested
        ) && !self.heard(&s);
        drop(ending);
        self.publish(SkeletonChangeKind::Resolved, &s);
        self.tell_session(&s, true);
        if unheard {
            self.keep_for_next_turn(&s);
        }
        tracing::debug!(skeleton = %s.id, revision = s.revision, state = s.state.as_str(), unheard, "skeleton resolved");
        Ok(s)
    }

    /// The `skeletons/watch` feed: the revision now, then each change to
    /// it. While it lasts, the agent's tool call that follows it counts as
    /// waiting for the outcome, for as long as the turn it began in runs.
    pub async fn watch(
        self: &Arc<Self>,
        p: WatchSkeletonParams,
    ) -> Result<EventFeed<Skeleton>, ErrorObject> {
        let rx = self.revisions.subscribe();
        let now = self.record(&p.id, p.revision)?;
        if now.created_by.session.0 != p.session || now.workspace != p.workspace {
            // Not this session's: as if it did not exist.
            return Err(unknown(&p.id, p.revision));
        }
        let (id, revision) = (now.id.clone(), now.revision);
        let session = now.created_by.session.clone();
        let guard = if now.state.is_open() {
            let key = self.next_waiter.fetch_add(1, Ordering::Relaxed);
            let turn = self.turn_of(&session).unwrap_or_default();
            lock(&self.waiters).insert(
                key,
                Waiter {
                    session,
                    id: id.clone(),
                    revision,
                    turn,
                },
            );
            Some(WaiterGuard {
                waiters: Arc::downgrade(&self.waiters),
                key,
            })
        } else {
            // The review ended before: the agent hears it now.
            self.set_unheard(&now, false);
            None
        };
        let weak = Arc::downgrade(self);
        let state = (rx, now.clone(), weak, guard);
        let live = stream::unfold(state, move |(mut rx, mut last, weak, guard)| {
            let id = id.clone();
            async move {
                loop {
                    match rx.recv().await {
                        Ok(s) if s.id == id && s.revision == revision && s != last => {
                            last = s.clone();
                            return Some((Ok(s), (rx, last, weak, guard)));
                        }
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => {
                            let svc = weak.upgrade()?;
                            if let Ok(s) = svc.record(&id, Some(revision))
                                && s != last
                            {
                                last = s.clone();
                                return Some((Ok(s), (rx, last, weak, guard)));
                            }
                        }
                        Err(RecvError::Closed) => return None,
                    }
                }
            }
        });
        let events = stream::once(std::future::ready(Ok(now)))
            .chain(live)
            .enumerate()
            .map(|(n, e)| {
                e.map(|event| Sequenced {
                    seq: n as u64 + 1,
                    event,
                })
            })
            .boxed();
        Ok(EventFeed { head: 0, events })
    }

    /// The `skeletons/changes` feed, live.
    pub fn changes(
        &self,
        p: SkeletonChangesParams,
    ) -> Result<EventFeed<SkeletonChange>, ErrorObject> {
        let feed = self.changes.subscribe(None)?;
        let Some(workspace) = p.workspace else {
            return Ok(feed);
        };
        Ok(EventFeed {
            head: feed.head,
            events: feed
                .events
                .filter(move |e| {
                    std::future::ready(
                        e.as_ref()
                            .map_or(true, |s| s.event.summary.workspace == workspace),
                    )
                })
                .boxed(),
        })
    }
}

/// What [`SkeletonService::create`] needs of the proposing session.
struct SessionFacts {
    agent: String,
    mode: Option<String>,
    /// The seq of its last update, to follow it from.
    head: Option<u64>,
}

fn check_reviewed(s: &Skeleton) -> Result<(), ErrorObject> {
    if s.boxes.is_empty() {
        return Err(invalid(format!(
            "skeleton {} revision {} has no boxes (it is from an older Coqo): send it back for a new revision",
            s.id, s.revision
        )));
    }
    let gaps: ReviewGaps = s.review_gaps();
    if gaps.is_empty() {
        return Ok(());
    }
    Err(ErrorObject::new(
        codes::SKELETON_NOT_REVIEWED,
        format!(
            "skeleton {} revision {} cannot be approved yet: {gaps}",
            s.id, s.revision
        ),
    )
    .with_data(gaps))
}

/// Register `skeletons/*` on `router`.
pub fn register(router: Router, svc: Arc<SkeletonService>) -> Router {
    let list = Arc::clone(&svc);
    let get = Arc::clone(&svc);
    let answer = Arc::clone(&svc);
    let create = Arc::clone(&svc);
    let feedback = Arc::clone(&svc);
    let approved = Arc::clone(&svc);
    let approve = Arc::clone(&svc);
    let drift = Arc::clone(&svc);
    let refresh = Arc::clone(&svc);
    let send_back = Arc::clone(&svc);
    let watch = Arc::clone(&svc);
    let changes = Arc::clone(&svc);
    let router = router
        .method_with::<skm::List, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(list.list(p))
        })
        .method_with::<skm::Get, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(get.get(p))
        })
        .method_with::<skm::Approved, _, _>(
            Access::check(|scope, p: &ApprovedParams| {
                scope.require_workspace(&p.workspace.0)?;
                scope.require_session(&p.session)
            }),
            move |_ctx, p| std::future::ready(approved.approved(p)),
        )
        .method_with::<skm::Answer, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(answer.answer(p))
        })
        .method_with::<skm::Feedback, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&feedback);
            async move { s.feedback(p).await }
        })
        .method_with::<skm::Approve, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&approve);
            async move { s.approve(p).await }
        })
        .method_with::<skm::Drift, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&drift);
            async move { s.drift(p).await }
        })
        .method_with::<skm::RefreshGraph, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&refresh);
            async move { s.refresh_graph(p).await }
        })
        .method_with::<skm::SendBack, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&send_back);
            async move { s.send_back(p).await }
        })
        .method_with::<skm::Create, _, _>(
            Access::check(|scope, p: &CreateSkeletonParams| {
                scope.require_workspace(&p.workspace.0)?;
                scope.require_session(&p.session)
            }),
            move |_ctx, p| {
                let s = Arc::clone(&create);
                async move { s.create(p).await }
            },
        )
        .topic_with::<skm::Watch, _, _>(
            Access::check(|scope, p: &WatchSkeletonParams| {
                scope.require_workspace(&p.workspace.0)?;
                scope.require_session(&p.session)
            }),
            move |_ctx, p, _since| {
                let s = Arc::clone(&watch);
                async move { s.watch(p).await }
            },
        )
        .topic_with::<skm::Changes, _, _>(Access::daemon(), move |_ctx, p, _since| {
            std::future::ready(changes.changes(p))
        });
    #[cfg(test)]
    let router = router.method_with::<test_hook::TestResolve, _, _>(
        Access::daemon(),
        move |_ctx, p: test_hook::TestResolveParams| {
            let s = Arc::clone(&svc);
            async move { s.resolve(&p.id, p.revision, p.outcome).await }
        },
    );
    #[cfg(not(test))]
    drop(svc);
    router
}

/// The resolve hook for tests: `skeletons/testResolve`.
#[cfg(test)]
pub(crate) mod test_hook {
    use serde::{Deserialize, Serialize};

    use super::*;

    /// Params of [`TestResolve`].
    #[derive(Clone, Debug, Serialize, Deserialize)]
    pub(crate) struct TestResolveParams {
        pub id: SkeletonId,
        pub revision: u32,
        pub outcome: SkeletonOutcome,
    }

    /// `skeletons/testResolve`: what approving and sending back (#275) will
    /// do, minus their side effects. Test builds only.
    #[derive(Debug)]
    pub(crate) enum TestResolve {}
    impl coqo_protocol::Method for TestResolve {
        const NAME: &'static str = "skeletons/testResolve";
        type Params = TestResolveParams;
        type Result = Skeleton;
    }
}
