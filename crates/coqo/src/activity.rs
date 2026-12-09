// SPDX-License-Identifier: Apache-2.0

//! What the agents in every workspace are doing (PLAN §7.9), for the rail's
//! badges.
//!
//! [`AgentActivity`] (one per app) follows every open session with a
//! [`Resumable`] over `sessions/list` (all workspaces) + `sessions/changes`,
//! so background workspaces stay current and a reattach replays what
//! changed meanwhile. It is the UI's one copy of the open sessions: the
//! sidebar's CHATS list, the chat tabs, the agents overview and the rail
//! read it. [`AgentActivity::of`] sums one workspace up.

use std::collections::HashMap;

use coqo_protocol::methods::{
    agents::{
        AgentState, Changes, ChangesParams, List, ListSessionsParams, SessionId, SessionInfo,
        SessionList,
    },
    workspace::WorkspaceId,
};
use coqo_ui::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, Global, Subscription, Task,
};

use crate::{
    daemon::Daemon,
    resume::{Resumable, Update},
};

/// Every open agent session, kept current. See the module docs.
pub struct AgentActivity {
    sessions: HashMap<SessionId, SessionInfo>,
    /// The titles sessions had when last seen, closed ones too: "Started
    /// by <parent>" names a parent that closed since (ADR 0057).
    titles: HashMap<SessionId, String>,
    /// The sessions were listed: one that is not here is closed or gone.
    loaded: bool,
    _feed: Entity<Resumable<SessionList, SessionInfo>>,
    _subscription: Subscription,
    /// The read of closed parents' titles, while it runs.
    _closed_titles: Option<Task<()>>,
    /// The sessions were set by [`AgentActivity::set_for_tests`]: the
    /// daemon's don't replace them.
    #[cfg(test)]
    fixed_for_tests: bool,
}

impl std::fmt::Debug for AgentActivity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentActivity")
            .field("sessions", &self.sessions.len())
            .finish_non_exhaustive()
    }
}

/// What [`AgentActivity`] tells besides its `notify`.
#[derive(Debug, Clone, PartialEq)]
pub enum ActivityEvent {
    /// The sessions were listed afresh (the first time, or after a
    /// `RESUME_GAP`): what closed meanwhile was not seen.
    Listed,
    /// A session closed (it left [`AgentActivity::sessions`]).
    Closed(Box<SessionInfo>),
}

impl EventEmitter<ActivityEvent> for AgentActivity {}

/// One workspace's sessions, by what they are doing.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct WorkspaceActivity {
    /// Waiting for the user: a question, a permission request, or blocked.
    pub waiting: usize,
    /// Failed.
    pub errors: usize,
    /// Running a turn.
    pub working: usize,
    /// Finished their last turn.
    pub done: usize,
}

struct GlobalActivity(Entity<AgentActivity>);

impl Global for GlobalActivity {}

/// Create the app's [`AgentActivity`], or return it if it was made. Call
/// after [`daemon::init`](crate::daemon::init), if there is a daemon.
pub fn init(cx: &mut App) -> Entity<AgentActivity> {
    if let Some(activity) = AgentActivity::global(cx) {
        return activity;
    }
    let activity = cx.new(AgentActivity::new);
    cx.set_global(GlobalActivity(activity.clone()));
    activity
}

impl AgentActivity {
    fn new(cx: &mut Context<Self>) -> Self {
        let feed = cx.new(|cx| {
            Resumable::follow::<List, Changes>(
                ListSessionsParams::default(),
                |list| list.seq,
                ChangesParams::default(),
                cx,
            )
        });
        let subscription = cx.subscribe(&feed, |this, _, update, cx| {
            #[cfg(test)]
            if this.fixed_for_tests {
                return;
            }
            match update {
                Update::Snapshot(list) => {
                    for s in &list.sessions {
                        if let Some(title) = s.title.clone().filter(|t| !t.trim().is_empty()) {
                            this.titles.insert(s.id.clone(), title);
                        }
                    }
                    this.sessions = list
                        .sessions
                        .iter()
                        .filter(|s| !s.closed)
                        .map(|s| (s.id.clone(), s.clone()))
                        .collect();
                    this.loaded = true;
                    this.fetch_closed_titles(cx);
                    cx.emit(ActivityEvent::Listed);
                }
                Update::Event(event) => this.apply(event.event.clone(), cx),
            }
            cx.notify();
        });
        Self {
            sessions: HashMap::new(),
            titles: HashMap::new(),
            loaded: false,
            _feed: feed,
            _subscription: subscription,
            _closed_titles: None,
            #[cfg(test)]
            fixed_for_tests: false,
        }
    }

