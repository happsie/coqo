// SPDX-License-Identifier: Apache-2.0

//! A command that changes files shows its diff (ADR 0061, #1106).
//!
//! An `execute` tool call whose agent runs the command itself reports no
//! diff, whatever the command wrote. So each session with a turn has a
//! worker task that follows its work tree ([`crate::command_diffs`]):
//!
//! - **The baseline** is a snapshot taken when the turn starts (the prompt
//!   waits for it, up to [`BASELINE_WAIT`]) and again whenever a tool call
//!   that may change files ends. It is taken *ahead* of the next command on
//!   purpose: the daemon hears of a command when the agent starts it, and a
//!   snapshot taken then would often already hold what the command wrote.
//! - **A command's changes** are what differs between the baseline when its
//!   call was first reported and a snapshot taken when the call ends
//!   (completed or failed). They are recorded as one more update of that
//!   call: its content, then the diffs. A call that has a diff of its own
//!   gets none.
//! - **Commands that overlap** can't be told apart: the changes go to the
//!   call that ends first, and the others start again from there. Files
//!   another tool call names (an edit while a command runs) are left to
//!   that call.
//!
//! The worker handles one message at a time, in the order the session
//! recorded the updates, and does its reading on blocking threads: nothing
//! here waits under the session's lock, and nothing holds the agent up.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use coqo_protocol::methods::agents::{
    SessionUpdate, ToolCallContent, ToolCallId, ToolCallStatus, ToolCallUpdate, ToolKind,
};
use tokio::sync::{mpsc, oneshot};

use super::{Inner, Session, lock, now};
use crate::command_diffs::{Changes, Snapshot, changes, has_diff};
use crate::fold::Fold;
use crate::rules::ToolFacts;

/// How long a prompt waits for its turn's baseline. A work tree that takes
/// longer to read is still read; the agent just isn't kept waiting for it.
const BASELINE_WAIT: Duration = Duration::from_secs(2);

/// What the session tells its worker, in the order things happened.
enum Msg {
    /// A turn started in `cwd`: take the baseline, then signal `ready`.
    TurnStarted {
        cwd: PathBuf,
        ready: oneshot::Sender<()>,
    },
    /// The turn ended: the baselines can go.
    TurnEnded,
    /// A command's call was first reported.
    Started { id: ToolCallId, cwd: PathBuf },
    /// That call ended.
    Ended { id: ToolCallId },
    /// Another tool call that may change files ended; it names `paths`.
    Changed { paths: Vec<PathBuf> },
}

/// A command's tool call, as the session follows it.
#[derive(Debug, Default)]
struct Call {
    /// Its content as the agent last gave it.
    content: Vec<ToolCallContent>,
    /// What Coqo added: the diffs of what the command changed.
    added: Vec<ToolCallContent>,
    ended: bool,
}

/// The commands a session follows. Part of the session's state.
#[derive(Default)]
pub(super) struct Commands {
    worker: Option<mpsc::UnboundedSender<Msg>>,
    calls: HashMap<ToolCallId, Call>,
}

fn ends(status: Option<ToolCallStatus>) -> bool {
    matches!(
        status,
        Some(ToolCallStatus::Completed | ToolCallStatus::Failed)
    )
}

/// Tools of these kinds change no files.
fn may_change_files(kind: Option<ToolKind>) -> bool {
    !matches!(
        kind,
        Some(
            ToolKind::Read
                | ToolKind::Search
                | ToolKind::Think
                | ToolKind::Fetch
                | ToolKind::SwitchMode
        )
    )
}

fn paths_of(facts: &ToolFacts) -> Vec<PathBuf> {
    facts
        .paths()
        .into_iter()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p)))
        .collect()
}

