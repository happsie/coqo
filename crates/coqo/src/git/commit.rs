// SPDX-License-Identifier: Apache-2.0

//! The `git-commit` tab kind (#437): one commit's full diff in the shared
//! review surface ([`DiffView`], ADR 0021), from its first parent (the
//! empty tree for a root commit) through [`CommitDiffSource`].
//!
//! The header's title is the commit's subject and its summary line says
//! who made it and when. The commit's card sits at the bottom of the file
//! list, where board 4 has its note: author, dates, the whole message, the
//! refs, the parents (each opens its own commit) and Copy hash.

use std::{rc::Rc, sync::Arc};

use coqo_protocol::methods::{
    git::{self as gm, CommitDetailsResult, DiffSide, FileDiff},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle,
        Focusable as _, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div, px,
    },
    serde_json::{Value, json},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};
use futures::future::BoxFuture;

use super::{
    blame::{CommitCache, EMPTY_TREE, age_long, date, now, short},
    history::OpenCommit,
};
use crate::{
    daemon::{Daemon, DaemonError},
    diff::{
        DiffOverlay, DiffView,
        source::{DiffSource, FULL_CONTEXT, SourceError, SourceFile},
    },
};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "git-commit";

/// The de-duplication key of a commit tab.
pub fn key(workspace: &WorkspaceId, root: RootId, oid: &str) -> String {
    format!("{workspace}/{root}/{oid}")
}

/// Recreate a saved commit tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let root = RootId(u32::try_from(state.get("root")?.as_u64()?).ok()?);
    let oid = state.get("oid")?.as_str()?.to_owned();
    let path = state.get("path").and_then(Value::as_str).map(str::to_owned);
    Some(AnyTab::new(cx.new(|cx| {
        CommitTab::new(workspace, root, oid, path, window, cx)
    })))
}

/// A commit's changes: its first parent (or the empty tree) → it.
#[derive(Debug)]
pub struct CommitDiffSource {
    workspace: WorkspaceId,
    root: RootId,
    oid: String,
    /// The first parent; `None` for a root commit.
    parent: Option<String>,
    subject: SharedString,
}

impl CommitDiffSource {
    pub fn new(workspace: WorkspaceId, root: RootId, details: &CommitDetailsResult) -> Self {
        Self {
            workspace,
            root,
            oid: details.oid.clone(),
            parent: details.parents.first().cloned(),
            subject: details
                .message
                .lines()
                .next()
                .unwrap_or_default()
                .to_owned()
                .into(),
        }
    }

    fn sides(&self) -> (DiffSide, DiffSide) {
        (
            DiffSide::Rev(self.parent.clone().unwrap_or_else(|| EMPTY_TREE.to_owned())),
            DiffSide::Rev(self.oid.clone()),
        )
    }
}

fn message(err: DaemonError) -> SourceError {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

impl DiffSource for CommitDiffSource {
    fn identity(&self) -> String {
        let base = self.parent.as_deref().unwrap_or(EMPTY_TREE);
        format!("git:{}:{base}..{}", self.root.0, self.oid)
    }

    fn base_label(&self) -> SharedString {
        match &self.parent {
            Some(p) => short(p).to_owned().into(),
            None => "the empty tree".into(),
        }
    }

    fn head_label(&self) -> SharedString {
        short(&self.oid).to_owned().into()
    }

    fn title(&self) -> SharedString {
        self.subject.clone()
    }

    fn files(&self, cx: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let (base, head) = self.sides();
        let call = daemon
            .read(cx)
            .request::<gm::DiffFiles>(gm::DiffFilesParams {
                workspace: self.workspace.clone(),
                root: self.root,
                base,
                head,
            });
        Box::pin(async move {
            Ok(call
                .await
                .map_err(message)?
                .files
                .into_iter()
                .map(|f| SourceFile {
                    path: f.path,
                    change: f.change,
                    orig_path: f.orig_path,
                    additions: f.additions,
                    deletions: f.deletions,
                    binary: f.binary,
                    hash: None,
                })
                .collect())
        })
    }

    fn file(
        &self,
        file: &SourceFile,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let (base, head) = self.sides();
        let call = daemon.read(cx).request::<gm::Diff>(gm::DiffParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: file.path.clone(),
            orig_path: file.orig_path.clone(),
            base,
            head,
            context: Some(FULL_CONTEXT),
        });
        Box::pin(async move { call.await.map_err(message) })
    }
}

