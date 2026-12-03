// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*`: the skeleton an agent proposes before it writes a change,
//! Coqo's plan mode (PLAN §7.11, issue #274, ADR 0036).
//!
//! - **Proposing** ([`SkeletonService::create`], the bridge's
//!   `propose_skeleton`). The draft is checked in full before anything is
//!   stored: its shape and references ([`validate`]), every shape path
//!   inside the workspace with its target there (or not, for `add` and a
//!   move's destination), and every flow anchor against its file as it is
//!   now. Every problem is reported at once with its JSON path. Then the
//!   flow anchors (and each step's line) are pinned with `coqo-anchors`
//!   (ADR 0013) and the revision is stored.
//! - **Revisions** ([`store`]). A session has one skeleton; each proposal
//!   is its next revision, every one kept in `coqo.db`. A new proposal
//!   supersedes the open revision (or the approved one). An element that
//!   is unchanged stays seen in the next revision, with the answers to the
//!   decisions on it; a changed one is to be seen and answered again
//!   ([`Skeleton::carry_review`]).
//! - **Waiting.** `skeletons/watch` is how the agent blocks on its
//!   proposal: the revision now, then each change. While a revision is
//!   proposed its session is `needs_input` and the alert engine raises an
//!   `agents.skeleton` alert; each proposal and each outcome is recorded in
//!   the session's transcript.
//! - **Review state.** `skeletons/markSeen` (`skeletons/unmarkSeen`
//!   clears marks by hand) and `skeletons/answer` record
//!   what the user has seen and decided. [`SkeletonService::resolve`] is how
//!   a proposal ends: approving refuses while a decision is unanswered or
//!   an element unseen, and awaits every [`ResolveHook`] (the mode switch
//!   of the [`Approver`], #275) before the outcome is stored and the
//!   agent's tool call returns.
//! - **The user's edits** (`skeletons/edit`, #275) are the revision's
//!   draft of its steps, kept in `coqo.db` beside the proposal.
//!   `skeletons/get` applies it; the outcome's `edits` are its diffs.
//! - **Ending it.** `skeletons/approve` (the gate, then the hook: the
//!   session's mode, then the result), `skeletons/sendBack` (always
//!   allowed), and abandoning: a revision still proposed when its session
//!   closes is `abandoned`. None of them writes a file: a skeleton is text
//!   only (#753), and the agent builds the code from the approved one.
//! - **A stopped turn** (#560) stops the agent, not the review: the
//!   revision stays under review and the session waits for it. An outcome
//!   that no tool call of the running turn waits for is kept (`unheard`)
//!   and goes out with the session's next prompt ([`PromptNotes`]); an idle
//!   session gets that prompt at once, a busy one when its turn ends.
//!
//! **Access:** a session token may only create and watch skeletons of its
//! own workspace and agent session; everything else takes the daemon token.

mod approve;
pub(crate) mod store;
pub(crate) mod validate;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use coqo_agents::{AgentError, PromptNote, PromptNotes, SessionManager};
use coqo_protocol::methods::agents::{
    AcceptanceCriterion, AgentState, ContentBlock, SessionId, SessionUpdate, StopReason,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::skeletons::{
    self as skm, AnswerDecisionParams, ApproveSkeletonParams, CreateSkeletonParams, Decision,
    DecisionAnswer, EditSkeletonParams, Element, ElementKind, Flow, FlowStep, MAX_ANSWER,
    MAX_DETAIL, MAX_FLOW_STEPS, MAX_LINE, MAX_SHAPE_STEPS, MarkSeenParams, ReviewGaps,
    SendBackSkeletonParams, Shape, ShapeChange, ShapeStep, Skeleton, SkeletonAnchor,
    SkeletonAuthor, SkeletonChange, SkeletonChangeKind, SkeletonChangesParams, SkeletonComment,
    SkeletonDraft, SkeletonEdit, SkeletonId, SkeletonList, SkeletonListParams, SkeletonOutcome,
    SkeletonParams, SkeletonProblems, SkeletonReview, SkeletonState, SkeletonSummary,
    SkeletonVerdict, StepEdit, WatchSkeletonParams,
};
use coqo_protocol::methods::walkthroughs::AnchorDraft;
use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog, Sequenced};
use coqo_storage::Timestamp;
use futures_util::future::BoxFuture;
use futures_util::{StreamExt as _, stream};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

pub use self::approve::Approver;
use self::store::{Store, StoreError};
use self::validate::Broken;
use crate::buffers::BufferService;
use crate::questions::anchoring::{self, Job, Text};
use crate::questions::{InputHold, QuestionService};
use crate::walkthroughs::validate::{Problems, check_lines, index, key};
use crate::walkthroughs::{current_text, file_problem, locate, root_name, slug_id};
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

/// The user's edit of one element of a revision under review: its steps,
/// as `skeletons/edit` made them. A revision's draft is the list of these,
/// stored beside the proposal. (A draft stored while skeletons had stubs,
/// before #753, may name a `stub`; it is ignored.)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct DraftEdit {
    /// The element (id).
    pub element: String,
    /// A flow's steps, their `after` pinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<FlowStep>>,
    /// A shape's steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape_steps: Option<Vec<ShapeStep>>,
}

