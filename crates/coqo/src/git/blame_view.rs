// SPDX-License-Identifier: Apache-2.0

//! The blame column (#437): who last changed each line beside a
//! [`CodeEditor`], and the commit's hover card.
//!
//! - One row per line on screen, at the editor's own line positions, so
//!   it scrolls and folds with the code; the wheel over it scrolls the
//!   editor. A run of lines from one commit shows the author, the age and
//!   the summary on its first line, and an age bar along all of them:
//!   `blue`, stronger the newer the commit is among the file's.
//! - **Following the buffer** (a file tab): the column blames `HEAD`'s
//!   version (cached per path and `HEAD`, refetched when `HEAD` moves) and
//!   maps it onto the buffer with a background line diff after every edit;
//!   lines that differ show "Not committed yet" with a `green` bar. Typing
//!   never waits for any of it.
//! - **At a revision** (the `git-blame` tab, "Blame before this commit"):
//!   the file as that commit has it, line for line.
//! - **The card** (hover a row, or click it to keep it open): the whole
//!   message, author, date and refs, with Show commit, Blame before this
//!   commit and Copy hash.

use coqo_ui::popup::popup;
use std::{cell::Cell, rc::Rc, sync::Arc, time::Duration};

use coqo_protocol::methods::{
    git::{BlameHunk, CommitInfo},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    editor::{self, CodeEditor, EditorEdits},
    gpui::{
        App, AppContext as _, Bounds, ClipboardItem, Context, Entity, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, ScrollEvent,
        SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
        anchored, canvas, deferred, div, point, px,
    },
    widgets::{FluentBuilder as _, TestSupportExt as _, raised},
};

use super::{
    blame::{
        self, BlameCache, BlameData, BlameKey, BlameOutcome, CommitCache, Details, age_long,
        age_short, date, short,
    },
    history::{HistoryScope, OpenBlameAt, OpenCommit, OpenHistory},
    model::GitModel,
};

/// The column's width.
pub const WIDTH: f32 = 288.;
/// The age bar's width.
const BAR: f32 = 3.;
/// How long the pointer rests on a row before its card shows.
const CARD_DELAY: Duration = Duration::from_millis(350);

/// What the column blames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The file at `path` (root-relative) as `HEAD` has it, mapped onto the
    /// editor's text.
    Head { path: String },
    /// The file at `path` (repository-relative) as commit `rev` has it; the
    /// editor shows exactly that.
    Rev { rev: String, path: String },
}

/// Where the column is.
#[derive(Clone, Debug)]
pub enum BlameState {
    /// Waiting for the repository's status or for `git/blame`.
    Loading,
    Ready(Arc<BlameData>),
    /// The file isn't in `HEAD` (new or untracked): nothing is committed.
    NotCommitted,
    NoRepository,
    Failed(String),
}

/// One line's attribution, as the column shows it. Short-lived: made per
/// lookup, never stored per line, so its size doesn't matter.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum LineBlame {
    Commit {
        hunk: BlameHunk,
        info: CommitInfo,
    },
    /// Changed since the blamed revision.
    NotCommitted,
}

/// A row of the column on screen, for tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// 0-based line of the editor.
    pub line: usize,
    /// The commit, or `None` for "Not committed yet".
    pub oid: Option<String>,
    /// What the row says (empty under the first line of a run).
    pub label: String,
}

/// The card kept open by a click.
struct Pinned {
    /// The editor line it was opened from.
    line: usize,
    card: Entity<BlameCard>,
}

