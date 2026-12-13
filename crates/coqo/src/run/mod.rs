// SPDX-License-Identifier: Apache-2.0

//! Run configurations in the UI (ADR 0066, docs/design/run.md): the Run
//! tab ([`tab::RunTab`], kind `run`), every run kept current
//! ([`activity::RunActivity`]), and the palette's commands. The runs
//! themselves live in `coqod` (`run/*`), per worktree.
//!
//! The worktree's **chosen** configuration (the workspace state's
//! [`SELECTED_KEY`]) is the last one run from the UI in it: **Rerun** and
//! **Stop run** act on it, and so does the strip's Run button.

pub mod activity;
pub mod strip;
pub mod tab;

#[cfg(test)]
mod tests;

use coqo_protocol::methods::{
    run::{PERSONAL_FILE, SHARED_FILE, TrustRequest},
    workspace::{WorkspaceId, WorkspaceInfo},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, Dock, register_tab_kind},
    gpui::{
        App, AppContext as _, Context, Div, Entity, FontWeight, InteractiveElement as _,
        ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
        Window, div, px,
    },
    widgets::{TestSupportExt as _, tooltip},
};

pub use activity::RunActivity;
pub use strip::RunButton;
pub use tab::RunTab;

use crate::{shell::Shell, workspace::Workspaces};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

/// The tab kind, as saved in layouts. Persisted: never change it.
pub const KIND: &str = "run";

/// The workspace state entry naming the worktree's chosen configuration.
pub const SELECTED_KEY: &str = "run.selected";

coqo_ui::gpui::actions!(
    run,
    [
        /// Open the worktree strip's Run dropdown.
        RunMenu,
        /// Run the chosen configuration again (restart it while it runs).
        Rerun,
        /// Stop the chosen configuration's run.
        StopRun,
        /// Open `.coqo/run.toml`, creating it from a template.
        EditRunConfigs,
        /// Open `.coqo/run.local.toml`, creating it from a template.
        EditPersonalRunConfigs,
    ]
);

/// What a new `.coqo/run.toml` holds.
pub const SHARED_TEMPLATE: &str = "\
# Run configurations, shared through the repository: everyone who clones it
# gets them, and each runs in the worktree it is started from.
# Personal ones go in .coqo/run.local.toml, which is never committed.
#
# [[config]]
# name = \"API\"                              # unique; shown on the Run button
# command = \"cargo run -- --port ${PORT}\"   # ${PORT}: a free port per worktree
# cwd = \".\"                                 # relative to the worktree root
# before = \"cargo build\"                    # optional; the command runs if it succeeds
# env_file = \".env\"                         # optional, relative to the worktree root
# env = { RUST_LOG = \"info\" }
";

/// What a new `.coqo/run.local.toml` holds.
pub const PERSONAL_TEMPLATE: &str = "\
# Your own run configurations, never committed (Coqo lists this file in
# .git/info/exclude). A worktree without its own uses the main worktree's.
# One named like a shared configuration replaces it here.
#
# [[config]]
# name = \"API (my database)\"
# command = \"cargo run -- --port ${PORT}\"
# env = { DATABASE_URL = \"postgres://localhost/mine\" }
";

/// Set up run configurations: the tab kind, the runs, the commands. Called
/// from [`crate::shell::init`].
pub fn init(cx: &mut App) {
    activity::init(cx);
    register_tab_kind(cx, KIND, |state, _, cx| {
        let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
        let config = state.get("config")?.as_str()?.to_owned();
        Some(AnyTab::new(cx.new(|cx| RunTab::new(workspace, config, cx))))
    });
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new("run.menu", "Run…", "Run", RunMenu),
            crate::commands::Command::new("run.rerun", "Rerun", "Run", Rerun),
            crate::commands::Command::new("run.stop", "Stop run", "Run", StopRun),
            crate::commands::Command::new(
                "run.edit",
                "Edit run configurations",
                "Run",
                EditRunConfigs,
            ),
            crate::commands::Command::new(
                "run.edit_personal",
                "Edit personal run configurations",
                "Run",
                EditPersonalRunConfigs,
            ),
        ],
    );
    crate::shell::window_actions::register(cx, "run", window_actions);
}

