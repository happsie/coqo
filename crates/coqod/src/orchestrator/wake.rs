// SPDX-License-Identifier: Apache-2.0

//! The wake service (#992, ADR 0057 "The daemon wakes the parent"): when a
//! child is done, waits for the user, fails or ends, the daemon prompts
//! its parent with a short note, so the parent needn't hold its turn open
//! in `await_agent`.
//!
//! - **What wakes:** a child's change on `sessions/changes` into `done`,
//!   `needs_input`, `needs_permission`, `blocked` or `error`, or its
//!   closing. Once per change: a child's state, its reason and when the
//!   state began make the change, so `needs_input` with a new question
//!   wakes again, and a later `set_status` while `done` doesn't. What the
//!   children were when the service started is seeded first, so a daemon
//!   restart replays nothing.
//! - **The note** goes as a prompt with [`PromptSource::Child`], a normal
//!   turn: "Agent *Split the parser* (coqo · parser-split) is done: 4 of 4
//!   criteria met."
//! - **A busy parent** gets its notes as one prompt when its turn ends
//!   ([`Queue`], which follows the parent's `sessions/updates` for
//!   `turn_ended`), one note per child: a newer note replaces the child's
//!   older one. If another prompt wins that race, they wait for the next
//!   turn's end.
//! - **Not woken:** a closed parent, an ended one (its prompt fails, and
//!   the notes are dropped), and a terminal-mode one, which can't take
//!   prompts from Coqo.
//!
//! Changes are handled one at a time, in order, so one parent's notes keep
//! their order.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use coqo_agents::AgentError;
use coqo_agents::model::{
    AgentState, ChildNote, ContentBlock, CriterionStatus, ListSessionsParams, PromptSource,
    ProviderKind, SessionId, SessionInfo,
};
use coqo_protocol::EventFeed;
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceParams};
use futures_util::StreamExt as _;
use tokio_util::sync::CancellationToken;

use super::agents::label;
use super::queue::{Batch, Queue, Sent};
use super::team::{Team, Wanted};
use super::{Orchestrator, ProjectKey, Reach, Scope};

/// How long to wait before following `sessions/changes` again after the
/// store failed (as the alerts do).
const RETRY: Duration = Duration::from_secs(5);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Several notes become one prompt, one note per child.
impl Batch for ChildNote {
    fn replaces(&self, other: &Self) -> bool {
        self.session == other.session
    }

    fn prompt(items: &[Self]) -> (Vec<ContentBlock>, Option<PromptSource>) {
        (
            items
                .iter()
                .map(|n| ContentBlock::text(n.prompt()))
                .collect(),
            Some(PromptSource::Child {
                notes: items.to_vec(),
            }),
        )
    }
}

/// Why a child wakes its parent.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Why {
    Done,
    /// `needs_input`, `needs_permission` or `blocked`, with the reason.
    Waiting(AgentState, Option<String>),
    Failed(Option<String>),
    Closed,
}

impl Why {
    fn of(info: &SessionInfo) -> Option<Self> {
        if info.closed {
            return Some(Self::Closed);
        }
        match info.state {
            AgentState::Done => Some(Self::Done),
            s @ (AgentState::NeedsInput | AgentState::NeedsPermission | AgentState::Blocked) => {
                Some(Self::Waiting(s, info.state_reason.clone()))
            }
            AgentState::Error => Some(Self::Failed(info.state_reason.clone())),
            AgentState::Idle | AgentState::Working => None,
        }
    }
}

/// What a child was last seen as: why it would wake its parent (if at
/// all), and since when it has been in its state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    why: Option<Why>,
    since: Option<i64>,
}

impl Seen {
    fn of(info: &SessionInfo) -> Self {
        Self {
            why: Why::of(info),
            since: info.state_since,
        }
    }
}

/// The wake service. Start it with [`spawn`].
#[derive(Debug)]
pub struct Wake {
    cx: Arc<Orchestrator>,
    /// Every child, as last seen.
    seen: Mutex<HashMap<SessionId, Seen>>,
    /// Notes waiting for a parent's turn to end.
    notes: Queue<ChildNote>,
}

/// Follow `sessions/changes` and wake parents until `shutdown`. Subscribes
/// before it returns, so no change after it is missed.
pub fn spawn(cx: Arc<Orchestrator>, shutdown: CancellationToken) {
    let wake = Arc::new(Wake {
        cx,
        seen: Mutex::default(),
        notes: Queue::default(),
    });
    let feed = match wake.cx.sessions.changes(None, None) {
        Ok(feed) => feed,
        Err(e) => {
            tracing::warn!(error = %e.message, "cannot follow sessions to wake parents");
            return;
        }
    };
    // What is already so wakes nobody: a restart replays nothing.
    wake.seed();
    tokio::spawn(wake.follow(feed, shutdown));
}

