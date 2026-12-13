// SPDX-License-Identifier: Apache-2.0

//! The Run tab (ADR 0066, docs/design/run.md): one run configuration in one
//! worktree. A header row with the run's state, its port, its command and
//! Stop or Run, Restart and Clear; the run's output in the terminal view
//! under it. The tab follows the run from [`RunActivity`]: a restart is a
//! new terminal, and the view moves to it. Closing the tab leaves the run
//! running.

use coqo_protocol::methods::{
    run::{self as rm, RUN_UNTRUSTED, RunInfo, RunParams, RunState, TrustParams, TrustRequest},
    terminal::TerminalId,
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    dock::TabItem,
    gpui::{
        AnyElement, App, Context, Entity, FocusHandle, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
        Styled as _, Subscription, Task, Window, div, px,
    },
    serde_json::{Value, json},
    widgets::{
        ButtonKind, FluentBuilder as _, Icon, TestSupportExt as _, compact_button, header_row,
        status_dot, tooltip,
    },
};

use super::{KIND, activity::RunActivity};
use crate::{
    daemon::{Daemon, DaemonError},
    terminal::TerminalView,
    workspace::Workspaces,
};

/// One run configuration's tab in one workspace. See the module docs.
pub struct RunTab {
    workspace: WorkspaceId,
    config: String,
    /// The terminal shown, and its view.
    output: Option<(TerminalId, Entity<TerminalView>)>,
    /// What the last action failed with.
    error: Option<String>,
    /// The shared file must be trusted before the run starts: what it runs.
    trust: Option<TrustRequest>,
    /// A call is in flight.
    busy: bool,
    /// The output had the focus when it was last drawn.
    output_focused: bool,
    /// Focus the output on the next draw: it replaced one that had it.
    refocus: bool,
    focus: FocusHandle,
    _runs: Option<Subscription>,
    _call: Option<Task<()>>,
}

impl std::fmt::Debug for RunTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunTab")
            .field("workspace", &self.workspace)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// The tab's key: one tab per configuration and workspace.
pub fn key(workspace: &WorkspaceId, config: &str) -> SharedString {
    format!("run:{}:{config}", workspace.0).into()
}

/// What a run's state says.
pub fn state_text(run: Option<&RunInfo>) -> String {
    match run.map(|r| r.state) {
        None => "Not running".into(),
        Some(RunState::Running) => "Running".into(),
        Some(RunState::Stopped) => "Stopped".into(),
        Some(RunState::Exited { code: Some(code) }) => format!("Exited with code {code}"),
        Some(RunState::Exited { code: None }) => "Ended by a signal".into(),
    }
}

impl RunTab {
    pub fn new(workspace: WorkspaceId, config: String, cx: &mut Context<Self>) -> Self {
        let runs = RunActivity::global(cx).map(|runs| {
            cx.observe(&runs, |this: &mut Self, _, cx| {
                this.follow(cx);
                cx.notify();
            })
        });
        let mut this = Self {
            workspace,
            config,
            output: None,
            error: None,
            trust: None,
            busy: false,
            output_focused: false,
            refocus: false,
            focus: cx.focus_handle(),
            _runs: runs,
            _call: None,
        };
        this.follow(cx);
        this
    }

    #[cfg(test)]
    pub fn config(&self) -> &str {
        &self.config
    }

    /// The run, if it ran in this daemon.
    pub fn run_info(&self, cx: &App) -> Option<RunInfo> {
        RunActivity::global(cx)?
            .read(cx)
            .get(&self.workspace, &self.config)
            .cloned()
    }

    /// The terminal the tab shows.
    pub fn shown_terminal(&self) -> Option<TerminalId> {
        self.output.as_ref().map(|(id, _)| *id)
    }

    /// The terminal view the tab shows.
    #[cfg(test)]
    pub fn output_view(&self) -> Option<&Entity<TerminalView>> {
        self.output.as_ref().map(|(_, v)| v)
    }

    /// What the last action failed with.
    #[cfg(test)]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The trust request on screen, if one.
    #[cfg(test)]
    pub fn trust_request(&self) -> Option<&TrustRequest> {
        self.trust.as_ref()
    }

