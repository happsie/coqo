// SPDX-License-Identifier: Apache-2.0

//! The `git-history` tab kind (#438): the commits that changed a file
//! (following renames) or some of its lines, newest first, paged from
//! `git/log` as the list scrolls. A click opens the commit's diff with the
//! file shown, under its name in that commit.

use std::ops::Range;

use coqo_protocol::methods::{
    git::{self as gm, GitChangeKind, LineRange, LogCommit},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, FocusHandle, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
        Window, div, px, uniform_list,
    },
    serde_json::{Value, json},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use super::{
    blame::{age_short, now, short},
    history::{HistoryScope, OpenCommit},
    log_tab::{is_my_root, moved_notice},
    model::{GitModel, GitModelEvent},
};
use crate::daemon::{Daemon, DaemonError};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "git-history";

/// Commits asked for at a time.
pub const PAGE: u32 = 200;
/// Ask for the next page when the list shows a row this close to the end.
const AHEAD: usize = 40;
/// A row's height.
const ROW: f32 = 34.;

/// The de-duplication key of a history tab.
pub fn key(
    workspace: &WorkspaceId,
    root: RootId,
    rev: Option<&str>,
    path: &str,
    scope: &HistoryScope,
) -> String {
    let rev = rev.unwrap_or("HEAD");
    match scope {
        HistoryScope::File => format!("{workspace}/{root}/{rev}/{path}"),
        HistoryScope::Lines { start, end } => {
            format!("{workspace}/{root}/{rev}/{path}#L{start}-{end}")
        }
        HistoryScope::NotCommitted => format!("{workspace}/{root}/{rev}/{path}#new"),
    }
}

/// Recreate a saved history tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let root = RootId(u32::try_from(state.get("root")?.as_u64()?).ok()?);
    let path = state.get("path")?.as_str()?.to_owned();
    let rev = state.get("rev").and_then(Value::as_str).map(str::to_owned);
    let line = |k: &str| {
        state
            .get(k)
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
    };
    let scope = match (line("start"), line("end")) {
        (Some(start), Some(end)) => HistoryScope::Lines { start, end },
        // Saved before `scope` was written: a file's.
        _ if state.get("scope").and_then(Value::as_str) == Some("new") => {
            HistoryScope::NotCommitted
        }
        _ => HistoryScope::File,
    };
    Some(AnyTab::new(cx.new(|cx| {
        HistoryTab::new(workspace, root, path, rev, scope, window, cx)
    })))
}

/// A file's or some lines' history.
pub struct HistoryTab {
    workspace: WorkspaceId,
    root: RootId,
    /// Repository-relative, at `rev`.
    path: String,
    /// Where the history starts; `HEAD` when `None`.
    rev: Option<String>,
    scope: HistoryScope,
    commits: Vec<LogCommit>,
    more: bool,
    loading: bool,
    error: Option<String>,
    /// Pages asked for (tests).
    pages: usize,
    /// `HEAD` or a branch moved since the first page was read.
    moved: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    _check: Option<Task<()>>,
    _git: Option<Subscription>,
}