fn window_actions(el: Stateful<Div>, cx: &mut Context<Shell>) -> Stateful<Div> {
    el.on_action(cx.listener(|shell, _: &RunMenu, _, cx| {
        if let Some(button) = shell.switcher().read(cx).run_button().cloned() {
            button.update(cx, |b, cx| b.open_menu(cx));
        }
    }))
    .on_action(cx.listener(|shell, _: &Rerun, window, cx| {
        let Some((workspace, config)) = chosen(shell.workspaces(), cx) else {
            return;
        };
        let ran = RunActivity::global(cx)
            .is_some_and(|runs| runs.read(cx).get(&workspace, &config).is_some());
        if ran {
            let tab = open(shell.dock(), &workspace, &config, window, cx);
            tab.update(cx, |tab, cx| tab.rerun(cx));
        } else {
            start(shell.dock(), &workspace, &config, window, cx);
        }
    }))
    .on_action(cx.listener(|shell, _: &StopRun, _, cx| {
        if let Some((workspace, config)) = chosen(shell.workspaces(), cx) {
            stop(&workspace, &config, cx);
        }
    }))
    .on_action(cx.listener(|shell, _: &EditRunConfigs, window, cx| {
        edit(shell, false, window, cx);
    }))
    .on_action(
        cx.listener(|shell, _: &EditPersonalRunConfigs, window, cx| {
            edit(shell, true, window, cx);
        }),
    )
}

/// The window's workspace and its chosen configuration: the one last run
/// from the UI there, else the one that started last in it.
pub fn chosen(workspaces: &Entity<Workspaces>, cx: &App) -> Option<(WorkspaceId, String)> {
    let w = workspaces.read(cx);
    let workspace = w.current()?.id.clone();
    if let Some(config) = w.state(SELECTED_KEY).and_then(|v| v.as_str()) {
        return Some((workspace, config.to_owned()));
    }
    let runs = RunActivity::global(cx)?;
    let latest = runs
        .read(cx)
        .of(&workspace)
        .max_by_key(|r| r.started_at_ms)
        .map(|r| r.config.clone())?;
    Some((workspace, latest))
}

/// Show `config`'s Run tab for `workspace` in `dock`, opening one if none
/// is open, and return it.
pub fn open(
    dock: &Entity<Dock>,
    workspace: &WorkspaceId,
    config: &str,
    window: &mut Window,
    cx: &mut App,
) -> Entity<RunTab> {
    let key = tab::key(workspace, config);
    let open = dock.read(cx).find_tab(KIND, &key, cx);
    if let Some(id) = open
        && let Some(tab) = dock.read(cx).tab(id).and_then(AnyTab::downcast::<RunTab>)
    {
        dock.update(cx, |dock, cx| dock.activate_tab(id, window, cx));
        return tab;
    }
    let tab = cx.new(|cx| RunTab::new(workspace.clone(), config.to_owned(), cx));
    dock.update(cx, |dock, cx| {
        dock.open_tab(AnyTab::new(tab.clone()), window, cx);
    });
    tab
}

/// Run `config` in `workspace` and show it: its tab opens (or comes
/// forward) and starts it; a shared file not trusted yet asks there.
pub fn start(
    dock: &Entity<Dock>,
    workspace: &WorkspaceId,
    config: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let tab = open(dock, workspace, config, window, cx);
    tab.update(cx, |tab, cx| tab.run(cx));
}

/// Stop `config`'s run in `workspace`, without a tab.
pub fn stop(workspace: &WorkspaceId, config: &str, cx: &mut App) {
    let Some(daemon) = crate::daemon::Daemon::global(cx) else {
        return;
    };
    let call = daemon
        .read(cx)
        .request::<coqo_protocol::methods::run::Stop>(coqo_protocol::methods::run::RunParams {
            workspace: workspace.clone(),
            config: config.to_owned(),
        });
    cx.spawn(async move |cx| {
        if let Ok(run) = call.await {
            cx.update(|cx| {
                if let Some(runs) = RunActivity::global(cx) {
                    runs.update(cx, |runs, cx| runs.upsert(run, cx));
                }
            });
        }
    })
    .detach();
}

