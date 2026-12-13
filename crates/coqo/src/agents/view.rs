// SPDX-License-Identifier: Apache-2.0

//! The agents overview tab (board 6's "Agents" column). See the module docs
//! of [`crate::agents`] and `docs/design/agents.md`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use coqo_protocol::{
    daemon::{DaemonStatus, Status},
    methods::{
        agents::{
            self as agm, AgentState, PermissionOptionKind, PermissionOutcome, PermissionRequest,
            RespondPermissionParams, SessionId, SessionInfo, SessionParams,
        },
        skeletons::SkeletonSummary,
        walkthroughs::WalkthroughSummary,
        workspace::WorkspaceId,
    },
};
use coqo_ui::{
    ActiveTokens as _, Rgb,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, AnyWindowHandle, App, AppContext as _, Context, Div, Entity, FocusHandle,
        FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
        prelude::FluentBuilder as _, px, relative,
    },
    widgets::{
        ButtonKind, Icon, TestSupportExt as _, button_frame, chip, header_row, icon, icon_button,
        list_row_lg, segment, segmented, small_button, status_dot, tooltip,
    },
};

use super::{
    AgentTarget, Confirm, Detail, Group, KEY_CONTEXT, KIND, SelectNext, SelectPrev,
    WAITING_FOR_SKELETON, badge, detail, group, meta, nest, ordered, questions_of, state_word,
    target_of, title, walkthrough_line, workspace_name,
};
use crate::{
    activity::AgentActivity,
    alerts::now_ms,
    daemon::{Daemon, DaemonEvent},
    questions::{WorkspaceQuestions, questions_for},
    shell::Shell,
    skeleton_status::{WorkspaceSkeletons, skeletons_for},
    walkthrough::marks::{WorkspaceWalkthroughs, walkthroughs_for},
    workspace::KnownWorkspaces,
};

/// How often the waiting times are redrawn, and the daemon's status (its
/// memory) fetched again.
/// The widest the agents list grows, like the chat's reading column.
const LIST_COLUMN: f32 = 960.;

const TICK: Duration = Duration::from_secs(30);

/// A new agents overview tab.
pub fn new(window: &mut Window, cx: &mut App) -> AnyTab {
    AnyTab::new(cx.new(|cx| AgentsTab::new(window, cx)))
}

/// The header's filter. Every state is in exactly one of the three groups:
/// **Needs you** is needs input, needs permission, blocked and error (a
/// failed turn needs a look); **Working** is working; **Done** is done and
/// idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    NeedsYou,
    Working,
    Done,
}

impl Filter {
    const ALL: [Filter; 4] = [Self::All, Self::NeedsYou, Self::Working, Self::Done];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::Done => "Done",
        }
    }

    /// Whether a session in `state` is in this filter's group.
    pub fn matches(self, state: AgentState) -> bool {
        match self {
            Self::All => true,
            Self::NeedsYou => matches!(group(state), Group::NeedsYou | Group::Error),
            Self::Working => group(state) == Group::Working,
            Self::Done => group(state) == Group::Done,
        }
    }
}

/// A waiting permission request, as of the session's `updated_at`.
struct Ask {
    updated_at: i64,
    request: Option<PermissionRequest>,
    /// A `sessions/get` for it is in flight. A fetch that failed or never
    /// ran is retried on the next sync.
    fetching: bool,
    _fetch: Option<Task<()>>,
}