/// The commit's details in the view: the header's "by …" and the card
/// under the file list.
struct CommitOverlay {
    workspace: WorkspaceId,
    root: RootId,
    details: Arc<CommitDetailsResult>,
}

impl DiffOverlay for CommitOverlay {
    fn summary(&self, _: &App) -> Option<SharedString> {
        Some(
            format!(
                "by {}, {}",
                self.details.author,
                age_long(self.details.time, now())
            )
            .into(),
        )
    }

    fn files_note(&self, cx: &App) -> Option<AnyElement> {
        Some(commit_card(&self.workspace, self.root, &self.details, cx))
    }
}

/// The commit's card: who, when, the message, refs and parents.
fn commit_card(
    workspace: &WorkspaceId,
    root: RootId,
    d: &CommitDetailsResult,
    cx: &App,
) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let body = d
        .message
        .split_once('\n')
        .map(|(_, b)| b.trim().to_owned())
        .unwrap_or_default();
    let oid = d.oid.clone();
    let chip = |text: String| {
        div()
            .px(px(6.))
            .py(px(1.))
            .rounded(px(6.))
            .bg(p.surface_strong.hsla())
            .font_family(m.font_mono.clone())
            .text_size(px(11.5))
            .text_color(p.text_muted.hsla())
            .child(text)
    };
    let parents = d.parents.iter().enumerate().map(|(i, parent)| {
        let action = OpenCommit {
            workspace: workspace.clone(),
            root,
            oid: parent.clone(),
            path: None,
        };
        div()
            .id(("commit-parent", i))
            .test_support()
            .cursor_pointer()
            .child(chip(short(parent).to_owned()).text_color(p.blue.hsla()))
            .on_click(move |_, window, cx| window.dispatch_action(Box::new(action.clone()), cx))
    });
    let same_committer = d.committer == d.author;
    div()
        .id("commit-card")
        .test_support()
        .p(px(12.))
        .rounded(px(12.))
        .bg(p.panel.hsla())
        .flex()
        .flex_col()
        .gap(px(8.))
        .text_size(px(12.))
        .text_color(p.text_muted.hsla())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(Icon::GitBranch, px(13.), p.text_subtle.hsla()))
                .child(chip(short(&d.oid).to_owned()))
                .child(div().flex_1())
                .child(
                    div()
                        .id("commit-copy")
                        .test_support()
                        .cursor_pointer()
                        .text_color(p.blue.hsla())
                        .child("Copy hash")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(oid.clone()))
                        }),
                ),
        )
        .child(
            div()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text.hsla())
                        .child(d.author.clone()),
                )
                .child(
                    div()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(format!("{} · {}", date(d.time), d.email)),
                )
                .when(!same_committer, |el| {
                    el.child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(format!(
                                "Committed by {}, {}",
                                d.committer,
                                date(d.commit_time)
                            )),
                    )
                }),
        )
        .when(!body.is_empty(), |el| {
            el.child(
                div()
                    .id("commit-body")
                    .test_support()
                    .line_height(px(19.))
                    .child(body),
            )
        })
        .when(!d.refs.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .children(d.refs.iter().map(|r| {
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(6.))
                            .bg(p.blue.alpha(0.14))
                            .text_size(px(11.))
                            .text_color(p.blue.hsla())
                            .child(r.clone())
                    })),
            )
        })
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .child(match d.parents.len() {
                    0 => "No parent: the first commit",
                    1 => "Parent",
                    _ => "Parents (a merge, shown against the first)",
                })
                .children(parents),
        )
        .into_any_element()
}

/// What the tab shows.
enum Body {
    Loading,
    Failed(String),
    Diff(Entity<DiffView>),
}

/// A commit, reviewed.
pub struct CommitTab {
    workspace: WorkspaceId,
    root: RootId,
    oid: String,
    /// The file to show first (repository-relative).
    select: Option<String>,
    details: Option<Arc<CommitDetailsResult>>,
    body: Body,
    focus: FocusHandle,
    _load: Option<Task<()>>,
}

impl std::fmt::Debug for CommitTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommitTab")
            .field("root", &self.root)
            .field("oid", &self.oid)
            .finish_non_exhaustive()
    }
}