/// `s` with `draft` applied: what the user is looking at, and what is
/// approved.
fn apply_draft(s: &mut Skeleton, draft: &[DraftEdit]) {
    for d in draft {
        let Some(e) = s.elements.iter_mut().find(|e| e.id == d.element) else {
            continue;
        };
        if let (Some(steps), Some(shape)) = (&d.shape_steps, e.shape.as_mut()) {
            shape.steps = steps.clone();
        }
        if let (Some(steps), Some(flow)) = (&d.steps, e.flow.as_mut()) {
            flow.steps = steps.clone();
        }
    }
}

/// A step's text and its detail, indented under it, as edits are diffed.
fn step_line(text: &str, at: Option<u32>, detail: Option<&str>) -> String {
    let mut out = match at {
        Some(line) => format!("{text} (after line {line})\n"),
        None => format!("{text}\n"),
    };
    for l in detail.unwrap_or_default().lines() {
        out.push_str("    ");
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// A flow's steps one per line, as their edits are diffed.
fn step_lines(steps: &[FlowStep]) -> String {
    steps
        .iter()
        .map(|st| {
            step_line(
                &st.text,
                Some(st.after.anchor.range.start.line + 1),
                st.detail.as_deref(),
            )
        })
        .collect()
}

/// A shape's steps one per line, as their edits are diffed.
fn shape_step_lines(steps: &[ShapeStep]) -> String {
    steps
        .iter()
        .map(|st| step_line(&st.text, None, st.detail.as_deref()))
        .collect()
}

/// The step ids of every element of `s` but element `i`: step ids are
/// unique across the skeleton.
fn other_step_ids(s: &Skeleton, i: usize) -> HashSet<&str> {
    s.elements
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .flat_map(|(_, e)| {
            let flow = e
                .flow
                .iter()
                .flat_map(|f| f.steps.iter().map(|st| st.id.as_str()));
            let shape = e
                .shape
                .iter()
                .flat_map(|sh| sh.steps.iter().map(|st| st.id.as_str()));
            flow.chain(shape)
        })
        .collect()
}

/// The ids `edits` keep, checked: well formed, not another element's, each
/// once.
fn taken_step_ids(
    others: &HashSet<&str>,
    edits: &[StepEdit],
) -> Result<HashSet<String>, ErrorObject> {
    let mut taken = HashSet::new();
    for e in edits {
        if let Some(id) = &e.id {
            if !validate::valid_id(id) {
                return Err(invalid(format!(
                    "`{id}` is not a valid step id: use 1 to 32 letters, digits, `.`, `_` or `-`"
                )));
            }
            if others.contains(id.as_str()) || !taken.insert(id.clone()) {
                return Err(invalid(format!(
                    "step id `{id}` is taken; give each step its own"
                )));
            }
        }
    }
    Ok(taken)
}

/// A new step's id: `u1`, `u2`, … the first free one.
fn fresh_step_id(others: &HashSet<&str>, taken: &mut HashSet<String>, fresh: &mut u32) -> String {
    loop {
        *fresh += 1;
        let id = format!("u{fresh}");
        if !others.contains(id.as_str()) && !taken.contains(&id) {
            taken.insert(id.clone());
            return id;
        }
    }
}

/// An edited step's text and detail, checked: one line, a detail of at
/// most [`MAX_DETAIL`] bytes (empty is none).
fn step_words(e: &StepEdit) -> Result<(String, Option<String>), ErrorObject> {
    let text = e.text.trim().to_owned();
    if text.is_empty() || text.contains('\n') || text.chars().count() > MAX_LINE {
        return Err(invalid(format!(
            "a step is one line of 1 to {MAX_LINE} characters"
        )));
    }
    let detail = e
        .detail
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_owned);
    if detail.as_ref().is_some_and(|d| d.len() > MAX_DETAIL) {
        return Err(invalid(format!(
            "a step's detail is at most {MAX_DETAIL} bytes"
        )));
    }
    Ok((text, detail))
}

/// The steps of shape element `i` of `s` as the user edited them in
/// `edits`, checked. A shape's steps have no lines.
fn edited_shape_steps(
    s: &Skeleton,
    i: usize,
    proposed: &Shape,
    edits: Vec<StepEdit>,
) -> Result<Vec<ShapeStep>, ErrorObject> {
    if edits.is_empty() || edits.len() > MAX_SHAPE_STEPS {
        return Err(invalid(format!(
            "a file has 1 to {MAX_SHAPE_STEPS} steps; to drop the element, say so in a comment"
        )));
    }
    if edits.iter().any(|e| e.after_line.is_some()) {
        return Err(invalid(format!(
            "{} is a file the change {}s: its steps have no lines",
            proposed.path,
            proposed.change.as_str()
        )));
    }
    let others = other_step_ids(s, i);
    let mut taken = taken_step_ids(&others, &edits)?;
    let mut fresh = 0u32;
    edits
        .into_iter()
        .map(|e| {
            let (text, detail) = step_words(&e)?;
            let id = match e.id {
                Some(id) => id,
                None => fresh_step_id(&others, &mut taken, &mut fresh),
            };
            Ok(ShapeStep { id, text, detail })
        })
        .collect()
}

/// The user's edits of `s` (as proposed) in `draft`, as unified diffs
/// against the proposal, in element order.
fn edits_of(s: &Skeleton, draft: &[DraftEdit]) -> Vec<SkeletonEdit> {
    let diff = |old: &str, new: &str, a: &str, b: &str| {
        similar::TextDiff::from_lines(old, new)
            .unified_diff()
            .context_radius(3)
            .header(a, b)
            .to_string()
    };
    s.elements
        .iter()
        .filter_map(|e| {
            let d = draft.iter().find(|d| d.element == e.id)?;
            let text = match (&e.shape, &e.flow, &d.shape_steps, &d.steps) {
                (Some(shape), _, Some(steps), _) => diff(
                    &shape_step_lines(&shape.steps),
                    &shape_step_lines(steps),
                    &format!("a/{} steps", e.id),
                    &format!("b/{} steps", e.id),
                ),
                (_, Some(flow), _, Some(steps)) => diff(
                    &step_lines(&flow.steps),
                    &step_lines(steps),
                    &format!("a/{} steps", e.id),
                    &format!("b/{} steps", e.id),
                ),
                _ => return None,
            };
            (!text.is_empty()).then(|| SkeletonEdit {
                element: e.id.clone(),
                diff: text,
            })
        })
        .collect()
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
    /// Runs for `skeleton` (the revision, still proposed, with the user's
    /// draft edits applied: what is approved) ending with `outcome`.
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
    buffers: Arc<BufferService>,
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
        for s in &unheard {
            parts.push(format!(
                "[Coqo] The user ended the review of your skeleton while you were not waiting \
                 for it:\n\n{}",
                coqo_mcp::tools::skeleton::outcome_text(s)
            ));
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

/// A shape's target or a flow's file, located.
type FileKey = (RootId, String);

impl SkeletonService {
    /// The service over the skeletons in the global database at `db`,
    /// checking drafts against `workspaces`' files and `buffers`, keeping
    /// `sessions` in `needs_input` while a revision waits, and telling
    /// `questions` that it does (so answering a question does not end it).
    pub fn open(
        db: &Path,
        workspaces: Arc<WorkspaceService>,
        buffers: Arc<BufferService>,
        sessions: Option<SessionManager>,
        questions: Option<Arc<QuestionService>>,
    ) -> Result<Arc<Self>, StoreError> {
        let store = Store::open(db)?;
        let svc = Arc::new_cyclic(|me| Self {
            store: Mutex::new(store),
            changes: Arc::new(SeqLog::new(CHANGE_LOG)),
            revisions: broadcast::channel(WATCH_CHANNEL).0,
            workspaces,
            buffers,
            sessions,
            questions,
            hooks: Mutex::default(),
            ending: tokio::sync::Mutex::new(()),
            followed: Mutex::default(),
            waiters: Arc::default(),
            next_waiter: AtomicU64::new(1),
            delivering: tokio::sync::Mutex::new(()),
            me: me.clone(),
        });
        if let Some(q) = &svc.questions {
            let hold: Weak<dyn InputHold> = Arc::downgrade(&svc) as Weak<dyn InputHold>;
            q.hold_with(hold);
        }
        if let Some(sessions) = &svc.sessions {
            let notes: Weak<dyn PromptNotes> = Arc::downgrade(&svc) as Weak<dyn PromptNotes>;
            sessions.add_prompt_notes(notes);
        }
        Ok(svc)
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

    /// `s`'s draft: the user's edits, if any.
    fn draft_of(&self, s: &Skeleton) -> Result<Vec<DraftEdit>, ErrorObject> {
        Ok(lock(&self.store)
            .draft(&s.id, s.revision)
            .map_err(|e| storage_error(&e))?
            .unwrap_or_default())
    }

    /// `s` with its draft applied.
    fn drafted(&self, mut s: Skeleton) -> Result<Skeleton, ErrorObject> {
        let draft = self.draft_of(&s)?;
        apply_draft(&mut s, &draft);
        Ok(s)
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

    /// The proposing session's acceptance criteria, provider, mode and the
    /// seq of its last update.
    fn session_facts(&self, session: &str) -> SessionFacts {
        let snap = self
            .sessions
            .as_ref()
            .and_then(|s| s.snapshot(&SessionId(session.to_owned())).ok());
        match snap {
            Some(s) => SessionFacts {
                criteria: s.info.criteria,
                agent: s.info.provider,
                mode: s.modes.map(|m| m.current_mode_id),
                head: Some(s.head),
            },
            None => SessionFacts {
                criteria: Vec::new(),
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

    async fn text_of(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
        path: &str,
    ) -> Result<Text, ErrorObject> {
        current_text(&self.workspaces, &self.buffers, workspace, root, path).await
    }

    // ---- checking a draft against the workspace ---------------------------------

    /// Check every shape element's file and make its stored shape; `None`
    /// for elements that are not shapes or did not check out.
    async fn shapes(
        &self,
        ws: &WorkspaceInfo,
        draft: &SkeletonDraft,
        broken: &Broken,
        default_root: RootId,
        pr: &mut Problems,
    ) -> Vec<Option<Shape>> {
        let mut out = vec![None; draft.elements.len()];
        // Which elements add, remove or move each file (only one may), and
        // which modify it.
        let mut owners: BTreeMap<FileKey, Vec<(usize, ShapeChange, &'static str)>> =
            BTreeMap::new();
        for (i, e) in draft.elements.iter().enumerate() {
            let Some(s) = e.shape.as_ref() else {
                continue;
            };
            if e.kind != ElementKind::Shape || broken.shape.contains(&i) || s.path.is_empty() {
                continue;
            }
            let at = key(&index("elements", i), "shape");
            let (root, path) = match self.inside(ws, &s.path, s.root, default_root) {
                Ok(file) => file,
                Err((field, message)) => {
                    pr.add(key(&at, field), message);
                    continue;
                }
            };
            let from = match (&s.moved_from, s.change) {
                (Some(from), ShapeChange::Move) => match self.inside(ws, from, Some(root), root) {
                    Ok((_, from)) => Some(from),
                    Err((_, message)) => {
                        pr.add(key(&at, "moved_from"), message);
                        continue;
                    }
                },
                _ => None,
            };
            owners
                .entry((root, path.clone()))
                .or_default()
                .push((i, s.change, "path"));
            if let Some(from) = &from {
                owners
                    .entry((root, from.clone()))
                    .or_default()
                    .push((i, s.change, "moved_from"));
            }
            // The target exists, or must not.
            let exists = self.exists(ws, root, &path).await;
            let mut ok = true;
            match s.change {
                ShapeChange::Add | ShapeChange::Move => match exists {
                    Ok(true) => {
                        ok = false;
                        let hint = if s.change == ShapeChange::Add {
                            "say what changes in it with a `flow` element"
                        } else {
                            "move it somewhere free"
                        };
                        pr.add(
                            key(&at, "path"),
                            format!("{path} already exists in {}; {hint}", root_name(ws, root)),
                        );
                    }
                    Ok(false) => {}
                    Err(message) => {
                        ok = false;
                        pr.add(key(&at, "path"), message);
                    }
                },
                ShapeChange::Modify | ShapeChange::Remove => match exists {
                    Ok(true) => {}
                    Ok(false) => {
                        ok = false;
                        pr.add(
                            key(&at, "path"),
                            format!(
                                "there is no file {path} in {}; check the path",
                                root_name(ws, root)
                            ),
                        );
                    }
                    Err(message) => {
                        ok = false;
                        pr.add(key(&at, "path"), message);
                    }
                },
            }
            if let Some(from) = &from {
                match self.exists(ws, root, from).await {
                    Ok(true) => {}
                    Ok(false) => {
                        ok = false;
                        pr.add(
                            key(&at, "moved_from"),
                            format!(
                                "there is no file {from} in {}; check the path",
                                root_name(ws, root)
                            ),
                        );
                    }
                    Err(message) => {
                        ok = false;
                        pr.add(key(&at, "moved_from"), message);
                    }
                }
            }
            if ok {
                out[i] = Some(Shape {
                    root,
                    path,
                    change: s.change,
                    moved_from: from,
                    steps: s
                        .steps
                        .iter()
                        .map(|st| ShapeStep {
                            id: st.id.clone(),
                            text: st.text.clone(),
                            detail: st.detail.clone(),
                        })
                        .collect(),
                });
            }
        }
        // A file is added, removed or moved by one element only.
        for ((_, path), users) in &owners {
            let Some(&(first, change, _)) =
                users.iter().find(|(_, c, _)| *c != ShapeChange::Modify)
            else {
                continue;
            };
            for &(j, other, field) in users.iter().filter(|(j, ..)| *j != first) {
                pr.add(
                    key(&key(&index("elements", j), "shape"), field),
                    format!(
                        "{path} is also changed by elements[{first}] (`{}`; this one `{}`); a file is added, removed or moved by one element only",
                        change.as_str(),
                        other.as_str()
                    ),
                );
                out[j] = None;
            }
        }
        out
    }

    /// Where a draft's path is, checked to be inside the workspace even when
    /// it does not exist yet.
    fn inside(
        &self,
        ws: &WorkspaceInfo,
        path: &str,
        root: Option<RootId>,
        default: RootId,
    ) -> Result<FileKey, (&'static str, String)> {
        let (root, rel) = locate(ws, path, root, default)?;
        let outside = || {
            (
                "path",
                format!(
                    "{path} is outside the workspace; use a path inside {}",
                    root_name(ws, root)
                ),
            )
        };
        if rel.is_empty()
            || Path::new(&rel)
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(outside());
        }
        let Some(base) = ws.roots.iter().find(|r| r.id == root) else {
            return Err(outside());
        };
        let base = PathBuf::from(&base.path);
        let canonical_base = std::fs::canonicalize(&base).unwrap_or_else(|_| base.clone());
        // The nearest part of it that exists must resolve inside the root:
        // a symlinked folder must not lead out.
        let mut existing = base.join(&rel);
        while !existing.exists() {
            match existing.parent() {
                Some(parent) => existing = parent.to_path_buf(),
                None => break,
            }
        }
        match std::fs::canonicalize(&existing) {
            Ok(real) if real.starts_with(&canonical_base) => Ok((root, rel)),
            _ => Err(outside()),
        }
    }

    /// Whether `path` is a file, or why it cannot be used.
    async fn exists(&self, ws: &WorkspaceInfo, root: RootId, path: &str) -> Result<bool, String> {
        match self
            .workspaces
            .resolve_file(ws.id.clone(), root, path.to_owned())
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if e.code == codes::NOT_FOUND => Ok(false),
            Err(e) => Err(file_problem(ws, root, path, &e)),
        }
    }

    /// Check every flow element's anchor against its file and pin it and
    /// its steps there.
    async fn flows(
        &self,
        ws: &WorkspaceInfo,
        draft: &SkeletonDraft,
        broken: &Broken,
        default_root: RootId,
        shapes: &[Option<Shape>],
        pr: &mut Problems,
    ) -> Vec<Option<Flow>> {
        let mut out = vec![None; draft.elements.len()];
        // Files a shape takes away.
        let gone: HashMap<FileKey, usize> = shapes
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i, s.as_ref()?)))
            .filter_map(|(i, s)| match s.change {
                ShapeChange::Remove => Some(((s.root, s.path.clone()), i)),
                ShapeChange::Move => Some(((s.root, s.moved_from.clone()?), i)),
                _ => None,
            })
            .collect();
        let mut by_file: BTreeMap<FileKey, Vec<usize>> = BTreeMap::new();
        for (i, e) in draft.elements.iter().enumerate() {
            let Some(f) = e.flow.as_ref() else {
                continue;
            };
            if e.kind != ElementKind::Flow || broken.flow.contains(&i) || f.anchor.path.is_empty() {
                continue;
            }
            let at = key(&key(&index("elements", i), "flow"), "anchor");
            match locate(ws, &f.anchor.path, f.anchor.root, default_root) {
                Ok(file) => {
                    if let Some(&j) = gone.get(&file) {
                        pr.add(
                            key(&at, "path"),
                            format!(
                                "{} is removed or moved away by elements[{j}]; anchor the logic where it will live",
                                file.1
                            ),
                        );
                        continue;
                    }
                    by_file.entry(file).or_default().push(i);
                }
                Err((field, message)) => pr.add(key(&at, field), message),
            }
        }
        for ((root, path), members) in by_file {
            let at = |i: usize, field: &str| {
                key(&key(&key(&index("elements", i), "flow"), "anchor"), field)
            };
            let text = match self.text_of(&ws.id, root, &path).await {
                Ok(text) => text,
                Err(e) => {
                    let message = file_problem(ws, root, &path, &e);
                    for &i in &members {
                        pr.add(at(i, "path"), message.clone());
                    }
                    continue;
                }
            };
            // Per element: its anchor's lines, then one line per step.
            let mut ranges = Vec::new();
            let mut ok = Vec::new();
            for &i in &members {
                let f = draft.elements[i].flow.as_ref().expect("a flow");
                let a = AnchorDraft {
                    path: f.anchor.path.clone(),
                    root: f.anchor.root,
                    start_line: f.anchor.start_line,
                    end_line: f.anchor.end_line,
                    text: f.anchor.text.clone(),
                };
                match check_lines(&text.text, &a, &path) {
                    Ok(lines) => {
                        ranges.push(lines);
                        for line in validate::step_lines(f) {
                            let l = line as usize - 1;
                            ranges.push(l..=l);
                        }
                        ok.push(i);
                    }
                    Err((field, message)) => pr.add(
                        at(i, field),
                        message.replace("the step explains", "the logic goes into"),
                    ),
                }
            }
            if ok.is_empty() || !pr.is_empty() {
                // Nothing will be stored; do not anchor for nothing.
                continue;
            }
            let file = path.clone();
            let made =
                tokio::task::spawn_blocking(move || anchoring::make(&file, &text, &ranges)).await;
            let made = match made {
                Ok(Ok(made)) => made,
                Ok(Err(e)) => {
                    for i in ok {
                        pr.add(at(i, "start_line"), format!("{path}: {e}"));
                    }
                    continue;
                }
                Err(e) => {
                    pr.add("", format!("anchoring failed: {e}"));
                    continue;
                }
            };
            let mut made = made.into_iter().map(|(a, _)| SkeletonAnchor {
                anchor: anchoring::code_anchor(root, &a),
                resolution: None,
            });
            for i in ok {
                let f = draft.elements[i].flow.as_ref().expect("a flow");
                let Some(anchor) = made.next() else {
                    break;
                };
                let steps = f
                    .steps
                    .iter()
                    .zip(made.by_ref())
                    .map(|(s, after)| FlowStep {
                        id: s.id.clone(),
                        text: s.text.clone(),
                        detail: s.detail.clone(),
                        after,
                    })
                    .collect();
                out[i] = Some(Flow { anchor, steps });
            }
        }
        out
    }

    // ---- methods ------------------------------------------------------------------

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
        let mut pr = Problems::default();
        let (draft, broken) = validate::parse(&p.skeleton, &mut pr);
        let SessionFacts {
            criteria,
            agent,
            mode,
            head,
        } = self.session_facts(&p.session);
        validate::check(&draft, &broken, &criteria, &mut pr);
        let shapes = self
            .shapes(&ws, &draft, &broken, default_root, &mut pr)
            .await;
        let flows = self
            .flows(&ws, &draft, &broken, default_root, &shapes, &mut pr)
            .await;
        if !pr.is_empty() {
            tracing::debug!(session = %p.session, problems = pr.0.len(), "skeleton refused");
            return Err(rejected(pr));
        }

        let elements: Vec<Element> = draft
            .elements
            .into_iter()
            .zip(shapes.into_iter().zip(flows))
            .map(|(e, (shape, flow))| Element {
                id: e.id,
                role: e.role,
                kind: e.kind,
                shape,
                flow,
            })
            .collect();
        let decisions: Vec<Decision> = draft
            .decisions
            .into_iter()
            .map(|d| Decision {
                id: d.id,
                question: d.question,
                options: d.options,
                element_refs: d.element_refs,
                answer: None,
            })
            .collect();
        let session = SessionId(p.session.clone());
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
                criteria_refs: draft.criteria_refs,
                elements,
                decisions,
                state: SkeletonState::Proposed,
                review: SkeletonReview::default(),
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
            elements = skeleton.elements.len(),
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

    /// `skeletons/get`: flow anchors resolved against the files as they are
    /// now, one read and parse per file.
    pub async fn get(&self, p: SkeletonParams) -> Result<Skeleton, ErrorObject> {
        let s = self.record(&p.id, p.revision)?;
        let mut s = self.drafted(s)?;
        // (element, step or None for the flow's own anchor), by file.
        let mut by_file: BTreeMap<FileKey, Vec<(usize, Option<usize>)>> = BTreeMap::new();
        for (i, e) in s.elements.iter().enumerate() {
            let Some(f) = &e.flow else {
                continue;
            };
            let file = (f.anchor.anchor.root, f.anchor.anchor.path.clone());
            let members = by_file.entry(file).or_default();
            members.push((i, None));
            members.extend((0..f.steps.len()).map(|k| (i, Some(k))));
        }
        fn slot(s: &mut Skeleton, i: usize, k: Option<usize>) -> Option<&mut SkeletonAnchor> {
            let f = s.elements[i].flow.as_mut()?;
            match k {
                None => Some(&mut f.anchor),
                Some(k) => f.steps.get_mut(k).map(|step| &mut step.after),
            }
        }
        for ((root, path), members) in by_file {
            let jobs: Vec<Job> = members
                .iter()
                .filter_map(|&(i, k)| slot(&mut s, i, k).map(|a| a.anchor.clone()))
                .map(|a| Job {
                    original: anchoring::from_wire(&a),
                    current: None,
                    tracked: None,
                })
                .collect();
            let resolutions = match self.text_of(&s.workspace, root, &path).await {
                Ok(text) => {
                    let file = path.clone();
                    let n = jobs.len();
                    tokio::task::spawn_blocking(move || anchoring::resolve(&file, &text, &jobs))
                        .await
                        .map(|outcomes| outcomes.into_iter().map(|o| o.resolution).collect())
                        .unwrap_or_else(|_| vec![anchoring::orphaned(); n])
                }
                Err(e) => {
                    tracing::debug!(skeleton = %s.id, %path, error = %e.message, "anchored file unreadable");
                    vec![anchoring::orphaned(); jobs.len()]
                }
            };
            for (&(i, k), r) in members.iter().zip(resolutions) {
                if let Some(a) = slot(&mut s, i, k) {
                    a.resolution = Some(r);
                }
            }
        }
        Ok(s)
    }

    /// Change revision `id`/`revision` under review with `change`, store it
    /// and announce it.
    fn review(
        &self,
        id: &SkeletonId,
        revision: u32,
        change: impl FnOnce(&mut Skeleton) -> Result<(), ErrorObject>,
    ) -> Result<SkeletonSummary, ErrorObject> {
        self.review_draft(id, revision, |s, _| change(s))
    }

    /// [`Self::review`], changing the revision's draft too.
    fn review_draft(
        &self,
        id: &SkeletonId,
        revision: u32,
        change: impl FnOnce(&mut Skeleton, &mut Vec<DraftEdit>) -> Result<(), ErrorObject>,
    ) -> Result<SkeletonSummary, ErrorObject> {
        let s = {
            let store = lock(&self.store);
            let mut s = store
                .get(id, Some(revision))
                .map_err(|e| storage_error(&e))?
                .ok_or_else(|| unknown(id, Some(revision)))?;
            if !s.state.is_open() {
                return Err(closed(&s));
            }
            let mut draft: Vec<DraftEdit> = store
                .draft(id, revision)
                .map_err(|e| storage_error(&e))?
                .unwrap_or_default();
            let before = draft.clone();
            change(&mut s, &mut draft)?;
            if draft == before {
                store.update(&s).map_err(|e| storage_error(&e))?;
            } else {
                let kept = (!draft.is_empty()).then_some(&draft);
                store
                    .update_with_draft(&s, kept)
                    .map_err(|e| storage_error(&e))?;
            }
            s
        };
        self.publish(SkeletonChangeKind::Reviewed, &s);
        Ok(s.summary())
    }

    /// `skeletons/edit`: the user's edit of one element, kept as the
    /// revision's draft. It marks the element seen.
    pub async fn edit(&self, p: EditSkeletonParams) -> Result<Skeleton, ErrorObject> {
        let s = self.record(&p.id, Some(p.revision))?;
        if !s.state.is_open() {
            return Err(closed(&s));
        }
        let current = self.drafted(s.clone())?;
        let Some(i) = s.elements.iter().position(|e| e.id == p.element) else {
            let ids: Vec<&str> = s.elements.iter().map(|e| e.id.as_str()).collect();
            return Err(invalid(format!(
                "skeleton {} has no element `{}` (its elements: {})",
                s.id,
                p.element,
                ids.join(", ")
            )));
        };
        let proposed = &s.elements[i];
        let edit = match (p.steps, &proposed.shape, &proposed.flow) {
            (None, ..) => None,
            (Some(steps), Some(shape), _) => {
                let steps = edited_shape_steps(&current, i, shape, steps)?;
                (steps != shape.steps).then(|| DraftEdit {
                    element: p.element.clone(),
                    steps: None,
                    shape_steps: Some(steps),
                })
            }
            (Some(steps), None, Some(flow)) => {
                let Some(now) = &current.elements[i].flow else {
                    return Err(invalid(format!("element `{}` has no flow", p.element)));
                };
                let steps = self.edited_steps(&current, i, flow, now, steps).await?;
                (steps != flow.steps).then(|| DraftEdit {
                    element: p.element.clone(),
                    steps: Some(steps),
                    shape_steps: None,
                })
            }
            (Some(_), None, None) => {
                return Err(invalid(format!("element `{}` has no steps", p.element)));
            }
        };
        let element = p.element.clone();
        self.review_draft(&p.id, p.revision, move |s, draft| {
            draft.retain(|d| d.element != element);
            if let Some(edit) = edit {
                draft.push(edit);
            }
            let edited: Vec<String> = s
                .elements
                .iter()
                .map(|e| &e.id)
                .filter(|id| draft.iter().any(|d| &d.element == *id))
                .cloned()
                .collect();
            s.review.edited = edited;
            // Editing an element is engaging with it: it is seen.
            let seen: Vec<String> = s
                .elements
                .iter()
                .map(|e| &e.id)
                .filter(|id| s.review.seen.contains(id) || **id == element)
                .cloned()
                .collect();
            s.review.seen = seen;
            Ok(())
        })?;
        self.get(SkeletonParams {
            id: p.id,
            revision: Some(p.revision),
        })
        .await
    }

    /// The steps of flow element `i` of `s` (the draft applied) as the user
    /// edited them in `edits`, checked and pinned. `proposed` is the flow as
    /// the agent sent it, `now` as the draft has it.
    async fn edited_steps(
        &self,
        s: &Skeleton,
        i: usize,
        proposed: &Flow,
        now: &Flow,
        edits: Vec<StepEdit>,
    ) -> Result<Vec<FlowStep>, ErrorObject> {
        if edits.is_empty() || edits.len() > MAX_FLOW_STEPS {
            return Err(invalid(format!(
                "a flow has 1 to {MAX_FLOW_STEPS} steps; delete the element in a comment instead"
            )));
        }
        let others = other_step_ids(s, i);
        let mut taken = taken_step_ids(&others, &edits)?;
        let known = |id: &str| -> Option<&FlowStep> {
            now.steps
                .iter()
                .chain(&proposed.steps)
                .find(|st| st.id == id)
        };
        // Lines to pin, of the file as it is now.
        let anchor = &proposed.anchor.anchor;
        let lines: Vec<u32> = edits.iter().filter_map(|e| e.after_line).collect();
        let mut pinned: HashMap<u32, SkeletonAnchor> = HashMap::new();
        if !lines.is_empty() {
            let text = self
                .text_of(&s.workspace, anchor.root, &anchor.path)
                .await?;
            let path = anchor.path.clone();
            let job = Job {
                original: anchoring::from_wire(anchor),
                current: None,
                tracked: None,
            };
            let (range, text) = tokio::task::spawn_blocking(move || {
                let r = anchoring::resolve(&path, &text, &[job]);
                (r.into_iter().next().and_then(|o| o.resolution.range), text)
            })
            .await
            .map_err(|e| ErrorObject::internal(format!("anchoring failed: {e}")))?;
            let Some(range) = range else {
                return Err(invalid(format!(
                    "the code element `{}` goes into is no longer in {}; send the skeleton back instead",
                    s.elements[i].id, anchor.path
                )));
            };
            // 1-based; the span ends at the start of the line after it.
            let first = range.start.line + 1;
            let last = if range.end.col == 0 && range.end.line > range.start.line {
                range.end.line
            } else {
                range.end.line + 1
            };
            if let Some(&bad) = lines.iter().find(|l| !(first..=last).contains(*l)) {
                return Err(invalid(format!(
                    "line {bad} is outside the code the logic goes into (lines {first} to {last} of {})",
                    anchor.path
                )));
            }
            let ranges: Vec<_> = lines
                .iter()
                .map(|&l| (l - 1) as usize..=(l - 1) as usize)
                .collect();
            let path = anchor.path.clone();
            let made = tokio::task::spawn_blocking(move || anchoring::make(&path, &text, &ranges))
                .await
                .map_err(|e| ErrorObject::internal(format!("anchoring failed: {e}")))?
                .map_err(|e| invalid(format!("{}: {e}", anchor.path)))?;
            for (&line, (a, _)) in lines.iter().zip(made) {
                pinned.insert(
                    line,
                    SkeletonAnchor {
                        anchor: anchoring::code_anchor(anchor.root, &a),
                        resolution: None,
                    },
                );
            }
        }
        let mut out: Vec<FlowStep> = Vec::with_capacity(edits.len());
        let mut fresh = 0u32;
        for e in edits {
            let (text, detail) = step_words(&e)?;
            let id = match e.id {
                Some(id) => id,
                None => fresh_step_id(&others, &mut taken, &mut fresh),
            };
            let after = match e.after_line {
                Some(line) => pinned[&line].clone(),
                None => match known(&id) {
                    Some(st) => st.after.clone(),
                    None => match out.last() {
                        Some(prev) => prev.after.clone(),
                        None => proposed.steps[0].after.clone(),
                    },
                },
            };
            let mut after = after;
            after.resolution = None;
            out.push(FlowStep {
                id,
                text,
                detail,
                after,
            });
        }
        Ok(out)
    }

    /// `skeletons/approve`: the gate, then the hook (the session's mode),
    /// then the outcome stored and returned to the agent. Nothing is
    /// written.
    pub async fn approve(&self, p: ApproveSkeletonParams) -> Result<Skeleton, ErrorObject> {
        let mut o = SkeletonOutcome::new(SkeletonVerdict::Approved, Timestamp::now().0);
        o.note = said(p.note, "note")?;
        o.mode = p.mode;
        self.resolve(&p.id, p.revision, o).await
    }

    /// `skeletons/sendBack`: always allowed; nothing is written.
    pub async fn send_back(&self, p: SendBackSkeletonParams) -> Result<Skeleton, ErrorObject> {
        let s = self.record(&p.id, Some(p.revision))?;
        let mut comments = Vec::with_capacity(p.comments.len());
        for c in p.comments {
            let Some(text) = said(Some(c.text), "comment")? else {
                return Err(invalid("a comment says something"));
            };
            let element =
                match &c.element {
                    Some(id) => Some(s.elements.iter().find(|e| &e.id == id).ok_or_else(|| {
                        invalid(format!("skeleton {} has no element `{id}`", s.id))
                    })?),
                    None => None,
                };
            if let Some(step) = &c.step {
                let in_flow = |e: &Element| {
                    e.flow
                        .as_ref()
                        .is_some_and(|f| f.steps.iter().any(|st| &st.id == step))
                        || e.shape
                            .as_ref()
                            .is_some_and(|sh| sh.steps.iter().any(|st| &st.id == step))
                };
                let found = match element {
                    Some(e) => in_flow(e),
                    None => s.elements.iter().any(in_flow),
                };
                if !found {
                    return Err(invalid(format!(
                        "skeleton {} has no step `{step}` there",
                        s.id
                    )));
                }
            }
            if let Some(l) = &c.lines {
                if l.start > l.end {
                    return Err(invalid("a comment's lines start before they end"));
                }
                // A file's steps are text, with no lines to point at (#753).
                if let Some(e) = element
                    && e.shape.is_some()
                {
                    return Err(invalid(format!(
                        "`{}` is a file: its steps have no lines; comment on a step",
                        e.id
                    )));
                }
            }
            comments.push(SkeletonComment { text, ..c });
        }
        let mut o = SkeletonOutcome::new(SkeletonVerdict::ChangesRequested, Timestamp::now().0);
        o.note = said(p.note, "note")?;
        o.comments = comments;
        self.resolve(&p.id, p.revision, o).await
    }

    /// `skeletons/markSeen`.
    pub fn mark_seen(&self, p: MarkSeenParams) -> Result<SkeletonSummary, ErrorObject> {
        self.review(&p.id, p.revision, |s| {
            let ids: Vec<&str> = s.elements.iter().map(|e| e.id.as_str()).collect();
            if let Some(bad) = p.elements.iter().find(|e| !ids.contains(&e.as_str())) {
                return Err(invalid(format!(
                    "skeleton {} has no element `{bad}` (its elements: {})",
                    s.id,
                    ids.join(", ")
                )));
            }
            let seen: Vec<String> = s
                .elements
                .iter()
                .map(|e| &e.id)
                .filter(|id| s.review.seen.contains(id) || p.elements.contains(id))
                .cloned()
                .collect();
            s.review.seen = seen;
            Ok(())
        })
    }

    /// `skeletons/unmarkSeen` (#752): the user cleared seen marks by hand.
    pub fn unmark_seen(&self, p: MarkSeenParams) -> Result<SkeletonSummary, ErrorObject> {
        self.review(&p.id, p.revision, |s| {
            let ids: Vec<&str> = s.elements.iter().map(|e| e.id.as_str()).collect();
            if let Some(bad) = p.elements.iter().find(|e| !ids.contains(&e.as_str())) {
                return Err(invalid(format!(
                    "skeleton {} has no element `{bad}` (its elements: {})",
                    s.id,
                    ids.join(", ")
                )));
            }
            s.review.seen.retain(|id| !p.elements.contains(id));
            Ok(())
        })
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
    }

    /// How a proposal ends: approved, sent back or abandoned (#275 calls
    /// this; a superseded revision ends in [`Self::create`]). Approving
    /// needs every decision answered and every element seen
    /// ([`codes::SKELETON_NOT_REVIEWED`]). Every [`ResolveHook`] runs first,
    /// in order, and may refuse; then the outcome is stored, the session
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
        // What the user edited goes with the outcome: part of what is
        // approved, or what the next revision takes on.
        let draft = self.draft_of(&s)?;
        if outcome.edits.is_empty() {
            outcome.edits = edits_of(&s, &draft);
        }
        let mut drafted = s.clone();
        apply_draft(&mut drafted, &draft);
        let hooks: Vec<_> = lock(&self.hooks).clone();
        for hook in hooks {
            hook.before_resolve(&drafted, &mut outcome).await?;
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
        let mut s = s;
        apply_draft(&mut s, &draft);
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
    criteria: Vec<AcceptanceCriterion>,
    agent: String,
    mode: Option<String>,
    /// The seq of its last update, to follow it from.
    head: Option<u64>,
}

/// Refuses an approval while anything is left to review.
fn check_reviewed(s: &Skeleton) -> Result<(), ErrorObject> {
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
    let seen = Arc::clone(&svc);
    let answer = Arc::clone(&svc);
    let create = Arc::clone(&svc);
    let edit = Arc::clone(&svc);
    let unseen = Arc::clone(&svc);
    let approve = Arc::clone(&svc);
    let send_back = Arc::clone(&svc);
    let watch = Arc::clone(&svc);
    let changes = Arc::clone(&svc);
    let router = router
        .method_with::<skm::List, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(list.list(p))
        })
        .method_with::<skm::Get, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&get);
            async move { s.get(p).await }
        })
        .method_with::<skm::MarkSeen, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(seen.mark_seen(p))
        })
        .method_with::<skm::UnmarkSeen, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(unseen.unmark_seen(p))
        })
        .method_with::<skm::Answer, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(answer.answer(p))
        })
        .method_with::<skm::Edit, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&edit);
            async move { s.edit(p).await }
        })
        .method_with::<skm::Approve, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&approve);
            async move { s.approve(p).await }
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