impl Commands {
    /// A turn starts: the worker takes the baseline of `cwd`. The receiver
    /// resolves once it has (or once there is no worker to take it). Needs
    /// a Tokio runtime.
    pub fn turn_started(
        &mut self,
        inner: &Arc<Inner>,
        session: &Arc<Session>,
        cwd: &str,
    ) -> oneshot::Receiver<()> {
        // Calls of earlier turns are settled by now.
        self.calls.retain(|_, c| !c.ended);
        let (ready, wait) = oneshot::channel();
        let msg = Msg::TurnStarted {
            cwd: PathBuf::from(cwd),
            ready,
        };
        let msg = match &self.worker {
            Some(worker) => worker.send(msg).err().map(|e| e.0),
            None => Some(msg),
        };
        if let Some(msg) = msg {
            let (tx, rx) = mpsc::unbounded_channel();
            let _ = tx.send(msg);
            tokio::spawn(run(Arc::downgrade(inner), Arc::downgrade(session), rx));
            self.worker = Some(tx);
        }
        wait
    }

    pub fn turn_ended(&mut self) {
        self.send(Msg::TurnEnded);
    }

    fn send(&self, msg: Msg) {
        if let Some(worker) = &self.worker {
            let _ = worker.send(msg);
        }
    }

    /// Sees a tool call update before it is recorded. Content the agent
    /// sends for a call Coqo added diffs to keeps them. What it returns goes
    /// to [`tell`](Self::tell) once the update is recorded.
    pub fn observe(
        &mut self,
        update: &mut SessionUpdate,
        fold: &Fold,
        in_turn: bool,
        session_cwd: &str,
    ) -> Option<Told> {
        let (id, status, content) = match update {
            SessionUpdate::ToolCall(call) => {
                if !self.calls.contains_key(&call.id) {
                    if !in_turn || self.worker.is_none() {
                        return None;
                    }
                    let facts = ToolFacts::of_call(call);
                    if ends(Some(call.status)) {
                        return may_change_files(Some(call.kind)).then(|| {
                            Told(Msg::Changed {
                                paths: paths_of(&facts),
                            })
                        });
                    }
                    if call.kind != ToolKind::Execute {
                        return None;
                    }
                    self.calls.insert(
                        call.id.clone(),
                        Call {
                            content: call.content.clone(),
                            ..Call::default()
                        },
                    );
                    // The command's own folder, when the agent says: it may
                    // work in another work tree.
                    let cwd = facts
                        .cwd
                        .map(PathBuf::from)
                        .filter(|p| p.is_absolute())
                        .unwrap_or_else(|| PathBuf::from(session_cwd));
                    return Some(Told(Msg::Started {
                        id: call.id.clone(),
                        cwd,
                    }));
                }
                // Reported again.
                (&call.id, Some(call.status), Some(&mut call.content))
            }
            SessionUpdate::ToolCallUpdate(u) => {
                if !self.calls.contains_key(&u.id) {
                    if !in_turn || self.worker.is_none() || !ends(u.status) {
                        return None;
                    }
                    let mut facts = fold.tools.get(&u.id).cloned().unwrap_or_default();
                    facts.apply(u);
                    return may_change_files(facts.kind).then(|| {
                        Told(Msg::Changed {
                            paths: paths_of(&facts),
                        })
                    });
                }
                (&u.id, u.status, u.content.as_mut())
            }
            _ => return None,
        };
        let call = self.calls.get_mut(id)?;
        if let Some(content) = content {
            call.content.clone_from(content);
            if !has_diff(content) {
                content.extend(call.added.iter().cloned());
            }
        }
        (ends(status) && !call.ended).then(|| {
            call.ended = true;
            Told(Msg::Ended { id: id.clone() })
        })
    }

    /// Tells the worker what [`observe`](Self::observe) saw.
    pub fn tell(&self, told: Told) {
        self.send(told.0);
    }
}

/// What [`Commands::observe`] has for the worker.
pub(super) struct Told(Msg);

/// Waits for a turn's baseline, but not for long.
pub(super) async fn baseline(ready: oneshot::Receiver<()>) {
    let _ = tokio::time::timeout(BASELINE_WAIT, ready).await;
}

