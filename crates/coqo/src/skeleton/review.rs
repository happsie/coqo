// SPDX-License-Identifier: Apache-2.0

//! The `skeleton` tab kind: the review of one skeleton (board 9). See the
//! [module docs](super).
//!
//! The tab follows `skeletons/changes` for its skeleton: a new revision
//! replaces the one shown (pending comments went back with the last one),
//! and the review state (answers, seen marks) refreshes in place.

// Accessors serve the tests and #279/#282.
#![cfg_attr(not(test), allow(dead_code))]

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    codes,
    editor::LineRange,
    git::LineKind,
    skeletons::{
        self as skm, AnswerDecisionParams, ApproveSkeletonParams, Decision, MarkSeenParams,
        ReviewGaps, SendBackSkeletonParams, Skeleton, SkeletonChangeKind, SkeletonChangesParams,
        SkeletonComment, SkeletonConflicts, SkeletonId, SkeletonParams, SkeletonState,
    },
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, FontWeight,
        HighlightStyle, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, StyledText,
        Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
    },
    input::{PromptInput, PromptInputEvent},
    serde_json::{Value, json},
    widgets::{Icon, TestSupportExt as _, icon, popover, primary, raised, section_label},
};

use super::{
    OpenSkeletonChat,
    model::{self, CommentAt, Ghost, PendingComment, RowKind, Rows, StepChange},
    source::{Compare, SkeletonDiffSource, StubFile},
};
use crate::{
    daemon::{Daemon, DaemonError, DaemonEvent},
    files::glyph,
};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "skeleton";

/// How long a row must have been on screen, with the tab focused, to count
/// as seen: about a second per screenful (ADR 0035).
pub const SEEN_AFTER: Duration = Duration::from_millis(1000);
/// How often the seen tracker looks.
pub const TICK: Duration = Duration::from_millis(200);
/// The longest step one look counts (the app was busy, or asleep).
const MAX_STEP: Duration = Duration::from_millis(500);
/// How much of a row must be on screen.
const VISIBLE_PART: f32 = 0.6;

/// Code rows (board 4): mono 13 px on 23 px.
const LINE_HEIGHT: f32 = 23.;
/// Old and new line number columns.
const NUMBER_WIDTH: f32 = 40.;
/// The sign column.
const SIGN_WIDTH: f32 = 18.;
/// The gutter before the code: two numbers and the sign.
const GUTTER: f32 = 98.;
/// A JetBrains Mono character at 13 px.
const CHAR_WIDTH: f32 = 7.8;

// ---- the tab ------------------------------------------------------------------

/// The de-duplication key of a review tab.
pub fn key(id: &SkeletonId) -> String {
    id.0.clone()
}

/// Recreate a saved review tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let id = SkeletonId(state.get("id")?.as_str()?.to_owned());
    Some(AnyTab::new(
        cx.new(|cx| SkeletonReview::new(id, window, cx)),
    ))
}

/// The comment field open in the diff.
struct Composer {
    at: CommentAt,
    input: Entity<PromptInput>,
    /// The comment being edited, if not a new one.
    editing: Option<u64>,
    _events: Subscription,
}

/// A request in flight from the footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Approving,
    SendingBack,
}

/// The syntax highlights of one side of a file, per line.
type LineStyles = Vec<Vec<(Range<usize>, HighlightStyle)>>;

#[derive(Default)]
struct FileStyles {
    old: LineStyles,
    new: LineStyles,
}

/// The review of one skeleton.
pub struct SkeletonReview {
    id: SkeletonId,
    skeleton: Option<Rc<Skeleton>>,
    previous: Option<Rc<Skeleton>>,
    files: Vec<StubFile>,
    styles: Vec<FileStyles>,
    compare: Compare,
    rows: Rows,
    expanded: HashSet<(usize, usize)>,
    comments: Vec<PendingComment>,
    next_comment: u64,
    composer: Option<Composer>,
    open_decision: Option<String>,
    own_words: Option<Entity<PromptInput>>,
    /// The send-back field, while it is open.
    note: Option<Entity<PromptInput>>,
    error: Option<String>,
    /// A request's failure, or the daemon's refusal to approve.
    notice: Option<String>,
    busy: Option<Busy>,
    scroll: ScrollHandle,
    outline_scroll: ScrollHandle,
    /// Time on screen, by probe key.
    seen_time: HashMap<String, Duration>,
    /// Elements reported seen (and maybe not yet in the daemon's copy).
    reported: HashSet<String>,
    last_tick: Option<Instant>,
    /// The element the outline shows as current.
    current: Option<String>,
    /// Go to the next unseen row once loaded (after switching compare).
    pending_unseen: bool,
    /// A row to scroll into view, and whether it has been laid out yet.
    reveal: Option<(usize, bool)>,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    _refresh: Option<Task<()>>,
    _changes: Option<Task<()>>,
    _tick: Option<Task<()>>,
    _request: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SkeletonReview {
    pub fn new(id: SkeletonId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(
                cx.subscribe_in(&daemon, window, |this, _, event, window, cx| {
                    if *event == DaemonEvent::Connected {
                        this.follow(window, cx);
                        this.load(window, cx);
                    }
                }),
            );
        }
        let mut this = Self {
            id,
            skeleton: None,
            previous: None,
            files: Vec::new(),
            styles: Vec::new(),
            compare: Compare::WorkingTree,
            rows: Rows::default(),
            expanded: HashSet::new(),
            comments: Vec::new(),
            next_comment: 1,
            composer: None,
            open_decision: None,
            own_words: None,
            note: None,
            error: None,
            notice: None,
            busy: None,
            scroll: ScrollHandle::new(),
            outline_scroll: ScrollHandle::new(),
            seen_time: HashMap::new(),
            reported: HashSet::new(),
            last_tick: None,
            current: None,
            pending_unseen: false,
            reveal: None,
            focus: cx.focus_handle(),
            _load: None,
            _refresh: None,
            _changes: None,
            _tick: None,
            _request: None,
            _subscriptions: subscriptions,
        };
        this.follow(window, cx);
        this.load(window, cx);
        this.start_ticking(window, cx);
        this
    }

    // ---- reading ------------------------------------------------------------

    /// The revision shown, once loaded.
    pub fn skeleton(&self) -> Option<&Skeleton> {
        self.skeleton.as_deref()
    }

    pub fn files(&self) -> &[StubFile] {
        &self.files
    }

    pub fn rows(&self) -> &Rows {
        &self.rows
    }

    pub fn compare(&self) -> Compare {
        self.compare
    }

    pub fn comments(&self) -> &[PendingComment] {
        &self.comments
    }

    pub fn shown_decision(&self) -> Option<&str> {
        self.open_decision.as_deref()
    }

    pub fn own_words(&self) -> Option<&Entity<PromptInput>> {
        self.own_words.as_ref()
    }

    pub fn composer_input(&self) -> Option<&Entity<PromptInput>> {
        self.composer.as_ref().map(|c| &c.input)
    }

    pub fn note_input(&self) -> Option<&Entity<PromptInput>> {
        self.note.as_ref()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn busy(&self) -> Option<Busy> {
        self.busy
    }

    pub fn scroll_handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// Whether element `id` counts as seen here.
    pub fn is_seen(&self, id: &str) -> bool {
        self.reported.contains(id)
            || self
                .skeleton
                .as_ref()
                .is_some_and(|s| super::is_seen(s, id))
    }

    /// What is missing before Approve, as the daemon would count it with
    /// this tab's reports.
    pub fn gaps(&self) -> ReviewGaps {
        let Some(s) = &self.skeleton else {
            return ReviewGaps::default();
        };
        let mut gaps = s.review_gaps();
        gaps.unseen.retain(|e| !self.reported.contains(e));
        gaps
    }

    /// Why Approve is disabled, or `None` when it is enabled.
    pub fn approve_blocked(&self) -> Option<String> {
        let s = self.skeleton.as_ref()?;
        if s.state != SkeletonState::Proposed {
            return Some("This revision is closed".to_owned());
        }
        if self.busy.is_some() {
            return Some("Sending…".to_owned());
        }
        model::reason(s, &self.gaps())
    }

    /// The header's second line: "r1 · proposed by Claude in "Partial
    /// refunds" · 3 files · 4 elements · …".
    pub fn facts(&self, cx: &App) -> String {
        let Some(s) = &self.skeleton else {
            return String::new();
        };
        let agent = super::agent_name(s);
        let chat = crate::chat::list::ChatList::global(cx)
            .and_then(|l| l.read(cx).info(&s.created_by.session)?.title.clone());
        let steps = super::step_count(s);
        let mut facts = vec![format!("r{}", s.revision)];
        if s.revision > 1 {
            facts.push(format!(
                "{agent}'s answer to your review of r{}",
                s.revision - 1
            ));
            let changed = s.review.changed.len();
            facts.push(format!(
                "{} changed",
                super::count(changed, "element", "elements")
            ));
        } else {
            facts.push(match &chat {
                Some(chat) => format!("proposed by {agent} in \"{chat}\""),
                None => format!("proposed by {agent}"),
            });
        }
        facts.push(super::count(self.files.len(), "file", "files"));
        facts.push(super::count(s.elements.len(), "element", "elements"));
        if steps > 0 {
            facts.push(super::count(steps, "flow step", "flow steps"));
        }
        facts.push(super::count(s.decisions.len(), "decision", "decisions"));
        facts.push(match s.state {
            SkeletonState::Proposed => "nothing is written until you approve".to_owned(),
            SkeletonState::Approved => "approved".to_owned(),
            SkeletonState::ChangesRequested => "sent back".to_owned(),
            SkeletonState::Superseded => "superseded by a newer revision".to_owned(),
            SkeletonState::Abandoned => "abandoned".to_owned(),
        });
        facts.join(" · ")
    }

    /// The header's counters: (answered, decisions, seen, elements).
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let Some(s) = &self.skeleton else {
            return (0, 0, 0, 0);
        };
        (
            s.decisions.iter().filter(|d| d.answer.is_some()).count(),
            s.decisions.len(),
            s.elements.iter().filter(|e| self.is_seen(&e.id)).count(),
            s.elements.len(),
        )
    }