/// The file a workspace's configurations are edited in, created from its
/// template if missing (the personal one also listed in the repository's
/// `.git/info/exclude`). Returns its path relative to the first root.
pub fn ensure_file(info: &WorkspaceInfo, personal: bool) -> std::io::Result<&'static str> {
    let root = info
        .roots
        .first()
        .map(|r| std::path::PathBuf::from(&r.path))
        .ok_or_else(|| std::io::Error::other("the workspace has no root"))?;
    let (rel, template) = if personal {
        (PERSONAL_FILE, PERSONAL_TEMPLATE)
    } else {
        (SHARED_FILE, SHARED_TEMPLATE)
    };
    let path = root.join(rel);
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, template)?;
    }
    if personal && let Some(project) = &info.project {
        exclude(std::path::Path::new(&project.id), PERSONAL_FILE)?;
    }
    Ok(rel)
}

/// List `pattern` in the repository's `info/exclude` (`common` is its git
/// common directory), once.
pub fn exclude(common: &std::path::Path, pattern: &str) -> std::io::Result<()> {
    let file = common.join("info").join("exclude");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let line = format!("/{pattern}");
    if text
        .lines()
        .any(|l| l.trim() == line || l.trim() == pattern)
    {
        return Ok(());
    }
    std::fs::create_dir_all(common.join("info"))?;
    let mut text = text;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    std::fs::write(file, text)
}

/// Open the window's shared (or personal) configurations file.
pub fn edit(shell: &Shell, personal: bool, window: &mut Window, cx: &mut App) {
    let Some(info) = shell.workspaces().read(cx).current().cloned() else {
        return;
    };
    let Some(root) = info.roots.first().map(|r| r.id) else {
        return;
    };
    match ensure_file(&info, personal) {
        Ok(rel) => {
            crate::files::finder::open_file(
                shell.dock(),
                &info.id,
                root,
                rel,
                None,
                None,
                false,
                window,
                cx,
            );
        }
        Err(e) => {
            drop(window.prompt(
                gpui::PromptLevel::Warning,
                "Couldn't create the run configurations file",
                Some(&e.to_string()),
                &["OK"],
                cx,
            ));
        }
    }
}

/// The `sand` card that shows the shared file's commands before any runs:
/// a title, one line per configuration, and what trusting means. The
/// caller adds its buttons (and `test_support`).
pub fn trust_card(id: &'static str, request: &TrustRequest, cx: &App) -> Stateful<Div> {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let rows = request.commands.iter().enumerate().map(|(ix, c)| {
        let line = match &c.before {
            Some(before) => format!("{before} && {}", c.command),
            None => c.command.clone(),
        };
        let tip: SharedString = line.clone().into();
        div()
            .id((SharedString::from(format!("{id}-command")), ix))
            .test_support()
            .flex()
            .gap(px(8.))
            .min_w_0()
            .whitespace_nowrap()
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(c.name.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .font_family(m.font_mono.clone())
                    .text_color(p.text_muted.hsla())
                    .child(line),
            )
            .tooltip(move |_, cx| tooltip(tip.clone(), cx))
    });
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap(px(8.))
        .max_w(px(720.))
        .p(px(14.))
        .rounded(m.radius_control)
        .bg(p.sand.alpha(0.12))
        .border_1()
        .border_color(p.sand.alpha(0.45))
        .text_size(m.text_sm)
        .text_color(p.text.hsla())
        .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
            "Run commands from this repository's {SHARED_FILE}?"
        )))
        .children(rows)
        .child(
            div()
                .text_color(p.text_muted.hsla())
                .child("They run as you, in this worktree."),
        )
}