impl Inner {
    /// Records what command `id` changed as one more update of its call.
    fn attach_changes(&self, s: &Session, id: &ToolCallId, found: Changes) {
        let mut st = lock(&s.state);
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) || st.info().closed {
            return;
        }
        let Some(call) = st.commands.calls.get_mut(id) else {
            return;
        };
        // The agent reported a diff itself meanwhile.
        if has_diff(&call.content) {
            return;
        }
        call.added = found.into_content();
        let mut content = call.content.clone();
        content.extend(call.added.iter().cloned());
        let update = SessionUpdate::ToolCallUpdate(ToolCallUpdate {
            id: id.clone(),
            content: Some(content),
            at: Some(now()),
            ..ToolCallUpdate::default()
        });
        if let Err(e) = self.record(s, &mut st, update) {
            tracing::error!(session = %s.id, error = %e, "cannot record a command's changes");
        }
    }
}

/// A command that is running.
struct Running {
    cwd: PathBuf,
    /// The work tree before it; `None` outside git.
    before: Option<Arc<Snapshot>>,
    /// Files other tool calls changed meanwhile.
    skip: HashSet<PathBuf>,
}

async fn snapshot(cwd: &Path, prev: Option<Arc<Snapshot>>) -> Option<Arc<Snapshot>> {
    let cwd = cwd.to_path_buf();
    tokio::task::spawn_blocking(move || Snapshot::take(&cwd, prev.as_deref()))
        .await
        .ok()
        .flatten()
        .map(Arc::new)
}

/// One session's worker. It ends when the session is unloaded.
async fn run(inner: Weak<Inner>, session: Weak<Session>, mut rx: mpsc::UnboundedReceiver<Msg>) {
    // The latest snapshot of each folder commands ran in this turn.
    let mut bases: HashMap<PathBuf, Option<Arc<Snapshot>>> = HashMap::new();
    let mut running: HashMap<ToolCallId, Running> = HashMap::new();
    while let Some(msg) = rx.recv().await {
        match msg {
            Msg::TurnStarted { cwd, ready } => {
                bases.clear();
                let base = snapshot(&cwd, None).await;
                bases.insert(cwd, base);
                let _ = ready.send(());
            }
            Msg::TurnEnded => bases.clear(),
            Msg::Started { id, cwd } => {
                if !bases.contains_key(&cwd) {
                    // A folder first seen now: the snapshot may already
                    // hold what the command wrote.
                    let base = snapshot(&cwd, None).await;
                    bases.insert(cwd.clone(), base);
                }
                let before = bases.get(&cwd).cloned().flatten();
                running.insert(
                    id,
                    Running {
                        cwd,
                        before,
                        skip: HashSet::new(),
                    },
                );
            }
            Msg::Changed { paths } => {
                for r in running.values_mut() {
                    r.skip.extend(paths.iter().cloned());
                }
                for (cwd, base) in &mut bases {
                    *base = snapshot(cwd, base.take()).await;
                }
            }
            Msg::Ended { id } => {
                let Some(ended) = running.remove(&id) else {
                    continue;
                };
                let prev = bases.get(&ended.cwd).cloned().flatten();
                let after = snapshot(&ended.cwd, prev.or_else(|| ended.before.clone())).await;
                let found = match (ended.before, after.clone()) {
                    (Some(before), Some(after)) => {
                        tokio::task::spawn_blocking(move || changes(&before, &after, &ended.skip))
                            .await
                            .unwrap_or_default()
                    }
                    _ => Changes::default(),
                };
                // Commands still running there start again from here.
                for r in running.values_mut().filter(|r| r.cwd == ended.cwd) {
                    r.before.clone_from(&after);
                }
                bases.insert(ended.cwd, after);
                if found.is_empty() {
                    continue;
                }
                let (Some(inner), Some(session)) = (inner.upgrade(), session.upgrade()) else {
                    return;
                };
                inner.attach_changes(&session, &id, found);
            }
        }
    }
}