/// The blame column of one editor.
pub struct BlameGutter {
    workspace: WorkspaceId,
    root: RootId,
    target: Target,
    editor: Entity<CodeEditor>,
    model: Entity<GitModel>,
    state: BlameState,
    /// The blame shown or asked for.
    key: Option<BlameKey>,
    /// Each editor line's line in the blamed file.
    lines: Arc<Vec<Option<u32>>>,
    /// A remap is running; another edit came meanwhile.
    remapping: bool,
    remap_again: bool,
    /// The commit under the pointer.
    hovered: Option<String>,
    pinned: Option<Pinned>,
    /// The column's bounds in the last frame.
    frame: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Remaps done (tests).
    remaps: usize,
    _load: Option<Task<()>>,
    _remap: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for BlameGutter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlameGutter")
            .field("target", &self.target)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl BlameGutter {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        target: Target,
        editor: Entity<CodeEditor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            this.close_card(cx);
        });
        let model = GitModel::for_window(window, cx);
        let mut subscriptions = vec![
            // Scrolling and folding move the lines.
            CodeEditor::observe_state(&editor, cx, |_, cx| cx.notify()),
            cx.observe(&model, |this: &mut Self, _, cx| this.load(cx)),
        ];
        if matches!(target, Target::Head { .. }) {
            subscriptions.push(cx.subscribe(&editor, |this, _, _: &EditorEdits, cx| {
                this.remap(cx);
            }));
        }
        let mut this = Self {
            workspace,
            root,
            target,
            editor,
            model,
            state: BlameState::Loading,
            key: None,
            lines: Arc::default(),
            remapping: false,
            remap_again: false,
            hovered: None,
            pinned: None,
            frame: Rc::default(),
            remaps: 0,
            _load: None,
            _remap: None,
            _subscriptions: subscriptions,
        };
        this.load(cx);
        this
    }

    pub fn state(&self) -> &BlameState {
        &self.state
    }

    /// The file moved: blame it at its new path.
    pub fn set_path(&mut self, path: String, cx: &mut Context<Self>) {
        if let Target::Head { path: p } = &mut self.target
            && *p != path
        {
            *p = path;
            self.load(cx);
        }
    }

    /// Remaps of the buffer done so far (tests).
    /// Show `data`, each editor line mapped as `lines` says, without
    /// asking the daemon (screenshots).
    #[cfg(test)]
    pub fn show_for_tests(
        &mut self,
        data: Arc<BlameData>,
        lines: Vec<Option<u32>>,
        cx: &mut Context<Self>,
    ) {
        self._load = None;
        self._subscriptions.clear();
        self.state = BlameState::Ready(data);
        self.lines = Arc::new(lines);
        cx.notify();
    }

    #[cfg(test)]
    pub fn remaps(&self) -> usize {
        self.remaps
    }

    /// The key of what to show: the file at `HEAD` (once the status says
    /// where `HEAD` is and where the root is in the repository) or at the
    /// revision.
    fn wanted(&self, cx: &App) -> Option<Result<BlameKey, BlameState>> {
        match &self.target {
            Target::Rev { rev, path } => Some(Ok(BlameKey {
                workspace: self.workspace.clone(),
                root: self.root,
                path: path.clone(),
                rev: rev.clone(),
            })),
            Target::Head { path } => {
                let model = self.model.read(cx);
                if model.workspace().map(|w| &w.id) != Some(&self.workspace) {
                    return None;
                }
                let repo = model.root(self.root)?;
                let Some(status) = repo.status.as_ref() else {
                    return repo
                        .unavailable
                        .as_ref()
                        .map(|_| Err(BlameState::NoRepository));
                };
                let path = if status.repo.prefix.is_empty() {
                    path.clone()
                } else {
                    format!("{}/{path}", status.repo.prefix)
                };
                match &status.head.oid {
                    // A branch with no commits yet: nothing is committed.
                    None => Some(Err(BlameState::NotCommitted)),
                    Some(oid) => Some(Ok(BlameKey {
                        workspace: self.workspace.clone(),
                        root: self.root,
                        path,
                        rev: oid.clone(),
                    })),
                }
            }
        }
    }

    /// Fetch the blame if what should be shown changed (`HEAD` moved).
    fn load(&mut self, cx: &mut Context<Self>) {
        let key = match self.wanted(cx) {
            None => return,
            Some(Err(state)) => {
                self.key = None;
                self.state = state;
                self._load = None;
                self.remap(cx);
                cx.notify();
                return;
            }
            Some(Ok(key)) => key,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key.clone());
        if !matches!(self.state, BlameState::Ready(_)) {
            self.state = BlameState::Loading;
        }
        let pending = BlameCache::get(key.clone(), cx);
        self._load = Some(cx.spawn(async move |this, cx| {
            let outcome = pending.await;
            this.update(cx, |this, cx| {
                if this.key.as_ref() != Some(&key) {
                    return;
                }
                this.state = match outcome {
                    BlameOutcome::Ready(data) => BlameState::Ready(data),
                    BlameOutcome::NotInRev => BlameState::NotCommitted,
                    BlameOutcome::NoRepository => BlameState::NoRepository,
                    BlameOutcome::Failed(e) => {
                        BlameCache::forget(&key, cx);
                        // The next model change asks again.
                        this.key = None;
                        BlameState::Failed(e)
                    }
                };
                this.pinned = None;
                this.remap(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Map the editor's lines onto the blamed file again, off the UI
    /// thread; at most one at a time, the last edit always included.
    fn remap(&mut self, cx: &mut Context<Self>) {
        let blamed = match (&self.state, &self.target) {
            (BlameState::Ready(data), Target::Rev { .. }) => {
                self.lines = Arc::new(data.identity_lines());
                cx.notify();
                return;
            }
            (BlameState::Ready(data), Target::Head { .. }) => Some(data.clone()),
            (BlameState::NotCommitted, _) => None,
            _ => return,
        };
        if self.remapping {
            self.remap_again = true;
            return;
        }
        self.remapping = true;
        self._remap = Some(cx.spawn(async move |this, cx| {
            let Ok(text) = this.update(cx, |this, cx| this.editor.read(cx).text(cx)) else {
                return;
            };
            let lines = cx
                .background_spawn(async move {
                    match blamed {
                        Some(data) => blame::map_lines(&data.text, &text),
                        None => vec![None; blame::split_lines(&text).len()],
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.lines = Arc::new(lines);
                this.remaps += 1;
                this.remapping = false;
                if std::mem::take(&mut this.remap_again) {
                    this.remap(cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// What 0-based editor `line` is blamed on, as last mapped.
    pub fn line_blame(&self, line: usize) -> Option<LineBlame> {
        let mapped = *self.lines.get(line)?;
        match (&self.state, mapped) {
            (BlameState::Ready(data), Some(at)) => {
                let hunk = data.hunk_of(at as usize)?.clone();
                let info = data.commit(&hunk.oid)?.clone();
                Some(LineBlame::Commit { hunk, info })
            }
            (BlameState::Ready(_) | BlameState::NotCommitted, None) => {
                Some(LineBlame::NotCommitted)
            }
            _ => None,
        }
    }

    /// The rows on screen: the editor's visible lines.
    pub fn rows(&self, cx: &App) -> Vec<Row> {
        let Some(visible) = self.editor.read(cx).visible_lines(cx) else {
            return Vec::new();
        };
        let now = blame::now();
        let mut rows = Vec::new();
        let mut previous: Option<Option<String>> = None;
        for line in visible {
            let Some(blame) = self.line_blame(line) else {
                previous = None;
                continue;
            };
            let oid = match &blame {
                LineBlame::Commit { info, .. } => Some(info.oid.clone()),
                LineBlame::NotCommitted => None,
            };
            let first = previous.as_ref() != Some(&oid);
            let label = match (&blame, first) {
                (_, false) => String::new(),
                (LineBlame::NotCommitted, true) => "Not committed yet".to_owned(),
                (LineBlame::Commit { info, .. }, true) => format!(
                    "{} · {} · {}",
                    info.author,
                    age_short(info.time, now),
                    info.summary
                ),
            };
            previous = Some(oid.clone());
            rows.push(Row { line, oid, label });
        }
        rows
    }

    /// Open the card of the commit on editor `line` (as a click does).
    pub fn pin_card(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(LineBlame::Commit { hunk, info }) = self.line_blame(line) else {
            self.pinned = None;
            cx.notify();
            return;
        };
        let card = self.card(hunk, info, cx);
        self.pinned = Some(Pinned { line, card });
        let _ = window;
        cx.notify();
    }

    /// The open card, if one is kept open.
    #[cfg(test)]
    pub fn pinned_card(&self) -> Option<&Entity<BlameCard>> {
        self.pinned.as_ref().map(|p| &p.card)
    }

    pub fn close_card(&mut self, cx: &mut Context<Self>) {
        if self.pinned.take().is_some() {
            cx.notify();
        }
    }

    /// Whose file a card is about.
    fn card_target(&self) -> CardTarget {
        let path = match (&self.target, &self.state) {
            (_, BlameState::Ready(data)) => data.path.clone(),
            (Target::Head { path }, _) | (Target::Rev { path, .. }, _) => path.clone(),
        };
        CardTarget {
            workspace: self.workspace.clone(),
            root: self.root,
            path,
            rev: match &self.state {
                BlameState::Ready(d) => Some(d.rev.clone()),
                _ => None,
            },
            ignored_revs: matches!(&self.state, BlameState::Ready(d) if d.ignored_revs),
        }
    }

    fn card(&self, hunk: BlameHunk, info: CommitInfo, cx: &mut App) -> Entity<BlameCard> {
        make_card(self.card_target(), hunk, info, cx)
    }

    /// What the column says instead of rows, and why (git's message).
    fn message(&self) -> Option<(&'static str, Option<String>)> {
        match &self.state {
            BlameState::Loading => Some(("Loading blame…", None)),
            BlameState::NoRepository => Some(("Not in a git repository", None)),
            BlameState::Failed(e) => Some(("Blame isn't available", Some(e.clone()))),
            BlameState::Ready(_) | BlameState::NotCommitted => None,
        }
    }
}

impl Render for BlameGutter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let line_height = editor::line_height();
        let frame = self.frame.clone();
        let mut column = div()
            .id("blame-column")
            .test_support()
            .relative()
            .flex_none()
            .w(px(WIDTH))
            .h_full()
            .overflow_hidden()
            .border_r_1()
            .border_color(p.border.hsla())
            .text_size(m.text_xs)
            .font_family(m.font_ui.clone())
            .child(
                canvas(move |bounds, _, _| frame.set(Some(bounds)), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                let dy = e.delta.pixel_delta(line_height).y;
                this.editor
                    .update(cx, |editor, cx| editor.scroll_by(dy, cx));
            }));
        if let Some((message, why)) = self.message() {
            return column
                .child(
                    div()
                        .id("blame-message")
                        .test_support()
                        .px_3()
                        .pt(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_color(p.text_subtle.hsla())
                        .child(message)
                        .children(why.map(|why| div().text_color(p.text_muted.hsla()).child(why))),
                )
                .into_any_element();
        }
        let editor = self.editor.read(cx);
        if editor.visible_lines(cx).is_none() {
            // Not laid out yet: place the rows on the next frame.
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return column.into_any_element();
        }
        let tops: Vec<(Row, Pixels)> = self
            .rows(cx)
            .into_iter()
            .filter_map(|row| {
                let top = self.editor.read(cx).line_top(row.line, cx)?;
                Some((row, top))
            })
            .collect();
        let data = match &self.state {
            BlameState::Ready(data) => Some(data.clone()),
            _ => None,
        };
        let pinned_line = self.pinned.as_ref().map(|p| p.line);
        for (row, top) in tops {
            let line = row.line;
            let recency = match (&row.oid, &data) {
                (Some(oid), Some(data)) => data.recency(oid),
                _ => 1.,
            };
            let bar = match &row.oid {
                Some(_) => p.blue.alpha(0.25 + 0.75 * recency),
                None => p.green.hsla(),
            };
            let hovered = row.oid.is_some() && row.oid == self.hovered;
            let first = !row.label.is_empty();
            let label = (first).then(|| {
                let (author, rest) = match row.label.split_once(" · ") {
                    Some((author, rest)) => (author.to_owned(), rest.to_owned()),
                    None => (row.label.clone(), String::new()),
                };
                let (age, summary) = rest.split_once(" · ").unwrap_or((rest.as_str(), ""));
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(96.))
                            .truncate()
                            .text_color(if row.oid.is_some() {
                                p.text_muted.hsla()
                            } else {
                                p.text_subtle.hsla()
                            })
                            .child(author),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.text_subtle.hsla())
                            .child(summary.to_owned()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(p.text_subtle.hsla())
                            .child(age.to_owned()),
                    )
            });
            let oid = row.oid.clone();
            let mut el = div()
                .id(("blame-row", line))
                .test_support()
                .absolute()
                .left_0()
                .right_0()
                .top(top)
                .h(line_height)
                .flex()
                .items_center()
                .gap(px(8.))
                .pr(px(10.))
                .when(hovered || pinned_line == Some(line), |d| {
                    d.bg(p.surface_selected.alpha(0.6))
                })
                .child(div().flex_none().w(px(BAR)).h_full().bg(bar))
                .children(label)
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    let now = if *hovered { oid.clone() } else { None };
                    if this.hovered != now {
                        this.hovered = now;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.pinned.as_ref().is_some_and(|p| p.line == line) {
                        this.close_card(cx);
                    } else {
                        this.pin_card(line, window, cx);
                    }
                }));
            if row.oid.is_some()
                && self.pinned.is_none()
                && let Some(LineBlame::Commit { hunk, info }) = self.line_blame(line)
            {
                let gutter = cx.entity().downgrade();
                el = el
                    .cursor_pointer()
                    .tooltip_show_delay(CARD_DELAY)
                    .hoverable_tooltip(move |_, cx| {
                        let (hunk, info) = (hunk.clone(), info.clone());
                        match gutter.upgrade() {
                            Some(g) => {
                                let target = g.read(cx).card_target();
                                make_card(target, hunk, info, cx).into()
                            }
                            None => cx.new(|_| Empty).into(),
                        }
                    });
            }
            column = column.child(el);
        }
        if let (Some(pinned), Some(frame)) = (&self.pinned, self.frame.get()) {
            let top = self
                .editor
                .read(cx)
                .line_top(pinned.line, cx)
                .unwrap_or_default();
            let at = point(
                frame.origin.x + px(BAR + 12.),
                frame.origin.y + top + line_height + px(4.),
            );
            column = column.child(
                deferred(
                    anchored().position(at).snap_to_window().child(
                        div()
                            .occlude()
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_card(cx)))
                            .child(pinned.card.clone()),
                    ),
                )
                .with_priority(3),
            );
        }
        column.into_any_element()
    }
}

/// Whose file a card is about: the workspace, the root, the blamed path
/// (repository-relative), and whether `.git-blame-ignore-revs` applied.
#[derive(Clone, Debug)]
struct CardTarget {
    workspace: WorkspaceId,
    root: RootId,
    path: String,
    /// The blamed commit.
    rev: Option<String>,
    ignored_revs: bool,
}

fn make_card(
    target: CardTarget,
    hunk: BlameHunk,
    info: CommitInfo,
    cx: &mut App,
) -> Entity<BlameCard> {
    cx.new(|cx| BlameCard::new(target, hunk, info, cx))
}

/// Nothing (a card whose column is gone).
struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A commit's card: its whole message, who and when, and what to do with it.
pub struct BlameCard {
    workspace: WorkspaceId,
    root: RootId,
    /// The blamed file's path (repository-relative) at the blamed revision.
    path: String,
    hunk: BlameHunk,
    info: CommitInfo,
    details: Option<Details>,
    copied: bool,
    /// The blamed commit, which the hunk's lines are lines of.
    rev: Option<String>,
    /// The blame skipped the commits in `.git-blame-ignore-revs`.
    ignored_revs: bool,
    _load: Task<()>,
}

impl BlameCard {
    fn new(target: CardTarget, hunk: BlameHunk, info: CommitInfo, cx: &mut Context<Self>) -> Self {
        let CardTarget {
            workspace,
            root,
            path,
            rev,
            ignored_revs,
        } = target;
        let pending = CommitCache::get(&workspace, root, &info.oid, cx);
        let load = cx.spawn(async move |this, cx| {
            let details = pending.await;
            this.update(cx, |this, cx| {
                if details.is_err() {
                    CommitCache::forget(&this.workspace, this.root, &this.info.oid, cx);
                }
                this.details = Some(details);
                cx.notify();
            })
            .ok();
        });
        Self {
            workspace,
            root,
            path,
            hunk,
            info,
            details: None,
            copied: false,
            rev,
            ignored_revs,
            _load: load,
        }
    }

    #[cfg(test)]
    pub fn oid(&self) -> &str {
        &self.info.oid
    }

    /// The whole message once loaded, else the summary.
    pub fn message(&self) -> String {
        match &self.details {
            Some(Ok(d)) => d.message.clone(),
            _ => self.info.summary.clone(),
        }
    }

    /// Whether the details came.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_loaded(&self) -> bool {
        matches!(self.details, Some(Ok(_)))
    }

    /// Whether "Blame before this commit" can go anywhere (not for lines a
    /// root commit added).
    pub fn can_step_back(&self) -> bool {
        self.hunk.previous.is_some()
    }

    /// The file's path in the commit.
    fn commit_path(&self) -> String {
        self.hunk
            .orig_path
            .clone()
            .unwrap_or_else(|| self.path.clone())
    }

    pub fn show_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.dispatch_action(
            Box::new(OpenCommit {
                workspace: self.workspace.clone(),
                root: self.root,
                oid: self.info.oid.clone(),
                path: Some(self.commit_path()),
            }),
            cx,
        );
    }

    /// The history of the hunk's lines (#438).
    pub fn line_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let action = OpenHistory {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            rev: self.rev.clone(),
            scope: HistoryScope::Lines {
                start: self.hunk.start,
                end: self.hunk.start + self.hunk.lines.saturating_sub(1),
            },
        };
        window.dispatch_action(Box::new(action), cx);
    }

    pub fn blame_before(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(rev), Some(path)) = (self.hunk.previous.clone(), self.hunk.previous_path.clone())
        else {
            return;
        };
        window.dispatch_action(
            Box::new(OpenBlameAt {
                workspace: self.workspace.clone(),
                root: self.root,
                rev,
                path,
                line: Some(self.hunk.orig_start),
            }),
            cx,
        );
    }

    pub fn copy_hash(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.info.oid.clone()));
        self.copied = true;
        cx.notify();
    }
}

impl Render for BlameCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let now = blame::now();
        let message = self.message();
        let (subject, body) = match message.split_once('\n') {
            Some((s, b)) => (s.to_owned(), b.trim().to_owned()),
            None => (message.clone(), String::new()),
        };
        let refs: Vec<String> = match &self.details {
            Some(Ok(d)) => d.refs.clone(),
            _ => Vec::new(),
        };
        let initial: String = self
            .info
            .author
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_else(|| "?".into());
        let button = |id: &'static str, label: SharedString, cx: &App| {
            raised(div(), cx)
                .id(id)
                .test_support()
                .px(px(10.))
                .py(px(5.))
                .rounded(px(9.))
                .text_size(px(12.))
                .text_color(p.text.hsla())
                .cursor_pointer()
                .child(label)
        };
        let can_step_back = self.can_step_back();
        popup("blame-card", cx)
            .test_support()
            .w(px(400.))
            .font_family(m.font_ui.clone())
            .child(
                div()
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .child(
                                div()
                                    .size(px(22.))
                                    .flex_none()
                                    .rounded(px(8.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(p.sage.alpha(0.18))
                                    .text_color(p.sage.hsla())
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(initial),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.text.hsla())
                                    .child(self.info.author.clone()),
                            )
                            .child(
                                div()
                                    .text_color(p.text_subtle.hsla())
                                    .child(age_long(self.info.time, now)),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("blame-card-oid")
                                    .test_support()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(6.))
                                    .bg(p.surface_strong.hsla())
                                    .font_family(m.font_mono.clone())
                                    .text_size(px(11.5))
                                    .text_color(p.text_muted.hsla())
                                    .child(short(&self.info.oid).to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(format!("{} · {}", date(self.info.time), self.info.email)),
                    )
                    .child(
                        div()
                            .id("blame-card-message")
                            .test_support()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(m.text_md)
                                    .text_color(p.text.hsla())
                                    .child(subject),
                            )
                            .when(!body.is_empty(), |d| {
                                d.child(
                                    div()
                                        .max_h(px(160.))
                                        .overflow_hidden()
                                        .text_size(m.text_sm)
                                        .line_height(px(19.))
                                        .text_color(p.text_muted.hsla())
                                        .child(body),
                                )
                            }),
                    )
                    .when(self.ignored_revs, |d| {
                        d.child(
                            div()
                                .id("blame-card-ignored")
                                .test_support()
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child("Commits listed in .git-blame-ignore-revs are skipped"),
                        )
                    })
                    .when(!refs.is_empty(), |d| {
                        d.child(div().flex().flex_wrap().gap(px(4.)).children(
                            refs.into_iter().map(|r| {
                                div()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(6.))
                                    .bg(p.blue.alpha(0.14))
                                    .text_size(px(11.))
                                    .text_color(p.blue.hsla())
                                    .child(r)
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .bg(p.panel_raised.hsla())
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        button("blame-card-show", "Show commit".into(), cx).on_click(
                            cx.listener(|this, _, window, cx| this.show_commit(window, cx)),
                        ),
                    )
                    .when(can_step_back, |d| {
                        d.child(
                            button("blame-card-before", "Blame before this commit".into(), cx)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.blame_before(window, cx)
                                    }),
                                ),
                        )
                    })
                    .child(
                        button("blame-card-history", "History of these lines".into(), cx).on_click(
                            cx.listener(|this, _, window, cx| this.line_history(window, cx)),
                        ),
                    )
                    .child(
                        div()
                            .id("blame-card-copy")
                            .test_support()
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(9.))
                            .border_1()
                            .border_color(p.border.hsla())
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .cursor_pointer()
                            .child(if self.copied { "Copied" } else { "Copy hash" })
                            .on_click(cx.listener(|this, _, _, cx| this.copy_hash(cx))),
                    ),
            )
    }
}