    /// The footer's reason beside Approve, as shown.
    pub fn reason_text(&self) -> String {
        self.approve_blocked()
            .unwrap_or_else(|| "Every decision answered and every element seen".to_owned())
    }

    /// The size banner's headline, when it shows.
    pub fn size_text(&self) -> Option<String> {
        let s = self.skeleton.as_ref()?;
        if !self.suggests_split() || !s.state.is_open() {
            return None;
        }
        let (lines, files) = model::size(&self.files);
        let steps = super::step_count(s);
        Some(format!(
            "A large skeleton: {} · {} · {} changed stub lines{}",
            super::count(files, "file", "files"),
            super::count(s.elements.len(), "element", "elements"),
            lines,
            if steps > 0 {
                format!(" · {}", super::count(steps, "step", "steps"))
            } else {
                String::new()
            }
        ))
    }

    /// How the outline names element `e`: a shape by the first declaration
    /// its stub adds or changes (removes, for a removed file), else as
    /// [`element_label`](super::element_label) does.
    pub fn label(&self, e: &skm::Element) -> (String, &'static str) {
        let fallback = super::element_label(e);
        let Some(shape) = &e.shape else {
            return fallback;
        };
        let Some(f) = self.files.iter().find(|f| f.path == shape.path) else {
            return fallback;
        };
        let changed = |kind: LineKind| {
            f.lines()
                .iter()
                .filter(|l| l.kind == kind)
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let found = super::declaration_in(&changed(LineKind::Added))
            .or_else(|| super::declaration_in(&changed(LineKind::Removed)));
        match found {
            Some((name, _)) if fallback.1 == "T" => (name, "T"),
            Some(found) => found,
            None => fallback,
        }
    }

    /// Whether the size banner shows.
    pub fn suggests_split(&self) -> bool {
        model::too_large(&self.files)
    }

    // ---- loading ------------------------------------------------------------

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let subscribe = daemon
            .read(cx)
            .subscribe::<skm::Changes>(SkeletonChangesParams { workspace: None });
        let id = self.id.clone();
        self._changes = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(mut events) = subscribe.await else {
                return;
            };
            while let Some(Ok(change)) = events.next().await {
                if change.summary.id != id {
                    continue;
                }
                let ok = this.update_in(cx, |this, window, cx| {
                    let same = this
                        .skeleton
                        .as_ref()
                        .is_some_and(|s| s.revision == change.summary.revision);
                    if same && change.kind == SkeletonChangeKind::Reviewed {
                        this.refresh(window, cx);
                    } else {
                        this.load(window, cx);
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
        }));
    }

    /// `skeletons/get` (the latest revision, and the one before it), then
    /// the stub files.
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: self.id.clone(),
            revision: None,
        });
        let id = self.id.clone();
        self._load = Some(cx.spawn_in(window, async move |this, cx| {
            let s = match get.await {
                Ok(s) => s,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(message(e));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let previous = if s.revision > 1 {
                let get = daemon.read_with(cx, |d, _| {
                    d.request::<skm::Get>(SkeletonParams {
                        id: id.clone(),
                        revision: Some(s.revision - 1),
                    })
                });
                get.await.ok()
            } else {
                None
            };
            this.update_in(cx, |this, window, cx| this.loaded(s, previous, window, cx))
                .ok();
        }));
    }

    /// `skeletons/get` again for the review state only (answers, seen).
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let Some(revision) = self.skeleton.as_ref().map(|s| s.revision) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: self.id.clone(),
            revision: Some(revision),
        });
        self._refresh = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(s) = get.await {
                this.update(cx, |this, cx| {
                    if this
                        .skeleton
                        .as_ref()
                        .is_some_and(|old| old.revision == s.revision)
                    {
                        this.skeleton = Some(Rc::new(s));
                        this.rebuild(cx);
                    }
                })
                .ok();
            }
        }));
    }

    fn loaded(
        &mut self,
        s: Skeleton,
        previous: Option<Skeleton>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_revision = self
            .skeleton
            .as_ref()
            .is_none_or(|old| old.revision != s.revision);
        if new_revision {
            // The comments went back with the revision before.
            self.comments.clear();
            self.composer = None;
            self.open_decision = None;
            self.own_words = None;
            self.note = None;
            self.notice = None;
            self.seen_time.clear();
            self.reported.clear();
            self.expanded.clear();
            self.compare = if s.revision > 1 && previous.is_some() {
                Compare::Previous
            } else {
                Compare::WorkingTree
            };
        }
        self.error = None;
        self.skeleton = Some(Rc::new(s));
        self.previous = previous.map(Rc::new);
        self.load_files(window, cx);
        cx.notify();
    }

    /// Read the files through the diff source and rebuild.
    fn load_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let source = SkeletonDiffSource::new(s, self.previous.clone(), self.compare);
        let load = source.stub_files(cx);
        let compare = self.compare;
        self._load = Some(cx.spawn_in(window, async move |this, cx| {
            let files = load.await;
            this.update_in(cx, |this, window, cx| {
                if this.compare != compare {
                    return;
                }
                match files {
                    Ok(files) => {
                        this.styles = files.iter().map(|f| file_styles(f, cx)).collect();
                        this.files = files;
                        this.rebuild(cx);
                        if this.pending_unseen {
                            this.pending_unseen = false;
                            this.next_unseen(window, cx);
                        }
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        self.rows = model::rows(&model::Input {
            skeleton: &s,
            previous: self.previous.as_deref(),
            compare: self.compare,
            files: &self.files,
            expanded: &self.expanded,
            comments: &self.comments,
            composer: self.composer.as_ref().map(|c| &c.at),
            open_decision: self.open_decision.as_deref(),
        });
        cx.notify();
    }

    /// Compare a later revision with the one before, or with the working
    /// tree.
    pub fn set_compare(&mut self, compare: Compare, window: &mut Window, cx: &mut Context<Self>) {
        if self.compare == compare || (compare == Compare::Previous && self.previous.is_none()) {
            return;
        }
        self.compare = compare;
        self.expanded.clear();
        self.load_files(window, cx);
        cx.notify();
    }

    // ---- seen ---------------------------------------------------------------

    fn start_ticking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._tick = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update_in(cx, |this, window, cx| this.tick(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    /// Whether the review counts what is on screen: the window is active
    /// and the keyboard is in the tab.
    pub fn is_watched(&self, window: &Window, cx: &App) -> bool {
        window.is_window_active() && self.focus.contains_focused(window, cx)
    }

    /// The probe keys of the rows on screen now.
    pub fn visible_probes(&self) -> Vec<String> {
        let viewport = self.scroll.bounds();
        let offset = self.scroll.offset().y;
        let mut out = Vec::new();
        for (ix, row) in self.rows.rows.iter().enumerate() {
            let Some(key) = &row.probe else {
                continue;
            };
            let Some(b) = self.scroll.bounds_for_item(ix) else {
                continue;
            };
            let top = (b.top() + offset).max(viewport.top());
            let bottom = (b.bottom() + offset).min(viewport.bottom());
            let shown = f32::from(bottom - top);
            let height = f32::from(b.size.height).max(1.);
            if shown >= height * VISIBLE_PART || shown >= 200. {
                out.push(key.clone());
            }
        }
        out
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let step = self
            .last_tick
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t))
            .min(MAX_STEP);
        self.last_tick = Some(now);
        let open = self.skeleton.as_ref().is_some_and(|s| s.state.is_open());
        if !open || step.is_zero() || !self.is_watched(window, cx) {
            return;
        }
        for key in self.visible_probes() {
            *self.seen_time.entry(key).or_default() += step;
        }
        self.check_seen(cx);
    }

    /// Report the elements whose every probe has been on screen long
    /// enough.
    fn check_seen(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let newly: Vec<String> = s
            .elements
            .iter()
            .map(|e| e.id.clone())
            .filter(|id| !self.is_seen(id))
            .filter(|id| {
                self.rows.probes.get(id).is_some_and(|keys| {
                    !keys.is_empty()
                        && keys
                            .iter()
                            .all(|k| self.seen_time.get(k).is_some_and(|t| *t >= SEEN_AFTER))
                })
            })
            .collect();
        if newly.is_empty() {
            return;
        }
        self.reported.extend(newly.iter().cloned());
        cx.notify();
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let mark = daemon.read(cx).request::<skm::MarkSeen>(MarkSeenParams {
            id: s.id.clone(),
            revision: s.revision,
            elements: newly.clone(),
        });
        cx.spawn(async move |this, cx| {
            if let Err(e) = mark.await {
                this.update(cx, |this, cx| {
                    for id in &newly {
                        this.reported.remove(id);
                    }
                    this.notice = Some(message(e));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Count the probe rows of `at`'s line (or step) as seen: the user
    /// commented there.
    fn touch(&mut self, at: &CommentAt, cx: &mut Context<Self>) {
        let keys: Vec<String> = self
            .rows
            .rows
            .iter()
            .filter(|row| match (&row.kind, at) {
                (RowKind::Line { file, line }, CommentAt::Line { path, line: n }) => self
                    .files
                    .get(*file)
                    .is_some_and(|f| &f.path == path && f.lines()[*line].new_line == Some(*n)),
                (RowKind::Ghost(g), CommentAt::Step { step, .. }) => &g.step == step,
                _ => false,
            })
            .filter_map(|row| row.probe.clone())
            .collect();
        for key in keys {
            self.seen_time.insert(key, SEEN_AFTER);
        }
        self.check_seen(cx);
    }

    /// Scroll to the first row not yet seen (in the other compare mode if
    /// there is none in this one).
    pub fn next_unseen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let target = self.rows.rows.iter().position(|row| {
            row.element
                .is_some_and(|ix| !self.is_seen(&s.elements[ix].id))
                && row
                    .probe
                    .as_ref()
                    .is_some_and(|k| self.seen_time.get(k).is_none_or(|t| *t < SEEN_AFTER))
                && row.element.is_some_and(|ix| {
                    self.rows
                        .probes
                        .get(&s.elements[ix].id)
                        .is_some_and(|keys| keys.contains(row.probe.as_ref().unwrap()))
                })
        });
        match target {
            Some(ix) => {
                self.current = self.rows.rows[ix].element.map(|e| s.elements[e].id.clone());
                self.scroll_to_row(ix);
                cx.notify();
            }
            None if self.compare == Compare::Previous && !self.gaps().unseen.is_empty() => {
                self.pending_unseen = true;
                self.set_compare(Compare::WorkingTree, window, cx);
            }
            None => {}
        }
    }

    /// Scroll row `ix` into view if it is not.
    fn scroll_into_view(&self, ix: usize) {
        let viewport = self.scroll.bounds();
        let offset = self.scroll.offset().y;
        let shown = self.scroll.bounds_for_item(ix).is_some_and(|b| {
            b.top() + offset >= viewport.top() && b.bottom() + offset <= viewport.bottom()
        });
        if !shown {
            self.scroll_to_row(ix);
        }
    }

    fn scroll_to_row(&self, ix: usize) {
        // A little of what comes before stays in view.
        let ix = match self.rows.rows.get(ix.saturating_sub(1)).map(|r| &r.kind) {
            Some(RowKind::Gap) | None => ix,
            _ => ix.saturating_sub(2),
        };
        self.scroll.scroll_to_top_of_item(ix);
    }

    // ---- navigation -----------------------------------------------------------

    /// Show element `id` in the diff. Only navigates: it is seen once its
    /// lines have been on screen.
    pub fn go_to_element(&mut self, id: &str, cx: &mut Context<Self>) {
        self.current = Some(id.to_owned());
        if let Some(&ix) = self.rows.first.get(id) {
            self.scroll_to_row(ix);
        }
        cx.notify();
    }

    /// Show step `id` in the diff, with its decision open if it has one.
    pub fn go_to_step(&mut self, step: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&ix) = self.rows.steps.get(step) else {
            return;
        };
        let row = &self.rows.rows[ix];
        if let Some(e) = row.element
            && let Some(s) = &self.skeleton
        {
            self.current = Some(s.elements[e].id.clone());
        }
        match row.decisions.first().cloned() {
            Some(d) => self.open_decision(&d, window, cx),
            None => {
                self.scroll_to_row(ix);
                cx.notify();
            }
        }
    }

    /// Open decision `id`'s popover at its element, and show it.
    pub fn open_decision(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let Some(d) = s.decisions.iter().find(|d| d.id == id) else {
            return;
        };
        let text = d
            .answer
            .as_ref()
            .and_then(|a| a.option.is_none().then(|| a.text.clone()).flatten())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut input = PromptInput::new(
                "e.g. B, and log a warning when it happens",
                2,
                6,
                window,
                cx,
            );
            input.set_text(text, window, cx);
            input
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if *event == PromptInputEvent::Submit {
                this.close_decision(window, cx);
            }
        });
        self._subscriptions.push(sub);
        self.own_words = Some(input);
        self.open_decision = Some(id.to_owned());
        if let Some(first) = d.element_refs.first() {
            self.current = Some(first.clone());
        }
        self.rebuild(cx);
        if let Some(&ix) = self.rows.decisions.get(id) {
            self.scroll_to_row(ix);
        }
        cx.notify();
    }

    /// **Done**: the words typed answer the decision; close the popover.
    pub fn close_decision(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(input)) = (self.open_decision.take(), self.own_words.take()) else {
            return;
        };
        let text = input.read(cx).text(cx).trim().to_owned();
        let current = self
            .skeleton
            .as_ref()
            .and_then(|s| s.decisions.iter().find(|d| d.id == id))
            .and_then(|d| d.answer.as_ref())
            .filter(|a| a.option.is_none())
            .and_then(|a| a.text.clone())
            .unwrap_or_default();
        if !text.is_empty() && text != current {
            self.answer(&id, None, Some(text), cx);
        }
        self.focus_tab_later(cx);
        self.rebuild(cx);
    }

    /// Answer decision `id` with an option or the user's own words.
    pub fn answer(
        &mut self,
        id: &str,
        option: Option<String>,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let answer = daemon
            .read(cx)
            .request::<skm::Answer>(AnswerDecisionParams {
                id: s.id.clone(),
                revision: s.revision,
                decision: id.to_owned(),
                option,
                text,
            });
        if let Some(element) = s
            .decisions
            .iter()
            .find(|d| d.id == id)
            .and_then(|d| d.element_refs.first())
        {
            self.current = Some(element.clone());
        }
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => this.refresh_now(cx),
                Err(e) => {
                    this.notice = Some(message(e));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Pick option `option` of the open decision.
    pub fn pick_option(&mut self, option: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.open_decision.clone() else {
            return;
        };
        if let Some(input) = &self.own_words {
            input.update(cx, |i, cx| i.set_text("", window, cx));
        }
        self.answer(&id, Some(option), None, cx);
    }

    /// Get the review state again, outside a window update.
    fn refresh_now(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let Some(revision) = self.skeleton.as_ref().map(|s| s.revision) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: self.id.clone(),
            revision: Some(revision),
        });
        self._refresh = Some(cx.spawn(async move |this, cx| {
            if let Ok(s) = get.await {
                this.update(cx, |this, cx| {
                    if this
                        .skeleton
                        .as_ref()
                        .is_some_and(|old| old.revision == s.revision)
                    {
                        this.skeleton = Some(Rc::new(s));
                        this.rebuild(cx);
                    }
                })
                .ok();
            }
        }));
    }

    fn focus_tab_later(&self, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        cx.defer(move |cx| {
            if let Some(window) = cx.active_window() {
                window
                    .update(cx, |_, window, cx| window.focus(&focus, cx))
                    .ok();
            }
        });
    }

    // ---- comments -------------------------------------------------------------

    /// Open the comment field at `at` (editing comment `editing`).
    pub fn open_composer(
        &mut self,
        at: CommentAt,
        editing: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = editing
            .and_then(|id| self.comments.iter().find(|c| c.id == id))
            .map(|c| c.text.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut input = PromptInput::new("Leave a comment for Claude", 2, 8, window, cx);
            input.set_text(text, window, cx);
            input
        });
        let events = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            PromptInputEvent::Submit => this.submit_composer(window, cx),
            PromptInputEvent::Cancel => this.close_composer(cx),
            _ => {}
        });
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.composer = Some(Composer {
            at,
            input,
            editing,
            _events: events,
        });
        self.rebuild(cx);
        if let Some(ix) = self
            .rows
            .rows
            .iter()
            .position(|r| matches!(r.kind, RowKind::Composer))
        {
            // Its place is known once the rows are laid out.
            self.reveal = Some((ix, false));
        }
    }

    pub fn close_composer(&mut self, cx: &mut Context<Self>) {
        self.composer = None;
        self.focus_tab_later(cx);
        self.rebuild(cx);
    }

    /// Keep the field's text as a pending comment.
    pub fn submit_composer(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.composer.take() else {
            return;
        };
        let text = composer.input.read(cx).text(cx).trim().to_owned();
        if text.is_empty() {
            self.composer = Some(composer);
            return;
        }
        match composer.editing {
            Some(id) => {
                if let Some(c) = self.comments.iter_mut().find(|c| c.id == id) {
                    c.text = text;
                }
            }
            None => {
                self.comments.push(PendingComment {
                    id: self.next_comment,
                    at: composer.at.clone(),
                    text,
                });
                self.next_comment += 1;
            }
        }
        self.rebuild(cx);
        self.touch(&composer.at, cx);
        self.focus_tab_later(cx);
    }

    pub fn discard_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        self.comments.retain(|c| c.id != id);
        self.rebuild(cx);
    }

    /// The pending comments as `skeletons/sendBack` takes them.
    pub fn outgoing_comments(&self) -> Vec<SkeletonComment> {
        let Some(s) = &self.skeleton else {
            return Vec::new();
        };
        self.comments
            .iter()
            .map(|c| match &c.at {
                CommentAt::Step { element, step } => SkeletonComment {
                    element: Some(element.clone()),
                    step: Some(step.clone()),
                    lines: None,
                    text: c.text.clone(),
                },
                CommentAt::Line { path, line } => {
                    let file = self.files.iter().find(|f| &f.path == path);
                    let element = file.and_then(|f| {
                        f.shape.map(|ix| s.elements[ix].id.clone()).or_else(|| {
                            f.flows
                                .iter()
                                .find(|&&ix| {
                                    s.elements[ix].flow.as_ref().is_some_and(|fl| {
                                        let span = fl
                                            .anchor
                                            .resolution
                                            .and_then(|r| r.range)
                                            .unwrap_or(fl.anchor.anchor.range);
                                        crate::questions::span_lines(&span).contains(&(line - 1))
                                    })
                                })
                                .or(f.flows.first())
                                .map(|&ix| s.elements[ix].id.clone())
                        })
                    });
                    SkeletonComment {
                        element,
                        step: None,
                        lines: Some(LineRange {
                            start: line - 1,
                            end: line - 1,
                        }),
                        text: c.text.clone(),
                    }
                }
            })
            .collect()
    }

    // ---- approve / send back ----------------------------------------------------

    /// **Approve and build**. The daemon checks the gate again.
    pub fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.approve_blocked().is_some() {
            return;
        }
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        self.request_approve(&s, window, cx);
    }

    /// Send the approval whatever the tab thinks (the daemon's gate is
    /// what counts; tests bypass the button with it).
    pub fn request_approve(&mut self, s: &Skeleton, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<skm::Approve>(ApproveSkeletonParams {
                id: s.id.clone(),
                revision: s.revision,
                mode: None,
                note: None,
            });
        self.busy = Some(Busy::Approving);
        self.notice = None;
        cx.notify();
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(_) => this.load(window, cx),
                    Err(e) if e.code() == Some(codes::SKELETON_NOT_REVIEWED) => {
                        this.notice = Some(format!("Coqo didn't approve it: {}", message(e)));
                        this.refresh_now(cx);
                    }
                    Err(e) if e.code() == Some(codes::SKELETON_CONFLICT) => {
                        this.notice = Some(conflict_notice(&e));
                    }
                    Err(e) => this.notice = Some(message(e)),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// **Send back**: open the field for a note.
    pub fn start_send_back(&mut self, note: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut input = PromptInput::new(
                "Anything else Claude should change (optional)",
                2,
                8,
                window,
                cx,
            );
            input.set_text(note.to_owned(), window, cx);
            input
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            PromptInputEvent::Submit => this.send_back(window, cx),
            PromptInputEvent::Cancel => this.cancel_send_back(cx),
            _ => {}
        });
        self._subscriptions.push(sub);
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.note = Some(input);
        cx.notify();
    }

    pub fn cancel_send_back(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        self.focus_tab_later(cx);
        cx.notify();
    }

    /// Send the comments, the note and the answers back to the agent.
    pub fn send_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        if s.state != SkeletonState::Proposed || self.busy.is_some() {
            return;
        }
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let note = self
            .note
            .as_ref()
            .map(|n| n.read(cx).text(cx).trim().to_owned())
            .filter(|n| !n.is_empty());
        let call = daemon
            .read(cx)
            .request::<skm::SendBack>(SendBackSkeletonParams {
                id: s.id.clone(),
                revision: s.revision,
                note,
                comments: self.outgoing_comments(),
            });
        self.busy = Some(Busy::SendingBack);
        self.notice = None;
        cx.notify();
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(_) => {
                        this.note = None;
                        this.comments.clear();
                        this.composer = None;
                        this.load(window, cx);
                    }
                    Err(e) => this.notice = Some(message(e)),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn toggle_fold(&mut self, file: usize, from: usize, cx: &mut Context<Self>) {
        if !self.expanded.insert((file, from)) {
            self.expanded.remove(&(file, from));
        }
        self.rebuild(cx);
    }
}

