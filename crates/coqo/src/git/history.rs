// SPDX-License-Identifier: Apache-2.0

//! Opening history views (#437, ADR 0040): the actions the blame card, the
//! Git pane and the palette dispatch, and the workbench's handlers that
//! open (or show) the tab in its dock.
//!
//! - [`ToggleBlame`]: the focused file tab's blame column (the palette's
//!   "Toggle blame", the editor's right-click menu, the Git pane).
//! - [`OpenCommit`]: a commit's diff in a `git-commit` tab.
//! - [`OpenBlameAt`]: a file's blame at a revision in a `git-blame` tab.
//! - [`FileHistory`] and [`LineHistory`]: the focused file tab's history,
//!   or its selected lines' (#438); [`OpenHistory`] opens a `git-history`
//!   tab.
//! - [`ShowLog`] (the palette's "Git log") and [`OpenLog`] (the Git pane):
//!   a root's log graph in a `git-log` tab (#439).

use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, Dock},
    gpui::{
        Action, AnyElement, App, AppContext as _, Context, Div, ElementId, Entity,
        InteractiveElement as _, IntoElement as _, ParentElement as _, Stateful,
        StatefulInteractiveElement as _, Styled as _, Window, div, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, raised, tooltip},
};

use super::{
    blame_tab::{self, BlameTab},
    change_map_tab,
    commit::{self, CommitTab},
    history_tab::{self, HistoryTab},
    log_tab::{self, LogTab},
    model::GitModel,
};
use crate::shell::Shell;

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derives spell their paths `gpui::…`.

coqo_ui::gpui::actions!(
    git,
    [
        /// Show or hide the focused file tab's blame column.
        ToggleBlame,
        /// The focused file's history, following renames.
        FileHistory,
        /// The history of the focused file's selected lines.
        LineHistory,
        /// The log graph of the window's repository.
        ShowLog,
        /// The change map of the window's repository (spike #798).
        ShowChangeMap,
    ]
);

/// Open a commit's diff (its first parent → it), showing `path` first.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = git, no_json)]
pub struct OpenCommit {
    pub workspace: WorkspaceId,
    pub root: RootId,
    /// The commit's id.
    pub oid: String,
    /// The file to show first, repository-relative.
    pub path: Option<String>,
}

/// Open a file's blame at a revision ("Blame before this commit").
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = git, no_json)]
pub struct OpenBlameAt {
    pub workspace: WorkspaceId,
    pub root: RootId,
    /// A commit id.
    pub rev: String,
    /// The file's path in it, repository-relative.
    pub path: String,
    /// A 1-based line to show.
    pub line: Option<u32>,
}

/// What a history lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryScope {
    /// Every commit that changed the file.
    File,
    /// The commits that changed these 1-based lines (inclusive), as the
    /// file is at the starting revision.
    Lines { start: u32, end: u32 },
    /// Lines that aren't committed: nothing to list.
    NotCommitted,
}

/// Open a file's or some lines' history.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = git, no_json)]
pub struct OpenHistory {
    pub workspace: WorkspaceId,
    pub root: RootId,
    /// Repository-relative, at `rev`.
    pub path: String,
    /// Where the history starts; `HEAD` when `None`.
    pub rev: Option<String>,
    pub scope: HistoryScope,
}

/// Open a root's log graph.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = git, no_json)]
pub struct OpenLog {
    pub workspace: WorkspaceId,
    pub root: RootId,
}

/// Open a root's change map (spike #798).
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = git, no_json)]
pub struct OpenChangeMap {
    pub workspace: WorkspaceId,
    pub root: RootId,
}

/// The change map button (#883): a raised icon button that opens `root`'s
/// change map, in the local diff's header.
pub fn change_map_button(
    id: impl Into<ElementId>,
    workspace: WorkspaceId,
    root: RootId,
    cx: &App,
) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let action = OpenChangeMap { workspace, root };
    raised(
        div()
            .size(m.control_height)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(m.radius_control),
        cx,
    )
    .id(id)
    .test_support()
    .cursor_pointer()
    .hover(|s| s.bg(p.surface_strong.hsla()))
    .child(icon(Icon::ListTree, px(13.), p.text_muted.hsla()))
    .tooltip(|_, cx| tooltip("Change map: the code around your changes", cx))
    .on_click(move |_, window, cx| window.dispatch_action(Box::new(action.clone()), cx))
    .into_any_element()
}