/// The agents overview. See the module docs.
pub struct AgentsTab {
    focus: FocusHandle,
    window: AnyWindowHandle,
    selected: Option<SessionId>,
    /// The sessions whose children are folded away: their row is followed
    /// by "3 agents started by …" instead of the children.
    collapsed: HashSet<SessionId>,
    /// Which sessions the list shows. View state only: not saved.
    filter: Filter,
    /// The questions of the workspaces that have sessions.
    stores: HashMap<WorkspaceId, Entity<WorkspaceQuestions>>,
    /// Permission requests of sessions that need permission.
    asks: HashMap<SessionId, Ask>,
    /// The walkthroughs of the workspaces that have sessions: a done
    /// session that published one offers **Walkthrough**.
    walkthroughs: HashMap<WorkspaceId, Entity<WorkspaceWalkthroughs>>,
    /// The skeletons of those workspaces: a session that waits for one
    /// says so, and **Review** opens it (#420).
    skeletons: HashMap<WorkspaceId, Entity<WorkspaceSkeletons>>,
    /// Walkthroughs by session, for screenshots without a daemon.
    #[cfg(test)]
    test_walkthroughs: HashMap<SessionId, WalkthroughSummary>,
    /// Provider names by id.
    providers: HashMap<String, String>,
    status: Option<DaemonStatus>,
    _fetches: Vec<Task<()>>,
    _status: Option<Task<()>>,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for AgentsTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentsTab")
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl AgentsTab {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(activity) = AgentActivity::global(cx) {
            subscriptions.push(cx.observe(&activity, |this, _, cx| this.sync(cx)));
        }
        if let Some(known) = KnownWorkspaces::global(cx) {
            subscriptions.push(cx.observe(&known, |_, _, cx| cx.notify()));
        }
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| {
                if *event == DaemonEvent::Connected {
                    this.fetch(cx);
                    // Fetches in flight died with the old connection.
                    this.asks.clear();
                    this.sync(cx);
                }
            }));
        }
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let tick = this.update(cx, |this, cx| {
                    this.fetch_status(cx);
                    cx.notify();
                });
                if tick.is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            focus: cx.focus_handle(),
            window: window.window_handle(),
            selected: None,
            collapsed: HashSet::new(),
            filter: Filter::All,
            stores: HashMap::new(),
            asks: HashMap::new(),
            walkthroughs: HashMap::new(),
            skeletons: HashMap::new(),
            #[cfg(test)]
            test_walkthroughs: HashMap::new(),
            providers: HashMap::new(),
            status: None,
            _fetches: Vec::new(),
            _status: None,
            _tick: tick,
            _subscriptions: subscriptions,
        };
        this.fetch(cx);
        this.sync(cx);
        this
    }

    /// Fetch the provider names and the daemon's status.
    fn fetch(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let providers = daemon.read(cx).request::<agm::Providers>(());
        self._fetches = vec![cx.spawn(async move |this, cx| {
            if let Ok(list) = providers.await {
                this.update(cx, |this, cx| {
                    this.providers = list.into_iter().map(|p| (p.id, p.name)).collect();
                    cx.notify();
                })
                .ok();
            }
        })];
        self.fetch_status(cx);
    }

    /// Fetch the daemon's status: its uptime and memory.
    fn fetch_status(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let status = daemon.read(cx).request::<Status>(());
        self._status = Some(cx.spawn(async move |this, cx| {
            if let Ok(status) = status.await {
                this.update(cx, |this, cx| {
                    this.status = Some(status);
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    /// The daemon's status, once fetched.
    #[cfg(test)]
    pub fn status(&self) -> Option<&DaemonStatus> {
        self.status.as_ref()
    }

    /// The header's facts about `rows` at `now`: "coqod up 3 days · 5
    /// sessions · 3 workspaces · 2.1 GB incl. language servers".
    pub fn facts(&self, rows: &[SessionInfo], now: i64) -> String {
        let workspaces = {
            let mut list: Vec<_> = rows.iter().filter_map(|r| r.workspace.as_ref()).collect();
            list.sort();
            list.dedup();
            list.len()
        };
        let mut facts = Vec::new();
        if let Some(status) = &self.status {
            let started = i64::try_from(status.started_at_ms).unwrap_or(now);
            facts.push(format!("coqod up {}", uptime(now - started)));
        }
        facts.push(match rows.len() {
            1 => "1 session".to_owned(),
            n => format!("{n} sessions"),
        });
        if workspaces > 1 {
            facts.push(format!("{workspaces} workspaces"));
        }
        // Board 6: the daemon with its child processes.
        if let Some(memory) = self.status.as_ref().and_then(|s| s.memory) {
            facts.push(format!(
                "{} incl. language servers",
                memory_size(memory.rss_bytes)
            ));
        }
        facts.join(" · ")
    }

    /// The sessions changed: follow the questions of new workspaces and
    /// fetch the permission requests of sessions that now need permission.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let sessions: Vec<SessionInfo> = AgentActivity::global(cx)
            .map(|a| a.read(cx).sessions().cloned().collect())
            .unwrap_or_default();
        for workspace in sessions.iter().filter_map(|s| s.workspace.clone()) {
            let id = WorkspaceId(workspace);
            if self.stores.contains_key(&id) {
                continue;
            }
            if let Some(store) = questions_for(&id, cx) {
                self._subscriptions
                    .push(cx.observe(&store, |_, _, cx| cx.notify()));
                self.stores.insert(id.clone(), store);
            }
            if let Some(store) = walkthroughs_for(&id, cx) {
                self._subscriptions
                    .push(cx.observe(&store, |_, _, cx| cx.notify()));
                self.walkthroughs.insert(id.clone(), store);
            }
            if let Some(store) = skeletons_for(&id, cx) {
                self._subscriptions
                    .push(cx.observe(&store, |_, _, cx| cx.notify()));
                self.skeletons.insert(id, store);
            }
        }
        self.asks.retain(|id, _| {
            sessions
                .iter()
                .any(|s| &s.id == id && s.state == AgentState::NeedsPermission)
        });
        for info in sessions
            .iter()
            .filter(|s| s.state == AgentState::NeedsPermission)
        {
            if self.asks.get(&info.id).is_some_and(|a| {
                a.updated_at == info.updated_at && (a.request.is_some() || a.fetching)
            }) {
                continue;
            }
            let fetch = Daemon::global(cx)
                .filter(|d| d.read(cx).is_connected())
                .map(|daemon| {
                    let get = daemon.read(cx).request::<agm::Get>(SessionParams {
                        session: info.id.clone(),
                    });
                    let id = info.id.clone();
                    cx.spawn(async move |this, cx| {
                        let snapshot = get.await;
                        this.update(cx, |this, cx| {
                            if let Some(ask) = this.asks.get_mut(&id) {
                                ask.fetching = false;
                                let Ok(snapshot) = snapshot else { return };
                                ask.request = snapshot
                                    .pending_permissions
                                    .into_iter()
                                    .find(|r| !r.is_question());
                                cx.notify();
                            }
                        })
                        .ok();
                    })
                });
            let request = self.asks.remove(&info.id).and_then(|a| a.request);
            self.asks.insert(
                info.id.clone(),
                Ask {
                    updated_at: info.updated_at,
                    request,
                    fetching: fetch.is_some(),
                    _fetch: fetch,
                },
            );
        }
        if let Some(selected) = &self.selected
            && !sessions.iter().any(|s| &s.id == selected)
        {
            self.selected = None;
        }
        cx.notify();
    }

    /// The sessions as listed, top to bottom: children follow their parent,
    /// unless it is collapsed.
    pub fn rows(&self, cx: &App) -> Vec<SessionInfo> {
        self.nested_rows(cx).into_iter().map(|(s, _)| s).collect()
    }

    /// [`Self::rows`], with whether each is indented under its parent.
    fn nested_rows(&self, cx: &App) -> Vec<(SessionInfo, bool)> {
        let all = self.all_rows(cx);
        let parent_of: HashMap<SessionId, SessionId> = all
            .iter()
            .filter_map(|(s, _)| Some((s.id.clone(), s.parent.clone()?)))
            .collect();
        let hidden = |id: &SessionId| {
            let mut at = id;
            while let Some(parent) = parent_of.get(at) {
                if self.collapsed.contains(parent) {
                    return true;
                }
                at = parent;
            }
            false
        };
        // A session that doesn't match stays, dimmed, as the context of a
        // descendant that does.
        let shown = |s: &SessionInfo| {
            self.filter.matches(s.state)
                || all
                    .iter()
                    .any(|(d, _)| self.filter.matches(d.state) && is_descendant(&all, &d.id, &s.id))
        };
        all.iter()
            .filter(|(s, _)| !hidden(&s.id) && shown(s))
            .cloned()
            .collect()
    }

    /// Show only the sessions of `filter`.
    pub fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        if let Some(selected) = &self.selected
            && !self.rows(cx).iter().any(|r| &r.id == selected)
        {
            self.selected = None;
        }
        cx.notify();
    }

    /// The filter (a test hook).
    #[cfg(test)]
    pub fn filter(&self) -> Filter {
        self.filter
    }

    /// Fold `session`'s children away, or show them again.
    pub fn toggle_group(&mut self, session: &SessionId, cx: &mut Context<Self>) {
        if !self.collapsed.remove(session) {
            self.collapsed.insert(session.clone());
        }
        if let Some(selected) = &self.selected
            && !self.rows(cx).iter().any(|r| &r.id == selected)
        {
            self.selected = Some(session.clone());
        }
        cx.notify();
    }

    /// Whether `session`'s children are folded away.
    #[cfg(test)]
    pub fn is_collapsed(&self, session: &SessionId) -> bool {
        self.collapsed.contains(session)
    }

    /// Every session, nested under its parent, collapsed or not.
    fn all_rows(&self, cx: &App) -> Vec<(SessionInfo, bool)> {
        AgentActivity::global(cx)
            .map(|a| {
                nest(
                    ordered(a.read(cx).sessions())
                        .into_iter()
                        .cloned()
                        .collect(),
                )
            })
            .unwrap_or_default()
    }

    /// Whether row `ix` is listed under its parent (a test hook).
    #[cfg(test)]
    pub fn is_nested(&self, session: &SessionId, cx: &App) -> bool {
        self.nested_rows(cx)
            .into_iter()
            .any(|(s, nested)| &s.id == session && nested)
    }

    /// The selected session.
    #[cfg(test)]
    pub fn selected(&self) -> Option<&SessionId> {
        self.selected.as_ref()
    }

    /// Name the providers and set waiting permission requests, published
    /// walkthroughs and the daemon's status, for screenshots without a
    /// daemon.
    #[cfg(test)]
    pub fn set_for_tests(
        &mut self,
        providers: &[(&str, &str)],
        asks: Vec<(SessionId, PermissionRequest)>,
        walkthroughs: Vec<WalkthroughSummary>,
        status: Option<DaemonStatus>,
        cx: &mut Context<Self>,
    ) {
        self.test_walkthroughs = walkthroughs
            .into_iter()
            .map(|w| (w.session.clone(), w))
            .collect();
        self.status = status;
        self.providers = providers
            .iter()
            .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
            .collect();
        for (session, request) in asks {
            self.asks.insert(
                session,
                Ask {
                    updated_at: i64::MIN,
                    request: Some(request),
                    fetching: false,
                    _fetch: None,
                },
            );
        }
        cx.notify();
    }

    /// The waiting permission request of `session`, once fetched.
    #[cfg(test)]
    pub fn ask(&self, session: &SessionId) -> Option<&PermissionRequest> {
        self.asks.get(session)?.request.as_ref()
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if rows.is_empty() {
            return;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|s| rows.iter().position(|r| &r.id == s));
        let next = match (at, forward) {
            (None, true) => 0,
            (None, false) => rows.len() - 1,
            (Some(ix), true) => (ix + 1).min(rows.len() - 1),
            (Some(ix), false) => ix.saturating_sub(1),
        };
        self.selected = Some(rows[next].id.clone());
        cx.notify();
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let info = self
            .selected
            .as_ref()
            .and_then(|s| self.rows(cx).into_iter().find(|r| &r.id == s));
        if let Some(info) = info {
            let target = self.primary_target(&info, cx);
            self.open(&info, target, window, cx);
        }
    }

    /// The skeleton `info` waits for the user to review, if any.
    pub fn waiting_skeleton(&self, info: &SessionInfo, cx: &App) -> Option<SkeletonSummary> {
        if info.state != AgentState::NeedsInput {
            return None;
        }
        let store = self.skeletons.get(&WorkspaceId(info.workspace.clone()?))?;
        store.read(cx).waiting_for(&info.id).cloned()
    }

    /// The newest walkthrough of a done session, if it published one.
    pub fn walkthrough_of(&self, info: &SessionInfo, cx: &App) -> Option<WalkthroughSummary> {
        if info.state != AgentState::Done {
            return None;
        }
        #[cfg(test)]
        if let Some(w) = self.test_walkthroughs.get(&info.id) {
            return Some(w.clone());
        }
        let store = self
            .walkthroughs
            .get(&WorkspaceId(info.workspace.clone()?))?;
        store.read(cx).latest_of(&info.id).cloned()
    }

    /// Where the row's primary action (and Enter) leads: the question it
    /// waits on, a done session's walkthrough, else its chat.
    fn primary_target(&self, info: &SessionInfo, cx: &mut App) -> AgentTarget {
        match self.walkthrough_of(info, cx) {
            Some(w) => AgentTarget::Walkthrough {
                session: info.id.clone(),
                walkthrough: w.id,
            },
            None => target_of(info, cx),
        }
    }

    /// Open where `target` points, switching the window to the session's
    /// workspace first (or focusing the window that shows it).
    fn open(
        &mut self,
        info: &SessionInfo,
        target: AgentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(info.id.clone());
        cx.notify();
        let workspace = info.workspace.clone().map(WorkspaceId);
        let Some(shell) = Shell::of_window(self.window, cx) else {
            return;
        };
        // After this update: the dock reads every tab, this one too.
        window.defer(cx, move |window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_agent(workspace, target, window, cx);
            });
        });
    }

    fn respond(&mut self, session: SessionId, allow: bool, cx: &mut Context<Self>) {
        let Some(request) = self.asks.get(&session).and_then(|a| a.request.clone()) else {
            return;
        };
        let Some(option) = permission_option(&request, allow) else {
            return;
        };
        self.send::<agm::RespondPermission>(
            RespondPermissionParams {
                session,
                request_id: request.id,
                outcome: PermissionOutcome::Selected { option_id: option },
                remember: false,
            },
            "answer the permission request",
            cx,
        );
    }

    fn send<M: coqo_protocol::Method>(
        &self,
        params: M::Params,
        what: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let sent = daemon.read(cx).request::<M>(params);
        cx.background_spawn(async move {
            if let Err(err) = sent.await {
                eprintln!("coqo: couldn't {what}: {err}");
            }
        })
        .detach();
    }

    fn provider(&self, id: &str) -> String {
        self.providers
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_owned())
    }

    fn question_count(&self, info: &SessionInfo, cx: &App) -> usize {
        info.workspace
            .clone()
            .and_then(|w| self.stores.get(&WorkspaceId(w)))
            .map_or(0, |store| questions_of(store.read(cx), &info.id).len())
    }
}