/// The words for `SKELETON_CONFLICT`: each file in the way and why (it
/// changed since the proposal, it is there now, or it has unsaved edits).
fn conflict_notice(err: &DaemonError) -> String {
    let files: Vec<String> = match err {
        DaemonError::Rpc(e) => e
            .data
            .clone()
            .and_then(|d| serde_json::from_value::<SkeletonConflicts>(d).ok())
            .map(|c| {
                c.files
                    .into_iter()
                    .map(|f| {
                        if f.reason.is_empty() {
                            f.path
                        } else {
                            format!("{}: {}", f.path, f.reason)
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let which = if files.is_empty() {
        "a file it changes is in the way".to_owned()
    } else {
        files.join("; ")
    };
    format!(
        "Nothing was written, and the skeleton is still under review: {which}. If a file changed since the proposal, send it back so the stubs are redone against it."
    )
}

fn message(err: DaemonError) -> String {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

/// The syntax highlights of both sides of `f`, per line.
fn file_styles(f: &StubFile, cx: &App) -> FileStyles {
    let Some(language) = coqo_ui::editor::language_for_path(&f.path) else {
        return FileStyles::default();
    };
    let side = |pick: &dyn Fn(&coqo_protocol::methods::git::DiffLine) -> bool| -> LineStyles {
        let lines: Vec<&str> = f
            .lines()
            .iter()
            .filter(|l| pick(l))
            .map(|l| l.text.as_str())
            .collect();
        let mut text = String::new();
        let mut starts = Vec::with_capacity(lines.len());
        for l in &lines {
            starts.push(text.len());
            text.push_str(l);
            text.push('\n');
        }
        let spans = coqo_ui::editor::highlight_spans(language, &text, cx);
        let mut out: LineStyles = vec![Vec::new(); lines.len()];
        for (range, style) in spans {
            let first = starts
                .partition_point(|&s| s <= range.start)
                .saturating_sub(1);
            for (ix, &start) in starts.iter().enumerate().skip(first) {
                let end = start + lines[ix].len();
                if start >= range.end {
                    break;
                }
                let (a, b) = (range.start.max(start), range.end.min(end));
                if a < b {
                    out[ix].push((a - start..b - start, style));
                }
            }
        }
        out
    };
    FileStyles {
        old: side(&|l| l.old_line.is_some()),
        new: side(&|l| l.new_line.is_some()),
    }
}

// ---- rendering ----------------------------------------------------------------

/// The short form of an answer: "B · Count pending and settled", "Your
/// words · "…"".
fn answer_label(d: &Decision) -> Option<String> {
    let a = d.answer.as_ref()?;
    let letter = |o: &str| {
        d.options
            .iter()
            .position(|x| x == o)
            .map(|ix| char::from(b'A' + (ix % 26) as u8).to_string())
    };
    Some(match (&a.option, &a.text) {
        (Some(o), _) => format!("{} · {o}", letter(o).unwrap_or_default()),
        (None, Some(t)) => format!("Your words · \"{}\"", short(t, 60)),
        (None, None) => "Answered".to_owned(),
    })
}

fn short(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or("");
    if line.chars().count() > max {
        format!("{}…", line.chars().take(max).collect::<String>())
    } else {
        line.to_owned()
    }
}

/// The tag colour of a change.
fn tag_color(change: skm::ShapeChange, cx: &App) -> Hsla {
    let p = &cx.tokens().palette;
    match change {
        skm::ShapeChange::Add => p.green.hsla(),
        skm::ShapeChange::Modify => p.sand.hsla(),
        skm::ShapeChange::Remove => p.rose.hsla(),
        skm::ShapeChange::Move => p.lavender.hsla(),
    }
}

fn tag(text: impl Into<SharedString>, color: Hsla) -> impl IntoElement {
    div()
        .flex_none()
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .text_color(color)
        .child(text.into())
}

/// The seen mark: a sage disc with a check, or a hollow ring.
fn seen_mark(seen: bool, size: f32, cx: &App) -> AnyElement {
    let p = &cx.tokens().palette;
    if seen {
        div()
            .flex_none()
            .size(px(size))
            .rounded_full()
            .bg(p.sage.hsla())
            .flex()
            .items_center()
            .justify_center()
            .child(icon(Icon::Check, px(size * 0.62), p.panel.hsla()))
            .into_any_element()
    } else {
        div()
            .flex_none()
            .size(px(size))
            .rounded_full()
            .border(px(1.5))
            .border_color(p.text_subtle.hsla())
            .into_any_element()
    }
}

/// A step's number badge.
fn badge(number: usize, color: Hsla, cx: &App) -> impl IntoElement {
    let p = &cx.tokens().palette;
    div()
        .flex_none()
        .min_w(px(16.))
        .h(px(16.))
        .px(px(4.))
        .rounded(px(5.))
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(p.panel.hsla())
        .child(number.to_string())
}

impl SkeletonReview {
    fn render_header(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let agent = super::agent_name(s);
        let facts = self.facts(cx);
        let answered = s.decisions.iter().filter(|d| d.answer.is_some()).count();
        let seen = s.elements.iter().filter(|e| self.is_seen(&e.id)).count();
        let counter = |id: &'static str, n: usize, of: usize, what: &'static str| {
            let color = if n >= of { p.sage } else { p.sand };
            div()
                .id(id)
                .test_support()
                .flex()
                .gap(px(4.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color.hsla())
                        .child(format!("{n} of {of}")),
                )
                .child(what)
        };
        let segment = |id: &'static str, label: String, which: Compare, cx: &mut Context<Self>| {
            let base = div()
                .px(px(12.))
                .py(px(6.))
                .rounded(px(9.))
                .text_size(px(12.))
                .cursor_pointer();
            let base = if self.compare == which {
                raised(base, cx).text_color(p.text.hsla())
            } else {
                base.border_1()
                    .border_color(coqo_ui::gpui::transparent_black())
                    .text_color(p.text_muted.hsla())
            };
            base.id(id).test_support().child(label).on_click(
                cx.listener(move |this, _, window, cx| this.set_compare(which, window, cx)),
            )
        };
        let plan = (s.session_mode.as_deref() == Some("plan") && s.state.is_open()).then(|| {
            let who = if agent == "Claude" {
                "Claude Code"
            } else {
                "The agent"
            };
            div()
                .id("skeleton-plan-mode")
                .test_support()
                .px(px(10.))
                .py(px(5.))
                .rounded(px(10.))
                .bg(p.surface.hsla())
                .text_size(px(12.))
                .text_color(p.text_muted.hsla())
                .child(format!("{who} in plan mode · read-only"))
        });
        let unseen = !self.gaps().unseen.is_empty() && s.state.is_open();
        let compare = (s.revision > 1 && self.previous.is_some()).then(|| {
            let r = s.revision;
            div()
                .id("skeleton-compare")
                .test_support()
                .flex()
                .p(px(3.))
                .rounded(px(12.))
                .bg(p.ground.hsla())
                .child(segment(
                    "skeleton-compare-previous",
                    format!("r{r} vs r{}", r - 1),
                    Compare::Previous,
                    cx,
                ))
                .child(segment(
                    "skeleton-compare-worktree",
                    format!("r{r} vs working tree"),
                    Compare::WorkingTree,
                    cx,
                ))
        });
        div()
            .id("skeleton-header")
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .px(px(16.))
            .pt(px(10.))
            .pb(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(320.))
                    .child(
                        div()
                            .id("skeleton-title")
                            .test_support()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Skeleton review · {}", s.title)),
                    )
                    .child(
                        div()
                            .id("skeleton-facts")
                            .test_support()
                            .mt(px(2.))
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .child(facts),
                    ),
            )
            .children(plan)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .text_size(px(12.))
                    .text_color(p.text_muted.hsla())
                    .child(counter(
                        "skeleton-decisions-count",
                        answered,
                        s.decisions.len(),
                        "decisions",
                    ))
                    .child(counter(
                        "skeleton-seen-count",
                        seen,
                        s.elements.len(),
                        "seen",
                    ))
                    .when(unseen, |d| {
                        d.child(
                            div()
                                .id("skeleton-next-unseen")
                                .test_support()
                                .text_color(p.blue.hsla())
                                .cursor_pointer()
                                .child("Next unseen")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.next_unseen(window, cx)),
                                ),
                        )
                    }),
            )
            .children(compare)
            .text_size(m.text_md)
            .into_any_element()
    }

    fn render_banners(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.tokens();
        let p = t.palette.clone();
        let mut out = Vec::new();
        if let Some(headline) = self.size_text() {
            out.push(
                div()
                    .id("skeleton-size")
                    .test_support()
                    .mx(px(12.))
                    .mb(px(10.))
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(14.))
                    .bg(p.sand.alpha(0.08))
                    .border_1()
                    .border_color(p.sand.alpha(0.3))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(12.5))
                    .child(icon(Icon::CircleAlert, px(15.), p.sand.hsla()))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(240.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.sand.hsla())
                                    .child(headline),
                            )
                            .child(div().text_color(p.text_muted.hsla()).child(
                                "Smaller skeletons are easier to review well. You can still approve this one.",
                            )),
                    )
                    .child(
                        raised(div(), cx)
                            .id("skeleton-suggest-split")
                            .test_support()
                            .px(px(12.))
                            .py(px(6.))
                            .rounded(px(9.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .child("Suggest a split")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_send_back(super::SPLIT_NOTE, window, cx)
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(notice) = &self.notice {
            out.push(
                div()
                    .id("skeleton-notice")
                    .test_support()
                    .mx(px(12.))
                    .mb(px(10.))
                    .px(px(14.))
                    .py(px(8.))
                    .rounded(px(12.))
                    .bg(p.rose.alpha(0.1))
                    .border_1()
                    .border_color(p.rose.alpha(0.35))
                    .text_size(px(12.5))
                    .text_color(p.rose.hsla())
                    .child(SharedString::from(notice.clone()))
                    .into_any_element(),
            );
        }
        out
    }

    // ---- outline ----------------------------------------------------------------

    fn render_outline(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let seen = s.elements.iter().filter(|e| self.is_seen(&e.id)).count();
        let mut list = div()
            .id("skeleton-outline")
            .test_support()
            .track_scroll(&self.outline_scroll)
            .overflow_y_scroll()
            .flex_none()
            .w(px(300.))
            .h_full()
            .p(px(12.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .flex()
            .flex_col()
            .gap(px(2.));
        list = list.child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .px(px(8.))
                .pb(px(6.))
                .child(section_label(format!("Outline · r{}", s.revision), cx).px_0())
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.text_subtle.hsla())
                        .child(format!("{seen} of {} seen", s.elements.len())),
                ),
        );
        let mut folder_shown: Option<&str> = None;
        for (fi, f) in self.files.iter().enumerate() {
            let dir = super::folder(&f.path);
            if folder_shown != Some(dir) && !dir.is_empty() {
                list = list.child(
                    div()
                        .px(px(8.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .font_family(m.font_mono.clone())
                        .text_size(px(11.5))
                        .text_color(p.text_subtle.hsla())
                        .truncate()
                        .child(dir.to_owned()),
                );
            }
            folder_shown = Some(dir);
            let name = super::file_name(&f.path).to_owned();
            list = list.child(
                div()
                    .id(("skeleton-outline-file", fi))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .pt(px(6.))
                    .pb(px(2.))
                    .text_size(px(12.5))
                    .child(glyph::render(&name, cx))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .children(
                        f.change
                            .map(|c| tag(super::change_tag(c), tag_color(c, cx))),
                    ),
            );
            for &ix in f.shape.iter().chain(&f.flows) {
                list = list.child(self.render_outline_element(s, ix, cx));
                if let Some(flow) = &s.elements[ix].flow {
                    for (k, step) in flow.steps.iter().enumerate() {
                        list = list
                            .child(self.render_outline_step(s, ix, k, &step.id, &step.text, cx));
                    }
                }
            }
        }
        if s.revision > 1 && s.state.is_open() {
            let answers = s.decisions.iter().filter(|d| d.answer.is_some()).count();
            list = list.child(
                div()
                    .mt(px(10.))
                    .p(px(10.))
                    .rounded(px(12.))
                    .bg(p.surface.hsla())
                    .text_size(px(12.))
                    .text_color(p.text_muted.hsla())
                    .child(format!(
                        "Seen marks stay on unchanged elements; changed ones are to be seen again. {} carried over.",
                        super::count(answers, "answer", "answers")
                    )),
            );
        }
        if !s.decisions.is_empty() {
            let answered = s.decisions.iter().filter(|d| d.answer.is_some()).count();
            list = list.child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px(px(8.))
                    .pt(px(16.))
                    .pb(px(6.))
                    .child(section_label("Decisions", cx).px_0())
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.text_subtle.hsla())
                            .child(format!("{answered} of {} answered", s.decisions.len())),
                    ),
            );
            for (k, d) in s.decisions.iter().enumerate() {
                list = list.child(self.render_decision_card(s, k, d, cx));
            }
        }
        list.into_any_element()
    }

    fn render_outline_element(
        &self,
        s: &Skeleton,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let e = &s.elements[ix];
        let (label, glyph) = self.label(e);
        let seen = self.is_seen(&e.id);
        let changed = super::is_changed(s, &e.id);
        let current = self.current.as_deref() == Some(e.id.as_str());
        let open = s
            .decisions
            .iter()
            .filter(|d| d.element_refs.first() == Some(&e.id))
            .map(|d| d.answer.is_some())
            .collect::<Vec<_>>();
        let id = e.id.clone();
        let tag_el = e
            .shape
            .as_ref()
            .map(|sh| tag(super::change_tag(sh.change), tag_color(sh.change, cx)));
        div()
            .id(("skeleton-outline-element", ix))
            .test_support()
            .flex()
            .items_start()
            .gap(px(8.))
            .pl(px(22.))
            .pr(px(8.))
            .py(px(6.))
            .rounded(px(10.))
            .cursor_pointer()
            .when(current, |d| {
                d.bg(p.surface_selected.hsla())
                    .border_1()
                    .border_color(p.sage.alpha(0.45))
            })
            .when(changed && !current, |d| {
                d.border_1().border_color(p.blue.alpha(0.45))
            })
            .hover(|d| d.bg(p.surface.hsla()))
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .font_family(m.font_mono.clone())
                    .text_size(px(11.))
                    .text_color(p.text_subtle.hsla())
                    .child(glyph),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .font_family(m.font_mono.clone())
                            .text_size(px(12.))
                            .truncate()
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.text_muted.hsla())
                            .truncate()
                            .child(e.role.clone()),
                    ),
            )
            .when(changed, |d| {
                d.child(tag(format!("R{}", s.revision), p.blue.hsla()))
            })
            .children(tag_el)
            .when(e.kind == skm::ElementKind::Shape && !open.is_empty(), |d| {
                d.child(decision_mark(open.iter().all(|a| *a), cx))
            })
            .child(
                div()
                    .id(("skeleton-seen-mark", ix))
                    .test_support()
                    .child(seen_mark(seen, 16., cx)),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.go_to_element(&id, cx)))
            .into_any_element()
    }

    fn render_outline_step(
        &self,
        s: &Skeleton,
        ix: usize,
        k: usize,
        step: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        // The step's decisions: those whose chip is on its ghost row.
        let marks: Vec<bool> = self
            .rows
            .steps
            .get(step)
            .map(|&r| {
                self.rows.rows[r]
                    .decisions
                    .iter()
                    .filter_map(|d| s.decisions.iter().find(|x| &x.id == d))
                    .map(|d| d.answer.is_some())
                    .collect()
            })
            .unwrap_or_default();
        let step = step.to_owned();
        div()
            .id(SharedString::from(format!(
                "skeleton-outline-step-{}-{k}",
                s.elements[ix].id
            )))
            .test_support()
            .flex()
            .items_start()
            .gap(px(8.))
            .pl(px(44.))
            .pr(px(8.))
            .py(px(4.))
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|d| d.bg(p.surface.hsla()))
            .text_size(px(12.))
            .text_color(p.text_muted.hsla())
            .child(div().mt(px(1.)).child(badge(k + 1, p.blue.hsla(), cx)))
            .child(div().flex_1().min_w_0().child(text.to_owned()))
            .when(!marks.is_empty(), |d| {
                d.child(decision_mark(marks.iter().all(|a| *a), cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| this.go_to_step(&step, window, cx)))
            .into_any_element()
    }

    fn render_decision_card(
        &self,
        s: &Skeleton,
        k: usize,
        d: &Decision,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let answered = d.answer.is_some();
        let open = self.open_decision.as_deref() == Some(d.id.as_str());
        let place = d
            .element_refs
            .first()
            .and_then(|r| s.elements.iter().find(|e| &e.id == r))
            .map(|e| {
                let (label, _) = self.label(e);
                match &e.flow {
                    Some(f) if !f.steps.is_empty() => format!("{label} · step 1"),
                    _ => label,
                }
            })
            .unwrap_or_default();
        let id = d.id.clone();
        let card = div()
            .id(("skeleton-decision-card", k))
            .test_support()
            .flex()
            .gap(px(10.))
            .items_start()
            .px(px(10.))
            .py(px(9.))
            .rounded(px(12.))
            .cursor_pointer()
            .text_size(px(12.5));
        let card = if open {
            card.bg(p.surface_selected.hsla())
                .border_1()
                .border_color(p.sand.alpha(0.5))
        } else if answered {
            card.bg(p.surface.hsla())
        } else {
            card.bg(p.sand.alpha(0.08))
                .border_1()
                .border_color(p.sand.alpha(0.3))
        };
        card.child(decision_mark(answered, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(short(&d.question, 80))
                    .child(
                        div()
                            .font_family(m.font_mono.clone())
                            .text_size(px(11.))
                            .text_color(p.text_subtle.hsla())
                            .truncate()
                            .child(place),
                    )
                    .child(match answer_label(d) {
                        Some(a) => div()
                            .text_size(px(11.5))
                            .text_color(p.text_muted.hsla())
                            .child(a),
                        None => div()
                            .text_size(px(11.5))
                            .text_color(p.sand.hsla())
                            .child("Not answered"),
                    }),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.open_decision(&id, window, cx)))
            .into_any_element()
    }

    // ---- the stub diff ------------------------------------------------------------

    fn render_rows(&self, s: &Skeleton, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let body_bg = p.ground.alpha(0.55);
        let mut list = div()
            .id("skeleton-diff")
            .test_support()
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .pb(px(4.));
        if self.files.is_empty() {
            return list
                .child(div().p(px(16.)).text_color(p.text_muted.hsla()).child(
                    if self.error.is_some() {
                        ""
                    } else {
                        "Loading the stubs…"
                    },
                ))
                .into_any_element();
        }
        for (ix, row) in self.rows.rows.iter().enumerate() {
            let el = match &row.kind {
                RowKind::Gap => div().h(px(10.)).into_any_element(),
                RowKind::Header(fi) => self.render_file_header(s, *fi, cx),
                RowKind::Moved(fi) => self.render_moved(s, *fi, row.decisions.clone(), cx),
                RowKind::Line { file, line } => {
                    self.render_line(ix, *file, *line, &row.decisions, body_bg, cx)
                }
                RowKind::Fold { file, from, to } => {
                    let (file, from, n) = (*file, *from, to - from);
                    div()
                        .id(("skeleton-fold", ix))
                        .test_support()
                        .bg(body_bg)
                        .pl(px(GUTTER))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .text_color(p.text_subtle.hsla())
                        .cursor_pointer()
                        .hover(|d| d.text_color(p.text_muted.hsla()))
                        .child(format!("{} unchanged", super::count(n, "line", "lines")))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_fold(file, from, cx)),
                        )
                        .into_any_element()
                }
                RowKind::Ghost(g) => self.render_ghost(ix, s, g, &row.decisions, body_bg, cx),
                RowKind::AddStep { .. } => div()
                    .id(("skeleton-add-step", ix))
                    .test_support()
                    .bg(body_bg)
                    .min_h(px(26.))
                    .flex()
                    .items_center()
                    .pl(px(160.))
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(2.))
                            .rounded(px(8.))
                            .border_1()
                            .border_dashed()
                            .border_color(p.blue.alpha(0.5))
                            .text_size(px(11.5))
                            .text_color(p.blue.hsla())
                            .cursor_pointer()
                            // TODO(#279): add a step here.
                            .child("+ Add a step here"),
                    )
                    .into_any_element(),
                RowKind::Comment(id) => self.render_comment(*id, body_bg, cx),
                RowKind::Composer => self.render_composer(body_bg, cx),
                RowKind::Decision(id) => self.render_popover(s, id, body_bg, window, cx),
                RowKind::End(_) => div()
                    .h(px(8.))
                    .bg(body_bg)
                    .rounded_b(px(14.))
                    .into_any_element(),
            };
            list = list.child(el);
        }
        list.into_any_element()
    }

    fn render_file_header(&self, s: &Skeleton, fi: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let f = &self.files[fi];
        let name = super::file_name(&f.path).to_owned();
        let steps: usize = f
            .flows
            .iter()
            .filter_map(|&ix| s.elements[ix].flow.as_ref())
            .map(|fl| fl.steps.len())
            .sum();
        let unseen = f
            .shape
            .iter()
            .chain(&f.flows)
            .any(|&ix| !self.is_seen(&s.elements[ix].id));
        let against = match self.compare {
            Compare::Previous => format!("r{} vs r{}", s.revision, s.revision.saturating_sub(1)),
            Compare::WorkingTree => "stubs vs working tree".to_owned(),
        };
        div()
            .id(("skeleton-file", fi))
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .rounded_t(px(14.))
            .bg(p.panel_raised.hsla())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(glyph::render(&name, cx))
                    .child(f.path.clone()),
            )
            .children(
                f.change
                    .map(|c| tag(super::change_tag(c), tag_color(c, cx))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .when(f.diff.additions > 0, |d| {
                        d.child(
                            div()
                                .text_color(p.green.hsla())
                                .child(format!("+{}", f.diff.additions)),
                        )
                    })
                    .when(f.diff.deletions > 0, |d| {
                        d.child(
                            div()
                                .text_color(p.rose.hsla())
                                .child(format!("−{}", f.diff.deletions)),
                        )
                    })
                    .when(steps > 0, |d| {
                        d.child(div().text_color(p.text_muted.hsla()).child(format!(
                            "· {}",
                            super::count(steps, "flow step", "flow steps")
                        )))
                    }),
            )
            .child(div().flex_1())
            .when(unseen && s.state.is_open(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(p.text_muted.hsla())
                        .child(seen_mark(false, 12., cx))
                        .child("Not seen yet"),
                )
            })
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child(against),
            )
            .children(f.error.clone().map(|e| {
                div()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(p.rose.hsla())
                    .child(format!("The file could not be read: {e}"))
            }))
            .into_any_element()
    }

    fn render_moved(
        &self,
        s: &Skeleton,
        fi: usize,
        decisions: Vec<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let f = &self.files[fi];
        let name = super::file_name(&f.path).to_owned();
        let label = f
            .shape
            .map(|ix| self.label(&s.elements[ix]).0)
            .unwrap_or_default();
        div()
            .id(("skeleton-file", fi))
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(glyph::render(&name, cx))
                    .child(name),
            )
            .child(tag("MOVED", p.lavender.hsla()))
            .child(
                div()
                    .font_family(m.font_mono.clone())
                    .text_size(px(12.))
                    .text_color(p.text_muted.hsla())
                    .child(format!(
                        "{} → {}",
                        f.orig_path.clone().unwrap_or_default(),
                        f.path
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child(format!("{label}, unchanged")),
            )
            .child(div().flex_1())
            .children(decisions.iter().map(|d| self.render_chip(s, d, cx)))
            .into_any_element()
    }

    fn render_line(
        &self,
        ix: usize,
        fi: usize,
        li: usize,
        decisions: &[String],
        body_bg: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let f = &self.files[fi];
        let l = &f.lines()[li];
        let s = self.skeleton.clone();
        let (bg, sign, sign_color) = match l.kind {
            LineKind::Added => (Some(p.green.alpha(0.11)), "+", p.green.hsla()),
            LineKind::Removed => (Some(p.rose.alpha(0.12)), "−", p.rose.hsla()),
            LineKind::Context => (None, " ", p.text_subtle.hsla()),
        };
        let decided = !decisions.is_empty();
        let commented = l.new_line.is_some_and(|n| {
            self.comments.iter().any(|c| {
                c.at == CommentAt::Line {
                    path: f.path.clone(),
                    line: n,
                }
            })
        });
        let styles = self.styles.get(fi).and_then(|st| match l.kind {
            LineKind::Removed => st.old.get(l.old_line? as usize - 1),
            _ => st.new.get(l.new_line? as usize - 1),
        });
        let code = code_text(&l.text, styles.map(Vec::as_slice));
        let number = |n: Option<u32>, mark: bool| {
            div()
                .flex_none()
                .w(px(NUMBER_WIDTH))
                .pr(px(8.))
                .flex()
                .justify_end()
                .text_color(if mark {
                    p.sand.hsla()
                } else {
                    p.text_subtle.hsla()
                })
                .when(mark, |d| d.border_r_2().border_color(p.sand.hsla()))
                .child(n.map(|n| n.to_string()).unwrap_or_default())
        };
        let can_comment = l.new_line.is_some() && s.as_ref().is_some_and(|s| s.state.is_open());
        let at = l.new_line.map(|n| CommentAt::Line {
            path: f.path.clone(),
            line: n,
        });
        let group: SharedString = format!("skeleton-line-{ix}").into();
        div()
            .id(("skeleton-row", ix))
            .test_support()
            .group(group.clone())
            .relative()
            .flex()
            .items_center()
            .min_h(px(LINE_HEIGHT))
            .bg(body_bg)
            .font_family(m.font_mono.clone())
            .text_size(px(13.))
            .line_height(px(LINE_HEIGHT))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .min_h(px(LINE_HEIGHT))
                    .when_some(bg, |d, bg| d.bg(bg))
                    .when(decided, |d| d.bg(p.sand.alpha(0.13)))
                    .when(commented, |d| d.border_l_3().border_color(p.sand.hsla()))
                    .child(if decided {
                        div()
                            .flex_none()
                            .w(px(NUMBER_WIDTH))
                            .pr(px(8.))
                            .flex()
                            .justify_end()
                            .text_color(p.sand.hsla())
                            .child("◆")
                            .into_any_element()
                    } else {
                        number(l.old_line, false).into_any_element()
                    })
                    .child(number(l.new_line, decided))
                    .child(
                        div()
                            .flex_none()
                            .w(px(SIGN_WIDTH))
                            .text_color(sign_color)
                            .child(sign),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(code),
                    )
                    .children(s.as_ref().map(|s| {
                        div()
                            .flex()
                            .gap(px(6.))
                            .mr(px(12.))
                            .children(decisions.iter().map(|d| self.render_chip(s, d, cx)))
                    })),
            )
            .when(can_comment, |d| {
                let at = at.clone().unwrap();
                d.child(
                    div()
                        .id(("skeleton-comment-add", ix))
                        .test_support()
                        .absolute()
                        .right(px(6.))
                        .top(px(3.))
                        .size(px(17.))
                        .rounded(px(6.))
                        .bg(p.blue.hsla())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .invisible()
                        .group_hover(group.clone(), |s| s.visible())
                        .child(icon(Icon::Plus, px(12.), p.panel.hsla()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_composer(at.clone(), None, window, cx)
                        })),
                )
            })
            .into_any_element()
    }

    fn render_chip(&self, s: &Skeleton, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some((k, d)) = s.decisions.iter().enumerate().find(|(_, d)| d.id == id) else {
            return div().into_any_element();
        };
        let (label, fg, bg) = match answer_label(d) {
            Some(a) => (
                format!("✓ {}", short(&a, 40)),
                p.sage.hsla(),
                p.sage.alpha(0.16),
            ),
            None => (
                "◆ Decision · not answered".to_owned(),
                p.sand.hsla(),
                p.sand.alpha(0.16),
            ),
        };
        let id = id.to_owned();
        div()
            .id(("skeleton-chip", k))
            .test_support()
            .flex_none()
            .px(px(10.))
            .py(px(2.))
            .rounded(px(9.))
            .bg(bg)
            .text_color(fg)
            .font_family(cx.tokens().metrics.font_ui.clone())
            .text_size(px(11.5))
            .line_height(px(18.))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.open_decision.as_deref() == Some(id.as_str()) {
                    this.close_decision(window, cx);
                } else {
                    this.open_decision(&id, window, cx);
                }
            }))
            .into_any_element()
    }

    fn render_ghost(
        &self,
        ix: usize,
        s: &Skeleton,
        g: &Ghost,
        decisions: &[String],
        body_bg: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let (band, badge_color, struck) = match g.change {
            StepChange::Same => (p.blue.alpha(0.07), p.blue.hsla(), false),
            StepChange::Added | StepChange::New => (
                p.green.alpha(0.12),
                if g.change == StepChange::Added {
                    p.green.hsla()
                } else {
                    p.blue.hsla()
                },
                false,
            ),
            StepChange::Removed | StepChange::Old => (p.rose.alpha(0.12), p.blue.hsla(), true),
        };
        // Indented as the code around it.
        let indent = self.files.get(g.file).map_or(0, |f| {
            let lines = f.lines();
            let at = self
                .rows
                .rows
                .iter()
                .skip(ix)
                .find_map(|r| match r.kind {
                    RowKind::Line { file, line } if file == g.file => Some(line),
                    _ => None,
                })
                .or_else(|| lines.len().checked_sub(1));
            at.and_then(|i| lines.get(i)).map_or(0, |l| {
                l.text.chars().take_while(|c| c.is_whitespace()).count()
            })
        });
        let open = s.state.is_open();
        let group: SharedString = format!("skeleton-ghost-{ix}").into();
        let at = CommentAt::Step {
            element: s.elements[g.element].id.clone(),
            step: g.step.clone(),
        };
        let commented = self.comments.iter().any(|c| c.at == at);
        let control =
            |id: &'static str, label: &'static str, raised_style: bool, cx: &mut Context<Self>| {
                let base = div()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded(px(8.))
                    .text_size(px(11.5))
                    .cursor_pointer();
                let base = if raised_style {
                    raised(base, cx)
                } else {
                    base.border_1()
                        .border_color(p.border.hsla())
                        .text_color(p.text_muted.hsla())
                };
                // TODO(#279): edit, delete and move steps in the review.
                base.id((id, ix)).test_support().child(label)
            };
        div()
            .id(("skeleton-row", ix))
            .test_support()
            .group(group.clone())
            .bg(body_bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_h(px(28.))
                    .bg(band)
                    .group_hover(group.clone(), |d| d.bg(p.blue.alpha(0.12)))
                    .when(commented, |d| d.border_l_3().border_color(p.sand.hsla()))
                    .child(
                        div()
                            .flex_none()
                            .w(px(GUTTER))
                            .pr(px(8.))
                            .flex()
                            .justify_end()
                            .child(badge(g.number, badge_color, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .pl(px(indent as f32 * CHAR_WIDTH))
                            .child(
                                div()
                                    .id(("skeleton-step-text", ix))
                                    .test_support()
                                    .flex_1()
                                    .min_w_0()
                                    .border_l_1()
                                    .border_dashed()
                                    .border_color(p.blue.alpha(0.6))
                                    .py(px(4.))
                                    .pl(px(10.))
                                    .font_family(m.font_ui.clone())
                                    .text_size(px(12.5))
                                    .line_height(px(20.))
                                    .text_color(if struck {
                                        p.text_muted.hsla()
                                    } else {
                                        p.text.hsla()
                                    })
                                    .when(struck, |d| d.line_through())
                                    .child(g.text.clone()),
                            )
                            .children(decisions.iter().map(|d| self.render_chip(s, d, cx)))
                            .when(open && g.is_current(), |d| {
                                let at = at.clone();
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .mr(px(12.))
                                        .invisible()
                                        .group_hover(group.clone(), |s| s.visible())
                                        .child(
                                            div()
                                                .id(("skeleton-step-comment", ix))
                                                .test_support()
                                                .size(px(17.))
                                                .rounded(px(6.))
                                                .bg(p.blue.hsla())
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .child(icon(Icon::Plus, px(12.), p.panel.hsla()))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_composer(
                                                            at.clone(),
                                                            None,
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id(("skeleton-step-move", ix))
                                                .test_support()
                                                .px(px(4.))
                                                .text_color(p.text_muted.hsla())
                                                .cursor_pointer()
                                                // TODO(#279): drag to reorder or move the step.
                                                .child("⠿"),
                                        )
                                        .child(control("skeleton-step-edit", "Edit", true, cx))
                                        .child(control(
                                            "skeleton-step-delete",
                                            "Delete",
                                            false,
                                            cx,
                                        )),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    /// A card under a row, inset to the code column (board 4).
    fn inset(&self, body_bg: Hsla) -> coqo_ui::gpui::Div {
        div().bg(body_bg).pl(px(GUTTER)).pr(px(16.)).py(px(8.))
    }

    fn render_comment(&self, id: u64, body_bg: Hsla, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(c) = self.comments.iter().find(|c| c.id == id) else {
            return div().into_any_element();
        };
        let place = match &c.at {
            CommentAt::Line { line, .. } => format!("line {line}"),
            CommentAt::Step { element, step } => {
                let n = self
                    .skeleton
                    .as_ref()
                    .and_then(|s| s.elements.iter().find(|e| &e.id == element))
                    .and_then(|e| e.flow.as_ref())
                    .and_then(|f| f.steps.iter().position(|s| &s.id == step))
                    .map_or(0, |k| k + 1);
                format!("step {n}")
            }
        };
        let at = c.at.clone();
        self.inset(body_bg)
            .child(
                div()
                    .id(("skeleton-comment", id as usize))
                    .test_support()
                    .max_w(px(620.))
                    .rounded(px(16.))
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.sand.alpha(0.5))
                    .overflow_hidden()
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(12.))
                                    .child(
                                        div()
                                            .size(px(22.))
                                            .rounded(px(8.))
                                            .bg(p.sage.alpha(0.2))
                                            .text_color(p.sage.hsla())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::BOLD)
                                            .child("Y"),
                                    )
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child("You"))
                                    .child(div().text_color(p.text_subtle.hsla()).child(place))
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded(px(7.))
                                            .bg(p.sand.hsla())
                                            .text_color(p.panel.hsla())
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("PENDING"),
                                    ),
                            )
                            .child(div().line_height(px(20.)).child(c.text.clone())),
                    )
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(10.))
                            .bg(p.panel_raised.hsla())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(p.text_subtle.hsla())
                                    .child("Goes to Claude when you send the review back"),
                            )
                            .child(
                                raised(div(), cx)
                                    .id(("skeleton-comment-edit", id as usize))
                                    .test_support()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .child("Edit")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_composer(at.clone(), Some(id), window, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .id(("skeleton-comment-discard", id as usize))
                                    .test_support()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .border_1()
                                    .border_color(p.border.hsla())
                                    .text_size(px(12.))
                                    .text_color(p.text_muted.hsla())
                                    .cursor_pointer()
                                    .child("Discard")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.discard_comment(id, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_composer(&self, body_bg: Hsla, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(composer) = &self.composer else {
            return div().into_any_element();
        };
        self.inset(body_bg)
            .child(
                div()
                    .id("skeleton-composer")
                    .test_support()
                    .max_w(px(620.))
                    .rounded(px(16.))
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.border_strong.hsla())
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(12.))
                            .bg(p.panel.hsla())
                            .border_1()
                            .border_color(p.border.hsla())
                            .child(composer.input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("skeleton-composer-cancel")
                                    .test_support()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .border_1()
                                    .border_color(p.border.hsla())
                                    .text_size(px(12.))
                                    .text_color(p.text_muted.hsla())
                                    .cursor_pointer()
                                    .child("Cancel")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.close_composer(cx)),
                                    ),
                            )
                            .child(
                                primary(div(), cx)
                                    .id("skeleton-composer-save")
                                    .test_support()
                                    .px(px(14.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .child(if composer.editing.is_some() {
                                        "Save"
                                    } else {
                                        "Comment"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_composer(window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_popover(
        &self,
        s: &Skeleton,
        id: &str,
        body_bg: Hsla,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let Some(d) = s.decisions.iter().find(|d| d.id == id) else {
            return div().into_any_element();
        };
        let element = d
            .element_refs
            .first()
            .and_then(|r| s.elements.iter().find(|e| &e.id == r));
        let place = element.map(|e| self.label(e).0).unwrap_or_default();
        let context = element.map(|e| e.role.clone());
        let agent = super::agent_name(s);
        let selected = d.answer.as_ref().and_then(|a| a.option.clone());
        let mut options = div().px(px(18.)).pt(px(14.)).flex().flex_col().gap(px(8.));
        for (k, option) in d.options.iter().enumerate() {
            let chosen = selected.as_deref() == Some(option.as_str());
            let letter = char::from(b'A' + (k % 26) as u8).to_string();
            let value = option.clone();
            options = options.child(
                raised(div(), cx)
                    .id(("skeleton-option", k))
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(11.))
                    .rounded(px(12.))
                    .cursor_pointer()
                    .when(chosen, |d| {
                        d.bg(p.sand.alpha(0.08)).border_color(p.sand.hsla())
                    })
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.sand.hsla())
                            .child(letter),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(option.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_option(value.clone(), window, cx)
                    })),
            );
        }
        let link = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .test_support()
                .text_size(px(12.5))
                .text_color(p.blue.hsla())
                .cursor_pointer()
                .child(label)
        };
        let session = s.created_by.session.0.clone();
        self.inset(body_bg)
            .child(
                div()
                    .relative()
                    .max_w(px(620.))
                    .pt(px(6.))
                    .child(
                        div()
                            .absolute()
                            .top(px(-2.))
                            .left(px(36.))
                            .child(icon(Icon::CaretUp, px(16.), p.surface.hsla())),
                    )
                    .child(
                        popover(cx)
                            .id("skeleton-decision")
                            .test_support()
                            .rounded(px(18.))
                            .font_family(m.font_ui.clone())
                            .text_size(m.text_md)
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(10.))
                                    .px(px(18.))
                                    .pt(px(16.))
                                    .child(
                                        div()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(8.))
                                            .bg(p.sand.hsla())
                                            .text_color(p.panel.hsla())
                                            .text_size(m.text_label)
                                            .font_weight(FontWeight::BOLD)
                                            .child("DECISION"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(p.text_muted.hsla())
                                            .child(format!("{agent} · skeleton r{} · {place}", s.revision)),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .id("skeleton-decision-needed")
                                            .test_support()
                                            .text_size(px(12.))
                                            .text_color(p.text_subtle.hsla())
                                            .child("Needed to approve"),
                                    ),
                            )
                            .child(
                                div()
                                    .px(px(18.))
                                    .pt(px(10.))
                                    .child(
                                        div()
                                            .id("skeleton-decision-question")
                                            .test_support()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .line_height(px(22.))
                                            .child(d.question.clone()),
                                    )
                                    .children(context.map(|c| {
                                        div()
                                            .mt(px(6.))
                                            .text_size(px(13.))
                                            .text_color(p.text_muted.hsla())
                                            .child(c)
                                    })),
                            )
                            .when(!d.options.is_empty(), |d| d.child(options))
                            .child(
                                div()
                                    .px(px(18.))
                                    .pt(px(12.))
                                    .pb(px(16.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(p.text_muted.hsla())
                                            .child(if d.options.is_empty() {
                                                "Your answer"
                                            } else {
                                                "Or answer in your own words"
                                            }),
                                    )
                                    .children(self.own_words.clone().map(|input| {
                                        div()
                                            .id("skeleton-own-words")
                                            .test_support()
                                            .px(px(12.))
                                            .py(px(8.))
                                            .rounded(px(12.))
                                            .bg(p.panel.hsla())
                                            .border_1()
                                            .border_color(p.border.hsla())
                                            .child(input)
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(10.))
                                            .child(link("skeleton-open-chat", "Open in chat").on_click(
                                                move |_, window, cx| {
                                                    window.dispatch_action(
                                                        Box::new(OpenSkeletonChat {
                                                            session: session.clone(),
                                                        }),
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(p.text_subtle.hsla())
                                                    .child(format!("Your answer goes to {agent} with the review")),
                                            )
                                            .child(div().flex_1())
                                            .child(
                                                raised(div(), cx)
                                                    .id("skeleton-decision-done")
                                                    .test_support()
                                                    .px(px(18.))
                                                    .py(px(8.))
                                                    .rounded(px(10.))
                                                    .text_size(px(12.5))
                                                    .cursor_pointer()
                                                    .child("Done")
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.close_decision(window, cx)
                                                    })),
                                            ),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    // ---- footer ------------------------------------------------------------------

    fn render_footer(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let blocked = self.approve_blocked();
        let open = s.state == SkeletonState::Proposed;
        let n = self.comments.len();
        let summary: AnyElement = match s.state {
            SkeletonState::Proposed if blocked.is_none() => div()
                .child("Approving writes the stubs, with your edits, to the working tree.")
                .into_any_element(),
            SkeletonState::Proposed => {
                let changes = if n == 0 {
                    "no comments yet".to_owned()
                } else {
                    super::count(n, "comment", "comments")
                };
                div()
                    .child(format!(
                        "Your changes so far: {changes}. Sending back gives them to {} with your answers, and {} proposes r{}.",
                        super::agent_name(s),
                        super::agent_name(s),
                        s.revision + 1
                    ))
                    .into_any_element()
            }
            SkeletonState::Approved => div()
                .child(format!(
                    "Approved. The stubs are written, and {} is building from them.",
                    super::agent_name(s)
                ))
                .into_any_element(),
            SkeletonState::ChangesRequested => div()
                .child(format!(
                    "Sent back. {} is revising it; the next revision opens here.",
                    super::agent_name(s)
                ))
                .into_any_element(),
            SkeletonState::Superseded => div()
                .child("A newer revision replaced this one.")
                .into_any_element(),
            SkeletonState::Abandoned => div()
                .child("This skeleton was abandoned.")
                .into_any_element(),
        };
        let reason = open.then(|| match &blocked {
            Some(reason) => div()
                .id("skeleton-reason")
                .test_support()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.5))
                .text_color(p.sand.hsla())
                .child(icon(Icon::Lock, px(14.), p.sand.hsla()))
                .child(reason.clone()),
            None => div()
                .id("skeleton-reason")
                .test_support()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.5))
                .text_color(p.sage.hsla())
                .child(icon(Icon::Check, px(14.), p.sage.hsla()))
                .child("Every decision answered and every element seen"),
        });
        let sending = self.busy == Some(Busy::SendingBack);
        let note = self.note.clone().filter(|_| open);
        let mut footer = div()
            .id("skeleton-footer")
            .test_support()
            .mx(px(12.))
            .mb(px(12.))
            .mt(px(10.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .flex()
            .flex_col()
            .gap(px(10.));
        if let Some(note) = note {
            footer = footer.child(
                div()
                    .id("skeleton-send-back-form")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.text_muted.hsla())
                            .child(format!(
                                "Send r{} back to {} with {} and your answers.",
                                s.revision,
                                super::agent_name(s),
                                super::count(n, "comment", "comments")
                            )),
                    )
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(12.))
                            .bg(p.panel.hsla())
                            .border_1()
                            .border_color(p.border.hsla())
                            .child(note),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("skeleton-send-back-cancel")
                                    .test_support()
                                    .px(px(14.))
                                    .py(px(8.))
                                    .rounded(px(10.))
                                    .border_1()
                                    .border_color(p.border.hsla())
                                    .text_size(px(12.5))
                                    .text_color(p.text_muted.hsla())
                                    .cursor_pointer()
                                    .child("Cancel")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_send_back(cx)),
                                    ),
                            )
                            .child(
                                raised(div(), cx)
                                    .id("skeleton-send-back-confirm")
                                    .test_support()
                                    .px(px(16.))
                                    .py(px(8.))
                                    .rounded(px(10.))
                                    .text_size(px(12.5))
                                    .cursor_pointer()
                                    .child(if sending { "Sending…" } else { "Send back" })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.send_back(window, cx)
                                    })),
                            ),
                    ),
            );
        }
        footer
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .id("skeleton-changes")
                            .test_support()
                            .flex_1()
                            .min_w(px(260.))
                            .text_size(px(12.5))
                            .text_color(p.text_muted.hsla())
                            .child(summary),
                    )
                    .children(reason)
                    .when(open && self.note.is_none(), |d| {
                        d.child(
                            raised(div(), cx)
                                .id("skeleton-send-back")
                                .test_support()
                                .px(px(16.))
                                .py(px(8.))
                                .rounded(px(10.))
                                .text_size(px(12.5))
                                .cursor_pointer()
                                .child("Send back")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_send_back("", window, cx)
                                })),
                        )
                    })
                    .when(open, |d| {
                        let disabled = blocked.is_some();
                        d.child(
                            primary(div(), cx)
                                .id("skeleton-approve")
                                .test_support()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(18.))
                                .py(px(8.))
                                .rounded(px(10.))
                                .text_size(px(12.5))
                                .when(disabled, |d| d.opacity(0.45))
                                .when(!disabled, |d| d.cursor_pointer())
                                .child(if self.busy == Some(Busy::Approving) {
                                    "Approving…"
                                } else {
                                    "Approve and build →"
                                })
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.approve(window, cx)),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}