/// The file tab's key context, where [`ToggleBlame`] works.
pub const FILE_CONTEXT: &str = "FileEditor";

/// Register the history commands and tab kinds.
pub fn init(cx: &mut App) {
    coqo_ui::dock::register_tab_kind(cx, commit::KIND, |state, window, cx| {
        commit::restore(state, window, cx)
    });
    coqo_ui::dock::register_tab_kind(cx, blame_tab::KIND, |state, window, cx| {
        blame_tab::restore(state, window, cx)
    });
    coqo_ui::dock::register_tab_kind(cx, history_tab::KIND, |state, window, cx| {
        history_tab::restore(state, window, cx)
    });
    coqo_ui::dock::register_tab_kind(cx, log_tab::KIND, |state, window, cx| {
        log_tab::restore(state, window, cx)
    });
    coqo_ui::dock::register_tab_kind(cx, change_map_tab::KIND, |state, window, cx| {
        change_map_tab::restore(state, window, cx)
    });
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new("git.toggle_blame", "Toggle blame", "Git", ToggleBlame)
                .context(FILE_CONTEXT),
            crate::commands::Command::new("git.file_history", "File history", "Git", FileHistory)
                .context(FILE_CONTEXT),
            crate::commands::Command::new("git.line_history", "Line history", "Git", LineHistory)
                .context(FILE_CONTEXT),
            crate::commands::Command::new("git.log", "Git log", "Git", ShowLog),
            crate::commands::Command::new("git.change_map", "Change map", "Git", ShowChangeMap),
        ],
    );
}

/// The workbench's handlers of the history actions.
pub fn on_actions(el: Stateful<Div>, cx: &mut Context<Shell>) -> Stateful<Div> {
    el.on_action(cx.listener(|shell, action: &OpenCommit, window, cx| {
        open_commit(shell.dock(), action, window, cx)
    }))
    .on_action(cx.listener(|shell, action: &OpenBlameAt, window, cx| {
        open_blame_at(shell.dock(), action, window, cx)
    }))
    .on_action(cx.listener(|shell, action: &OpenHistory, window, cx| {
        open_history(shell.dock(), action, window, cx)
    }))
    .on_action(
        cx.listener(|shell, action: &OpenLog, window, cx| {
            open_log(shell.dock(), action, window, cx)
        }),
    )
    .on_action(cx.listener(|shell, action: &OpenChangeMap, window, cx| {
        open_change_map(shell.dock(), action, window, cx)
    }))
    .on_action(cx.listener(|shell, _: &ShowChangeMap, window, cx| {
        let model = GitModel::for_window(window, cx);
        let action = {
            let model = model.read(cx);
            model.workspace().and_then(|w| {
                w.roots
                    .iter()
                    .find(|r| model.root(r.id).is_some_and(|g| g.status.is_some()))
                    .map(|r| OpenChangeMap {
                        workspace: w.id.clone(),
                        root: r.id,
                    })
            })
        };
        if let Some(action) = action {
            open_change_map(shell.dock(), &action, window, cx);
        }
    }))
    .on_action(cx.listener(|shell, _: &ShowLog, window, cx| {
        // The window's first root that is a repository.
        let model = GitModel::for_window(window, cx);
        let action = {
            let model = model.read(cx);
            model.workspace().and_then(|w| {
                w.roots
                    .iter()
                    .find(|r| model.root(r.id).is_some_and(|g| g.status.is_some()))
                    .map(|r| OpenLog {
                        workspace: w.id.clone(),
                        root: r.id,
                    })
            })
        };
        if let Some(action) = action {
            open_log(shell.dock(), &action, window, cx);
        }
    }))
}

/// Show the root's log tab, opening it if needed.
pub fn open_log(dock: &Entity<Dock>, action: &OpenLog, window: &mut Window, cx: &mut App) {
    let key = log_tab::key(&action.workspace, action.root);
    if let Some(open) = dock.read(cx).find_tab(log_tab::KIND, &key, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(open, window, cx));
        return;
    }
    let tab = cx.new(|cx| LogTab::new(action.workspace.clone(), action.root, window, cx));
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}

