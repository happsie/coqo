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
//! - **Review state.** `skeletons/markSeen` and `skeletons/answer` record
//!   what the user has seen and decided. [`SkeletonService::resolve`] is how
//!   a proposal ends: approving refuses while a decision is unanswered or
//!   an element unseen, and awaits every [`ResolveHook`] (the mode switch
//!   and the stub writes of #275) before the outcome is stored and the
//!   agent's tool call returns.
//!
//! **Access:** a session token may only create and watch skeletons of its
//! own workspace and agent session; everything else takes the daemon token.

pub(crate) mod store;
pub(crate) mod validate;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use coqo_agents::SessionManager;
use coqo_protocol::methods::agents::{AcceptanceCriterion, AgentState, SessionId};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::skeletons::{
    self as skm, AnswerDecisionParams, CreateSkeletonParams, Decision, DecisionAnswer, Element,
    ElementKind, Flow, FlowStep, MAX_ANSWER, MarkSeenParams, ReviewGaps, Shape, ShapeChange,
    Skeleton, SkeletonAnchor, SkeletonAuthor, SkeletonChange, SkeletonChangeKind,
    SkeletonChangesParams, SkeletonDraft, SkeletonId, SkeletonList, SkeletonListParams,
    SkeletonOutcome, SkeletonParams, SkeletonProblems, SkeletonReview, SkeletonState,
    SkeletonSummary, SkeletonVerdict, WatchSkeletonParams,
};
use coqo_protocol::methods::walkthroughs::AnchorDraft;
use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog, Sequenced};
use coqo_storage::Timestamp;
use futures_util::future::BoxFuture;
use futures_util::{StreamExt as _, stream};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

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

/// A daemon-side step that runs when a proposal ends, before its outcome is
/// stored and the agent's tool call returns: approving (#275) switches the
/// session out of the provider's read-only mode and writes the approved
/// stubs here. It may add to the outcome (`written`). An error leaves the
/// revision proposed and is returned to whoever resolved it.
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
    buffers: Arc<BufferService>,
    sessions: Option<SessionManager>,
    questions: Option<Arc<QuestionService>>,
    hooks: Mutex<Vec<Arc<dyn ResolveHook>>>,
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
        let svc = Arc::new(Self {
            store: Mutex::new(Store::open(db)?),
            changes: Arc::new(SeqLog::new(CHANGE_LOG)),
            revisions: broadcast::channel(WATCH_CHANNEL).0,
            workspaces,
            buffers,
            sessions,
            questions,
            hooks: Mutex::default(),
        });
        if let Some(q) = &svc.questions {
            let hold: Weak<dyn InputHold> = Arc::downgrade(&svc) as Weak<dyn InputHold>;
            q.hold_with(hold);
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

    /// The proposing session's acceptance criteria, provider and mode.
    fn session_facts(&self, session: &str) -> (Vec<AcceptanceCriterion>, String, Option<String>) {
        let snap = self
            .sessions
            .as_ref()
            .and_then(|s| s.snapshot(&SessionId(session.to_owned())).ok());
        match snap {
            Some(s) => (
                s.info.criteria,
                s.info.provider,
                s.modes.map(|m| m.current_mode_id),
            ),
            None => (Vec::new(), "agent".to_owned(), None),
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
            let mut base = None;
            match s.change {
                ShapeChange::Add | ShapeChange::Move => match exists {
                    Ok(Some(_)) => {
                        ok = false;
                        let hint = if s.change == ShapeChange::Add {
                            "use `modify` to change it"
                        } else {
                            "move it somewhere free, or `modify` the file that is there"
                        };
                        pr.add(
                            key(&at, "path"),
                            format!("{path} already exists in {}; {hint}", root_name(ws, root)),
                        );
                    }
                    Ok(None) => {}
                    Err(message) => {
                        ok = false;
                        pr.add(key(&at, "path"), message);
                    }
                },
                ShapeChange::Modify | ShapeChange::Remove => match exists {
                    Ok(Some(text)) => base = text,
                    Ok(None) => {
                        ok = false;
                        let hint = if s.change == ShapeChange::Modify {
                            "use `add` for a new file"
                        } else {
                            "check the path"
                        };
                        pr.add(
                            key(&at, "path"),
                            format!("there is no file {path} in {}; {hint}", root_name(ws, root)),
                        );
                    }
                    Err(message) => {
                        ok = false;
                        pr.add(key(&at, "path"), message);
                    }
                },
            }
            if s.change == ShapeChange::Modify && ok && base.is_none() {
                ok = false;
                pr.add(
                    key(&at, "path"),
                    format!("{path} is not a text file; a stub cannot change it"),
                );
            }
            if let Some(from) = &from {
                match self.exists(ws, root, from).await {
                    Ok(Some(text)) => base = text,
                    Ok(None) => {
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
                    stub: s.stub.clone(),
                    base_hash: base,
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

    /// Whether `path` is a file: `Some(its text_hash)` (`None` inside when
    /// it is not text), `None` when nothing is there, or why it cannot be
    /// used.
    async fn exists(
        &self,
        ws: &WorkspaceInfo,
        root: RootId,
        path: &str,
    ) -> Result<Option<Option<String>>, String> {
        match self
            .workspaces
            .resolve_file(ws.id.clone(), root, path.to_owned())
            .await
        {
            Ok(_) => Ok(Some(
                self.text_of(&ws.id, root, path)
                    .await
                    .ok()
                    .map(|t| coqo_anchors::text_hash(&t.text)),
            )),
            Err(e) if e.code == codes::NOT_FOUND => Ok(None),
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
        let (criteria, agent, mode) = self.session_facts(&p.session);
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
        let mut s = self.record(&p.id, p.revision)?;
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
        Ok(s.summary())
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
            if p.option.is_none() && text.is_none() {
                return Err(invalid("choose an option or answer in your own words"));
            }
            d.answer = Some(DecisionAnswer {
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
            s.state = outcome.verdict.state();
            s.outcome = Some(outcome);
            store.update(&s).map_err(|e| storage_error(&e))?;
            s
        };
        self.publish(SkeletonChangeKind::Resolved, &s);
        self.tell_session(&s, true);
        tracing::debug!(skeleton = %s.id, revision = s.revision, state = s.state.as_str(), "skeleton resolved");
        Ok(s)
    }

    /// The `skeletons/watch` feed: the revision now, then each change to
    /// it.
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
        let weak = Arc::downgrade(self);
        let live = stream::unfold((rx, now.clone(), weak), move |(mut rx, mut last, weak)| {
            let id = id.clone();
            async move {
                loop {
                    match rx.recv().await {
                        Ok(s) if s.id == id && s.revision == revision && s != last => {
                            last = s.clone();
                            return Some((Ok(s), (rx, last, weak)));
                        }
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => {
                            let svc = weak.upgrade()?;
                            if let Ok(s) = svc.record(&id, Some(revision))
                                && s != last
                            {
                                last = s.clone();
                                return Some((Ok(s), (rx, last, weak)));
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
        .method_with::<skm::Answer, _, _>(Access::daemon(), move |_ctx, p| {
            std::future::ready(answer.answer(p))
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
