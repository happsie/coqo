// SPDX-License-Identifier: Apache-2.0

//! The `git-log` tab kind (#439): a root's history from `HEAD` as a branch
//! graph. Lanes come from `git/log`'s `GraphRow`s, rows are virtualised and
//! paged in as the list scrolls, and a search (message, author or path)
//! lists the matching commits instead, without a graph. A click opens the
//! commit view.

use std::{ops::Range, time::Duration};

use coqo_protocol::methods::{
    git::{self as gm, EdgeKind, GitChangeKind, GraphRow, LogCommit, LogSearch, LogSearchField},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Bounds, Context, Entity, FocusHandle, FontWeight, Hsla,
        InteractiveElement as _, IntoElement, ListHorizontalSizingBehavior, ParentElement as _,
        PathBuilder, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
        Subscription, Task, UniformListScrollHandle, Window, canvas, div, fill, point, px, size,
        uniform_list,
    },
    input::{PromptInput, PromptInputEvent},
    serde_json::{Value, json},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use super::{
    blame::{age_short, now, short},
    history::OpenCommit,
    model::{GitModel, GitModelEvent},
};
use crate::daemon::{Daemon, DaemonError};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "git-log";

/// Commits asked for at a time.
pub const PAGE: u32 = 300;
/// Ask for the next page when the list shows a row this close to the end.
const AHEAD: usize = 60;
/// A row's height.
pub const ROW: f32 = 30.;
/// The narrowest a commit's summary is laid out, so a wide graph scrolls
/// sideways instead of squeezing the row (#1118).
const SUMMARY_MIN: f32 = 240.;

/// The narrowest a row is laid out: the graph, then the fixed columns
/// (hash, author, age), the summary's minimum, the gaps and the padding.
pub fn row_min_width(graph_width: f32) -> f32 {
    graph_width + 64. + SUMMARY_MIN + 160. + 40. + 4. * 12. + 12.
}

/// A lane's width.
pub const LANE: f32 = 14.;
/// Space left of the first lane.
const GRAPH_PAD: f32 = 8.;
/// Lanes drawn at most; lines further right are cut off.
const MAX_LANES: u32 = 16;
/// The search runs this long after the last keystroke.
const SEARCH_DELAY: Duration = Duration::from_millis(250);

/// The de-duplication key of a log tab.
pub fn key(workspace: &WorkspaceId, root: RootId) -> String {
    format!("{workspace}/{root}")
}

/// Recreate a saved log tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let root = RootId(u32::try_from(state.get("root")?.as_u64()?).ok()?);
    Some(AnyTab::new(
        cx.new(|cx| LogTab::new(workspace, root, window, cx)),
    ))
}

/// A line of the graph in one row, in the row's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub from: (f32, f32),
    pub to: (f32, f32),
    /// The lane whose colour it takes.
    pub lane: u32,
}

/// The x of lane `lane`'s centre.
pub fn lane_x(lane: u32) -> f32 {
    GRAPH_PAD + lane as f32 * LANE + LANE / 2.
}

/// The lines of a row: a line passing by runs top to bottom, one into the
/// commit runs from the top to its dot, one to a parent from the dot to the
/// bottom. A line keeps the colour of the lane it comes from, except one
/// out to a parent in another lane (a merge's second parent, or a branch
/// joining back): that takes the branch's, the lane further right.
pub fn segments(row: &GraphRow) -> Vec<Segment> {
    let (top, mid, bottom) = (0., ROW / 2., ROW);
    row.edges
        .iter()
        .map(|e| {
            let (from, to) = (lane_x(e.from), lane_x(e.to));
            match e.kind {
                EdgeKind::Through => Segment {
                    from: (from, top),
                    to: (to, bottom),
                    lane: e.from,
                },
                EdgeKind::In => Segment {
                    from: (from, top),
                    to: (to, mid),
                    lane: e.from,
                },
                // Towards a parent: a line to the side is the branch's,
                // the lane further right.
                EdgeKind::Out => Segment {
                    from: (from, mid),
                    to: (to, bottom),
                    lane: e.from.max(e.to),
                },
            }
        })
        .collect()
}

