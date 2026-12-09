// SPDX-License-Identifier: Apache-2.0

//! The sidebar's CHATS list: the current workspace's open sessions, as the
//! app's [`AgentActivity`] follows them (state dots, titles, the agent's
//! status line, closed sessions moving to HISTORY), and its closed chats
//! (HISTORY), listed with `sessions/list` when the workspace is shown. A
//! double-click on a row renames the chat in place ([`super::rename`]).

use coqo_protocol::methods::agents::{
    List, ListSessionsParams, ProviderAction, SessionId, SessionInfo,
};
use coqo_ui::{
    ActiveTokens as _,
    dock::Dock,
    gpui::{
        AnyElement, App, AppContext as _, ClickEvent, Context, ElementId, Entity, Global,
        InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div,
        prelude::FluentBuilder as _, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, primary, section_label, tooltip},
};

use super::{
    KIND, agent_dot, close_chat, new_chat, open_session, press_action,
    rename::{self, Place, Renaming},
    reopen_chat, status_line,
};
use crate::{
    activity::{ActivityEvent, AgentActivity},
    daemon::{Daemon, DaemonEvent},
    workspace::{KnownWorkspaces, WindowWorkspaceChanged, Workspaces},
};

/// The current workspace's chats: a view over [`AgentActivity`]'s open
/// sessions, plus the workspace's closed ones (HISTORY), listed on demand
/// and kept current by the activity's closes.
pub struct ChatList {
    workspace: Option<String>,
    activity: Entity<AgentActivity>,
    /// `workspace`'s open sessions from the activity, most recently updated
    /// first. Derived: made again whenever the activity changes.
    sessions: Vec<SessionInfo>,
    /// The closed ones (HISTORY), most recently updated first. Untitled
    /// ones, never prompted (an empty chat left by a provider switch), are
    /// left out.
    closed: Vec<SessionInfo>,
    /// The closed chats of `workspace` were listed.
    history_loaded: bool,
    /// The activity has listed the open sessions (false until it has).
    loaded: bool,
    /// HISTORY is expanded.
    history_open: bool,
    /// Why the last "new chat" (or the list) failed.
    error: Option<String>,
    /// What the user can do about it: a provider's setup or sign-in
    /// buttons, as `(provider id, action)`.
    actions: Vec<(String, ProviderAction)>,
    /// A chat being renamed in place.
    pub(super) renaming: Option<Renaming>,
    _history: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ChatList {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatList")
            .field("workspace", &self.workspace)
            .field("sessions", &self.sessions.len())
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

struct GlobalChatList(Entity<ChatList>);

impl Global for GlobalChatList {}

/// Prefix of the error shown when `sessions/list` fails.
const LIST_FAILED: &str = "Couldn't list chats";

/// Create the app's [`ChatList`] (and the [`AgentActivity`] it shows, if
/// there is none yet). Call after the daemon and workspaces.
pub fn init(cx: &mut App) -> Entity<ChatList> {
    let activity = crate::activity::init(cx);
    let list = cx.new(|cx| ChatList::new(activity, cx));
    cx.set_global(GlobalChatList(list.clone()));
    list
}

impl ChatList {
    fn new(activity: Entity<AgentActivity>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![
            cx.observe(&activity, |this, _, cx| this.refresh_open(cx)),
            cx.subscribe(&activity, |this, _, event, cx| match event {
                // Closes may have been missed: list HISTORY again.
                ActivityEvent::Listed => this.load_history(cx),
                ActivityEvent::Closed(info) => this.closed_session((**info).clone(), cx),
            }),
        ];
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| match event {
                // The activity resumes the open sessions and replays the
                // closes; HISTORY is listed if it never was.
                DaemonEvent::Connected if !this.history_loaded => this.load_history(cx),
                DaemonEvent::Connected => {}
                DaemonEvent::Disconnected => this._history = None,
            }));
        }
        // The list is app-wide and follows the focused window's workspace.
        if let Some(known) = KnownWorkspaces::global(cx) {
            subscriptions.push(
                cx.subscribe(&known, |this, _, _: &WindowWorkspaceChanged, cx| {
                    this.reload(cx);
                }),
            );
        }
        let mut this = Self {
            workspace: None,
            activity,
            sessions: Vec::new(),
            closed: Vec::new(),
            history_loaded: false,
            loaded: false,
            history_open: false,
            error: None,
            actions: Vec::new(),
            renaming: None,
            _history: None,
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    /// The app's chat list, once [`init`] ran.
    pub fn global(cx: &App) -> Option<Entity<ChatList>> {
        cx.try_global::<GlobalChatList>().map(|g| g.0.clone())
    }

    /// The listed sessions, most recently updated first.
    pub fn sessions(&self) -> &[SessionInfo] {
        &self.sessions
    }

    /// The closed chats, most recently updated first.
    pub fn closed(&self) -> &[SessionInfo] {
        &self.closed
    }

    /// Whether HISTORY is expanded.
    pub fn history_open(&self) -> bool {
        self.history_open
    }

    /// Expand or collapse HISTORY.
    pub fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.history_open = !self.history_open;
        cx.notify();
    }

