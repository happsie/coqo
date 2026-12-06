// SPDX-License-Identifier: Apache-2.0

//! One view of a mod, a tab or a side menu pane, for its window's workspace
//! (ADR 0055, "UI integration").
//!
//! It subscribes to `mods/view` with the window's workspace, and again when
//! the window switches workspace (or worktree) and when the daemon
//! reconnects. Each event is the instance's whole state: `ready` draws the
//! tree with [`ModView`]; the others draw a state with a way out:
//!
//! - loading: a spinner;
//! - off: "<Name> is turned off", **Open Mods settings**;
//! - missing: "The mod <id> isn't installed", **Open Mods settings**;
//! - crashed or stopped: "<Name> stopped", the reason's lines folded,
//!   **Restart** and **Show log**;
//! - failed or needs consent: the reason, **Open Mods settings**.
//!
//! A click with an `event` action goes to the mod (`mods/event`); what it
//! answers, and every other action, is performed in this window
//! ([`super::actions`]). An event the mod can't take (not running, too
//! slow) is said quietly under the view, never in a dialog.

use coqo_protocol::methods::codes::{MOD_NOT_RUNNING, MOD_TIMEOUT};
use coqo_protocol::methods::mods::{self as mm, IdParams, ViewParams, ViewState, ViewUpdate};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_protocol::modview::{ViewAction, ViewEvent};
use coqo_protocol::modwire::{ActionResult, ViewEventParams, ViewKind};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
        prelude::FluentBuilder as _, px,
    },
    modview::{ModView, ModViewEvent},
    widgets::{Icon, TestSupportExt as _, icon, spinner, tooltip},
};
use serde_json::Value;

use super::{Mods, actions, name_of};
use crate::daemon::{Daemon, DaemonError, DaemonEvent};
use crate::settings::widgets::button;
use crate::workspace::{Workspaces, WorkspacesEvent};

/// The title a view shows: the latest the mod rendered when it passes the
/// manifest's title checks (#1023), else the manifest's, else the view's
/// id.
pub fn shown_title(rendered: Option<&str>, manifest: Option<String>, view: &str) -> String {
    use coqo_mods::manifest::{MAX_VIEW_TITLE, title_problem};
    rendered
        .filter(|t| title_problem(t, MAX_VIEW_TITLE).is_none())
        .map(str::to_owned)
        .or(manifest)
        .unwrap_or_else(|| view.to_owned())
}

/// Which view of which mod, with what params.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewTarget {
    pub mod_id: String,
    /// The tab's or pane's id in the manifest.
    pub view: String,
    pub kind: ViewKind,
    /// A tab's params (`open_tab`'s); `null` for a pane.
    pub params: Value,
}

impl ViewTarget {
    /// Pane `pane` of mod `mod_id`.
    pub fn pane(mod_id: &str, pane: &str) -> Self {
        Self {
            mod_id: mod_id.to_owned(),
            view: pane.to_owned(),
            kind: ViewKind::Pane,
            params: Value::Null,
        }
    }

    /// Tab `tab` of mod `mod_id`, opened with `params`.
    pub fn tab(mod_id: &str, tab: &str, params: Value) -> Self {
        Self {
            mod_id: mod_id.to_owned(),
            view: tab.to_owned(),
            kind: ViewKind::Tab,
            params,
        }
    }

    /// The element id of a surface showing it.
    pub fn element_id(&self) -> SharedString {
        let kind = match self.kind {
            ViewKind::Tab => "tab",
            ViewKind::Pane => "pane",
        };
        format!("mod-{kind}-{}-{}", self.mod_id, self.view).into()
    }
}

/// A mod's tab or pane. See the module docs.
pub struct ModSurface {
    target: ViewTarget,
    /// The workspace it shows: the window's.
    workspace: Option<WorkspaceId>,
    workspaces: Option<Entity<Workspaces>>,
    /// The last `mods/view` event, whole.
    update: Option<ViewUpdate>,
    /// Why it couldn't subscribe.
    error: Option<String>,
    /// Why the last event didn't reach the mod, shown quietly.
    notice: Option<String>,
    /// The crashed state's lines are unfolded.
    unfolded: bool,
    view: Entity<ModView>,
    focus: FocusHandle,
    _stream: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ModSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModSurface")
            .field("target", &self.target)
            .field("workspace", &self.workspace)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl ModSurface {
    pub fn new(target: ViewTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = cx.new(ModView::new);
        let mut subscriptions = vec![cx.subscribe_in(
            &view,
            window,
            |this, _, ModViewEvent::Action(action, event), window, cx| {
                this.act(action.clone(), event.clone(), window, cx)
            },
        )];
        let workspaces = Workspaces::for_window(window, cx);
        if let Some(workspaces) = &workspaces {
            subscriptions.push(cx.subscribe_in(
                workspaces,
                window,
                |this, _, event, window, cx| {
                    if *event == WorkspacesEvent::CurrentChanged {
                        this.follow_workspace(window, cx);
                    }
                },
            ));
        }
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(
                cx.subscribe_in(&daemon, window, |this, _, event, window, cx| {
                    if *event == DaemonEvent::Connected {
                        this.subscribe(window, cx);
                    }
                }),
            );
        }
        if let Some(mods) = Mods::global(cx) {
            subscriptions.push(cx.observe(&mods, |_, _, cx| cx.notify()));
        }
        let mut surface = Self {
            target,
            workspace: None,
            workspaces,
            update: None,
            error: None,
            notice: None,
            unfolded: false,
            view,
            focus: cx.focus_handle(),
            _stream: None,
            _subscriptions: subscriptions,
        };
        surface.follow_workspace(window, cx);
        surface
    }

