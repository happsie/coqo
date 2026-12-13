// SPDX-License-Identifier: Apache-2.0

//! The worktree strip's **Run** button and its dropdown (docs/design/run.md,
//! "The Run button"): the chosen configuration's name, a click that runs it
//! (or shows its Run tab while it runs), and a chevron that lists the
//! worktree's configurations with their state, port and Stop, the files'
//! problems, and the two Edit items. Every run starts in its Run tab, which
//! asks to trust a shared file there.

use coqo_protocol::methods::{
    run::{self as rm, RunConfig, RunConfigs, RunInfo, RunSource, RunState},
    workspace::{WorkspaceId, WorkspaceInfo},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::Dock,
    gpui::{
        AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
        Pixels, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
        Task, Window, anchored, div, px,
    },
    popup::{below, popup},
    widgets::{
        ButtonSize, FluentBuilder as _, Icon, TestSupportExt as _, icon, icon_button_sized,
        menu_item, section_label, strip_icon_button, strip_pill, tooltip,
    },
};
use serde_json::{Value, json};

use super::{RunActivity, SELECTED_KEY};
use crate::{
    daemon::Daemon,
    workspace::{Workspaces, WorkspacesEvent},
};

/// The most of the strip the chosen configuration's name takes.
const NAME_MAX: Pixels = px(160.);

/// How long after a press outside closed the dropdown its chevron's
/// click (the same press) leaves it closed.
const REOPEN_GUARD: std::time::Duration = std::time::Duration::from_millis(300);

/// The dropdown's least width.
const MENU_WIDTH: Pixels = px(280.);

/// The Run button, its chevron and its dropdown, for one window.
pub struct RunButton {
    workspaces: Entity<Workspaces>,
    dock: Entity<Dock>,
    /// The window's worktree's configurations, as last read.
    configs: Option<(WorkspaceId, RunConfigs)>,
    /// Reading them failed.
    error: Option<String>,
    /// The dropdown is open.
    open: bool,
    /// When a press outside closed the dropdown: the press's own click on
    /// the chevron must not open it again.
    closed_out_at: Option<std::time::Instant>,
    _subscriptions: Vec<Subscription>,
    _load: Option<Task<()>>,
}

impl RunButton {
    pub fn new(workspaces: Entity<Workspaces>, dock: Entity<Dock>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![
            cx.observe(&workspaces, |_, _, cx| cx.notify()),
            cx.subscribe(&workspaces, |this, _, event, cx| {
                if *event == WorkspacesEvent::CurrentChanged {
                    this.open = false;
                    this.load(cx);
                }
            }),
        ];
        if let Some(runs) = RunActivity::global(cx) {
            subscriptions.push(cx.observe(&runs, |_, _, cx| cx.notify()));
        }
        let mut this = Self {
            workspaces,
            dock,
            configs: None,
            error: None,
            open: false,
            closed_out_at: None,
            _subscriptions: subscriptions,
            _load: None,
        };
        this.load(cx);
        this
    }

    /// The strip's room the button and its chevron take (none where they
    /// don't show), for the pills to leave.
    pub fn width(&self, window: &Window, cx: &App) -> Pixels {
        use coqo_ui::widgets::{STRIP_PILL_GAP, STRIP_PILL_PAD};
        if !self.shown(cx) {
            return px(0.);
        }
        let m = &cx.tokens().metrics;
        let label = self.chosen(cx).unwrap_or_else(|| "Run".into());
        let run = window.text_style().to_run(label.len());
        let text = window
            .text_system()
            .shape_line(label.into(), m.text_md, &[run], None)
            .width
            .min(NAME_MAX);
        px(STRIP_PILL_PAD * 2. + 13. + STRIP_PILL_GAP + 2. + 2.) + text + m.strip_item
    }

    /// The window shows a worktree or folder (not Home, Pull requests or
    /// no workspace).
    fn shown(&self, cx: &App) -> bool {
        self.current(cx)
            .is_some_and(|w| !w.home && !self.workspaces.read(cx).shows_pull_requests())
    }

    fn current(&self, cx: &App) -> Option<WorkspaceInfo> {
        self.workspaces.read(cx).current().cloned()
    }