/// The option of `request` that allows once or rejects once. The "always"
/// kinds are never a fallback: the buttons say "once", and a permission
/// must not be granted (or refused) more broadly than the user chose.
pub fn permission_option(request: &PermissionRequest, allow: bool) -> Option<String> {
    let kind = if allow {
        PermissionOptionKind::AllowOnce
    } else {
        PermissionOptionKind::RejectOnce
    };
    request
        .options
        .iter()
        .find(|o| o.kind == kind)
        .map(|o| o.id.clone())
}

/// "3 days", "5 h", "12 min".
fn uptime(ms: i64) -> String {
    let mins = ms.max(0) / 60_000;
    match mins {
        0..60 => format!("{mins} min"),
        60..1440 => format!("{} h", mins / 60),
        1440..2880 => "1 day".to_owned(),
        _ => format!("{} days", mins / 1440),
    }
}

/// "2.1 GB", "640 MB": how much memory, for the header.
pub fn memory_size(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        // Tenths of a GB, rounded.
        let tenths = (bytes * 10 + GB / 2) / GB;
        format!("{}.{} GB", tenths / 10, tenths % 10)
    } else {
        format!("{} MB", ((bytes + MB / 2) / MB).max(1))
    }
}

impl TabItem for AgentsTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        "Agents".into()
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::LayoutGrid)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(KIND.into())
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