    /// What it shows.
    pub fn target(&self) -> &ViewTarget {
        &self.target
    }

    #[cfg(test)]
    /// The workspace it shows.
    pub fn workspace(&self) -> Option<&WorkspaceId> {
        self.workspace.as_ref()
    }

    /// The view's state, as last told.
    pub fn state(&self) -> Option<ViewState> {
        self.update.as_ref().map(|u| u.state)
    }

    #[cfg(test)]
    /// The last `mods/view` event.
    pub fn last_update(&self) -> Option<&ViewUpdate> {
        self.update.as_ref()
    }

    #[cfg(test)]
    /// What is said under the view about the last event, if anything.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The title: the latest the mod rendered, else its manifest's
    /// ([`shown_title`]).
    pub fn title(&self, cx: &App) -> SharedString {
        shown_title(
            self.update.as_ref().and_then(|u| u.title.as_deref()),
            self.manifest(cx).map(|(title, _)| title),
            &self.target.view,
        )
        .into()
    }

    /// The icon its manifest names, if Coqo has it.
    pub fn icon(&self, cx: &App) -> Option<Icon> {
        let (_, name) = self.manifest(cx)?;
        Icon::from_name(&name?)
    }

    /// The manifest's title and icon of this view.
    fn manifest(&self, cx: &App) -> Option<(String, Option<String>)> {
        let info = Mods::info(&self.target.mod_id, cx)?;
        let c = info.contributions;
        match self.target.kind {
            ViewKind::Tab => c
                .tabs
                .into_iter()
                .find(|t| t.id == self.target.view)
                .map(|t| (t.title, t.icon)),
            ViewKind::Pane => c
                .panes
                .into_iter()
                .find(|p| p.id == self.target.view)
                .map(|p| (p.title, p.icon)),
        }
    }

    /// Show `update` as if `mods/view` sent it (screenshots).
    #[cfg(test)]
    pub fn set_update_for_tests(
        &mut self,
        update: ViewUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._stream = None;
        self.workspace
            .get_or_insert_with(|| WorkspaceId("screenshot".into()));
        self.apply(update, window, cx);
    }

    /// Show the crash's folded lines (screenshots).
    #[cfg(test)]
    pub fn unfold_for_tests(&mut self, cx: &mut Context<Self>) {
        self.unfolded = true;
        cx.notify();
    }