    /// Learn the titles of parents that closed before this run of the UI
    /// (so "Started by" names them after a restart): the open list lacks
    /// them, so, when an open session has such a parent, read the closed
    /// sessions once. Never one request per session.
    fn fetch_closed_titles(&mut self, cx: &mut Context<Self>) {
        let missing: Vec<SessionId> = self
            .sessions
            .values()
            .filter_map(|s| s.parent.clone())
            .filter(|p| !self.sessions.contains_key(p) && !self.titles.contains_key(p))
            .collect();
        if missing.is_empty() {
            return;
        }
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let list = daemon.read(cx).request::<List>(ListSessionsParams {
            include_closed: true,
            ..ListSessionsParams::default()
        });
        self._closed_titles = Some(cx.spawn(async move |this, cx| {
            let Ok(list) = list.await else {
                return;
            };
            this.update(cx, |this, cx| {
                for s in list.sessions {
                    if !missing.contains(&s.id) {
                        continue;
                    }
                    if let Some(title) = s.title.filter(|t| !t.trim().is_empty()) {
                        this.titles.entry(s.id).or_insert(title);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// The app's activity, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<AgentActivity>> {
        cx.try_global::<GlobalActivity>().map(|g| g.0.clone())
    }

    /// Replace the sessions, for screenshots without a daemon. They stay:
    /// with a daemon, its session list arriving later doesn't replace them
    /// (#637).
    #[cfg(test)]
    pub fn set_for_tests(&mut self, sessions: Vec<SessionInfo>, cx: &mut Context<Self>) {
        self.fixed_for_tests = true;
        self.loaded = true;
        self.sessions.clear();
        for session in sessions {
            self.apply(session, cx);
        }
        cx.notify();
    }

    fn apply(&mut self, info: SessionInfo, cx: &mut Context<Self>) {
        if let Some(title) = info.title.clone().filter(|t| !t.trim().is_empty()) {
            self.titles.insert(info.id.clone(), title);
        }
        if info.closed {
            self.sessions.remove(&info.id);
            cx.emit(ActivityEvent::Closed(Box::new(info)));
        } else {
            self.sessions.insert(info.id.clone(), info);
        }
    }

    /// Take in a session's info that a call returned (a new chat, a
    /// rename), before `sessions/changes` brings it.
    pub fn upsert(&mut self, info: SessionInfo, cx: &mut Context<Self>) {
        self.apply(info, cx);
        cx.notify();
    }

    /// Whether the sessions were listed: a session that is not in
    /// [`Self::sessions`] is closed or gone, not just not listed yet.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// What the sessions of `workspace` (a workspace id) are doing.
    pub fn of(&self, workspace: &str) -> WorkspaceActivity {
        WorkspaceActivity::of(self.sessions.values(), workspace)
    }

    /// Every open session, in no order (the agents overview sorts them).
    pub fn sessions(&self) -> impl Iterator<Item = &SessionInfo> {
        self.sessions.values()
    }

    /// The open sessions a session started (their `parent` is it), in
    /// [`ordered`] order: its team (ADR 0057).
    pub fn children_of(&self, parent: &SessionId) -> Vec<&SessionInfo> {
        ordered(
            self.sessions
                .values()
                .filter(|s| s.parent.as_ref() == Some(parent)),
        )
    }

    /// The title `session` had when last seen, open or closed.
    pub fn title_of(&self, session: &SessionId) -> Option<&str> {
        self.titles.get(session).map(String::as_str)
    }

    /// One open session's latest info.
    pub fn info(&self, id: &SessionId) -> Option<&SessionInfo> {
        self.sessions.get(id)
    }
}

/// The open sessions of `workspace` among `sessions` that are doing
/// something or wait (not idle), in [`ordered`] order.
#[cfg(test)]
pub fn busy_in<'a>(
    sessions: impl IntoIterator<Item = &'a SessionInfo>,
    workspace: &str,
) -> Vec<&'a SessionInfo> {
    busy_where(sessions, |w| w == workspace)
}

/// The busy sessions (see `busy_in`) of several workspaces: a project's
/// worktrees (ADR 0028).
pub fn busy_in_any<'a>(
    sessions: impl IntoIterator<Item = &'a SessionInfo>,
    workspaces: &[WorkspaceId],
) -> Vec<&'a SessionInfo> {
    busy_where(sessions, |w| workspaces.iter().any(|id| id.0 == w))
}

fn busy_where<'a>(
    sessions: impl IntoIterator<Item = &'a SessionInfo>,
    in_workspace: impl Fn(&str) -> bool,
) -> Vec<&'a SessionInfo> {
    ordered(sessions.into_iter().filter(|s| {
        s.state != AgentState::Idle && s.workspace.as_deref().is_some_and(&in_workspace)
    }))
}

// ---- order ------------------------------------------------------------------

/// The groups sessions are shown in, top to bottom: the agents overview's,
/// the rail's badges and its tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    /// A question, a permission request, or blocked.
    NeedsYou,
    /// The last turn failed.
    Error,
    /// A turn is running.
    Working,
    /// Finished, or idle.
    Done,
}

/// The group a state is shown in.
pub fn group(state: AgentState) -> Group {
    match state {
        AgentState::NeedsInput | AgentState::NeedsPermission | AgentState::Blocked => {
            Group::NeedsYou
        }
        AgentState::Error => Group::Error,
        AgentState::Working => Group::Working,
        AgentState::Done | AgentState::Idle => Group::Done,
    }
}