// ---- rendering --------------------------------------------------------------------

/// The colour of a state's dot. The state's name is in the row's tooltip.
fn dot_color(state: AgentState, cx: &App) -> Rgb {
    let p = &cx.tokens().palette;
    match group(state) {
        Group::NeedsYou => p.sand,
        Group::Error => p.rose,
        Group::Working => p.blue,
        Group::Done if state == AgentState::Done => p.sage,
        Group::Done => p.text_subtle,
    }
}

fn button(id: (&'static str, usize), label: &'static str, cx: &App) -> Stateful<Div> {
    small_button(id, label, ButtonKind::Raised, cx)
}

/// Board 6's **Answer**: the small row button (22 px), tinted sand.
fn sand_button(id: (&'static str, usize), label: &'static str, cx: &App) -> Stateful<Div> {
    let p = &cx.tokens().palette;
    let base = p.panel_raised;
    button_frame(ButtonKind::Quiet, true, cx)
        .id(id)
        .bg(coqo_ui::gpui::linear_gradient(
            180.,
            coqo_ui::gpui::linear_color_stop(base.mix(p.sand, 0.22).hsla(), 0.),
            coqo_ui::gpui::linear_color_stop(base.mix(p.sand, 0.15).hsla(), 1.),
        ))
        .border_color(base.mix(p.sand, 0.3).hsla())
        .text_color(p.sand.mix(p.text, 0.45).hsla())
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}

/// A row's Stop or Close: the shared 22 px icon button, shown on hover or
/// while the row is selected.
fn row_icon_button(
    id: (&'static str, usize),
    glyph: Icon,
    selected: bool,
    group_name: SharedString,
    cx: &App,
) -> Stateful<Div> {
    icon_button(id, glyph, true, cx).when(!selected, |b| {
        b.invisible().group_hover(group_name, |s| s.visible())
    })
}

impl AgentsTab {
    /// The line after a session that started others: "3 agents started by
    /// *<title>*", with a chevron that shows whether they are listed. A
    /// click folds them away or shows them.
    fn render_group_toggle(
        &self,
        ix: usize,
        parent: &SessionInfo,
        started: usize,
        nested: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (&t.palette, &t.metrics);
        let collapsed = self.collapsed.contains(&parent.id);
        let id = parent.id.clone();
        div()
            .id(("agents-group", ix))
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .when(nested, |d| d.ml(px(26.)))
            .h(m.control_height_sm)
            .px(px(6.))
            .whitespace_nowrap()
            .cursor_pointer()
            .text_size(m.text_label)
            .text_color(p.text_subtle.hsla())
            .hover(|d| d.text_color(p.text_muted.hsla()))
            .child(icon(
                if collapsed {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                px(12.),
                p.text_subtle.hsla(),
            ))
            .child(group_label(started))
            .child(div().italic().truncate().child(title(parent)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&id, cx)))
            .into_any_element()
    }

    /// The segmented filter of the header row: the shared segmented
    /// choice, Needs you and Working with their counts when they have any
    /// (board 6).
    fn render_filter(&self, rows: &[SessionInfo], cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let mut bar = segmented(p.ground, cx).id("agents-filter").test_support();
        for (ix, filter) in Filter::ALL.into_iter().enumerate() {
            let count = match filter {
                Filter::NeedsYou | Filter::Working => {
                    rows.iter().filter(|s| filter.matches(s.state)).count()
                }
                Filter::All | Filter::Done => 0,
            };
            let label = if count > 0 {
                format!("{} {count}", filter.label())
            } else {
                filter.label().to_owned()
            };
            bar = bar.child(
                segment(("agents-filter", ix), label, self.filter == filter, cx)
                    .test_support()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_filter(filter, cx))),
            );
        }
        bar.into_any_element()
    }

    /// The text of the group line (a test hook).
    #[cfg(test)]
    pub fn group_line(&self, session: &SessionId, cx: &App) -> Option<String> {
        let all = self.all_rows(cx);
        let parent = all.iter().find(|(s, _)| &s.id == session)?.0.clone();
        let n = descendants(&all, session);
        (n > 0).then(|| format!("{} {}", group_label(n), title(&parent)))
    }

    fn render_row(
        &self,
        ix: usize,
        info: &SessionInfo,
        nested: bool,
        now: i64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let selected = self.selected.as_ref() == Some(&info.id);
        let g = group(info.state);
        // Only a row that needs the user is tinted, as on board 6 (a failed
        // one says so with its rose dot and state word); the rest sit on the
        // panel with a hover.
        let tinted = g == Group::NeedsYou;
        let (fill, ring) = if tinted {
            (
                p.panel_raised.mix(p.sand, 0.06),
                p.panel_raised.mix(p.sand, 0.22),
            )
        } else {
            (p.surface, p.surface)
        };
        let dot = dot_color(info.state, cx);
        let question = info.workspace.clone().and_then(|w| {
            let store = self.stores.get(&WorkspaceId(w))?;
            questions_of(store.read(cx), &info.id)
                .first()
                .cloned()
                .cloned()
        });
        let ask = self.asks.get(&info.id).and_then(|a| a.request.as_ref());
        let walkthrough = self.walkthrough_of(info, cx);
        let skeleton = self.waiting_skeleton(info, cx);
        let Detail { text, code } = match &walkthrough {
            _ if skeleton.is_some() => Detail::text(WAITING_FOR_SKELETON),
            Some(w) => Detail {
                text: walkthrough_line(w),
                code: None,
            },
            None => detail(info, question.as_ref(), ask),
        };
        let workspace = workspace_name(info, cx);
        let place = workspace
            .as_ref()
            .map(|w| format!(" · {w}"))
            .unwrap_or_default();
        let questions = self.question_count(info, cx);
        let mut chips: Vec<String> = Vec::new();
        match questions {
            0 => {}
            1 => chips.push("1 open question".into()),
            n => chips.push(format!("{n} open questions")),
        }
        let group_name: SharedString = format!("agents-row-{ix}").into();

        let mut actions = div().flex().flex_none().items_center().gap(px(4.));
        let id = info.id.clone();
        match info.state {
            AgentState::NeedsInput => {
                let row = info.clone();
                let label = if skeleton.is_some() {
                    "Review"
                } else {
                    "Answer"
                };
                actions = actions.child(
                    sand_button(("agents-primary", ix), label, cx)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let target = target_of(&row, cx);
                            this.open(&row, target, window, cx);
                        }))
                        .test_support(),
                );
            }
            AgentState::NeedsPermission
                if ask.is_some_and(|r| {
                    permission_option(r, true).is_some() && permission_option(r, false).is_some()
                }) =>
            {
                let (allow, deny) = (id.clone(), id.clone());
                actions = actions
                    .child(
                        button_frame(ButtonKind::Primary, true, cx)
                            .id(("agents-primary", ix))
                            .test_support()
                            .child("Allow once")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.respond(allow.clone(), true, cx);
                            })),
                    )
                    .child(
                        button(("agents-deny", ix), "Deny", cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.respond(deny.clone(), false, cx);
                            }))
                            .test_support(),
                    );
            }
            AgentState::Done if walkthrough.is_some() => {
                let row = info.clone();
                actions = actions.child(
                    button(("agents-primary", ix), "Walkthrough", cx)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let target = this.primary_target(&row, cx);
                            this.open(&row, target, window, cx);
                        }))
                        .test_support(),
                );
            }
            // Watch and Open chat were the row's click: the row is the button.
            _ => {}
        }
        let running = matches!(
            info.state,
            AgentState::Working | AgentState::NeedsInput | AgentState::NeedsPermission
        );
        // The Stop slot is kept on every row, so the columns before it line
        // up whether the row runs or not (#1223).
        if !running {
            actions = actions.child(div().flex_none().size(m.icon_button_sm));
        }
        if running {
            let stop = id.clone();
            actions = actions.child(
                row_icon_button(
                    ("agents-stop", ix),
                    Icon::Square,
                    selected,
                    group_name.clone(),
                    cx,
                )
                .tooltip(|_, cx| tooltip("Stop the turn", cx))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.send::<agm::Cancel>(
                        SessionParams {
                            session: stop.clone(),
                        },
                        "stop the turn",
                        cx,
                    );
                }))
                .test_support(),
            );
        }
        let close = id.clone();
        actions = actions.child(
            row_icon_button(
                ("agents-close", ix),
                Icon::X,
                selected,
                group_name.clone(),
                cx,
            )
            .tooltip(|_, cx| tooltip("Close the session", cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.send::<agm::Close>(
                    SessionParams {
                        session: close.clone(),
                    },
                    "close the session",
                    cx,
                );
            }))
            .test_support(),
        );

        let row = info.clone();
        // A child whose parent is closed stands alone and says who started it.
        let meta = match &info.parent {
            Some(parent) if !nested => {
                let by = AgentActivity::global(cx)
                    .and_then(|a| a.read(cx).title_of(parent).map(str::to_owned))
                    .unwrap_or_else(|| "a closed chat".to_owned());
                format!(
                    "{} · Started by {by}",
                    meta(info, &self.provider(&info.provider), now)
                )
            }
            _ => meta(info, &self.provider(&info.provider), now),
        };
        // Everything the line has no room for.
        let mut tip = vec![
            format!("{} · {}{}", badge(info.state), title(info), place),
            format!("{}{}", text, code.clone().unwrap_or_default()),
        ];
        tip.extend(chips);
        tip.push(meta.clone());
        let tip = SharedString::from(
            tip.into_iter()
                .filter(|l| !l.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
        );
        // One tall row (board 6: 13 px, 10 px sideways) that never shrinks
        // in the scrolling list: the dot, the title, the workspace, the state
        // word when the agent needs the user or failed, what it is doing,
        // the meta and the buttons.
        list_row_lg(("agents-row", ix), cx)
            .test_support()
            .group(group_name)
            .gap(px(9.))
            .rounded(px(8.))
            .when(tinted, |d| d.bg(fill.hsla()))
            .border_1()
            .border_color(
                if selected {
                    p.blue
                } else if tinted {
                    ring
                } else {
                    p.panel
                }
                .hsla(),
            )
            .when(!tinted, |d| d.hover(|s| s.bg(p.surface_selected.hsla())))
            .when(!self.filter.matches(info.state), |d| d.opacity(0.55))
            .cursor_pointer()
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open(&row, AgentTarget::Chat(row.id.clone()), window, cx);
            }))
            .child(status_dot(dot, false))
            .child(
                div()
                    .id(("agents-title", ix))
                    .test_support()
                    .flex_none()
                    .max_w(relative(0.4))
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title(info)),
            )
            .children(workspace.map(|w| {
                div()
                    .id(("agents-workspace", ix))
                    .test_support()
                    .flex_shrink(2.)
                    .min_w_0()
                    .max_w(relative(0.2))
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(w)
            }))
            .children(state_word(info.state).map(|word| {
                chip(word, dot, cx)
                    .id(("agents-state", ix))
                    .aria_label(word)
                    .test_support()
            }))
            .child(
                div()
                    .id(("agents-detail", ix))
                    .test_support()
                    .flex_1()
                    .flex()
                    .min_w_0()
                    .text_size(m.text_sm)
                    .text_color(p.text_muted.hsla())
                    .when(!text.is_empty() && skeleton.is_none(), |d| {
                        d.child(div().min_w_0().truncate().child(text.clone()))
                    })
                    .when_some(skeleton.as_ref(), |d, s| {
                        let id = s.id.clone();
                        let row = info.clone();
                        d.child(
                            div()
                                .id(("agents-skeleton-link", ix))
                                .test_support()
                                .truncate()
                                .cursor_pointer()
                                .text_color(p.blue.hsla())
                                .hover(|d| d.underline())
                                .child(text.clone())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    let target = AgentTarget::Skeleton {
                                        session: row.id.clone(),
                                        skeleton: id.clone(),
                                    };
                                    this.open(&row, target, window, cx);
                                })),
                        )
                    })
                    .children(code.map(|code| {
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_xs)
                            .text_color(p.text.hsla())
                            .child(code)
                    })),
            )
            .child(
                div()
                    .id(("agents-meta", ix))
                    .test_support()
                    .flex_none()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(meta),
            )
            .child(actions)
            .into_any_element()
    }
}