    /// Follow the window's workspace: a new one subscribes again.
    fn follow_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self
            .workspaces
            .as_ref()
            .and_then(|w| w.read(cx).current())
            .map(|w| w.id.clone());
        if current != self.workspace || self._stream.is_none() {
            self.workspace = current;
            self.subscribe(window, cx);
        }
    }

    /// Subscribe to `mods/view` for the workspace, dropping (so releasing)
    /// the subscription before.
    fn subscribe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._stream = None;
        self.update = None;
        self.error = None;
        self.notice = None;
        cx.notify();
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            self.error = Some(DaemonError::NotConnected.to_string());
            return;
        };
        let params = ViewParams {
            mod_id: self.target.mod_id.clone(),
            view: self.target.view.clone(),
            kind: self.target.kind,
            workspace: workspace.0,
            params: self.target.params.clone(),
        };
        let subscribe = daemon.read(cx).subscribe::<mm::View>(params);
        self._stream = Some(cx.spawn_in(window, async move |this, cx| {
            let mut events = match subscribe.await {
                Ok(events) => events,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(e.to_string());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            while let Some(event) = events.next().await {
                let alive = this
                    .update_in(cx, |this, window, cx| match event {
                        Ok(update) => this.apply(update, window, cx),
                        Err(e) => {
                            this.error = Some(e.to_string());
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
        }));
    }

    fn apply(&mut self, update: ViewUpdate, window: &mut Window, cx: &mut Context<Self>) {
        if update.state == ViewState::Ready
            && let Some(tree) = &update.tree
        {
            self.view
                .update(cx, |view, cx| view.set_tree(tree, window, cx));
        }
        if update.state != ViewState::Crashed {
            self.unfolded = false;
        }
        self.update = Some(update);
        self.error = None;
        cx.notify();
    }

    /// What the view asks for: an event goes to the mod, the rest is
    /// performed here.
    fn act(
        &mut self,
        action: ViewAction,
        event: ViewEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ViewAction::Event { id } => self.send(id, event, window, cx),
            action => self.perform(action, window, cx),
        }
    }

    fn origin(&self) -> actions::Origin {
        actions::Origin {
            mod_id: self.target.mod_id.clone(),
            workspace: self.workspace.clone(),
        }
    }

    /// Perform `action` in this window, once this view is no longer being
    /// updated (it may open a tab, or show Settings).
    fn perform(&mut self, action: ViewAction, window: &mut Window, cx: &mut Context<Self>) {
        let origin = self.origin();
        window.defer(cx, move |window, cx| {
            actions::perform(action, &origin, window, cx)
        });
    }

    /// `mods/event`, then perform the action it answers with.
    fn send(&mut self, id: String, event: ViewEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(instance) = self.update.as_ref().map(|u| u.instance) else {
            return;
        };
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<mm::Event>(ViewEventParams {
            instance,
            id,
            kind: event.kind,
            value: event.value,
            values: event.values,
        });
        self.notice = None;
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(ActionResult { action: None }) => {}
                Ok(ActionResult {
                    action: Some(action),
                }) => {
                    let origin = this.origin();
                    window.defer(cx, move |window, cx| {
                        actions::perform_answer(action, &origin, window, cx)
                    });
                }
                Err(e) => {
                    this.notice = Some(event_error(&e));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// **Restart**: `mods/restart`, which also clears `crashed`.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<mm::Restart>(IdParams {
            id: self.target.mod_id.clone(),
        });
        cx.spawn(async move |this, cx| {
            if let Err(e) = request.await {
                this.update(cx, |this, cx| {
                    this.notice = Some(format!("Couldn't restart it: {e}"));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    // ---- drawing ----------------------------------------------------------------

    /// A state screen: centred, an icon, one line (the rest in its
    /// tooltip), then `extra` and the buttons.
    fn screen(
        &self,
        glyph: Option<(Icon, coqo_ui::Rgb)>,
        text: String,
        extra: Option<AnyElement>,
        buttons: Vec<AnyElement>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let full: SharedString = text.clone().into();
        div()
            .id("mod-view-state")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .p(px(16.))
            .children(glyph.map(|(g, color)| icon(g, px(22.), color.hsla())))
            .child(
                div()
                    .id("mod-view-message")
                    .test_support()
                    .max_w_full()
                    .truncate()
                    .text_color(p.text_muted.hsla())
                    .aria_label(full.clone())
                    .tooltip(move |_, cx| tooltip(full.clone(), cx))
                    .child(text),
            )
            .children(extra)
            .when(!buttons.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_center()
                        .gap(px(8.))
                        .children(buttons),
                )
            })
            .into_any_element()
    }

    fn settings_button(&self, cx: &Context<Self>) -> AnyElement {
        let mod_id = self.target.mod_id.clone();
        button("mod-view-settings", "Open Mods settings", false, cx)
            .on_click(move |_, window, cx| actions::open_settings(&mod_id, window, cx))
            .into_any_element()
    }

    /// The crashed state's reason: its first line, and the rest folded.
    fn folded_lines(&self, message: &str, cx: &Context<Self>) -> Option<AnyElement> {
        let t = cx.tokens();
        let p = &t.palette;
        let rest: Vec<&str> = message.lines().skip(1).collect();
        if rest.is_empty() {
            return None;
        }
        let open = self.unfolded;
        let count = rest.len();
        let toggle = div()
            .id("mod-view-fold")
            .test_support()
            .flex()
            .items_center()
            .gap(px(4.))
            .cursor_pointer()
            .text_size(t.metrics.text_xs)
            .text_color(p.text_subtle.hsla())
            .child(icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                px(12.),
                p.text_subtle.hsla(),
            ))
            .child(format!(
                "Last {count} line{} of its log",
                if count == 1 { "" } else { "s" }
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                this.unfolded = !this.unfolded;
                cx.notify();
            }));
        let lines = open.then(|| {
            div()
                .id("mod-view-lines")
                .test_support()
                .max_w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(9.))
                .bg(p.surface.hsla())
                .font_family(t.metrics.font_mono.clone())
                .text_size(t.metrics.text_xs)
                .text_color(p.text_muted.hsla())
                .children(
                    rest.iter()
                        .map(|l| div().truncate().child(SharedString::from((*l).to_owned()))),
                )
        });
        Some(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .max_w_full()
                .child(toggle)
                .children(lines)
                .into_any_element(),
        )
    }

    fn body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let name = name_of(&self.target.mod_id, cx);
        if self.workspace.is_none() {
            return self.screen(
                None,
                "Open a folder to see this view".into(),
                None,
                vec![],
                cx,
            );
        }
        let Some(update) = self.update.clone() else {
            if let Some(error) = self.error.clone() {
                return self.screen(
                    Some((Icon::CircleAlert, p.text_subtle)),
                    format!("Coqo can't show this view: {error}"),
                    None,
                    vec![],
                    cx,
                );
            }
            return self.loading(cx);
        };
        let reason = |fallback: &str| {
            update
                .message
                .as_ref()
                .and_then(|m| m.lines().next())
                .map_or_else(|| fallback.to_owned(), str::to_owned)
        };
        match update.state {
            ViewState::Loading => self.loading(cx),
            ViewState::Ready => {
                let notice = self.notice.clone().map(|text| {
                    let full: SharedString = text.clone().into();
                    div()
                        .id("mod-view-notice")
                        .test_support()
                        .flex_none()
                        .px(px(12.))
                        .pb(px(6.))
                        .truncate()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .tooltip(move |_, cx| tooltip(full.clone(), cx))
                        .child(text)
                });
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(self.view.clone()))
                    .children(notice)
                    .into_any_element()
            }
            ViewState::Off => {
                let settings = self.settings_button(cx);
                self.screen(
                    Some((Icon::Box, p.text_subtle)),
                    format!("{name} is turned off"),
                    None,
                    vec![settings],
                    cx,
                )
            }
            ViewState::Missing => {
                let settings = self.settings_button(cx);
                self.screen(
                    Some((Icon::Box, p.text_subtle)),
                    format!("The mod {} isn't installed", self.target.mod_id),
                    None,
                    vec![settings],
                    cx,
                )
            }
            ViewState::Crashed | ViewState::Stopped => {
                let lines = update
                    .message
                    .as_deref()
                    .and_then(|m| self.folded_lines(m, cx));
                let restart = button("mod-view-restart", "Restart", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.restart(cx)))
                    .into_any_element();
                let mod_id = self.target.mod_id.clone();
                let log = button("mod-view-log", "Show log", false, cx)
                    .on_click(move |_, window, cx| actions::open_log(&mod_id, window, cx))
                    .into_any_element();
                let text = match update.message.as_deref().and_then(|m| m.lines().next()) {
                    Some(first) => format!("{name} stopped: {first}"),
                    None => format!("{name} stopped"),
                };
                self.screen(
                    Some((Icon::CircleAlert, p.rose)),
                    text,
                    lines,
                    vec![restart, log],
                    cx,
                )
            }
            ViewState::Failed => {
                let settings = self.settings_button(cx);
                self.screen(
                    Some((Icon::CircleAlert, p.rose)),
                    reason(&format!("{name} can't start")),
                    None,
                    vec![settings],
                    cx,
                )
            }
            ViewState::NeedsConsent => {
                let settings = self.settings_button(cx);
                self.screen(
                    Some((Icon::ShieldAlert, p.sand)),
                    reason(&format!("{name} needs your agreement again")),
                    None,
                    vec![settings],
                    cx,
                )
            }
        }
    }

    /// "Mod · <name>" above the view, in every state: Coqo draws it outside
    /// the mod's tree, so no view passes for one of Coqo's own (#1023).
    fn marker(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let name = name_of(&self.target.mod_id, cx);
        let tip: SharedString =
            format!("Drawn by the mod {}, not by Coqo", self.target.mod_id).into();
        div()
            .id("mod-view-marker")
            .test_support()
            .aria_label(SharedString::from(format!("Mod · {name}")))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .pt(px(8.))
            .text_size(t.metrics.text_xs)
            .text_color(p.text_subtle.hsla())
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .child(crate::alerts::view::mod_chip("mod-view-marker-chip", cx))
            .child(div().min_w_0().truncate().child(name))
            .into_any_element()
    }

    fn loading(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        div()
            .id("mod-view-loading")
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(spinner("mod-view-spinner", px(16.), t.palette.sand.hsla()))
            .into_any_element()
    }
}

/// How an event that didn't reach the mod is said.
fn event_error(e: &DaemonError) -> String {
    match e.code() {
        Some(MOD_NOT_RUNNING) => "The mod isn't running, so that did nothing".into(),
        Some(MOD_TIMEOUT) => "The mod didn't answer in time".into(),
        _ => format!("That didn't reach the mod: {e}"),
    }
}

impl Focusable for ModSurface {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ModSurface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let marker = self.marker(cx);
        let body = self.body(cx);
        div()
            .id(self.target.element_id())
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(marker)
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
    }
}