    /// The workspace whose chats the list shows.
    pub fn workspace(&self) -> Option<&str> {
        self.workspace.as_deref()
    }

    /// Whether the open sessions have been listed: a session of
    /// [`Self::workspace`] that is not in them is gone, not just not listed
    /// yet.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// One session's latest info, if listed.
    pub fn info(&self, id: &SessionId) -> Option<&SessionInfo> {
        self.sessions.iter().find(|s| &s.id == id)
    }

    /// Why the last "new chat" failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        self.error = error;
        self.actions.clear();
        cx.notify();
    }

    /// Show `error` with `provider`'s buttons for it.
    pub fn set_problem(
        &mut self,
        error: String,
        provider: String,
        actions: Vec<ProviderAction>,
        cx: &mut Context<Self>,
    ) {
        self.error = Some(error);
        self.actions = actions.into_iter().map(|a| (provider.clone(), a)).collect();
        cx.notify();
    }

    /// The buttons under the error.
    pub fn actions(&self) -> &[(String, ProviderAction)] {
        &self.actions
    }

    /// Add or update a session that a call returned (closed ones move to
    /// HISTORY), before `sessions/changes` brings it to the activity.
    pub fn upsert(&mut self, info: SessionInfo, cx: &mut Context<Self>) {
        let closed = info.closed.then(|| info.clone());
        self.activity.update(cx, |a, cx| a.upsert(info, cx));
        if let Some(info) = closed {
            self.closed_session(info, cx);
        }
        self.refresh_open(cx);
    }

    /// List `workspace`'s chats without a daemon (screenshots).
    #[cfg(test)]
    pub fn set_preview_workspace(&mut self, workspace: &str) {
        self.workspace = Some(workspace.to_owned());
    }

    /// A rename was saved: show it before `sessions/changes` brings it.
    pub(super) fn renamed(&mut self, info: SessionInfo, cx: &mut Context<Self>) {
        self.upsert(info, cx);
    }

    /// Show the current workspace's chats.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let workspace =
            Workspaces::global(cx).and_then(|w| w.read(cx).current().map(|c| c.id.0.clone()));
        self.reload_for(workspace, cx);
    }

    /// `window` came to the front: list its workspace's chats if the list
    /// shows another's (the list is app-wide, the windows' workspaces differ).
    pub fn window_activated(&mut self, window: &Window, cx: &mut Context<Self>) {
        let workspace = Workspaces::for_window(window, cx)
            .and_then(|w| w.read(cx).current().map(|c| c.id.0.clone()));
        if workspace.is_some() && workspace != self.workspace {
            self.reload_for(workspace, cx);
        }
    }

    fn reload_for(&mut self, workspace: Option<String>, cx: &mut Context<Self>) {
        self.workspace = workspace;
        self.closed.clear();
        self.history_loaded = false;
        self.refresh_open(cx);
        self.load_history(cx);
    }

    /// Take `workspace`'s open sessions from the activity again.
    fn refresh_open(&mut self, cx: &mut Context<Self>) {
        let activity = self.activity.read(cx);
        let mut open: Vec<SessionInfo> = match self.workspace.as_deref() {
            Some(workspace) => activity
                .sessions()
                .filter(|s| s.workspace.as_deref() == Some(workspace))
                .cloned()
                .collect(),
            None => Vec::new(),
        };
        // As `sessions/list` orders them.
        open.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(a.id.cmp(&b.id)));
        // A reopened chat leaves HISTORY.
        self.closed.retain(|s| activity.info(&s.id).is_none());
        self.loaded = activity.is_loaded();
        self.sessions = open;
        cx.notify();
    }

    /// A session closed: titled ones of this workspace go to HISTORY.
    fn closed_session(&mut self, info: SessionInfo, cx: &mut Context<Self>) {
        if self.workspace.is_none() || info.workspace != self.workspace {
            return;
        }
        self.closed.retain(|s| s.id != info.id);
        if info.title.is_some() {
            let at = self
                .closed
                .iter()
                .position(|s| s.updated_at <= info.updated_at)
                .unwrap_or(self.closed.len());
            self.closed.insert(at, info);
        }
        cx.notify();
    }

    /// List the workspace's closed chats for HISTORY.
    fn load_history(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            self._history = None;
            return;
        };
        let Some(workspace) = self.workspace.clone() else {
            self._history = None;
            return;
        };
        let list = daemon.read(cx).request::<List>(ListSessionsParams {
            workspace: Some(workspace.clone()),
            include_closed: true,
        });
        self._history = Some(cx.spawn(async move |this, cx| {
            let listed = list.await;
            this.update(cx, |this, cx| {
                if this.workspace.as_deref() != Some(workspace.as_str()) {
                    return;
                }
                match listed {
                    Ok(listed) => this.listed_history(listed.sessions, cx),
                    Err(e) => {
                        eprintln!("coqo: couldn't list chats: {e}");
                        this.set_error(Some(format!("{LIST_FAILED}: {e}")), cx);
                    }
                }
            })
            .ok();
        }));
    }

    /// The workspace's sessions were listed: the closed ones are HISTORY,
    /// with the closes seen meanwhile (they are newer).
    fn listed_history(&mut self, sessions: Vec<SessionInfo>, cx: &mut Context<Self>) {
        if self
            .error
            .as_deref()
            .is_some_and(|e| e.starts_with(LIST_FAILED))
        {
            self.error = None;
        }
        for info in sessions {
            if info.closed && info.title.is_some() && !self.closed.iter().any(|s| s.id == info.id) {
                self.closed.push(info);
            }
        }
        self.closed.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        self.history_loaded = true;
        self.refresh_open(cx);
    }
}