/// Whether `id` is below `ancestor` in the tree.
fn is_descendant(all: &[(SessionInfo, bool)], id: &SessionId, ancestor: &SessionId) -> bool {
    let mut at = id;
    while let Some(parent) = all
        .iter()
        .find(|(s, _)| &s.id == at)
        .and_then(|(s, _)| s.parent.as_ref())
    {
        if parent == ancestor {
            return true;
        }
        at = parent;
    }
    false
}

/// How many sessions `parent` started, children and theirs.
fn descendants(all: &[(SessionInfo, bool)], parent: &SessionId) -> usize {
    all.iter()
        .filter(|(s, _)| s.parent.as_ref() == Some(parent))
        .map(|(s, _)| 1 + descendants(all, &s.id))
        .sum()
}

/// "3 agents started by", before the parent's title.
fn group_label(n: usize) -> String {
    match n {
        1 => "1 agent started by".to_owned(),
        n => format!("{n} agents started by"),
    }
}

impl Render for AgentsTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = now_ms();
        let all = self.all_rows(cx);
        let rows: Vec<SessionInfo> = all.iter().map(|(s, _)| s.clone()).collect();
        let facts = self.facts(&rows, now);
        let filter = self.render_filter(&rows, cx);
        let nested = self.nested_rows(cx);
        let guide = cx.tokens().palette.border_strong;
        let mut cards: Vec<AnyElement> = Vec::new();
        for (ix, (info, nested)) in nested.iter().enumerate() {
            let row = self.render_row(ix, info, *nested, now, cx);
            if !*nested {
                cards.push(row);
            } else {
                // Indented 16 px, with a hairline guide down its left that
                // runs on over the list's 2 px gap to the next row.
                cards.push(
                    div()
                        .id(("agents-child", ix))
                        .test_support()
                        .flex()
                        .flex_none()
                        .ml(px(16.))
                        .border_l_1()
                        .border_color(guide.hsla())
                        .pl(px(10.))
                        .pb(px(2.))
                        .mb(px(-2.))
                        .child(div().flex_1().min_w_0().child(row))
                        .into_any_element(),
                );
            }
            let started = descendants(&all, &info.id);
            if started > 0 {
                cards.push(self.render_group_toggle(ix, info, started, *nested, cx));
            }
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let none_match = !rows.is_empty() && nested.is_empty();
        let empty = (rows.is_empty() || none_match).then(|| {
            div()
                .id("agents-empty")
                .test_support()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .py(px(48.))
                .text_color(p.text_subtle.hsla())
                .child(icon(Icon::LayoutGrid, px(28.), p.text_subtle.hsla()))
                .child(if none_match {
                    "No agents match this filter."
                } else {
                    "No agent sessions yet."
                })
                .when(!none_match, |d| {
                    d.child(div().text_size(m.text_sm).child("Start a chat"))
                })
        });
        div()
            .id("agents-overview")
            .test_support()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::confirm))
            .size_full()
            .flex()
            .flex_col()
            .text_size(m.text_md)
            .text_color(p.text.hsla())
            // Board 6's header row: the title, the facts, the filter.
            .child(
                header_row(cx)
                    .px(px(16.))
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(m.text_title)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Agents"),
                    )
                    .child(
                        div()
                            .id("agents-facts")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(facts),
                    )
                    .child(filter),
            )
            .child(
                div()
                    .id("agents-list")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p(px(8.))
                    .overflow_y_scroll()
                    // A centred column, so on a wide window a row's two
                    // ends stay close (the chat's reading column).
                    .child(
                        div()
                            .id("agents-column")
                            .test_support()
                            .w_full()
                            .max_w(px(LIST_COLUMN))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(cards)
                            .children(empty),
                    ),
            )
    }
}

