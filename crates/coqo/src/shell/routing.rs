// SPDX-License-Identifier: Apache-2.0

//! Where an alert or an agent session takes the window (part of the
//! [`Shell`]): the toast of an alert that needs you, opening what an alert
//! or a session points at (in this window, the window that shows its
//! workspace, or once this window has switched to it), and the welcome
//! back banner.

use std::rc::Rc;

use coqo_protocol::methods::{
    agents::SessionId,
    alerts::{Alert, AlertTarget, FileLocation},
    editor::{Position, Range},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::gpui::{
    AnyElement, AnyWindowHandle, App, Context, Entity, IntoElement, ParentElement as _,
    Styled as _, Window, deferred, div, px,
};

use super::Shell;
use crate::{
    agents::{
        self, AgentTarget,
        away::{self, BannerActions, Presence},
    },
    alerts::{self, AlertCenter, TOAST_FOR},
    chat,
    daemon::Daemon,
    inbox::Inbox,
    questions::{self, navigate},
    workspace::Workspaces,
};

impl Shell {
    // ---- alerts ------------------------------------------------------------

    /// The agent sessions whose chats are on screen: the shown tab of each
    /// tab group.
    pub fn visible_sessions(&self, cx: &App) -> Vec<SessionId> {
        // A place shown: no chat is on screen.
        if self.shows_place(cx) {
            return Vec::new();
        }
        let dock = self.dock.read(cx);
        dock.tree()
            .groups()
            .into_iter()
            .filter_map(|g| g.active_tab())
            .filter_map(|id| dock.tab(id))
            .filter(|tab| tab.kind(cx) == chat::KIND)
            .filter_map(|tab| tab.key(cx))
            .map(|key| SessionId(key.to_string()))
            .collect()
    }

    /// The toast shown now, if any.
    #[cfg(test)]
    pub fn toast(&self) -> Option<&Alert> {
        self.toast.as_ref()
    }

    /// Whether an alert or agent still waits for its workspace to open.
    #[cfg(test)]
    pub fn has_pending_for_tests(&self) -> bool {
        self.pending_alert.is_some() || self.pending_agent.is_some()
    }

    /// Show `alert` as the toast, for screenshots.
    #[cfg(test)]
    pub fn show_toast_for_tests(&mut self, alert: Alert) {
        self.toast = Some(alert);
    }

    /// Show a new alert that needs you as a toast, in the app's active
    /// window only, unless this window shows its session's chat or
    /// do-not-disturb is on.
    pub(super) fn maybe_toast(
        &mut self,
        alert: &Alert,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let quiet = AlertCenter::global(cx).is_none_or(|c| c.read(cx).do_not_disturb());
        let active = Workspaces::global(cx).map(|w| w.entity_id());
        let shown = alert
            .session
            .as_ref()
            .is_some_and(|s| self.visible_sessions(cx).contains(s));
        if !alert.kind.needs_you() || quiet || shown || active != Some(self.workspaces.entity_id())
        {
            return;
        }
        self.toast = Some(alert.clone());
        let id = alert.id;
        self._toast_timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(TOAST_FOR).await;
            this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|t| t.id == id) {
                    this.toast = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    pub(super) fn hide_toast(&mut self, cx: &mut Context<Self>) {
        if self.toast.take().is_some() {
            self._toast_timer = None;
            cx.notify();
        }
    }

    /// Open where `alert` points (the chat tab, the question's code, a
    /// file) and mark it read. An alert of another workspace switches this
    /// window to it first, or focuses the window that shows it.
    pub fn open_alert(&mut self, alert: Alert, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(center) = AlertCenter::global(cx) {
            center.update(cx, |c, cx| c.mark_read(vec![alert.id], cx));
        }
        self.hide_toast(cx);
        // A pull request's alert opens in the Pull requests place, whatever
        // workspace the window has (#1231).
        if matches!(alert.target, Some(AlertTarget::ChangeRequest { .. })) {
            self.follow_alert(&alert, window, cx);
            return;
        }
        let current = self.workspaces.read(cx).current().map(|w| w.id.clone());
        let Some(workspace) = alert
            .workspace
            .clone()
            .filter(|w| Some(w) != current.as_ref())
        else {
            self.follow_alert(&alert, window, cx);
            return;
        };
        if let Some((handle, shell)) = self.other_window_showing(&workspace, cx) {
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    shell.update(cx, |shell, cx| shell.follow_alert(&alert, window, cx));
                })
                .ok();
            return;
        }
        self.pending_alert = Some(alert);
        self.workspaces
            .update(cx, |w, cx| w.switch_to(workspace, cx));
    }

    /// An alert or agent waiting for its workspace to open is forgotten once
    /// that open is over without showing it (it failed, or the user went
    /// elsewhere meanwhile), or it would fire on a later, unrelated switch.
    /// While the daemon is away the open is retried on reconnect: kept.
    pub(super) fn drop_stale_pending(&mut self, cx: &mut Context<Self>) {
        let workspaces = self.workspaces.read(cx);
        let waiting = workspaces.is_opening()
            || !Daemon::global(cx).is_some_and(|d| d.read(cx).is_connected());
        if waiting {
            return;
        }
        let current = workspaces.current().map(|w| w.id.clone());
        if self
            .pending_alert
            .as_ref()
            .is_some_and(|a| a.workspace != current)
        {
            self.pending_alert = None;
        }
        if self
            .pending_agent
            .as_ref()
            .is_some_and(|(w, _)| Some(w) != current.as_ref())
        {
            self.pending_agent = None;
        }
        if self
            .pending_recent
            .as_ref()
            .is_some_and(|(w, _)| Some(w) != current.as_ref())
        {
            self.pending_recent = None;
        }
    }

    /// Open a Ctrl/Cmd+E entry in its own workspace: show it first (or
    /// focus the window that shows it), then open the entry there.
    pub fn open_recent(
        &mut self,
        workspace: WorkspaceId,
        target: crate::files::recent::RecentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.workspaces.read(cx).current().map(|w| w.id.clone());
        if Some(&workspace) == current.as_ref() {
            crate::files::recent::open_target(&self.dock, &workspace, &target, window, cx);
            return;
        }
        if let Some((handle, shell)) = self.other_window_showing(&workspace, cx) {
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    shell.update(cx, |shell, cx| {
                        shell.open_recent(workspace, target, window, cx)
                    });
                })
                .ok();
            return;
        }
        self.pending_recent = Some((workspace.clone(), target));
        self.workspaces
            .update(cx, |w, cx| w.switch_to(workspace, cx));
    }

    pub(super) fn open_pending_recent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.workspaces.read(cx).current().map(|w| w.id.clone());
        if self
            .pending_recent
            .as_ref()
            .is_some_and(|(w, _)| Some(w) == current.as_ref())
            && let Some((workspace, target)) = self.pending_recent.take()
        {
            crate::files::recent::open_target(&self.dock, &workspace, &target, window, cx);
        }
    }

    pub(super) fn open_pending_alert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.workspaces.read(cx).current().map(|w| w.id.clone());
        if self
            .pending_alert
            .as_ref()
            .is_some_and(|a| a.workspace.is_some() && a.workspace == current)
            && let Some(alert) = self.pending_alert.take()
        {
            self.follow_alert(&alert, window, cx);
        }
    }

    /// Open where `alert` points, in this window's workspace.
    pub(super) fn follow_alert(
        &mut self,
        alert: &Alert,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let workspace = alert
            .workspace
            .clone()
            .or_else(|| self.workspaces.read(cx).current().map(|w| w.id.clone()));
        let chat_of = |session: &SessionId, this: &Self, window: &mut Window, cx: &mut App| {
            chat::open_session(this.dock.downgrade(), session.clone(), window, cx);
        };
        match &alert.target {
            Some(AlertTarget::Skeleton { skeleton, .. }) => {
                crate::skeleton::open(&self.dock, skeleton.clone(), window, cx);
            }
            Some(AlertTarget::Session { session })
            | Some(AlertTarget::Question {
                session,
                location: None,
                ..
            }) => chat_of(session, self, window, cx),
            // The question's code, with its popover open (once the
            // question is listed in the tab's workspace).
            Some(AlertTarget::Question {
                question,
                location: Some(location),
                ..
            }) => {
                if let Some(workspace) = workspace {
                    let (root, path, range) = file_target(location);
                    let file = self.open_file_at(workspace, root, path, range, window, cx);
                    if let Some(file) = file {
                        file.update(cx, |file, cx| {
                            file.show_question(*question, true, true, window, cx)
                        });
                    }
                }
            }
            Some(AlertTarget::File { location }) => {
                if let Some(workspace) = workspace {
                    let (root, path, range) = file_target(location);
                    self.open_file_at(workspace, root, path, range, window, cx);
                }
            }
            // A PR inbox alert (#104): its row in the inbox, and its PR view
            // beside it, in the Pull requests place.
            Some(AlertTarget::ChangeRequest { id }) => {
                let id = id.clone();
                self.with_place(window, cx, move |dock, window, cx| {
                    super::show_inbox_in(dock, window, cx);
                    if let Some(inbox) = Inbox::global(cx) {
                        let id = id.clone();
                        inbox.update(cx, |inbox, cx| inbox.reveal(id, cx));
                    }
                    crate::pr_view::open(dock, id, window, cx);
                });
            }
            // A mod's own tab (#938): opened as the mod's `open_tab` action
            // opens it.
            Some(AlertTarget::ModTab {
                mod_id,
                tab,
                params,
            }) => crate::mods::actions::open_tab(mod_id, tab, params.clone(), window, cx),
            // A mod's proposed edit (#939): its review tab.
            Some(AlertTarget::ModProposal { proposal, .. }) => {
                crate::mods::proposal::open(&self.dock, proposal.clone(), window, cx);
            }
            None => {
                if let Some(session) = &alert.session {
                    chat_of(session, self, window, cx);
                }
            }
        }
    }

    // ---- agents overview --------------------------------------------------

    /// Another window that shows `workspace`, and its shell. (Its
    /// [`Workspaces`] tell, not the shells: this one is mid-update.)
    pub(super) fn other_window_showing(
        &self,
        workspace: &WorkspaceId,
        cx: &App,
    ) -> Option<(AnyWindowHandle, Entity<Shell>)> {
        let handle = Workspaces::window_showing(workspace, cx).filter(|h| *h != self.window)?;
        Some((handle, Self::of_window(handle, cx)?))
    }

    /// Take an agent session's next step (its chat, the question it waits
    /// on) and mark its alerts read. A session of another workspace
    /// switches this window there first, or focuses the window that shows
    /// it.
    pub fn open_agent(
        &mut self,
        workspace: Option<WorkspaceId>,
        target: AgentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(center) = AlertCenter::global(cx) {
            let session = target.session().clone();
            center.update(cx, |c, cx| c.seen(&[session], cx));
        }
        let current = self.workspaces.read(cx).current().map(|w| w.id.clone());
        let Some(workspace) = workspace.filter(|w| Some(w) != current.as_ref()) else {
            self.follow_agent(&target, window, cx);
            return;
        };
        if let Some((handle, shell)) = self.other_window_showing(&workspace, cx) {
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    shell.update(cx, |shell, cx| shell.follow_agent(&target, window, cx));
                })
                .ok();
            return;
        }
        self.pending_agent = Some((workspace.clone(), target));
        self.workspaces
            .update(cx, |w, cx| w.switch_to(workspace, cx));
    }

    pub(super) fn open_pending_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.workspaces.read(cx).current().map(|w| w.id.clone());
        if self
            .pending_agent
            .as_ref()
            .is_some_and(|(w, _)| Some(w) == current.as_ref())
            && let Some((_, target)) = self.pending_agent.take()
        {
            self.follow_agent(&target, window, cx);
        }
    }

    /// Take `target` in this window's workspace.
    pub(super) fn follow_agent(
        &mut self,
        target: &AgentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            AgentTarget::Question { session, question } => {
                let known = self
                    .workspaces
                    .read(cx)
                    .current()
                    .map(|w| w.id.clone())
                    .and_then(|w| questions::questions_for(&w, cx))
                    .is_some_and(|store| store.read(cx).get(*question).is_some());
                if known {
                    navigate::open_question(&self.dock, &self.workspaces, *question, window, cx);
                } else {
                    chat::open_session(self.dock.downgrade(), session.clone(), window, cx);
                }
            }
            AgentTarget::Chat(session) => {
                chat::open_session(self.dock.downgrade(), session.clone(), window, cx);
            }
            AgentTarget::Skeleton { skeleton, .. } => {
                crate::skeleton::open(&self.dock, skeleton.clone(), window, cx);
            }
            AgentTarget::Walkthrough {
                session,
                walkthrough,
            } => {
                let workspace = self.workspaces.read(cx).current().map(|w| w.id.clone());
                match workspace {
                    Some(workspace) => {
                        crate::walkthrough::open(
                            &self.dock,
                            workspace,
                            walkthrough.clone(),
                            None,
                            window,
                            cx,
                        );
                    }
                    None => chat::open_session(self.dock.downgrade(), session.clone(), window, cx),
                }
            }
        }
    }

    /// The welcome back banner, if the UI was away and it isn't dismissed.
    pub(super) fn render_welcome(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let presence = Presence::global(cx)?;
        let welcome = presence.read(cx).welcome()?.clone();
        let (shell, rail) = (cx.entity().downgrade(), self.rail.downgrade());
        let actions = BannerActions {
            open: Rc::new(move |info, window, cx| {
                let info = info.clone();
                shell
                    .update(cx, |shell, cx| {
                        let target = agents::target_of(&info, cx);
                        let workspace = info.workspace.clone().map(WorkspaceId);
                        shell.open_agent(workspace, target, window, cx);
                    })
                    .ok();
            }),
            alerts: Rc::new(move |_, cx| {
                rail.update(cx, |rail, cx| {
                    if !rail.alerts_open() {
                        rail.toggle_alerts(cx);
                    }
                })
                .ok();
            }),
            dismiss: Rc::new(move |_, cx| {
                presence.update(cx, |p, cx| p.dismiss(cx));
            }),
        };
        Some(away::banner(&welcome, &actions, cx))
    }

    pub(super) fn render_toast(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Gone once it is read, resolved or dismissed (here or elsewhere).
        let center = AlertCenter::global(cx)?;
        let id = self.toast.as_ref()?.id;
        let Some(alert) = center.read(cx).get(id).filter(|a| a.is_unread()).cloned() else {
            self.toast = None;
            self._toast_timer = None;
            return None;
        };
        let (open, later) = (cx.entity().downgrade(), cx.entity().downgrade());
        let card = alerts::view::toast(
            &alert,
            Rc::new(move |alert, window, cx| {
                let alert = alert.clone();
                open.update(cx, |shell, cx| shell.open_alert(alert, window, cx))
                    .ok();
            }),
            Rc::new(move |_, cx| {
                later.update(cx, |shell, cx| shell.hide_toast(cx)).ok();
            }),
            cx,
        );
        Some(
            deferred(div().absolute().right(px(18.)).bottom(px(40.)).child(card))
                .with_priority(4)
                .into_any_element(),
        )
    }
}

/// Where a file target opens: root, path and the line as a range.
fn file_target(location: &FileLocation) -> (RootId, String, Option<Range>) {
    let range = location.line.map(|line| {
        let at = Position { line, character: 0 };
        Range::new(at, at)
    });
    (location.root, location.path.clone(), range)
}