/// The title a chat shows: its own, or "New chat".
pub fn title_or_new(info: &SessionInfo) -> String {
    info.title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "New chat".into())
}

/// What a CHATS row shows on its right for a chat with a status line
/// ([`crate::chat::status_line`]): its progress ("2 of 5"), else a state that
/// needs the user ("blocked"), else the agent's words, which the row cuts
/// short. The whole line is in the row's tooltip.
pub fn short_status(info: &SessionInfo, p: &coqo_ui::Palette) -> String {
    if let Some(progress) = info.status.as_ref().and_then(|s| s.progress) {
        return format!("{} of {}", progress.current, progress.total);
    }
    if let Some((label, _)) = crate::chat::attention_label(info.state, p) {
        return label.to_owned();
    }
    info.status
        .as_ref()
        .map(|s| s.text.clone())
        .unwrap_or_default()
}

/// The colour of a row's short status: the state's when it needs the user.
fn state_tone(
    state: coqo_protocol::methods::agents::AgentState,
    p: &coqo_ui::Palette,
) -> coqo_ui::Rgb {
    crate::chat::attention_label(state, p).map_or(p.text_subtle, |(_, color)| color)
}

/// At most this many closed chats under HISTORY.
const HISTORY: usize = 10;

/// The CHATS section at the bottom of the sidebar.
pub fn render_section(dock: WeakEntity<Dock>, window: &Window, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let list = ChatList::global(cx);
    let active = dock.upgrade().and_then(|dock| {
        let dock = dock.read(cx);
        let tab = dock.tab(dock.active_tab()?)?;
        (tab.kind(cx) == KIND).then(|| tab.key(cx)).flatten()
    });
    let add_dock = dock.clone();
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(section_label("Chats", cx))
        .child(
            div()
                .id("chat-new")
                .test_support()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_selected.hsla()))
                .child(icon(Icon::Plus, px(13.), p.text_muted.hsla()))
                .on_click(move |_, window, cx| new_chat(add_dock.clone(), window, cx)),
        );
    let mut section = div()
        .id("sidebar-chats")
        .test_support()
        .flex()
        .flex_col()
        .gap(px(2.))
        .text_size(px(12.))
        .child(header);
    let (sessions, closed, history_open, error, actions) = match &list {
        Some(list) => {
            let list = list.read(cx);
            (
                list.sessions().to_vec(),
                list.closed()
                    .iter()
                    .take(HISTORY)
                    .cloned()
                    .collect::<Vec<_>>(),
                list.history_open(),
                list.error().map(str::to_owned),
                list.actions().to_vec(),
            )
        }
        None => (Vec::new(), Vec::new(), false, None, Vec::new()),
    };
    let field_of = |id: &SessionId| {
        list.as_ref()
            .and_then(|l| l.read(cx).rename_field(id, Place::Row, window))
    };
    if sessions.is_empty() && error.is_none() {
        section = section.child(
            div()
                .px_2()
                .py_1()
                .text_size(m.text_sm)
                .text_color(p.text_subtle.hsla())
                .child("No chats yet"),
        );
    }
    for (ix, info) in sessions.into_iter().enumerate() {
        let selected = active.as_deref() == Some(info.id.0.as_str());
        let title = title_or_new(&info);
        let (dock, id) = (dock.clone(), info.id.clone());
        let line = status_line(&info);
        let group: SharedString = format!("chat-row-group-{ix}").into();
        let close = info.id.clone();
        let renaming = field_of(&info.id);
        // One line (#1164): what the row cuts short is in its tooltip, whole.
        let tip: Option<SharedString> = renaming.is_none().then(|| {
            match (&line, crate::chat::attention_label(info.state, &p)) {
                (Some(line), _) => format!("{title}\n{line}"),
                (None, Some((state, _))) => format!("{title}\n{state}"),
                (None, None) => title.clone(),
            }
            .into()
        });
        let short = line.as_ref().map(|_| short_status(&info, &p));
        let name = match renaming {
            Some(input) => rename::field(input, "chat-row-rename", None, cx),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(title.clone())
                .into_any_element(),
        };
        section = section.child(
            div()
                .id(ElementId::Name(format!("chat-row-{}", info.id).into()))
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(28.))
                .px(px(8.))
                .rounded(px(9.))
                .cursor_pointer()
                .group(group.clone())
                .when_selected(selected, &p)
                .test_support()
                .when_some(tip, |row, tip| {
                    row.tooltip(move |_, cx| tooltip(tip.clone(), cx))
                })
                .child(agent_dot(info.state, ("chat-row-dot", ix), cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(name)
                        .children(short.map(|short| {
                            div()
                                .id(("chat-row-status", ix))
                                .test_support()
                                .flex_none()
                                .max_w(px(96.))
                                .truncate()
                                .text_size(m.text_xs)
                                .text_color(state_tone(info.state, &p).hsla())
                                .child(short)
                        })),
                )
                // Close the chat, as the agents overview's × does (#883):
                // shown on hover, and on the open chat's row.
                .child(
                    div()
                        .id(("chat-row-close", ix))
                        .test_support()
                        .flex_none()
                        .p(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(!selected, |b| {
                            b.invisible().group_hover(group, |s| s.visible())
                        })
                        .hover(|s| s.bg(p.surface_selected.hsla()))
                        .tooltip(|_, cx| tooltip("Close the chat", cx))
                        .child(icon(Icon::X, px(12.), p.text_subtle.hsla()))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            close_chat(close.clone(), cx);
                        }),
                )
                .on_click(move |e: &ClickEvent, window, cx| {
                    if e.click_count() == 2 {
                        rename::start(id.clone(), title.clone(), Place::Row, None, window, cx);
                    } else {
                        open_session(dock.clone(), id.clone(), window, cx);
                    }
                }),
        );
    }
    if let Some(list) = list.as_ref().filter(|_| !closed.is_empty()) {
        let list = list.clone();
        let chevron = if history_open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        section = section.child(
            div()
                .id("chat-history")
                .test_support()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .pt(px(6.))
                .pb(px(2.))
                .cursor_pointer()
                .text_size(m.text_label)
                .text_color(p.text_subtle.hsla())
                .hover(|s| s.text_color(p.text_muted.hsla()))
                .child(icon(chevron, px(12.), p.text_subtle.hsla()))
                .child("History")
                .on_click(move |_, _, cx| list.update(cx, |l, cx| l.toggle_history(cx))),
        );
        if history_open {
            for info in closed {
                let (dock, session) = (dock.clone(), info.id.clone());
                section = section.child(
                    div()
                        .id(ElementId::Name(format!("chat-closed-{}", info.id).into()))
                        .test_support()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(9.))
                        .cursor_pointer()
                        .text_color(p.text_subtle.hsla())
                        .hover(|s| s.bg(p.surface.hsla()).text_color(p.text_muted.hsla()))
                        .child(icon(Icon::History, px(12.), p.text_subtle.hsla()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(title_or_new(&info)),
                        )
                        .on_click(move |_, window, cx| {
                            reopen_chat(dock.clone(), session.clone(), window, cx);
                        }),
                );
            }
        }
    }
    if let Some(error) = error {
        section = section.child(
            div()
                .id("chat-list-error")
                .test_support()
                .px_2()
                .py_1()
                .text_size(m.text_sm)
                .text_color(p.sand.hsla())
                .child(error),
        );
    }
    if !actions.is_empty() {
        let mut row = div().flex().flex_wrap().gap(px(6.)).px_2().pb_1();
        for (provider, action) in actions {
            let dock = dock.clone();
            let label = action.label.clone();
            row = row.child(
                primary(
                    div()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(8.))
                        .text_size(m.text_sm),
                    cx,
                )
                .id(ElementId::Name(format!("chat-action-{}", action.id).into()))
                .test_support()
                .cursor_pointer()
                .child(label)
                .on_click(move |_, window, cx| {
                    press_action(dock.clone(), provider.clone(), action.clone(), window, cx)
                }),
            );
        }
        section = section.child(row);
    }
    section.into_any_element()
}

trait RowExt {
    fn when_selected(self, selected: bool, p: &coqo_ui::Palette) -> Self;
}

impl RowExt for coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
    fn when_selected(self, selected: bool, p: &coqo_ui::Palette) -> Self {
        if selected {
            self.bg(p.surface_selected.hsla()).text_color(p.text.hsla())
        } else {
            self.text_color(p.text_muted.hsla())
                .hover(|s| s.bg(p.surface.hsla()))
        }
    }
}