/// A decision mark: `◆` sand while unanswered, `✓` sage once answered.
fn decision_mark(answered: bool, cx: &App) -> impl IntoElement {
    let p = &cx.tokens().palette;
    div()
        .flex_none()
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(if answered {
            p.sage.hsla()
        } else {
            p.sand.hsla()
        })
        .child(if answered { "✓" } else { "◆" })
}

/// A code line with its syntax highlights (tabs as four spaces, without
/// highlights).
fn code_text(text: &str, styles: Option<&[(Range<usize>, HighlightStyle)]>) -> StyledText {
    if text.contains('\t') {
        return StyledText::new(text.replace('\t', "    "));
    }
    let styled = StyledText::new(text.to_owned());
    match styles {
        Some(styles) if !styles.is_empty() => styled.with_highlights(
            styles
                .iter()
                .filter(|(r, _)| {
                    r.end <= text.len()
                        && text.is_char_boundary(r.start)
                        && text.is_char_boundary(r.end)
                })
                .cloned(),
        ),
        _ => styled,
    }
}

impl coqo_ui::gpui::Focusable for SkeletonReview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SkeletonReview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let root = div()
            .id("skeleton-review")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.panel.hsla())
            .font_family(m.font_ui.clone())
            .text_size(m.text_md)
            .text_color(p.text.hsla());
        match self.reveal {
            Some((ix, true)) => {
                self.reveal = None;
                self.scroll_into_view(ix);
                cx.notify();
            }
            Some((ix, false)) => {
                self.reveal = Some((ix, true));
                cx.notify();
            }
            None => {}
        }
        let Some(s) = self.skeleton.clone() else {
            return root.child(
                div()
                    .id("skeleton-loading")
                    .test_support()
                    .p(px(16.))
                    .text_color(p.text_muted.hsla())
                    .child(
                        self.error
                            .clone()
                            .unwrap_or_else(|| "Loading the skeleton…".to_owned()),
                    ),
            );
        };
        let header = self.render_header(&s, cx);
        let banners = self.render_banners(cx);
        let outline = self.render_outline(&s, cx);
        let rows = self.render_rows(&s, window, cx);
        let footer = self.render_footer(&s, cx);
        root.child(header)
            .children(banners)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(10.))
                    .px(px(12.))
                    .child(outline)
                    .child(rows),
            )
            .child(footer)
    }
}

impl TabItem for SkeletonReview {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        match &self.skeleton {
            Some(s) => format!("Skeleton · {}", s.title).into(),
            None => "Skeleton".into(),
        }
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::ListTree)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.id).into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "id": self.id.0 })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(icon(Icon::ListTree, px(14.), p.blue.hsla()))
                .child(div().max_w(px(240.)).truncate().child(self.title(cx)))
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}