    /// The window's worktree's chosen configuration.
    pub fn chosen(&self, cx: &App) -> Option<String> {
        let w = self.workspaces.read(cx);
        w.current()?;
        w.state(SELECTED_KEY)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    /// The configurations as last read, when they are the window's
    /// worktree's.
    pub fn configs(&self, cx: &App) -> Option<&RunConfigs> {
        let current = self.current(cx)?;
        self.configs
            .as_ref()
            .filter(|(ws, _)| *ws == current.id)
            .map(|(_, c)| c)
    }

    /// The dropdown is open.
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Read the window's worktree's configurations again.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.current(cx).filter(|w| !w.home) else {
            return;
        };
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<rm::Configs>(rm::ConfigsParams {
            workspace: current.id.clone(),
        });
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(configs) => {
                        this.configs = Some((current.id, configs));
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Open the dropdown (reading the files again), or close it.
    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        let just_closed = self
            .closed_out_at
            .is_some_and(|t| t.elapsed() < REOPEN_GUARD);
        if !self.open && just_closed {
            return;
        }
        self.open = !self.open;
        if self.open {
            self.load(cx);
        }
        cx.notify();
    }

    /// Open the dropdown, reading the files again.
    pub fn open_menu(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            self.open = true;
            self.load(cx);
            cx.notify();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    fn run_of(&self, config: &str, cx: &App) -> Option<RunInfo> {
        let current = self.current(cx)?;
        RunActivity::global(cx)?
            .read(cx)
            .get(&current.id, config)
            .cloned()
    }

    /// The button's click: run the chosen configuration (show it while it
    /// runs), or open the dropdown while none is chosen.
    pub fn click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.chosen(cx) {
            Some(config) => self.pick(config, window, cx),
            None => self.toggle(cx),
        }
    }

    /// Choose `config` for the worktree and run it, or show its Run tab
    /// while it runs.
    pub fn pick(&mut self, config: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self.current(cx) else {
            return;
        };
        self.open = false;
        if self.chosen(cx).as_deref() != Some(&config) {
            let value = json!(config);
            self.workspaces
                .update(cx, |w, cx| {
                    let set = w.set_state(SELECTED_KEY, value, cx);
                    cx.notify();
                    set
                })
                .detach();
        }
        let running = self
            .run_of(&config, cx)
            .is_some_and(|r| r.state.is_running());
        if running {
            super::open(&self.dock, &current.id, &config, window, cx);
        } else {
            super::start(&self.dock, &current.id, &config, window, cx);
        }
        cx.notify();
    }

    fn stop(&mut self, config: &str, cx: &mut Context<Self>) {
        if let Some(current) = self.current(cx) {
            super::stop(&current.id, config, cx);
        }
    }

    fn render_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let chosen = self.chosen(cx);
        let run = chosen.as_deref().and_then(|c| self.run_of(c, cx));
        let running = run.as_ref().is_some_and(|r| r.state.is_running());
        let config = chosen.as_deref().and_then(|c| {
            self.configs(cx)?
                .configs
                .iter()
                .find(|x| x.name == c)
                .cloned()
        });
        let label: SharedString = chosen.clone().unwrap_or_else(|| "Run".into()).into();
        let tip: SharedString = match &chosen {
            None => "Run configurations".into(),
            Some(name) => {
                let mut lines = vec![if running {
                    format!("Show {name}")
                } else {
                    format!("Run {name}")
                }];
                let command = run
                    .as_ref()
                    .map(|r| r.command.clone())
                    .or_else(|| config.as_ref().map(|c| c.command.clone()));
                lines.extend(command);
                if running && let Some(port) = run.as_ref().and_then(|r| r.port) {
                    lines.push(format!("localhost:{port}"));
                }
                lines.join("\n").into()
            }
        };
        let glyph = if running { p.green } else { p.text_subtle };
        strip_pill("run-button", false, cx)
            .test_support()
            .child(icon(Icon::Play, px(13.), glyph.hsla()))
            .child(
                div()
                    .max_w(NAME_MAX)
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(p.text_muted.hsla())
                    .text_size(m.text_md)
                    .child(label),
            )
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .on_click(cx.listener(|this, _, window, cx| this.click(window, cx)))
            .into_any_element()
    }