/// When the session's state began: `state_since`, else its last change.
pub fn since(info: &SessionInfo) -> i64 {
    info.state_since.unwrap_or(info.updated_at)
}

/// The open sessions in display order: by [`Group`]; what needs you the
/// longest-waiting first; the rest most recent first (done before idle).
pub fn ordered<'a>(sessions: impl IntoIterator<Item = &'a SessionInfo>) -> Vec<&'a SessionInfo> {
    let mut list: Vec<_> = sessions.into_iter().filter(|s| !s.closed).collect();
    list.sort_by(|a, b| {
        let (ga, gb) = (group(a.state), group(b.state));
        let when = if ga == Group::NeedsYou {
            since(a).cmp(&since(b))
        } else {
            since(b).cmp(&since(a))
        };
        ga.cmp(&gb)
            .then((a.state == AgentState::Idle).cmp(&(b.state == AgentState::Idle)))
            .then(when)
            .then(a.id.cmp(&b.id))
    });
    list
}

impl WorkspaceActivity {
    /// Both added up (a project's worktrees on one rail button).
    pub fn sum(self, other: Self) -> Self {
        Self {
            waiting: self.waiting + other.waiting,
            errors: self.errors + other.errors,
            working: self.working + other.working,
            done: self.done + other.done,
        }
    }

    /// Sum up the sessions of `workspace` among `sessions`.
    pub fn of<'a>(sessions: impl IntoIterator<Item = &'a SessionInfo>, workspace: &str) -> Self {
        let mut activity = Self::default();
        for session in sessions
            .into_iter()
            .filter(|s| !s.closed && s.workspace.as_deref() == Some(workspace))
        {
            match group(session.state) {
                Group::NeedsYou => activity.waiting += 1,
                Group::Error => activity.errors += 1,
                Group::Working => activity.working += 1,
                Group::Done if session.state == AgentState::Done => activity.done += 1,
                Group::Done => {}
            }
        }
        activity
    }
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::agents::{AgentState, SessionId, SessionInfo};

    use super::{WorkspaceActivity, busy_in, ordered};

    fn session(id: &str, workspace: &str, state: AgentState) -> SessionInfo {
        SessionInfo {
            id: SessionId(id.into()),
            provider: "fake".into(),
            workspace: Some(workspace.into()),
            cwd: "/tmp".into(),
            title: None,
            state,
            state_reason: None,
            state_since: None,
            status: None,
            criteria: Vec::new(),
            tool_use: Vec::new(),
            worktrees: Vec::new(),
            editor_tools: None,
            editor_tools_reason: None,
            terminal: None,
            skeleton_mode: None,
            walkthrough_mode: None,
            mode: None,
            closed: false,
            created_at: 0,
            updated_at: 0,
            parent: None,
        }
    }

    #[test]
    fn sums_up_one_workspace() {
        let mut closed = session("e", "ws-a", AgentState::NeedsInput);
        closed.closed = true;
        let sessions = [
            session("a", "ws-a", AgentState::NeedsPermission),
            session("b", "ws-a", AgentState::NeedsInput),
            session("c", "ws-a", AgentState::Working),
            session("d", "ws-a", AgentState::Idle),
            closed,
            session("f", "ws-b", AgentState::Error),
            session("g", "ws-b", AgentState::Done),
        ];
        assert_eq!(
            WorkspaceActivity::of(&sessions, "ws-a"),
            WorkspaceActivity {
                waiting: 2,
                errors: 0,
                working: 1,
                done: 0
            }
        );
        assert_eq!(
            WorkspaceActivity::of(&sessions, "ws-b"),
            WorkspaceActivity {
                waiting: 0,
                errors: 1,
                working: 0,
                done: 1
            }
        );
        assert_eq!(
            WorkspaceActivity::of(&sessions, "ws-c"),
            WorkspaceActivity::default()
        );
        // The tooltip's list: not idle, not closed, waiting ones first.
        let ids: Vec<_> = busy_in(&sessions, "ws-a")
            .into_iter()
            .map(|s| s.id.0.as_str())
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
        let ids: Vec<_> = busy_in(&sessions, "ws-b")
            .into_iter()
            .map(|s| s.id.0.as_str())
            .collect();
        assert_eq!(ids, ["f", "g"]);
    }

    /// The rail's tooltip lists sessions in the overview's order: what
    /// needs you longest-waiting first, whatever changed last.
    #[test]
    fn the_tooltip_orders_like_the_overview() {
        let mut a = session("a", "ws", AgentState::NeedsInput);
        a.state_since = Some(10_00);
        a.updated_at = 10_06;
        let mut b = session("b", "ws", AgentState::NeedsInput);
        b.state_since = Some(10_05);
        b.updated_at = 10_05;
        let sessions = [b, a];
        let ids = |list: Vec<&SessionInfo>| -> Vec<String> {
            list.into_iter().map(|s| s.id.0.clone()).collect()
        };
        assert_eq!(ids(busy_in(&sessions, "ws")), ["a", "b"]);
        assert_eq!(ids(busy_in(&sessions, "ws")), ids(ordered(&sessions)));
    }
}
