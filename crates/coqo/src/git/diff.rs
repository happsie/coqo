// SPDX-License-Identifier: Apache-2.0

//! The `git-diff` tab kind: a root's unstaged (index → work tree) or staged
//! (`HEAD` → index) changes in the review surface ([`DiffView`], #93), with
//! hunk and line staging.
//!
//! One tab per root and side. Opening a file's diff from the Git pane shows
//! that file in the tab. Saved state from before #93 (one tab per file)
//! restores as the side's tab showing that file.

use std::rc::Rc;

use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
        IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div, px,
    },
    serde_json::{Value, json},
    widgets::{Icon, icon},
};

use crate::{
    diff::{DiffView, source::GitDiffSource},
    threads::overlay::ThreadsOverlay,
};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "git-diff";

/// The de-duplication key of a diff tab.
pub fn key(workspace: &WorkspaceId, root: RootId, staged: bool) -> String {
    let side = if staged { "staged" } else { "unstaged" };
    format!("{workspace}/{root}/{side}")
}

/// Recreate a saved diff tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let root = RootId(u32::try_from(state.get("root")?.as_u64()?).ok()?);
    let path = state.get("path").and_then(Value::as_str).map(str::to_owned);
    let staged = state.get("staged")?.as_bool()?;
    // A tab the Git pane opened has no file list (#1170); older saved tabs,
    // and those other callers opened, have one.
    let list = state.get("files").and_then(Value::as_bool).unwrap_or(true);
    Some(AnyTab::new(cx.new(|cx| {
        let mut tab = DiffTab::new(workspace, root, staged, path, window, cx);
        tab.set_file_list(list, cx);
        tab
    })))
}

/// A root's changes, reviewed.
pub struct DiffTab {
    workspace: WorkspaceId,
    root: RootId,
    staged: bool,
    view: Entity<DiffView>,
    /// The comment threads in the view (#94), with a daemon. The view keeps
    /// the overlay alive; tests reach it here.
    #[cfg(test)]
    review: Option<Entity<crate::threads::overlay::ReviewState>>,
}

impl std::fmt::Debug for DiffTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiffTab")
            .field("root", &self.root)
            .field("staged", &self.staged)
            .finish_non_exhaustive()
    }
}

impl DiffTab {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        staged: bool,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let source = GitDiffSource::new(workspace.clone(), root, staged, window, cx);
        let view = cx.new(|cx| DiffView::new(Rc::new(source), select, window, cx));
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        // The overlay keeps its review state; the tab holds it for tests.
        let _review = ThreadsOverlay::attach(&view, window, cx);
        let map = Rc::new(ChangeMapOverlay {
            workspace: workspace.clone(),
            root,
        });
        view.update(cx, |v, cx| v.add_overlay(map, cx));
        Self {
            workspace,
            root,
            staged,
            view,
            #[cfg(test)]
            review: _review,
        }
    }

    /// A tab over a fixed set of diffs, without a daemon (screenshots).
    #[cfg(test)]
    pub fn with_view(
        workspace: WorkspaceId,
        root: RootId,
        staged: bool,
        view: Entity<DiffView>,
    ) -> Self {
        Self {
            workspace,
            root,
            staged,
            view,
            #[cfg(test)]
            review: None,
        }
    }

    pub fn view(&self) -> &Entity<DiffView> {
        &self.view
    }

    /// Show the view's file list, or leave it out: the Git pane, beside
    /// the tab, is the list of a diff it opens (#1170). Saved with the tab.
    pub fn set_file_list(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.view.update(cx, |v, cx| v.set_file_list(shown, cx));
    }

    /// The comment threads' state, when the view shows them.
    #[cfg(test)]
    pub fn review(&self) -> Option<&Entity<crate::threads::overlay::ReviewState>> {
        self.review.as_ref()
    }

    fn title_text(&self) -> &'static str {
        if self.staged {
            "Staged changes"
        } else {
            "Changes"
        }
    }
}

impl TabItem for DiffTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.title_text().into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.workspace, self.root, self.staged).into())
    }

    fn save(&self, cx: &App) -> Value {
        let view = self.view.read(cx);
        let mut state = json!({
            "workspace": self.workspace.0,
            "root": self.root.0,
            "staged": self.staged,
            "path": view.selected_file(),
        });
        if !view.has_file_list() {
            state["files"] = Value::Bool(false);
        }
        state
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let t = cx.tokens();
        let p = &t.palette;
        let (viewed, total) = self.view.read(cx).viewed_count();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::GitBranch, px(12.), p.text_muted.hsla()))
                .child(self.title_text())
                .child(
                    div()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(format!("{viewed}/{total}")),
                )
                .into_any_element(),
        )
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.view.read(cx).focus_handle(cx))
    }
}

impl Render for DiffTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone())
    }
}

/// The local diff's change map button (#883), in the diff's header.
struct ChangeMapOverlay {
    workspace: WorkspaceId,
    root: RootId,
}

impl crate::diff::DiffOverlay for ChangeMapOverlay {
    fn header(&self, _window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        Some(super::history::change_map_button(
            "diff-change-map",
            self.workspace.clone(),
            self.root,
            cx,
        ))
    }
}