impl CommitTab {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        oid: String,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pending = CommitCache::get(&workspace, root, &oid, cx);
        let load = cx.spawn_in(window, async move |this, cx| {
            let details = pending.await;
            this.update_in(cx, |this, window, cx| this.loaded(details, window, cx))
                .ok();
        });
        Self {
            workspace,
            root,
            oid,
            select,
            details: None,
            body: Body::Loading,
            focus: cx.focus_handle(),
            _load: Some(load),
        }
    }

    /// A commit tab over `source`, its details known (screenshots).
    #[cfg(test)]
    pub fn with_source(
        workspace: WorkspaceId,
        root: RootId,
        details: CommitDetailsResult,
        source: Rc<dyn DiffSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let details = Arc::new(details);
        let overlay = Rc::new(CommitOverlay {
            workspace: workspace.clone(),
            root,
            details: details.clone(),
        });
        let view = cx.new(|cx| {
            let mut view = DiffView::new(source, None, window, cx);
            view.add_overlay(overlay, cx);
            view
        });
        Self {
            workspace,
            root,
            oid: details.oid.clone(),
            select: None,
            details: Some(details),
            body: Body::Diff(view),
            focus: cx.focus_handle(),
            _load: None,
        }
    }

    fn loaded(
        &mut self,
        details: Result<Arc<CommitDetailsResult>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match details {
            Err(e) => {
                CommitCache::forget(&self.workspace, self.root, &self.oid, cx);
                self.body = Body::Failed(e);
            }
            Ok(details) => {
                let source = CommitDiffSource::new(self.workspace.clone(), self.root, &details);
                let overlay = Rc::new(CommitOverlay {
                    workspace: self.workspace.clone(),
                    root: self.root,
                    details: details.clone(),
                });
                let select = self.select.clone();
                let view = cx.new(|cx| {
                    let mut view = DiffView::new(Rc::new(source), select, window, cx);
                    view.add_overlay(overlay, cx);
                    view
                });
                cx.observe(&view, |_, _, cx| cx.notify()).detach();
                if self.focus.is_focused(window) {
                    let handle = view.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                }
                self.details = Some(details);
                self.body = Body::Diff(view);
            }
        }
        cx.notify();
    }

    /// The commit's id.
    #[cfg(test)]
    pub fn oid(&self) -> &str {
        &self.oid
    }

    #[cfg(test)]
    pub fn details(&self) -> Option<&CommitDetailsResult> {
        self.details.as_deref()
    }

    /// The diff, once the commit is known.
    #[cfg(test)]
    pub fn view(&self) -> Option<&Entity<DiffView>> {
        match &self.body {
            Body::Diff(view) => Some(view),
            _ => None,
        }
    }

    /// Show `path` (repository-relative).
    pub fn select_file(&mut self, path: &str, cx: &mut Context<Self>) {
        match &self.body {
            Body::Diff(view) => view.update(cx, |view, cx| view.select_file(path, cx)),
            _ => self.select = Some(path.to_owned()),
        }
    }

    fn label(&self) -> String {
        let subject = self
            .details
            .as_ref()
            .and_then(|d| d.message.lines().next())
            .unwrap_or("Commit");
        let mut subject: String = subject.chars().take(32).collect();
        if subject.chars().count() == 32 {
            subject.push('…');
        }
        format!("{} {subject}", short(&self.oid))
    }
}

impl TabItem for CommitTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.label().into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.workspace, self.root, &self.oid).into())
    }

    fn save(&self, cx: &App) -> Value {
        let path = match &self.body {
            Body::Diff(view) => view.read(cx).selected_file().map(str::to_owned),
            _ => self.select.clone(),
        };
        json!({
            "workspace": self.workspace.0,
            "root": self.root.0,
            "oid": self.oid,
            "path": path,
        })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::GitBranch, px(12.), p.text_muted.hsla()))
                .child(self.label())
                .into_any_element(),
        )
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        match &self.body {
            Body::Diff(view) => Some(view.read(cx).focus_handle(cx)),
            _ => Some(self.focus.clone()),
        }
    }
}

impl Render for CommitTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let note = |text: String| {
            div()
                .id("commit-message")
                .test_support()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.text_subtle.hsla())
                .child(text)
                .into_any_element()
        };
        let body = match &self.body {
            Body::Loading => note("Loading commit…".into()),
            Body::Failed(e) => note(format!("Couldn't show the commit: {e}")),
            Body::Diff(view) => view.clone().into_any_element(),
        };
        div().track_focus(&self.focus).size_full().child(body)
    }
}