impl Wake {
    fn seed(&self) {
        let list = match self.cx.sessions.list(&ListSessionsParams {
            workspace: None,
            include_closed: true,
        }) {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(error = %e, "cannot list sessions to wake parents");
                return;
            }
        };
        let mut seen = lock(&self.seen);
        for info in list.sessions.iter().filter(|s| s.parent.is_some()) {
            seen.insert(info.id.clone(), Seen::of(info));
        }
    }

    async fn follow(
        self: Arc<Self>,
        mut feed: EventFeed<SessionInfo>,
        shutdown: CancellationToken,
    ) {
        let mut last = feed.head;
        loop {
            let item = tokio::select! {
                () = shutdown.cancelled() => return,
                item = feed.events.next() => item,
            };
            match item {
                Some(Ok(change)) => {
                    last = change.seq;
                    self.changed(change.event).await;
                }
                Some(Err(e)) => {
                    tracing::warn!(error = %e.message, "the sessions feed for waking parents failed");
                    tokio::select! {
                        () = shutdown.cancelled() => return,
                        () = tokio::time::sleep(RETRY) => {}
                    }
                    match self.cx.sessions.changes(None, Some(last)) {
                        Ok(again) => feed = again,
                        Err(e) => {
                            tracing::warn!(error = %e.message, "cannot follow sessions to wake parents");
                            return;
                        }
                    }
                }
                None => return,
            }
        }
    }

    /// A session changed: if it is a child that just became done, waiting,
    /// failed or closed, its parent hears of it.
    async fn changed(&self, info: SessionInfo) {
        let Some(parent) = info.parent.clone() else {
            return;
        };
        let now = Seen::of(&info);
        let before = lock(&self.seen).insert(info.id.clone(), now.clone());
        let Some(why) = now.why.clone() else {
            return;
        };
        if before.as_ref() == Some(&now) {
            return;
        }
        if !self.wakes(&parent) {
            return;
        }
        let note = self.note(&info, &why).await;
        match self
            .notes
            .send(&self.cx.sessions, &parent, note, true)
            .await
        {
            Ok(Sent::Now) => tracing::debug!(%parent, child = %info.id, "woke the parent"),
            Ok(Sent::Queued) => {
                tracing::debug!(%parent, child = %info.id, "a note waits for the parent's turn");
            }
            Err(e @ (AgentError::Closed(_) | AgentError::Ended { .. })) => {
                tracing::debug!(%parent, child = %info.id, error = %e, "the parent can't be woken");
            }
            Err(e) => {
                tracing::warn!(%parent, child = %info.id, error = %e, "cannot wake the parent");
            }
        }
    }

    /// Whether `parent` takes notes: open, and not in terminal mode.
    fn wakes(&self, parent: &SessionId) -> bool {
        let Ok(info) = self.cx.sessions.info(parent) else {
            return false;
        };
        if info.closed {
            return false;
        }
        let terminal = self
            .cx
            .sessions
            .providers()
            .iter()
            .any(|p| p.id == info.provider && p.kind == ProviderKind::Terminal);
        !terminal
    }

    async fn note(&self, child: &SessionInfo, why: &Why) -> ChildNote {
        let text = match why {
            Why::Done => done(child),
            Why::Waiting(state, reason) => {
                let reason = match state {
                    // The request's title says what it asks.
                    AgentState::NeedsPermission => self
                        .cx
                        .sessions
                        .snapshot(&child.id)
                        .ok()
                        .and_then(|s| s.pending_permissions.last().map(|r| r.title.clone()))
                        .map(|t| format!("permission for {}", sentence(&t))),
                    _ => reason.as_deref().map(sentence),
                };
                let waits = match reason.filter(|r| !r.is_empty()) {
                    Some(r) => format!("is waiting for the user: {}", stop(&r)),
                    None => "is waiting for the user.".to_owned(),
                };
                format!("{waits} The user answers in the child's worktree.")
            }
            Why::Failed(reason) => match reason.as_deref().map(sentence) {
                Some(r) if !r.is_empty() => format!("failed: {}", stop(&r)),
                _ => "failed.".to_owned(),
            },
            Why::Closed => "was closed.".to_owned(),
        };
        ChildNote {
            session: child.id.clone(),
            title: child
                .title
                .clone()
                .unwrap_or_else(|| "(untitled)".to_owned()),
            place: place(&self.cx, child).await,
            state: child.state,
            text,
        }
    }
}

/// `text` ending a sentence: a full stop, unless it asks or exclaims.
fn stop(text: &str) -> String {
    if text.ends_with(['?', '!']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

/// `text` on one line, without a closing full stop.
fn sentence(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches('.')
        .to_owned()
}

/// "is done: Split into three modules; 4 of 4 criteria met."
fn done(child: &SessionInfo) -> String {
    let mut parts = Vec::new();
    if let Some(status) = &child.status {
        let line = sentence(&status.text);
        if !line.is_empty() {
            parts.push(line);
        }
    }
    if !child.criteria.is_empty() {
        let met = child
            .criteria
            .iter()
            .filter(|c| c.status == CriterionStatus::Met)
            .count();
        parts.push(format!("{met} of {} criteria met", child.criteria.len()));
    }
    if parts.is_empty() {
        "is done.".to_owned()
    } else {
        format!("is done: {}", stop(&parts.join("; ")))
    }
}

/// Where `child` works: `project · branch`, else its workspace's or
/// folder's name.
async fn place(cx: &Orchestrator, child: &SessionInfo) -> String {
    let folder = || {
        Path::new(&child.cwd)
            .file_name()
            .map_or_else(|| child.cwd.clone(), |n| n.to_string_lossy().into_owned())
    };
    let Some(id) = &child.workspace else {
        return folder();
    };
    let Ok(ws) = cx
        .workspaces
        .get(WorkspaceParams {
            id: WorkspaceId(id.clone()),
        })
        .await
    else {
        return folder();
    };
    let Some(key) = ProjectKey::of(&ws) else {
        return ws.name;
    };
    let scope = Scope {
        workspace: ws.id.clone(),
        session: child.id.clone(),
        reach: Reach::Project(key.clone()),
    };
    let wanted = Wanted {
        project: Some(key),
        changes: false,
    };
    Team::gather(cx, &scope, &wanted)
        .await
        .ok()
        .and_then(|team| {
            team.worktrees()
                .find(|(_, w)| w.workspaces.iter().any(|x| x.id == ws.id))
                .map(|(p, w)| label(p, w))
        })
        .unwrap_or(ws.name)
}