#[cfg(test)]
mod unit_tests {
    use coqo_protocol::methods::agents::{
        PermissionOption, PermissionOptionKind, PermissionRequest, PermissionRequestId,
    };

    use super::{memory_size, permission_option, uptime};

    #[test]
    fn picks_the_once_options() {
        let option = |id: &str, kind| PermissionOption {
            id: id.into(),
            name: id.into(),
            kind,
        };
        let request = PermissionRequest {
            id: PermissionRequestId(1),
            title: "Run".into(),
            tool_call: None,
            options: vec![
                option("always", PermissionOptionKind::AllowAlways),
                option("once", PermissionOptionKind::AllowOnce),
                option("no", PermissionOptionKind::RejectOnce),
            ],
            suggested_rule: None,
            questions: Vec::new(),
            detail: None,
        };
        assert_eq!(permission_option(&request, true).as_deref(), Some("once"));
        assert_eq!(permission_option(&request, false).as_deref(), Some("no"));
        // Never widened to the "always" kinds.
        let only_always = PermissionRequest {
            options: vec![
                option("always", PermissionOptionKind::AllowAlways),
                option("never", PermissionOptionKind::RejectAlways),
            ],
            ..request
        };
        assert_eq!(permission_option(&only_always, true), None);
        assert_eq!(permission_option(&only_always, false), None);
        assert_eq!(uptime(3 * 86_400_000), "3 days");
        assert_eq!(uptime(5 * 3_600_000), "5 h");
    }

    #[test]
    fn every_state_is_in_exactly_one_filter_group() {
        use coqo_protocol::methods::agents::AgentState as S;

        use super::Filter;
        for state in [
            S::NeedsInput,
            S::NeedsPermission,
            S::Blocked,
            S::Error,
            S::Working,
            S::Done,
            S::Idle,
        ] {
            let groups = [Filter::NeedsYou, Filter::Working, Filter::Done];
            assert_eq!(
                groups.iter().filter(|f| f.matches(state)).count(),
                1,
                "{state:?}"
            );
            assert!(Filter::All.matches(state));
        }
    }

    #[test]
    fn memory_reads_like_board_6() {
        const MB: u64 = 1024 * 1024;
        assert_eq!(memory_size(2150 * MB), "2.1 GB");
        assert_eq!(memory_size(1024 * MB), "1.0 GB");
        assert_eq!(memory_size(640 * MB + 100), "640 MB");
        assert_eq!(memory_size(10), "1 MB");
    }
}
