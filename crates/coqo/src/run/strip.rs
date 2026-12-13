// SPDX-License-Identifier: Apache-2.0

//! The worktree strip's **Run** button and its dropdown (docs/design/run.md,
//! "The Run button"): the chosen configuration's name, a click that runs it
//! (or shows its Run tab while it runs), and a chevron that lists the
//! project's configurations (one list, a small icon for where each is
//! saved) with their state, port, Stop and Edit, the file's problems,
//! **Add configuration…** and **Edit .coqo/run.toml**. The add and edit
//! form takes the list's place. Under the list, a **Detected** section
//! offers what the worktree's build files suggest (`run/detect`): a click
//! opens the form on one, its plus saves it in Coqo; nothing is saved or
//! run until the user does. Every run starts in its Run tab, which asks
//! to trust the repository's file there.

use coqo_protocol::methods::{
    run::{
        self as rm, RunConfig, RunConfigSpec, RunConfigs, RunInfo, RunSource, RunState,
        RunSuggestion, SHARED_FILE,
    },
    workspace::{WorkspaceId, WorkspaceInfo},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::Dock,
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
        ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _,
        Styled as _, Subscription, Task, Window, anchored, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    popup::{below, popup},
    widgets::{
        ButtonKind, ButtonSize, FluentBuilder as _, Icon, TestSupportExt as _, button_frame,
        field_frame, icon, icon_button_sized, menu_item, section_label, strip_icon_button,
        strip_pill, tooltip,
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
    /// What the worktree's build files suggest, as last read.
    detected: Option<(WorkspaceId, Vec<RunSuggestion>)>,
    /// The dropdown is open.
    open: bool,
    /// The add or edit form, in the dropdown's place.
    form: Option<Form>,
    /// What had the focus when the form took it, given back when the form
    /// goes (a dropped field must not keep it: actions would go nowhere).
    return_focus: Option<coqo_ui::gpui::FocusHandle>,
    /// When a press outside closed the dropdown: the press's own click on
    /// the chevron must not open it again.
    closed_out_at: Option<std::time::Instant>,
    _subscriptions: Vec<Subscription>,
    _load: Option<Task<()>>,
    _detect: Option<Task<()>>,
    _save: Option<Task<()>>,
}

impl RunButton {
    pub fn new(workspaces: Entity<Workspaces>, dock: Entity<Dock>, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = vec![
            cx.observe(&workspaces, |_, _, cx| cx.notify()),
            cx.subscribe(&workspaces, |this, _, event, cx| {
                if *event == WorkspacesEvent::CurrentChanged {
                    this.open = false;
                    this.form = None;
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
            detected: None,
            open: false,
            form: None,
            return_focus: None,
            closed_out_at: None,
            _subscriptions: subscriptions,
            _load: None,
            _detect: None,
            _save: None,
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

    /// The suggestions as last read, when they are the window's
    /// worktree's.
    pub fn detected(&self, cx: &App) -> &[RunSuggestion] {
        let Some(current) = self.current(cx) else {
            return &[];
        };
        self.detected
            .as_ref()
            .filter(|(ws, _)| *ws == current.id)
            .map_or(&[], |(_, d)| d.as_slice())
    }

    /// Read what the worktree's build files suggest again (when the
    /// dropdown opens, and after a save).
    fn detect(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.current(cx).filter(|w| !w.home) else {
            return;
        };
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<rm::Detect>(rm::ConfigsParams {
            workspace: current.id.clone(),
        });
        self._detect = Some(cx.spawn(async move |this, cx| {
            // A daemon without `run/detect` (or a failure) suggests nothing.
            let suggestions = call.await.map(|d| d.suggestions).unwrap_or_default();
            this.update(cx, |this, cx| {
                this.detected = Some((current.id, suggestions));
                cx.notify();
            })
            .ok();
        }));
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
            self.detect(cx);
        }
        cx.notify();
    }

    /// Open the dropdown, reading the files again.
    pub fn open_menu(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            self.open = true;
            self.load(cx);
            self.detect(cx);
            cx.notify();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.form = None;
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
        if let Some(form) = &self.form {
            return below(
                anchored()
                    .snap_to_window_with_margin(m.gap)
                    .child(card.child(self.render_form(form, cx))),
            )
            .into_any_element();
        }
        let configs = self.configs(cx);
        let rows: Vec<RunConfig> = configs.map(|c| c.configs.clone()).unwrap_or_default();
        if rows.is_empty() {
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
        for config in &rows {
            card = card.child(self.render_row(config, cx));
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
        let detected = self.detected(cx).to_vec();
        if !detected.is_empty() {
            card = card.child(
                div()
                    .id("run-menu-detected")
                    .test_support()
                    .child(section_label("Detected", cx)),
            );
            for suggestion in &detected {
                card = card.child(self.render_suggestion(suggestion, cx));
            }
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
                menu_item("run-menu-add", cx)
                    .test_support()
                    .text_color(p.text.hsla())
                    .child(icon(Icon::Plus, px(14.), p.text.hsla()))
                    .child("Add configuration…")
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
            )
            .child(
                menu_item("run-menu-edit", cx)
                    .test_support()
                    .text_color(p.text.hsla())
                    .child(icon(Icon::FileCode, px(14.), p.text.hsla()))
                    .child(format!("Edit {SHARED_FILE}"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close(cx);
                        window.dispatch_action(Box::new(super::EditRunConfigs), cx);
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
        if let Some(ready) = &config.ready {
            lines.push(format!("Ready when the output matches {ready}"));
        }
        let tip: SharedString = lines.join("\n").into();
        let (glyph, where_): (Icon, SharedString) = match config.source {
            RunSource::File => (
                Icon::FileCode,
                format!("In the repository's {SHARED_FILE}, shared when committed").into(),
            ),
            RunSource::Coqo => (Icon::Database, "Saved in Coqo for this project".into()),
        };
        let id: SharedString = format!("run-menu-row-{}", config.name).into();
        let stop_id: SharedString = format!("run-menu-stop-{}", config.name).into();
        let edit_id: SharedString = format!("run-menu-edit-{}", config.name).into();
        let source_id: SharedString = format!("run-menu-source-{}", config.name).into();
        let name = config.name.clone();
        let stop_name = config.name.clone();
        let edit = config.clone();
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
            .child(
                div()
                    .id(source_id)
                    .test_support()
                    .flex_none()
                    .child(icon(glyph, px(12.), p.text_subtle.hsla()))
                    .tooltip(move |_, cx| tooltip(where_.clone(), cx)),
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
            .child(
                icon_button_sized(edit_id, Icon::FilePen, ButtonSize::Small, cx)
                    .test_support()
                    .tooltip(|_, cx| tooltip("Edit", cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.edit(&edit, window, cx);
                    })),
            )
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, window, cx| this.pick(name.clone(), window, cx)))
            .into_any_element()
    }

    /// One **Detected** row: the name and the file it came from, its
    /// command in the tooltip, a plus that saves it in Coqo. A click opens
    /// the form on it, to change it or save it to the repository.
    fn render_suggestion(&self, suggestion: &RunSuggestion, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let spec = &suggestion.spec;
        let id: SharedString = format!("run-menu-detected-{}", spec.name).into();
        let save_id: SharedString = format!("run-menu-detected-save-{}", spec.name).into();
        let tip: SharedString = format!(
            "{}\nIn {}\nFound in {}",
            spec.command,
            spec.cwd.as_deref().unwrap_or("."),
            suggestion.from
        )
        .into();
        let review = spec.clone();
        let save = spec.clone();
        menu_item(id, cx)
            .test_support()
            .text_color(p.text_muted.hsla())
            .child(div().size(px(7.)).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(spec.name.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(140.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(suggestion.from.clone()),
            )
            .child(
                icon_button_sized(save_id, Icon::Plus, ButtonSize::Small, cx)
                    .test_support()
                    .tooltip(|_, cx| tooltip("Save in Coqo", cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.save_suggestion(save.clone(), cx);
                    })),
            )
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.review_suggestion(review.clone(), window, cx);
            }))
            .into_any_element()
    }

    /// Open the form on a suggestion, as a new configuration.
    pub fn review_suggestion(
        &mut self,
        spec: RunConfigSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keep_focus(window, cx);
        let mut form = Form::new(Some(spec), None, window, cx);
        form.previous = None;
        self.form = Some(form);
        cx.notify();
    }

    /// Save a suggestion in Coqo as it is.
    pub fn save_suggestion(&mut self, spec: RunConfigSpec, cx: &mut Context<Self>) {
        let Some(current) = self.current(cx) else {
            return;
        };
        let params = rm::SaveParams {
            workspace: current.id.clone(),
            previous: None,
            config: spec,
            to_file: false,
        };
        self.form_call::<rm::Save>(current.id, params, cx);
    }

    /// Open the dropdown on a new configuration's form.
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu(cx);
        self.keep_focus(window, cx);
        self.form = Some(Form::new(None, None, window, cx));
        cx.notify();
    }

    /// Open the form on `config`.
    pub fn edit(&mut self, config: &RunConfig, window: &mut Window, cx: &mut Context<Self>) {
        let spec = config.spec.clone().unwrap_or_else(|| RunConfigSpec {
            name: config.name.clone(),
            command: config.command.clone(),
            cwd: Some(config.cwd.clone()).filter(|c| c != "."),
            before: config.before.clone(),
            env_file: config.env_file.clone(),
            ..RunConfigSpec::default()
        });
        self.keep_focus(window, cx);
        self.form = Some(Form::new(Some(spec), Some(config.source), window, cx));
        cx.notify();
    }

    /// Remember what has the focus, before a new form takes it.
    fn keep_focus(&mut self, window: &Window, cx: &App) {
        if self.form.is_none() {
            self.return_focus = window.focused(cx);
        }
    }

    /// The form on screen, if one.
    #[cfg(test)]
    pub fn form(&self) -> Option<&Form> {
        self.form.as_ref()
    }

    fn cancel_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        cx.notify();
    }

    fn toggle_form(&mut self, which: Toggle, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.form {
            match which {
                Toggle::Port => form.port = !form.port,
                Toggle::ToFile => form.to_file = !form.to_file,
            }
            cx.notify();
        }
    }

    /// Save the form: `run/save`, then the list again.
    pub fn save_form(&mut self, cx: &mut Context<Self>) {
        let (Some(form), Some(current)) = (&self.form, self.current(cx)) else {
            return;
        };
        if form.busy {
            return;
        }
        let spec = match form.spec(cx) {
            Ok(spec) => spec,
            Err(e) => {
                if let Some(form) = &mut self.form {
                    form.error = Some(e);
                }
                cx.notify();
                return;
            }
        };
        let params = rm::SaveParams {
            workspace: current.id.clone(),
            previous: form.previous.clone(),
            config: spec,
            to_file: form.to_file,
        };
        self.form_call::<rm::Save>(current.id, params, cx);
    }

    /// Remove the form's configuration saved in Coqo.
    fn delete_form(&mut self, cx: &mut Context<Self>) {
        let (Some(form), Some(current)) = (&self.form, self.current(cx)) else {
            return;
        };
        let Some(name) = form.previous.clone() else {
            return;
        };
        let params = rm::RunParams {
            workspace: current.id.clone(),
            config: name,
        };
        self.form_call::<rm::Delete>(current.id, params, cx);
    }

    fn form_call<M>(&mut self, workspace: WorkspaceId, params: M::Params, cx: &mut Context<Self>)
    where
        M: coqo_protocol::Method<Result = RunConfigs>,
    {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<M>(params);
        if let Some(form) = &mut self.form {
            form.busy = true;
            form.error = None;
        }
        cx.notify();
        self._save = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(configs) => {
                        this.configs = Some((workspace, configs));
                        this.form = None;
                        this.error = None;
                        // A saved suggestion leaves the Detected section.
                        this.detect(cx);
                    }
                    Err(e) => {
                        let message = match e {
                            crate::daemon::DaemonError::Rpc(e) => e.message,
                            e => e.to_string(),
                        };
                        match &mut this.form {
                            Some(form) => {
                                form.busy = false;
                                form.error = Some(message);
                            }
                            // A suggestion's plus has no form to say it.
                            None => this.error = Some(message),
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn render_form(&self, form: &Form, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let field = |label: &'static str, input: Entity<PromptInput>| {
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(label),
                )
                .child(field_frame(cx).w_full().child(input))
        };
        let check =
            |id: &'static str, on: bool, label: &'static str, tip: &'static str, which: Toggle| {
                div()
                    .id(id)
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .tooltip(move |_, cx| tooltip(tip, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_form(which, cx)))
                    .child(
                        div()
                            .size(px(14.))
                            .flex_none()
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(on, |d| d.bg(p.sage.hsla()))
                            .when(!on, |d| d.border_1().border_color(p.border_strong.hsla()))
                            .children(on.then(|| icon(Icon::Check, px(11.), p.ground.hsla()))),
                    )
                    .child(div().min_w_0().truncate().child(label))
            };
        let title = if form.previous.is_some() {
            "Edit configuration"
        } else {
            "New configuration"
        };
        let deletable = form.previous.is_some() && form.source == Some(RunSource::Coqo);
        div()
            .id("run-form")
            .test_support()
            .w(px(360.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(12.))
            .py(px(4.))
            .child(section_label(title, cx).px_0())
            .child(field("Name", form.name.clone()))
            .child(field("Command", form.command.clone()))
            .child(field("Directory in the worktree", form.cwd.clone()))
            .child(field(
                "Before (runs first; the command runs if it succeeds)",
                form.before.clone(),
            ))
            .child(field("Env file", form.env_file.clone()))
            .child(field("Env (one NAME=value a line)", form.env.clone()))
            .child(field(
                "Ready when the output matches (a regular expression)",
                form.ready.clone(),
            ))
            .child(check(
                "run-form-port",
                form.port,
                "Give it a free port (PORT)",
                "A free port per worktree in PORT, even when the command doesn't say ${PORT}",
                Toggle::Port,
            ))
            .child(check(
                "run-form-to-file",
                form.to_file,
                "Save to repo (.coqo/run.toml)",
                "Saved in the repository's .coqo/run.toml, to commit and share. \
                 Otherwise Coqo keeps it for this project, in every worktree.",
                Toggle::ToFile,
            ))
            .children(form.error.clone().map(|e| {
                div()
                    .id("run-form-error")
                    .test_support()
                    .text_size(m.text_xs)
                    .text_color(p.rose.hsla())
                    .child(e)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(deletable, |d| {
                        d.child(
                            button_frame(ButtonKind::Quiet, false, cx)
                                .id("run-form-delete")
                                .test_support()
                                .child("Delete")
                                .on_click(cx.listener(|this, _, _, cx| this.delete_form(cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        button_frame(ButtonKind::Quiet, false, cx)
                            .id("run-form-cancel")
                            .test_support()
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_form(cx))),
                    )
                    .child(
                        button_frame(ButtonKind::Primary, false, cx)
                            .id("run-form-save")
                            .test_support()
                            .child(if form.busy { "Saving…" } else { "Save" })
                            .on_click(cx.listener(|this, _, _, cx| this.save_form(cx))),
                    ),
            )
            .into_any_element()
    }
}

/// A checkbox of the form.
#[derive(Clone, Copy, Debug)]
enum Toggle {
    Port,
    ToFile,
}

/// The add and edit form (docs/design/run.md, "The form").
pub struct Form {
    /// The configuration it edits; none for a new one.
    previous: Option<String>,
    /// Where the edited one is saved.
    source: Option<RunSource>,
    pub name: Entity<PromptInput>,
    pub command: Entity<PromptInput>,
    pub cwd: Entity<PromptInput>,
    pub before: Entity<PromptInput>,
    pub env_file: Entity<PromptInput>,
    pub env: Entity<PromptInput>,
    pub ready: Entity<PromptInput>,
    port: bool,
    /// "Save to repo": unticked for a new one.
    to_file: bool,
    busy: bool,
    error: Option<String>,
    _events: Vec<Subscription>,
}

impl Form {
    fn new(
        spec: Option<RunConfigSpec>,
        source: Option<RunSource>,
        window: &mut Window,
        cx: &mut Context<RunButton>,
    ) -> Self {
        let previous = spec.as_ref().map(|s| s.name.clone());
        let spec = spec.unwrap_or_default();
        let mut events = Vec::new();
        let mut input =
            |placeholder: &'static str, text: String, lines: usize, cx: &mut Context<RunButton>| {
                let input = cx.new(|cx| {
                    let mut i = PromptInput::new(placeholder, 1, lines, window, cx);
                    if lines > 1 {
                        i.set_submit_on_enter(false, cx);
                    }
                    i.set_text(&text, window, cx);
                    i
                });
                events.push(cx.subscribe(
                    &input,
                    |this: &mut RunButton, _, event, cx| match event {
                        PromptInputEvent::Submit => this.save_form(cx),
                        PromptInputEvent::Cancel => this.cancel_form(cx),
                        _ => {}
                    },
                ));
                input
            };
        let env: String = spec
            .env
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");
        let name = input("API", spec.name.clone(), 1, cx);
        let command = input("cargo run -- --port ${PORT}", spec.command.clone(), 1, cx);
        let cwd = input(".", spec.cwd.clone().unwrap_or_default(), 1, cx);
        let before = input(
            "cargo build",
            spec.before.clone().unwrap_or_default(),
            1,
            cx,
        );
        let env_file = input(".env", spec.env_file.clone().unwrap_or_default(), 1, cx);
        let env = input("RUST_LOG=info", env, 4, cx);
        let ready = input(
            "Listening on",
            spec.ready.clone().unwrap_or_default(),
            1,
            cx,
        );
        let focus = coqo_ui::gpui::Focusable::focus_handle(name.read(cx), cx);
        window.focus(&focus, cx);
        Self {
            previous,
            source,
            name,
            command,
            cwd,
            before,
            env_file,
            env,
            ready,
            port: spec.port,
            to_file: source == Some(RunSource::File),
            busy: false,
            error: None,
            _events: events,
        }
    }

    /// Whether "Save to repo" is ticked.
    #[cfg(test)]
    pub fn to_file_for_tests(&self) -> bool {
        self.to_file
    }

    /// What the fields say, or why they can't be saved.
    fn spec(&self, cx: &App) -> Result<RunConfigSpec, String> {
        let text = |i: &Entity<PromptInput>| i.read(cx).text(cx).trim().to_owned();
        let opt = |i: &Entity<PromptInput>| Some(text(i)).filter(|t| !t.is_empty());
        let mut env = std::collections::BTreeMap::new();
        for line in text(&self.env)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            let Some((k, v)) = line.split_once('=') else {
                return Err(format!("\"{line}\" is not NAME=value"));
            };
            env.insert(k.trim().to_owned(), v.trim().to_owned());
        }
        Ok(RunConfigSpec {
            name: text(&self.name),
            command: text(&self.command),
            cwd: opt(&self.cwd).filter(|c| c != "."),
            before: opt(&self.before),
            env_file: opt(&self.env_file),
            env,
            port: self.port,
            ready: opt(&self.ready),
        })
    }
}

impl Render for RunButton {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.form.is_none()
            && let Some(focus) = self.return_focus.take()
        {
            window.focus(&focus, cx);
        }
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