/// The lanes a row uses.
fn lanes_of(row: &GraphRow) -> u32 {
    row.edges
        .iter()
        .flat_map(|e| [e.from, e.to])
        .chain([row.column])
        .max()
        .unwrap_or(0)
        + 1
}

/// The line above a list that was read before `HEAD` moved, with a button
/// to read it again. `id` names its elements (`<id>-moved`,
/// `<id>-refresh`).
/// Whether a change `model` reports of `root` is one of `workspace`'s `mine`.
/// Root ids are only unique within a workspace, so a change in another
/// workspace's root with the same id is not.
pub(super) fn is_my_root(
    model: &GitModel,
    workspace: &WorkspaceId,
    mine: RootId,
    root: RootId,
) -> bool {
    root == mine && model.workspace().is_some_and(|w| w.id == *workspace)
}

pub fn moved_notice<T: 'static>(
    id: &'static str,
    text: &'static str,
    cx: &mut Context<T>,
    refresh: impl Fn(&mut T, &mut Context<T>) + 'static,
) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    div()
        .id(SharedString::from(format!("{id}-moved")))
        .test_support()
        .flex()
        .items_center()
        .gap_2()
        .mx(px(12.))
        .px(px(16.))
        .py(px(4.))
        .text_size(m.text_sm)
        .text_color(p.text_muted.hsla())
        .child(text)
        .child(
            div()
                .id(SharedString::from(format!("{id}-refresh")))
                .test_support()
                .px(px(8.))
                .py(px(2.))
                .rounded(px(8.))
                .cursor_pointer()
                .bg(p.surface_selected.hsla())
                .text_color(p.text.hsla())
                .hover(|s| s.bg(p.surface_strong.hsla()))
                .child("Refresh")
                .on_click(cx.listener(move |this, _, _, cx| refresh(this, cx))),
        )
        .into_any_element()
}

/// What the list shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Query {
    /// The whole history, with its graph.
    All,
    Search(LogSearch),
}

/// A root's log.
pub struct LogTab {
    workspace: WorkspaceId,
    root: RootId,
    query: Query,
    field: LogSearchField,
    search: Entity<PromptInput>,
    commits: Vec<LogCommit>,
    /// Lanes the loaded rows use.
    lanes: u32,
    more: bool,
    loading: bool,
    error: Option<String>,
    /// Pages asked for since the query changed (tests).
    pages: usize,
    /// `HEAD` or a branch moved since the first page was read.
    moved: bool,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    _check: Option<Task<()>>,
    _debounce: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for LogTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogTab")
            .field("root", &self.root)
            .field("query", &self.query)
            .finish_non_exhaustive()
    }
}

