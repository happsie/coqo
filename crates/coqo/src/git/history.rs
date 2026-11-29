// SPDX-License-Identifier: Apache-2.0

//! Opening history views (#437, ADR 0040): the actions the blame card, the
//! Git pane and the palette dispatch, and the workbench's handlers that
//! open (or show) the tab in its dock.
//!
//! - [`ToggleBlame`]: the focused file tab's blame column (the palette's
//!   "Toggle blame", the editor's right-click menu, the Git pane).
//! - [`OpenCommit`]: a commit's diff in a `git-commit` tab.
//! - [`OpenBlameAt`]: a file's blame at a revision in a `git-blame` tab.

use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_ui::{
    dock::{AnyTab, Dock},
    gpui::{
        Action, App, AppContext as _, Context, Div, Entity, InteractiveElement as _, Stateful,
        Window,
    },
};

use super::{
    blame_tab::{self, BlameTab},
    commit::{self, CommitTab},
};
use crate::shell::Shell;

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derives spell their paths `gpui::…`.

coqo_ui::gpui::actions!(
    git,
    [
        /// Show or hide the focused file tab's blame column.
        ToggleBlame,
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
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new("git.toggle_blame", "Toggle blame", "Git", ToggleBlame)
                .context(FILE_CONTEXT),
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