    /// Show the run's current terminal.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.run_info(cx) else {
            self.output = None;
            return;
        };
        if self.shown_terminal() == Some(run.terminal) {
            return;
        }
        self.output = crate::terminal::view(run.terminal, cx).map(|v| (run.terminal, v));
        // A restart's new terminal takes over the old one's focus.
        self.refocus |= self.output_focused;
    }

    fn params(&self) -> RunParams {
        RunParams {
            workspace: self.workspace.clone(),
            config: self.config.clone(),
        }
    }

    /// Call `M`, then take in the run it answers with.
    fn call<M>(&mut self, params: M::Params, cx: &mut Context<Self>)
    where
        M: coqo_protocol::Method<Result = RunInfo>,
    {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<M>(params);
        self.busy = true;
        self.error = None;
        cx.notify();
        self._call = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.took(result, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn took(&mut self, result: Result<RunInfo, DaemonError>, cx: &mut Context<Self>) {
        match result {
            Ok(run) => {
                self.trust = None;
                self.chosen(cx);
                if let Some(runs) = RunActivity::global(cx) {
                    runs.update(cx, |runs, cx| runs.upsert(run, cx));
                }
                self.follow(cx);
            }
            Err(DaemonError::Rpc(e)) if e.code == RUN_UNTRUSTED => {
                self.trust = e
                    .data
                    .and_then(|d| coqo_ui::serde_json::from_value::<TrustRequest>(d).ok());
                if self.trust.is_none() {
                    self.error = Some(e.message);
                }
            }
            Err(DaemonError::Rpc(e)) => self.error = Some(e.message),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    /// Remember this configuration as the worktree's chosen one (the
    /// strip's Run button and Rerun act on it).
    fn chosen(&self, cx: &mut Context<Self>) {
        let Some(workspaces) = Workspaces::global(cx) else {
            return;
        };
        let current = workspaces
            .read(cx)
            .current()
            .is_some_and(|w| w.id == self.workspace);
        let same = workspaces.read(cx).state(super::SELECTED_KEY)
            == Some(&Value::String(self.config.clone()));
        if current && !same {
            let config = self.config.clone();
            workspaces
                .update(cx, |w, cx| {
                    let set = w.set_state(super::SELECTED_KEY, json!(config), cx);
                    // The strip's Run button shows it.
                    cx.notify();
                    set
                })
                .detach();
        }
    }

    /// Start the run (a running one stays as it is).
    pub fn run(&mut self, cx: &mut Context<Self>) {
        self.call::<rm::Start>(self.params(), cx);
    }

    /// Stop the run.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.call::<rm::Stop>(self.params(), cx);
    }

    /// Stop the run if it runs, and start it again.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.call::<rm::Restart>(self.params(), cx);
    }

    /// Run it, or restart it while it runs.
    pub fn rerun(&mut self, cx: &mut Context<Self>) {
        if self.run_info(cx).is_some_and(|r| r.state.is_running()) {
            self.restart(cx);
        } else {
            self.run(cx);
        }
    }

    /// Empty the output.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<rm::Clear>(self.params());
        self._call = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.error = Some(e.to_string());
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Trust the shared file as shown, then run.
    pub fn trust_and_run(&mut self, cx: &mut Context<Self>) {
        let (Some(request), Some(daemon)) = (self.trust.clone(), Daemon::global(cx)) else {
            return;
        };
        let trust = daemon.read(cx).request::<rm::Trust>(TrustParams {
            workspace: self.workspace.clone(),
            hash: request.hash,
        });
        let params = self.params();
        self.busy = true;
        cx.notify();
        self._call = Some(cx.spawn(async move |this, cx| {
            // A request goes out when it is made: the start waits for the
            // trust's answer, or the daemon could take it first and refuse.
            let result = match trust.await {
                Ok(()) => {
                    let start = cx.update(|cx| daemon.read(cx).request::<rm::Start>(params));
                    start.await
                }
                Err(e) => Err(e),
            };
            this.update(cx, |this, cx| {
                this.busy = false;
                this.took(result, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn cancel_trust(&mut self, cx: &mut Context<Self>) {
        self.trust = None;
        cx.notify();
    }

    fn render_header(&self, run: Option<&RunInfo>, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let running = run.is_some_and(|r| r.state.is_running());
        let failed = run.is_some_and(|r| r.state.failed());
        let dot = if running {
            p.green
        } else if failed {
            p.rose
        } else {
            p.text_subtle
        };
        let state = if self.busy && !running {
            "Starting…".to_owned()
        } else {
            state_text(run)
        };
        let port = run.and_then(|r| r.port).filter(|_| running);
        let command = run.map(|r| {
            let mut tip = format!("{}\nin {}", r.command, r.cwd);
            if let Some(agent) = &r.agent {
                tip.push_str(&format!(
                    "\nStarted by the agent {}",
                    agent.title.as_deref().unwrap_or(&agent.session)
                ));
            }
            (r.command.clone(), tip)
        });
        header_row(cx)
            .child(status_dot(dot, false))
            .child(
                div()
                    .id("run-tab-name")
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text.hsla())
                    .child(self.config.clone()),
            )
            .child(
                div()
                    .id("run-tab-state")
                    .test_support()
                    .flex_none()
                    .text_color(if failed { p.rose } else { p.text_muted }.hsla())
                    .child(state),
            )
            .children(port.map(|port| {
                let url = format!("http://localhost:{port}");
                div()
                    .id("run-tab-port")
                    .test_support()
                    .flex_none()
                    .px(px(8.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(m.radius_control)
                    .bg(p.surface.hsla())
                    .text_color(p.blue.hsla())
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_strong.hsla()))
                    .child(format!("localhost:{port}"))
                    .tooltip(|_, cx| tooltip("Open in the browser", cx))
                    .on_click(move |_, _, cx| cx.open_url(&url))
            }))
            .child(match command {
                Some((command, tip)) => {
                    let tip: SharedString = tip.into();
                    div()
                        .id("run-tab-command")
                        .test_support()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .text_ellipsis()
                        .font_family(m.font_mono.clone())
                        .text_color(p.text_subtle.hsla())
                        .child(command)
                        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                        .into_any_element()
                }
                None => div().flex_1().into_any_element(),
            })
            .child(if running {
                compact_button("run-tab-stop", "Stop", ButtonKind::Quiet, cx)
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
            } else {
                compact_button("run-tab-run", "Run", ButtonKind::Primary, cx)
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| this.run(cx)))
            })
            .child(
                compact_button("run-tab-restart", "Restart", ButtonKind::Quiet, cx)
                    .test_support()
                    .on_click(cx.listener(|this, _, _, cx| this.restart(cx))),
            )
            .when(run.is_some(), |row| {
                row.child(
                    compact_button("run-tab-clear", "Clear", ButtonKind::Quiet, cx)
                        .test_support()
                        .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                )
            })
            .into_any_element()
    }

    /// The `sand` card that asks to trust the shared file's commands.
    fn render_trust(&self, request: &TrustRequest, cx: &mut Context<Self>) -> AnyElement {
        super::trust_card("run-tab-trust", request, cx)
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .justify_end()
                    .child(
                        compact_button("run-tab-trust-cancel", "Cancel", ButtonKind::Quiet, cx)
                            .test_support()
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_trust(cx))),
                    )
                    .child(
                        compact_button(
                            "run-tab-trust-accept",
                            "Trust and run",
                            ButtonKind::Primary,
                            cx,
                        )
                        .test_support()
                        .on_click(cx.listener(|this, _, _, cx| this.trust_and_run(cx))),
                    ),
            )
            .test_support()
            .into_any_element()
    }
}

impl Render for RunTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let run = self.run_info(cx);
        // The tab's focus goes to its output; so does the focus a replaced
        // output had.
        if let Some((_, view)) = &self.output {
            let handle = TabItem::focus_handle(view.read(cx), cx);
            if let Some(handle) = handle {
                if self.refocus || self.focus.is_focused(window) {
                    window.focus(&handle, cx);
                }
                self.output_focused = handle.is_focused(window);
            }
            self.refocus = false;
        }
        let header = self.render_header(run.as_ref(), cx);
        let error = self.error.clone().map(|e| {
            div()
                .id("run-tab-error")
                .test_support()
                .flex_none()
                .px(px(12.))
                .py(px(6.))
                .text_size(m.text_sm)
                .text_color(p.rose.hsla())
                .child(e)
        });
        let body = if let Some(request) = self.trust.clone() {
            div()
                .flex_1()
                .p(px(12.))
                .child(self.render_trust(&request, cx))
                .into_any_element()
        } else if let Some((_, view)) = &self.output {
            div()
                .flex_1()
                .min_h_0()
                .p(px(10.))
                .child(view.clone())
                .into_any_element()
        } else {
            div()
                .id("run-tab-not-running")
                .test_support()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.text_subtle.hsla())
                .child(if run.is_some() {
                    "Output unavailable"
                } else {
                    "Not running"
                })
                .into_any_element()
        };
        div()
            .id("run-tab")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .children(error)
            .child(body)
    }
}

impl TabItem for RunTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.config.clone().into()
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::Play)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.workspace, &self.config))
    }

    fn save(&self, _: &App) -> Value {
        json!({ "workspace": self.workspace.0, "config": self.config })
    }

    /// The tab's own handle, which outlives its outputs; drawing it passes
    /// the focus on to the output.
    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}