/// Show the root's change map, opening it if needed; an open one maps
/// again.
pub fn open_change_map(
    dock: &Entity<Dock>,
    action: &OpenChangeMap,
    window: &mut Window,
    cx: &mut App,
) {
    let key = change_map_tab::key(&action.workspace, action.root);
    if let Some(open) = dock.read(cx).find_tab(change_map_tab::KIND, &key, cx) {
        if let Some(tab) = dock
            .read(cx)
            .tab(open)
            .and_then(|t| t.downcast::<change_map_tab::ChangeMapTab>())
        {
            tab.update(cx, |tab, cx| tab.refresh(cx));
        }
        dock.update(cx, |dock, cx| dock.activate_tab(open, window, cx));
        return;
    }
    let tab = cx.new(|cx| {
        change_map_tab::ChangeMapTab::new(action.workspace.clone(), action.root, window, cx)
    });
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}

/// Show the history tab, opening it if needed.
pub fn open_history(dock: &Entity<Dock>, action: &OpenHistory, window: &mut Window, cx: &mut App) {
    let key = history_tab::key(
        &action.workspace,
        action.root,
        action.rev.as_deref(),
        &action.path,
        &action.scope,
    );
    if let Some(open) = dock.read(cx).find_tab(history_tab::KIND, &key, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(open, window, cx));
        return;
    }
    let tab = cx.new(|cx| {
        HistoryTab::new(
            action.workspace.clone(),
            action.root,
            action.path.clone(),
            action.rev.clone(),
            action.scope.clone(),
            window,
            cx,
        )
    });
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}

/// The 1-based first and last lines `ranges` (byte ranges of `text`)
/// cover: a range ending at a line's start doesn't take that line.
pub fn selected_lines(text: &str, ranges: &[std::ops::Range<usize>]) -> Option<(u32, u32)> {
    let line_of = |offset: usize| {
        let offset = offset.min(text.len());
        text.as_bytes()[..offset]
            .iter()
            .filter(|b| **b == b'\n')
            .count() as u32
    };
    let mut lines: Option<(u32, u32)> = None;
    for r in ranges {
        let first = line_of(r.start);
        let mut last = line_of(r.end);
        if r.end > r.start && last > first && text.as_bytes().get(r.end - 1) == Some(&b'\n') {
            last -= 1;
        }
        lines = Some(match lines {
            None => (first, last),
            Some((a, b)) => (a.min(first), b.max(last)),
        });
    }
    lines.map(|(a, b)| (a + 1, b + 1))
}

/// Show the commit's tab in `dock`, opening it if needed.
pub fn open_commit(dock: &Entity<Dock>, action: &OpenCommit, window: &mut Window, cx: &mut App) {
    let key = commit::key(&action.workspace, action.root, &action.oid);
    if let Some(open) = dock.read(cx).find_tab(commit::KIND, &key, cx) {
        if let (Some(tab), Some(path)) = (
            dock.read(cx)
                .tab(open)
                .and_then(|t| t.downcast::<CommitTab>()),
            &action.path,
        ) {
            tab.update(cx, |tab, cx| tab.select_file(path, cx));
        }
        dock.update(cx, |dock, cx| dock.activate_tab(open, window, cx));
        return;
    }
    let tab = cx.new(|cx| {
        CommitTab::new(
            action.workspace.clone(),
            action.root,
            action.oid.clone(),
            action.path.clone(),
            window,
            cx,
        )
    });
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}

/// Show the blame tab of the file at the revision, opening it if needed.
pub fn open_blame_at(dock: &Entity<Dock>, action: &OpenBlameAt, window: &mut Window, cx: &mut App) {
    let key = blame_tab::key(&action.workspace, action.root, &action.rev, &action.path);
    if let Some(open) = dock.read(cx).find_tab(blame_tab::KIND, &key, cx) {
        dock.update(cx, |dock, cx| dock.activate_tab(open, window, cx));
        return;
    }
    let tab = cx.new(|cx| {
        BlameTab::new(
            action.workspace.clone(),
            action.root,
            action.rev.clone(),
            action.path.clone(),
            action.line,
            window,
            cx,
        )
    });
    dock.update(cx, |dock, cx| dock.open_tab(AnyTab::new(tab), window, cx));
}