impl std::fmt::Debug for HistoryTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryTab")
            .field("path", &self.path)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl HistoryTab {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        path: String,
        rev: Option<String>,
        scope: HistoryScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let git = GitModel::for_window(window, cx);
        let mut this = Self {
            workspace,
            root,
            path,
            rev,
            more: scope != HistoryScope::NotCommitted,
            scope,
            commits: Vec::new(),
            loading: false,
            error: None,
            pages: 0,
            moved: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _load: None,
            _check: None,
            // A history that starts at a fixed commit does not follow `HEAD`.
            _git: None,
        };
        if this.rev.is_none() {
            this._git = Some(cx.subscribe(&git, |this, git, event, cx| {
                if let GitModelEvent::Changed { root, kinds } = event
                    && is_my_root(git.read(cx), &this.workspace, this.root, *root)
                    && this.scope != HistoryScope::NotCommitted
                    && (kinds.contains(&GitChangeKind::Head)
                        || kinds.contains(&GitChangeKind::Refs))
                {
                    this.check_moved(cx);
                }
            }));
        }
        this.load_more(cx);
        this
    }

    /// Read the history again from `HEAD`, from the first page.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.moved = false;
        self._check = None;
        self.commits.clear();
        self.more = self.scope != HistoryScope::NotCommitted;
        self.loading = false;
        self.error = None;
        self.pages = 0;
        self._load = None;
        self.scroll
            .scroll_to_item(0, coqo_ui::gpui::ScrollStrategy::Top);
        self.load_more(cx);
        cx.notify();
    }

    /// A tab showing `commits`, all there is (screenshots).
    #[cfg(test)]
    pub fn with_commits(
        workspace: WorkspaceId,
        root: RootId,
        path: String,
        scope: HistoryScope,
        commits: Vec<LogCommit>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workspace,
            root,
            path,
            rev: None,
            scope,
            commits,
            more: false,
            loading: false,
            error: None,
            pages: 1,
            moved: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _load: None,
            _check: None,
            _git: None,
        }
    }

    /// A branch or `HEAD` changed: ask for the newest commit of this
    /// history and compare it with the one the first page started at.
    fn check_moved(&mut self, cx: &mut Context<Self>) {
        let (Some(first), Some(daemon)) = (self.commits.first(), Daemon::global(cx)) else {
            return;
        };
        let first = first.oid.clone();
        let lines = match self.scope {
            HistoryScope::Lines { start, end } => Some(LineRange { start, end }),
            _ => None,
        };
        let call = daemon.read(cx).request::<gm::Log>(gm::LogParams {
            workspace: self.workspace.clone(),
            root: self.root,
            revs: Vec::new(),
            hide: Vec::new(),
            skip: 0,
            limit: Some(1),
            path: Some(self.path.clone()),
            lines,
            search: None,
        });
        self._check = Some(cx.spawn(async move |this, cx| {
            let Ok(page) = call.await else { return };
            this.update(cx, |this, cx| {
                if page.commits.first().is_some_and(|c| c.oid != first)
                    && this.commits.first().is_some_and(|c| c.oid == first)
                {
                    this.moved = true;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Ask for the next page, unless one is on its way or there is none.
    fn load_more(&mut self, cx: &mut Context<Self>) {
        if self.loading || !self.more || self.error.is_some() {
            return;
        }
        let Some(daemon) = Daemon::global(cx) else {
            self.error = Some("Not connected to coqod".into());
            return;
        };
        let lines = match self.scope {
            HistoryScope::Lines { start, end } => Some(LineRange { start, end }),
            _ => None,
        };
        let call = daemon.read(cx).request::<gm::Log>(gm::LogParams {
            workspace: self.workspace.clone(),
            root: self.root,
            // Page on from the commit the first page started at, so a commit
            // made meanwhile doesn't shift the pages. (Not for lines: their
            // numbers are the file's at `rev`.)
            revs: match (&self.rev, &self.scope, self.commits.first()) {
                (Some(rev), ..) => vec![rev.clone()],
                (None, HistoryScope::File, Some(first)) => vec![first.oid.clone()],
                _ => Vec::new(),
            },
            hide: Vec::new(),
            skip: self.commits.len() as u32,
            limit: Some(PAGE),
            path: Some(self.path.clone()),
            lines,
            search: None,
        });
        self.loading = true;
        self.pages += 1;
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(page) => {
                        this.commits.extend(page.commits);
                        this.more = page.more;
                    }
                    Err(DaemonError::NotConnected) => {
                        this.error = Some("Not connected to coqod".into())
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Whether the history was read before `HEAD` or a branch moved.
    #[cfg(test)]
    pub fn is_stale(&self) -> bool {
        self.moved
    }

    #[cfg(test)]
    pub fn workspace(&self) -> &WorkspaceId {
        &self.workspace
    }

    #[cfg(test)]
    pub fn root(&self) -> RootId {
        self.root
    }

    /// Whether a `HEAD` check is under way.
    #[cfg(test)]
    pub fn is_checking(&self) -> bool {
        self._check.is_some()
    }

    /// Follow another workspace's changes from now on.
    #[cfg(test)]
    pub fn move_to_workspace(&mut self, workspace: WorkspaceId) {
        self.workspace = workspace;
    }

    #[cfg(test)]
    pub fn commits(&self) -> &[LogCommit] {
        &self.commits
    }

    #[cfg(test)]
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    #[cfg(test)]
    pub fn has_more(&self) -> bool {
        self.more
    }

    #[cfg(test)]
    pub fn pages(&self) -> usize {
        self.pages
    }

    #[cfg(test)]
    pub fn scroll_to(&self, row: usize) {
        self.scroll
            .scroll_to_item(row, coqo_ui::gpui::ScrollStrategy::Top);
    }

    #[cfg(test)]
    pub fn scope(&self) -> &HistoryScope {
        &self.scope
    }

    /// Open the commit of row `ix`, showing the file.
    pub fn open(&self, ix: usize, window: &mut Window, cx: &mut App) {
        let Some(c) = self.commits.get(ix) else {
            return;
        };
        let action = OpenCommit {
            workspace: self.workspace.clone(),
            root: self.root,
            oid: c.oid.clone(),
            path: Some(c.path.clone().unwrap_or_else(|| self.path.clone())),
        };
        window.dispatch_action(Box::new(action), cx);
    }

    fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    fn label(&self) -> String {
        match self.scope {
            HistoryScope::Lines { start, end } if start == end => {
                format!("{} line {start}", self.file_name())
            }
            HistoryScope::Lines { start, end } => {
                format!("{} lines {start}–{end}", self.file_name())
            }
            _ => self.file_name().to_owned(),
        }
    }

    /// The header's title and summary line.
    pub fn header_text(&self) -> (String, String) {
        let title = match self.scope {
            HistoryScope::Lines { start, end } if start == end => {
                format!("History of line {start} of {}", self.path)
            }
            HistoryScope::Lines { start, end } => {
                format!("History of lines {start}–{end} of {}", self.path)
            }
            _ => format!("History of {}", self.path),
        };
        let count = self.commits.len();
        let summary = if self.more {
            format!("{count}+ commits")
        } else if count == 1 {
            "1 commit".to_owned()
        } else {
            format!("{count} commits")
        };
        let renamed = self
            .commits
            .iter()
            .any(|c| c.path.as_deref().is_some_and(|p| p != self.path));
        let at = self
            .rev
            .as_deref()
            .map(|r| format!(" · from {}", short(r)))
            .unwrap_or_default();
        let renamed = if renamed { " · across renames" } else { "" };
        (title, format!("{summary}{renamed}{at}"))
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let (title, summary) = self.header_text();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .mx(px(8.))
            .mt(px(8.))
            .mb(px(4.))
            .px(px(12.))
            .py(px(6.))
            .rounded(m.radius_control)
            .bg(p.panel_raised.hsla())
            .child(icon(Icon::History, px(14.), p.text_muted.hsla()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("history-title")
                            .test_support()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .id("history-summary")
                            .test_support()
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .truncate()
                            .child(summary),
                    ),
            )
            .into_any_element()
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if range.end + AHEAD >= self.commits.len() {
            self.load_more(cx);
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let now = now();
        range
            .filter_map(|ix| {
                let c = self.commits.get(ix)?;
                // Before a rename: the file's name then.
                let elsewhere = c
                    .path
                    .as_deref()
                    .filter(|path| *path != self.path)
                    .map(|path| {
                        div()
                            .id(("history-path", ix))
                            .test_support()
                            .flex_none()
                            .max_w(px(220.))
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(format!("as {path}"))
                    });
                Some(
                    div()
                        .id(("history-row", ix))
                        .test_support()
                        .h(px(ROW))
                        .w_full()
                        .px_3()
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .cursor_pointer()
                        .hover(|s| s.bg(p.surface_strong.hsla()))
                        .child(
                            div()
                                .flex_none()
                                .w(px(64.))
                                .font_family(m.font_mono.clone())
                                .text_size(px(11.5))
                                .text_color(p.blue.hsla())
                                .child(short(&c.oid).to_owned()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(m.text_sm)
                                .text_color(p.text.hsla())
                                .child(c.summary.clone()),
                        )
                        .children(c.refs.iter().take(3).map(|r| {
                            div()
                                .flex_none()
                                .px(px(6.))
                                .rounded(px(6.))
                                .bg(p.blue.alpha(0.14))
                                .text_size(px(11.))
                                .text_color(p.blue.hsla())
                                .child(r.clone())
                        }))
                        .children(elsewhere)
                        .child(
                            div()
                                .flex_none()
                                .w(px(160.))
                                .truncate()
                                .text_size(m.text_xs)
                                .text_color(p.text_muted.hsla())
                                .child(c.author.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .w(px(40.))
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .flex()
                                .justify_end()
                                .child(age_short(c.time, now)),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| this.open(ix, window, cx)))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

impl TabItem for HistoryTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        format!("History: {}", self.label()).into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(
            key(
                &self.workspace,
                self.root,
                self.rev.as_deref(),
                &self.path,
                &self.scope,
            )
            .into(),
        )
    }

    fn save(&self, _: &App) -> Value {
        let (start, end) = match self.scope {
            HistoryScope::Lines { start, end } => (Some(start), Some(end)),
            _ => (None, None),
        };
        json!({
            "workspace": self.workspace.0,
            "root": self.root.0,
            "path": self.path,
            "rev": self.rev,
            "start": start,
            "end": end,
            // What `start` and `end` can't say.
            "scope": match self.scope {
                HistoryScope::File => "file",
                HistoryScope::Lines { .. } => "lines",
                HistoryScope::NotCommitted => "new",
            },
        })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::History, px(12.), p.text_muted.hsla()))
                .child(self.label())
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for HistoryTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let header = self.render_header(cx);
        let note = |text: String| {
            div()
                .id("history-message")
                .test_support()
                .px(px(28.))
                .pt(px(8.))
                .text_color(p.text_subtle.hsla())
                .child(text)
        };
        let message = if let Some(e) = &self.error {
            Some(format!("Couldn't list the history: {e}"))
        } else if self.scope == HistoryScope::NotCommitted {
            Some("These lines aren't committed yet: they have no history.".into())
        } else if self.commits.is_empty() && self.loading {
            Some("Loading history…".into())
        } else if self.commits.is_empty() {
            Some("No commits changed this file.".into())
        } else {
            None
        };
        let list = uniform_list(
            "history-list",
            self.commits.len(),
            cx.processor(|this, range: Range<usize>, _, cx| this.render_rows(range, cx)),
        )
        .track_scroll(&self.scroll)
        .px(px(12.))
        .flex_1()
        .min_h_0();
        div()
            .id("history-tab")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .when(self.moved, |el| {
                el.child(moved_notice(
                    "history",
                    "HEAD moved since the history was loaded.",
                    cx,
                    |this, cx| this.refresh(cx),
                ))
            })
            .when_some(message, |el, m| el.child(note(m)))
            .child(list)
    }
}