impl LogTab {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search =
            cx.new(|cx| PromptInput::new("Search messages, authors or paths", 1, 1, window, cx));
        let git = GitModel::for_window(window, cx);
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, event, cx| match event {
                PromptInputEvent::Changed => this.schedule(cx),
                PromptInputEvent::Submit => this.apply(cx),
                _ => {}
            }),
            // The pages were read at one `HEAD`: say when it moves.
            cx.subscribe(&git, |this, git, event, cx| {
                if let GitModelEvent::Changed { root, kinds } = event
                    && is_my_root(git.read(cx), &this.workspace, this.root, *root)
                    && (kinds.contains(&GitChangeKind::Head)
                        || kinds.contains(&GitChangeKind::Refs))
                {
                    this.check_moved(cx);
                }
            }),
        ];
        let mut this = Self {
            workspace,
            root,
            query: Query::All,
            field: LogSearchField::Message,
            search,
            commits: Vec::new(),
            lanes: 1,
            more: true,
            loading: false,
            error: None,
            pages: 0,
            moved: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _load: None,
            _check: None,
            _debounce: None,
            _subscriptions: subscriptions,
        };
        this.load_more(cx);
        this
    }

    /// Search after a pause in typing.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        self._debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            this.update(cx, |this, cx| this.apply(cx)).ok();
        }));
    }

    /// What the search field and the field chips ask for.
    fn wanted(&self, cx: &App) -> Query {
        let text = self.search.read(cx).text(cx).trim().to_owned();
        if text.is_empty() {
            Query::All
        } else {
            Query::Search(LogSearch {
                field: self.field,
                text,
            })
        }
    }

    /// Start over if the query changed.
    fn apply(&mut self, cx: &mut Context<Self>) {
        self._debounce = None;
        let query = self.wanted(cx);
        if query == self.query && self.error.is_none() {
            return;
        }
        self.query = query;
        self.restart(cx);
    }

    /// Read the log again from `HEAD`, from the first page.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.restart(cx);
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        self.moved = false;
        self._check = None;
        self.commits.clear();
        self.lanes = 1;
        self.more = true;
        self.loading = false;
        self.error = None;
        self.pages = 0;
        self._load = None;
        self.scroll
            .scroll_to_item(0, coqo_ui::gpui::ScrollStrategy::Top);
        self.load_more(cx);
        cx.notify();
    }

    /// A branch or `HEAD` changed: ask for the newest commit of this query
    /// and compare it with the one the first page started at. (A change
    /// elsewhere, or one the log already shows, is not "moved".)
    fn check_moved(&mut self, cx: &mut Context<Self>) {
        let (Some(first), Some(daemon)) = (self.commits.first(), Daemon::global(cx)) else {
            return;
        };
        let first = first.oid.clone();
        let search = match &self.query {
            Query::All => None,
            Query::Search(s) => Some(s.clone()),
        };
        let call = daemon.read(cx).request::<gm::Log>(gm::LogParams {
            workspace: self.workspace.clone(),
            root: self.root,
            revs: Vec::new(),
            hide: Vec::new(),
            skip: 0,
            limit: Some(1),
            path: None,
            lines: None,
            search,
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

    /// Search `field` instead.
    pub fn set_field(&mut self, field: LogSearchField, cx: &mut Context<Self>) {
        self.field = field;
        self.apply(cx);
        cx.notify();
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
        let search = match &self.query {
            Query::All => None,
            Query::Search(s) => Some(s.clone()),
        };
        let call = daemon.read(cx).request::<gm::Log>(gm::LogParams {
            workspace: self.workspace.clone(),
            root: self.root,
            // Later pages walk from the commit the first one started at, so
            // a commit made meanwhile neither repeats nor skips rows.
            revs: self
                .commits
                .first()
                .map(|c| vec![c.oid.clone()])
                .unwrap_or_default(),
            hide: Vec::new(),
            skip: self.commits.len() as u32,
            limit: Some(PAGE),
            path: None,
            lines: None,
            search,
        });
        let query = self.query.clone();
        self.loading = true;
        self.pages += 1;
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if this.query != query {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(page) => {
                        let lanes = page.commits.iter().map(|c| lanes_of(&c.graph)).max();
                        this.lanes = this.lanes.max(lanes.unwrap_or(1)).min(MAX_LANES);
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

    /// Whether the log was read before `HEAD` or a branch moved.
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
    pub fn search_input(&self) -> &Entity<PromptInput> {
        &self.search
    }

    #[cfg(test)]
    pub fn is_searching(&self) -> bool {
        matches!(self.query, Query::Search(_))
    }

    #[cfg(test)]
    pub fn scroll_to(&self, row: usize) {
        self.scroll
            .scroll_to_item(row, coqo_ui::gpui::ScrollStrategy::Top);
    }

    /// A tab showing `commits`, all there is (screenshots).
    #[cfg(test)]
    pub fn with_commits(
        workspace: WorkspaceId,
        root: RootId,
        commits: Vec<LogCommit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search =
            cx.new(|cx| PromptInput::new("Search messages, authors or paths", 1, 1, window, cx));
        let lanes = commits
            .iter()
            .map(|c| lanes_of(&c.graph))
            .max()
            .unwrap_or(1);
        Self {
            workspace,
            root,
            query: Query::All,
            field: LogSearchField::Message,
            search,
            commits,
            lanes,
            more: false,
            loading: false,
            error: None,
            pages: 1,
            moved: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _load: None,
            _check: None,
            _debounce: None,
            _subscriptions: Vec::new(),
        }
    }

    /// Open the commit of row `ix`.
    pub fn open(&self, ix: usize, window: &mut Window, cx: &mut App) {
        let Some(c) = self.commits.get(ix) else {
            return;
        };
        let action = OpenCommit {
            workspace: self.workspace.clone(),
            root: self.root,
            oid: c.oid.clone(),
            path: None,
        };
        window.dispatch_action(Box::new(action), cx);
    }

    /// The header's summary line.
    pub fn summary(&self) -> String {
        let count = self.commits.len();
        let commits = match (count, self.more) {
            (n, true) => format!("{n}+ commits"),
            (1, false) => "1 commit".to_owned(),
            (n, false) => format!("{n} commits"),
        };
        match &self.query {
            Query::All => format!("{commits} from HEAD"),
            Query::Search(s) => {
                let field = match s.field {
                    LogSearchField::Message => "messages",
                    LogSearchField::Author => "authors",
                    LogSearchField::Path => "paths",
                };
                let found = match (count, self.more) {
                    (n, true) => format!("{n}+ found"),
                    (n, false) => format!("{n} found"),
                };
                format!("{found} in {field} for \u{201c}{}\u{201d}", s.text)
            }
        }
    }

    fn graph_width(&self) -> f32 {
        match self.query {
            Query::All => GRAPH_PAD * 2. + self.lanes as f32 * LANE,
            Query::Search(_) => 0.,
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let chip = |id: &'static str,
                    label: &'static str,
                    field: LogSearchField,
                    cx: &mut Context<Self>| {
            let on = self.field == field;
            div()
                .id(id)
                .test_support()
                .flex()
                .items_center()
                .h(m.control_height_sm)
                .px(px(8.))
                .rounded(px(7.))
                .text_size(m.text_xs)
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(p.surface_selected.hsla()).text_color(p.text.hsla())
                })
                .when(!on, |d| {
                    d.text_color(p.text_muted.hsla())
                        .hover(|s| s.bg(p.surface_strong.hsla()))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_field(field, cx)))
        };
        let field = div()
            .id("log-search")
            .test_support()
            .w(px(320.))
            .flex()
            .items_center()
            .gap_1()
            .h(m.field_height)
            .pl(px(8.))
            .pr_1()
            .rounded(m.radius_field)
            .bg(p.ground.hsla())
            .border_1()
            .border_color(p.border.hsla())
            .text_size(m.text_sm)
            .child(icon(Icon::Search, px(12.), p.text_subtle.hsla()))
            .child(div().flex_1().min_w_0().child(self.search.clone()));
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
            .child(icon(Icon::GitBranch, px(14.), p.text_muted.hsla()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child("Git log"),
                    )
                    .child(
                        div()
                            .id("log-summary")
                            .test_support()
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .truncate()
                            .child(self.summary()),
                    ),
            )
            .child(field)
            .child(
                div()
                    .flex()
                    .gap(px(2.))
                    .child(chip(
                        "log-field-message",
                        "Message",
                        LogSearchField::Message,
                        cx,
                    ))
                    .child(chip(
                        "log-field-author",
                        "Author",
                        LogSearchField::Author,
                        cx,
                    ))
                    .child(chip("log-field-path", "Path", LogSearchField::Path, cx)),
            )
            .into_any_element()
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if range.end + AHEAD >= self.commits.len() {
            self.load_more(cx);
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let colours: Vec<Hsla> = [p.blue, p.sage, p.peach, p.lavender, p.rose, p.sand, p.green]
            .iter()
            .map(|c| c.hsla())
            .collect();
        let graph_width = self.graph_width();
        let now = now();
        range
            .filter_map(|ix| {
                let c = self.commits.get(ix)?;
                let graph = (graph_width > 0.).then(|| {
                    let row = c.graph.clone();
                    let colours = colours.clone();
                    let column = row.column;
                    canvas(
                        |_, _, _| (),
                        move |bounds: Bounds<coqo_ui::gpui::Pixels>, _, window, _| {
                            let o = bounds.origin;
                            let colour = |lane: u32| colours[lane as usize % colours.len()];
                            for s in segments(&row) {
                                if s.lane >= MAX_LANES
                                    || s.from.0 > lane_x(MAX_LANES)
                                    || s.to.0 > lane_x(MAX_LANES)
                                {
                                    continue;
                                }
                                let a = point(o.x + px(s.from.0), o.y + px(s.from.1));
                                let b = point(o.x + px(s.to.0), o.y + px(s.to.1));
                                let mut path = PathBuilder::stroke(px(1.5));
                                path.move_to(a);
                                if s.from.0 == s.to.0 {
                                    path.line_to(b);
                                } else {
                                    let mid = (a.y + b.y) / 2.;
                                    path.cubic_bezier_to(b, point(a.x, mid), point(b.x, mid));
                                }
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, colour(s.lane));
                                }
                            }
                            if column < MAX_LANES {
                                let centre = point(o.x + px(lane_x(column)), o.y + px(ROW / 2.));
                                let dot = Bounds::centered_at(centre, size(px(9.), px(9.)));
                                window.paint_quad(fill(dot, colour(column)).corner_radii(px(4.5)));
                            }
                        },
                    )
                    .flex_none()
                    .w(px(graph_width))
                    .h(px(ROW))
                });
                Some(
                    div()
                        .id(("log-row", ix))
                        .test_support()
                        .h(px(ROW))
                        .w_full()
                        .min_w(px(row_min_width(graph_width)))
                        .pr_3()
                        .when(graph_width == 0., |d| d.pl_3())
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .cursor_pointer()
                        .hover(|s| s.bg(p.surface_strong.hsla()))
                        .children(graph)
                        .child(
                            div()
                                .flex_none()
                                .w(px(64.))
                                .font_family(m.font_mono.clone())
                                .text_size(px(11.5))
                                .text_color(p.blue.hsla())
                                .child(short(&c.oid).to_owned()),
                        )
                        .children(c.refs.iter().take(4).map(|r| {
                            div()
                                .flex_none()
                                .px(px(6.))
                                .rounded(px(6.))
                                .bg(p.blue.alpha(0.14))
                                .text_size(px(11.))
                                .text_color(p.blue.hsla())
                                .child(r.clone())
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(m.text_sm)
                                .text_color(p.text.hsla())
                                .child(c.summary.clone()),
                        )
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

impl TabItem for LogTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        "Git log".into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.workspace, self.root).into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "workspace": self.workspace.0, "root": self.root.0 })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::GitBranch, px(12.), p.text_muted.hsla()))
                .child("Git log")
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for LogTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let header = self.render_header(cx);
        let message = if let Some(e) = &self.error {
            Some(format!("Couldn't list the log: {e}"))
        } else if self.commits.is_empty() && self.loading {
            Some("Loading the log…".into())
        } else if self.commits.is_empty() && matches!(self.query, Query::Search(_)) {
            Some("No commits match.".into())
        } else if self.commits.is_empty() {
            Some("No commits yet.".into())
        } else {
            None
        };
        let list = uniform_list(
            "log-list",
            self.commits.len(),
            cx.processor(|this, range: Range<usize>, _, cx| this.render_rows(range, cx)),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.scroll)
        .px(px(12.))
        .flex_1()
        .min_h_0();
        div()
            .id("log-tab")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .when(self.moved, |el| {
                el.child(moved_notice(
                    "log",
                    "HEAD moved since the log was loaded.",
                    cx,
                    |this, cx| this.refresh(cx),
                ))
            })
            .when_some(message, |el, text| {
                el.child(
                    div()
                        .id("log-message")
                        .test_support()
                        .px(px(28.))
                        .pt(px(8.))
                        .text_color(p.text_subtle.hsla())
                        .child(text),
                )
            })
            .child(list)
    }
}