    fn render_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut card = popup("run-menu-card", cx)
            .test_support()
            .min_w(MENU_WIDTH)
            .max_w(px(420.))
            .py(px(4.))
            .text_size(m.text_sm)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.closed_out_at = Some(std::time::Instant::now());
                this.close(cx);
            }));
        let configs = self.configs(cx);
        let mut any = false;
        for (source, caption) in [
            (RunSource::Shared, "Shared"),
            (RunSource::Personal, "Personal"),
        ] {
            let rows: Vec<&RunConfig> = configs
                .map(|c| c.configs.iter().filter(|x| x.source == source).collect())
                .unwrap_or_default();
            if rows.is_empty() {
                continue;
            }
            any = true;
            card = card.child(section_label(caption, cx).px(px(12.)));
            for config in rows {
                card = card.child(self.render_row(config, cx));
            }
        }
        if !any {
            let text = if configs.is_none() && self.error.is_none() {
                "Loading…"
            } else {
                "No run configurations"
            };
            card = card.child(
                div()
                    .id("run-menu-empty")
                    .test_support()
                    .px(px(12.))
                    .py(px(4.))
                    .text_color(p.text_subtle.hsla())
                    .child(text),
            );
        }
        let problems = configs.map(|c| c.problems.clone()).unwrap_or_default();
        for (ix, problem) in problems.into_iter().enumerate() {
            let line = match &problem.config {
                Some(config) => format!("{} ({config}): {}", problem.file, problem.message),
                None => format!("{}: {}", problem.file, problem.message),
            };
            let tip: SharedString = line.clone().into();
            card = card.child(
                div()
                    .id(("run-menu-problem", ix))
                    .test_support()
                    .mx(px(12.))
                    .my(px(2.))
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .child(line)
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            );
        }
        if let Some(error) = &self.error {
            card = card.child(
                div()
                    .id("run-menu-error")
                    .test_support()
                    .mx(px(12.))
                    .my(px(2.))
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .child(error.clone()),
            );
        }
        card = card
            .child(
                div()
                    .h(px(1.))
                    .mx(px(8.))
                    .my(px(4.))
                    .bg(p.border_strong.hsla()),
            )
            .child(
                menu_item("run-menu-edit", cx)
                    .test_support()
                    .text_color(p.text.hsla())
                    .child("Edit run configurations")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(cx);
                        window.dispatch_action(Box::new(super::EditRunConfigs), cx);
                    })),
            )
            .child(
                menu_item("run-menu-edit-personal", cx)
                    .test_support()
                    .text_color(p.text.hsla())
                    .child("Edit personal run configurations")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(cx);
                        window.dispatch_action(Box::new(super::EditPersonalRunConfigs), cx);
                    })),
            );
        below(anchored().snap_to_window_with_margin(m.gap).child(card)).into_any_element()
    }

    fn render_row(&self, config: &RunConfig, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let run = self.run_of(&config.name, cx);
        let running = run.as_ref().is_some_and(|r| r.state.is_running());
        let dot = match run.as_ref().map(|r| &r.state) {
            Some(RunState::Running) => Some(p.green),
            Some(state) if state.failed() => Some(p.rose),
            _ => None,
        };
        let mut lines = vec![config.command.clone()];
        if let Some(before) = &config.before {
            lines.push(format!("Before: {before}"));
        }
        lines.push(format!("In {}", config.cwd));
        if let Some(file) = &config.env_file {
            lines.push(format!("Env file: {file}"));
        }
        lines.push(
            match config.source {
                RunSource::Shared => "shared",
                RunSource::Personal => "personal",
            }
            .to_owned(),
        );
        let tip: SharedString = lines.join("\n").into();
        let id: SharedString = format!("run-menu-row-{}", config.name).into();
        let stop_id: SharedString = format!("run-menu-stop-{}", config.name).into();
        let name = config.name.clone();
        let stop_name = config.name.clone();
        menu_item(id, cx)
            .test_support()
            .text_color(p.text.hsla())
            .child(
                div()
                    .size(px(7.))
                    .flex_none()
                    .rounded_full()
                    .when_some(dot, |d, c| d.bg(c.hsla())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(config.name.clone()),
            )
            .when_some(
                run.as_ref().filter(|_| running).and_then(|r| r.port),
                |row, port| {
                    row.child(
                        div()
                            .flex_none()
                            .text_color(p.text_subtle.hsla())
                            .child(format!(":{port}")),
                    )
                },
            )
            .when(running, |row| {
                row.child(
                    icon_button_sized(stop_id, Icon::Square, ButtonSize::Small, cx)
                        .test_support()
                        .tooltip(|_, cx| tooltip("Stop", cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.stop(&stop_name, cx);
                        })),
                )
            })
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, window, cx| this.pick(name.clone(), window, cx)))
            .into_any_element()
    }
}

impl Render for RunButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.shown(cx) {
            return div().id("run-strip").into_any_element();
        }
        let menu = self.open.then(|| self.render_menu(cx));
        div()
            .id("run-strip")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(self.render_button(cx))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        strip_icon_button("run-menu", Icon::ChevronDown, cx)
                            .test_support()
                            .tooltip(|_, cx| tooltip("Run configurations", cx))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    )
                    .children(menu),
            )
            .into_any_element()
    }
}
