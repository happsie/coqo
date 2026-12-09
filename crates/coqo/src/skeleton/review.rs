// SPDX-License-Identifier: Apache-2.0

//! The `skeleton` tab kind: the review of one skeleton (board 9, ADR 0054).
//! See the [module docs](super).
//!
//! The tab follows `skeletons/changes` for its skeleton: a new revision
//! replaces the one shown (pending comments went back with the last one),
//! and the review state (answers, seen marks) refreshes in place.
//!
//! **The code** is the shared review surface of board 4: a [`DiffView`]
//! over the revision's [`SkeletonDiffSource`], with a [`SkeletonOverlay`]
//! for what is the skeleton's: the decisions' markers and cards, pending
//! comments, the `TODO(skeleton):` tint, the files' state and their
//! **Edit**. The view's file list is the outline and its "viewed" tick is
//! the seen mark: the review hands it the daemon's seen marks
//! ([`DiffView::set_external_viewed`]) and turns a tick into
//! `skeletons/markSeen` or `skeletons/unmarkSeen`.
//!
//! **Editing** (#279, ADR 0054): a file's **Edit** puts its proposed text,
//! whole, in a code editor in place of the diff; **Save** is one
//! `skeletons/edit`, and the review re-renders from the revision it
//! returns, the draft applied. The daemon keeps the draft and marks the
//! element seen; **Revert to proposal** drops it. Answers are never
//! touched.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    codes,
    editor::LineRange as ProtocolLines,
    skeletons::{
        self as skm, AnswerDecisionParams, ApproveSkeletonParams, Decision, EditSkeletonParams,
        MarkSeenParams, ReviewGaps, SendBackSkeletonParams, Skeleton, SkeletonChangeKind,
        SkeletonChangesParams, SkeletonComment, SkeletonConflicts, SkeletonId, SkeletonParams,
        SkeletonState,
    },
};
use coqo_ui::{
    ActiveTokens as _,
    collapse::{self, Fold, SharedCollapse},
    diff::{DiffMode, LineRange, LineRef, Side},
    dock::{AnyTab, TabItem},
    editor::CodeEditor,
    gpui::{
        AnyElement, App, AppContext as _, Context, DragMoveEvent, Entity, FocusHandle,
        Focusable as _, FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
        Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
        Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
    },
    input::{PromptInput, PromptInputEvent},
    resize::{Axis, edge},
    serde_json::{Value, json},
    widgets::{Icon, TestSupportExt as _, icon, popover, primary, raised, section_label},
};

use super::{
    OpenSkeletonChat,
    model::{self, CommentAt, PendingComment, Probe},
    source::{Compare, Shown, SkeletonDiffSource, SkeletonFile, read_files},
};
use crate::{
    daemon::{Daemon, DaemonError, DaemonEvent},
    diff::{DiffView, DiffViewEvent},
    files::glyph,
    questions::WorkspaceQuestions,
    resize::{PanelSize, Spec},
};

/// The side panel's width: kept in the workspace state, 160 to 560, 280 by
/// default.
pub const SIDE_WIDTH: Spec = Spec {
    key: "ui.skeleton.side_width",
    default: 280.,
    min: 160.,
    max: 560.,
};

/// The width of the side panel's resize handle, and its drag payload.
const SIDE_GRIP: Pixels = px(8.);

#[derive(Clone, Copy, Debug)]
struct DraggedSideEdge;

mod asked;
mod card;
pub mod overlay;

pub use overlay::SkeletonOverlay;

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "skeleton";

/// How long a line must have been on screen, with the tab focused, to count
/// as seen: about a second per screenful (ADR 0035).
pub const SEEN_AFTER: Duration = Duration::from_millis(1000);
/// How often the seen tracker looks.
pub const TICK: Duration = Duration::from_millis(200);
/// The longest step one look counts (the app was busy, or asleep).
const MAX_STEP: Duration = Duration::from_millis(500);
/// Lines shown above a line the review goes to.
const REVEAL_CONTEXT: usize = 2;
/// The side panel folds on its own in a tab narrower than this (#769,
/// #871): on a laptop screen the code and its decision cards need the room.
const SIDE_FOLD_BELOW: Pixels = px(1200.);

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

/// A file's proposed text being edited, in place of the diff.
struct CodeEdit {
    element: String,
    path: String,
    editor: Entity<CodeEditor>,
}

/// A request in flight from the footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Approving,
    SendingBack,
}

/// Where the diff is to go once it shows the files it was handed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reveal {
    /// A line of a file.
    Line(LineRef),
    /// A file, from its header.
    File(String),
}

impl Reveal {
    fn path(&self) -> &str {
        match self {
            Reveal::Line(at) => &at.path,
            Reveal::File(path) => path,
        }
    }
}

/// A revision (or an edit of the one shown) whose files are being read.
/// It is shown together with them: the skeleton, its files and the probes
/// built from both always change at once, so nothing pairs one revision's
/// elements with another's files (#680).
#[derive(Clone)]
struct Loading {
    skeleton: Rc<Skeleton>,
    previous: Option<Rc<Skeleton>>,
    compare: Compare,
}

/// What the review's header shows of its diff: the place, the layout, the
/// totals and the viewed count.
type HeaderKey = (Option<usize>, usize, (usize, u32, u32), bool, usize);

fn header_key(view: &DiffView, cx: &App) -> HeaderKey {
    let (at, total) = view.position();
    (
        at,
        total,
        view.totals(),
        view.viewer().mode(cx) == DiffMode::Unified,
        view.viewed_count().0,
    )
}

/// The review of one skeleton.
pub struct SkeletonReview {
    id: SkeletonId,
    /// The revision shown, with the `previous`, `compare` and `files` it
    /// is shown with.
    skeleton: Option<Rc<Skeleton>>,
    previous: Option<Rc<Skeleton>>,
    files: Rc<Vec<SkeletonFile>>,
    compare: Compare,
    /// What replaces the revision shown once its files are read.
    loading: Option<Loading>,
    /// What the diff's source serves.
    shown: Rc<RefCell<Shown>>,
    view: Entity<DiffView>,
    overlay: Rc<SkeletonOverlay>,
    /// What each element needs on screen to be seen.
    probes: HashMap<String, Vec<Probe>>,
    comments: Vec<PendingComment>,
    next_comment: u64,
    composer: Option<Composer>,
    open_decision: Option<String>,
    /// Open the first unanswered decision once the files are in (a new
    /// revision, board 9): its question shows without a click (#561).
    show_first_decision: bool,
    own_words: Option<Entity<PromptInput>>,
    /// The workspace's questions, for the proposing session's open ones
    /// (#561).
    asked: Option<Entity<WorkspaceQuestions>>,
    /// The send-back field, while it is open.
    note: Option<Entity<PromptInput>>,
    edit: Option<CodeEdit>,
    /// Bumped by each edit sent and each one applied: a `skeletons/get`
    /// started before is out of date.
    edit_seq: u64,
    error: Option<String>,
    /// A request's failure, or the daemon's refusal to approve.
    notice: Option<String>,
    busy: Option<Busy>,
    side_scroll: ScrollHandle,
    /// What the header last showed of the diff ([`header_key`]).
    header_key: HeaderKey,
    /// Whether the side panel is folded away (#871).
    side_fold: SharedCollapse,
    side_width: PanelSize,
    /// Time on screen, by probe key.
    seen_time: HashMap<String, Duration>,
    /// Elements reported seen (and maybe not yet in the daemon's copy).
    reported: HashSet<String>,
    /// Elements the user marked not seen yet by hand (#752): they stay
    /// unseen, whatever is on screen, until marked seen by hand again.
    unmarked: HashSet<String>,
    last_tick: Option<Instant>,
    /// The element the review is on: the shown file's.
    current: Option<String>,
    /// Go to the next unseen element once loaded (after switching compare).
    pending_unseen: bool,
    reveal: Option<Reveal>,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    /// Reading `loading`'s files.
    _files: Option<Task<()>>,
    _refresh: Option<Task<()>>,
    _changes: Option<Task<()>>,
    _tick: Option<Task<()>>,
    _request: Option<Task<()>>,
    _edit: Option<Task<()>>,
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
        let shown = Rc::new(RefCell::new(Shown::default()));
        let overlay = Rc::new(SkeletonOverlay::new(cx.weak_entity()));
        let view = {
            let source = Rc::new(SkeletonDiffSource::new(shown.clone()));
            let overlay = overlay.clone();
            cx.new(|cx| {
                let mut view = DiffView::new(source, None, window, cx);
                view.add_overlay(overlay, cx);
                view.set_external_viewed(HashSet::new(), cx);
                // The review's header has the diff's (#1170).
                view.set_own_header(false, cx);
                // Unified, so a decision's card has the code's width.
                view.set_mode(DiffMode::Unified, cx);
                view
            })
        };
        subscriptions.push(
            cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                this.view_event(event, window, cx)
            }),
        );
        // The overlay draws from the review: the diff redraws with it.
        subscriptions.push(cx.observe_self(|this, cx| {
            this.view.update(cx, |_, cx| cx.notify());
        }));
        // The header shows the diff's place, layout and counts (#1170): it
        // redraws when they change, and only then, as the diff redraws with
        // the review.
        subscriptions.push(cx.observe(&view, |this, view, cx| {
            let key = header_key(view.read(cx), cx);
            if this.header_key != key {
                this.header_key = key;
                cx.notify();
            }
        }));
        let mut this = Self {
            id,
            skeleton: None,
            previous: None,
            files: Rc::default(),
            compare: Compare::WorkingTree,
            loading: None,
            shown,
            view,
            overlay,
            probes: HashMap::new(),
            comments: Vec::new(),
            next_comment: 1,
            composer: None,
            open_decision: None,
            show_first_decision: true,
            own_words: None,
            asked: None,
            note: None,
            edit: None,
            edit_seq: 0,
            error: None,
            notice: None,
            busy: None,
            side_scroll: ScrollHandle::new(),
            header_key: HeaderKey::default(),
            side_fold: SharedCollapse::default(),
            side_width: PanelSize::load(&SIDE_WIDTH, window, cx),
            seen_time: HashMap::new(),
            reported: HashSet::new(),
            unmarked: HashSet::new(),
            last_tick: None,
            current: None,
            pending_unseen: false,
            reveal: None,
            focus: cx.focus_handle(),
            _load: None,
            _files: None,
            _refresh: None,
            _changes: None,
            _tick: None,
            _request: None,
            _edit: None,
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

    #[cfg(test)]
    pub fn files(&self) -> &[SkeletonFile] {
        &self.files
    }

    #[cfg(test)]
    /// The diff the code shows in.
    pub fn view(&self) -> &Entity<DiffView> {
        &self.view
    }

    #[cfg(test)]
    pub fn compare(&self) -> Compare {
        self.compare
    }

    pub fn comments(&self) -> &[PendingComment] {
        &self.comments
    }

    pub fn shown_decision(&self) -> Option<&str> {
        self.open_decision.as_deref()
    }

    #[cfg(test)]
    pub fn own_words(&self) -> Option<&Entity<PromptInput>> {
        self.own_words.as_ref()
    }

    #[cfg(test)]
    pub fn composer_input(&self) -> Option<&Entity<PromptInput>> {
        self.composer.as_ref().map(|c| &c.input)
    }

    /// Where the comment field is, while it is open.
    pub fn composer_at(&self) -> Option<&CommentAt> {
        self.composer.as_ref().map(|c| &c.at)
    }

    #[cfg(test)]
    pub fn note_input(&self) -> Option<&Entity<PromptInput>> {
        self.note.as_ref()
    }

    #[cfg(test)]
    /// The code editor, while a file's proposed text is being edited.
    pub fn stub_editor(&self) -> Option<&Entity<CodeEditor>> {
        self.edit.as_ref().map(|e| &e.editor)
    }

    /// Whether element `id` has the user's edit.
    pub fn is_edited(&self, id: &str) -> bool {
        self.skeleton
            .as_ref()
            .is_some_and(|s| s.review.edited.iter().any(|e| e == id))
    }

    #[cfg(test)]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    #[cfg(test)]
    pub fn busy(&self) -> Option<Busy> {
        self.busy
    }

    /// The element the review is on (the shown file's).
    #[cfg(test)]
    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    /// What each element needs on screen to be seen.
    #[cfg(test)]
    pub fn probes(&self) -> &HashMap<String, Vec<Probe>> {
        &self.probes
    }

    /// Whether element `id` counts as seen here.
    pub fn is_seen(&self, id: &str) -> bool {
        !self.unmarked.contains(id)
            && (self.reported.contains(id)
                || self
                    .skeleton
                    .as_ref()
                    .is_some_and(|s| super::is_seen(s, id)))
    }

    /// What is missing before Approve, as the daemon would count it with
    /// this tab's reports.
    pub fn gaps(&self) -> ReviewGaps {
        let Some(s) = &self.skeleton else {
            return ReviewGaps::default();
        };
        let mut gaps = s.review_gaps();
        gaps.unseen = s
            .elements
            .iter()
            .map(|e| e.id.clone())
            .filter(|id| !self.is_seen(id))
            .collect();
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
        if model::is_text_form(s) {
            return Some("Written as text by an older Coqo: send it back for code".to_owned());
        }
        model::reason(s, &self.gaps())
    }

    /// The header's subtitle: the revision, who proposed it and where it
    /// stands. The counts are in the overview.
    fn subtitle(&self, cx: &App) -> String {
        let Some(s) = &self.skeleton else {
            return String::new();
        };
        let agent = super::agent_name(s);
        let who = if s.revision > 1 {
            format!("{agent}'s answer to your review of r{}", s.revision - 1)
        } else {
            let chat = crate::chat::list::ChatList::global(cx)
                .and_then(|l| l.read(cx).info(&s.created_by.session)?.title.clone());
            match chat {
                Some(chat) => format!("proposed by {agent} in \"{chat}\""),
                None => format!("proposed by {agent}"),
            }
        };
        let state = match s.state {
            SkeletonState::Proposed => "nothing is written until you approve",
            SkeletonState::Approved => "approved",
            SkeletonState::ChangesRequested => "sent back",
            SkeletonState::Superseded => "superseded by a newer revision",
            SkeletonState::Abandoned => "abandoned",
        };
        format!("r{} · {who} · {state}", s.revision)
    }

    /// The counts of the overview: "3 files · +40 −3 · 2 decisions" (and an
    /// older revision's elements and steps).
    pub fn overview_counts(&self) -> String {
        let Some(s) = &self.skeleton else {
            return String::new();
        };
        let mut parts = vec![super::count(self.files.len(), "file", "files")];
        if s.elements.len() != self.files.len() {
            parts.push(super::count(s.elements.len(), "element", "elements"));
        }
        let (adds, dels) = self.files.iter().fold((0, 0), |(a, d), f| {
            (a + f.diff.additions, d + f.diff.deletions)
        });
        parts.push(format!("+{adds} −{dels}"));
        let steps = super::step_count(s);
        if steps > 0 {
            parts.push(super::count(steps, "step", "steps"));
        }
        parts.push(super::count(s.decisions.len(), "decision", "decisions"));
        parts.join(" · ")
    }

    /// The footer's reason beside Approve, as shown.
    #[cfg(test)]
    pub fn reason_text(&self) -> String {
        self.approve_blocked()
            .unwrap_or_else(|| "Every decision answered and every file seen".to_owned())
    }

    /// The footer's changes so far: "1 comment · 2 files edited", or "no
    /// changes yet".
    pub fn changes_text(&self) -> String {
        let comments = self.comments.len();
        let edited = self.skeleton.as_ref().map_or(0, |s| s.review.edited.len());
        let mut parts = Vec::new();
        if comments > 0 {
            parts.push(super::count(comments, "comment", "comments"));
        }
        if edited > 0 {
            parts.push(super::count(edited, "file edited", "files edited"));
        }
        if parts.is_empty() {
            "no changes yet".to_owned()
        } else {
            parts.join(" · ")
        }
    }

    /// What Send back sends besides the answers: "2 comments, 1 edited
    /// file".
    fn sent_back_text(&self) -> String {
        let comments = self.comments.len();
        let edited = self.skeleton.as_ref().map_or(0, |s| s.review.edited.len());
        let mut parts = vec![super::count(comments, "comment", "comments")];
        if edited > 0 {
            parts.push(super::count(edited, "edited file", "edited files"));
        }
        parts.join(", ")
    }

    /// The size banner's headline, when it shows.
    pub fn size_text(&self) -> Option<String> {
        let s = self.skeleton.as_ref()?;
        if !self.suggests_split() || !s.state.is_open() {
            return None;
        }
        let (lines, files) = model::size(&self.files);
        Some(format!(
            "A large skeleton: {} · {lines} changed lines",
            super::count(files, "file", "files"),
        ))
    }

    /// How the review names element `e`: a file by the first declaration
    /// it adds or changes (removes, for a removed file), else as
    /// [`element_label`](super::element_label) does.
    pub fn label(&self, e: &skm::Element) -> (String, &'static str) {
        let fallback = super::element_label(e);
        let Some(shape) = &e.shape else {
            return fallback;
        };
        let Some(f) = self.files.iter().find(|f| f.path == shape.path) else {
            return fallback;
        };
        let changed = |kind: coqo_protocol::methods::git::LineKind| {
            f.lines()
                .iter()
                .filter(|l| l.kind == kind)
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        };
        use coqo_protocol::methods::git::LineKind;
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

    /// The ids of the elements of the file at `path`.
    pub fn elements_at(&self, path: &str) -> Vec<String> {
        let Some(s) = &self.skeleton else {
            return Vec::new();
        };
        self.files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.elements().map(|ix| s.elements[ix].id.clone()).collect())
            .unwrap_or_default()
    }

    /// The file of element `id`.
    fn file_of(&self, id: &str) -> Option<&SkeletonFile> {
        let s = self.skeleton.as_ref()?;
        let ix = s.elements.iter().position(|e| e.id == id)?;
        self.files.get(model::file_of(&self.files, ix)?)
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
                        .latest()
                        .is_some_and(|l| l.skeleton.revision == change.summary.revision);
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
    /// the files.
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: self.id.clone(),
            revision: None,
        });
        let id = self.id.clone();
        let seq = self.edit_seq;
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
            this.update_in(cx, |this, window, cx| {
                let same = this
                    .latest()
                    .is_some_and(|l| l.skeleton.revision == s.revision);
                // An edit since: its own result is newer.
                if !(same && this.edit_seq != seq) {
                    this.loaded(s, previous, window, cx)
                }
            })
            .ok();
        }));
    }

    /// `skeletons/get` again for the review state only (answers, seen).
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let Some(revision) = self.latest().map(|l| l.skeleton.revision) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: self.id.clone(),
            revision: Some(revision),
        });
        let seq = self.edit_seq;
        self._refresh = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(s) = get.await {
                this.update_in(cx, |this, window, cx| {
                    let Some(latest) = this.latest() else {
                        return;
                    };
                    if latest.skeleton.revision != s.revision || this.edit_seq != seq {
                        return;
                    }
                    // Edited elsewhere: the proposed texts are new.
                    let reload = latest.skeleton.elements != s.elements;
                    let skeleton = Rc::new(s);
                    if reload {
                        this.load_files(Loading { skeleton, ..latest }, window, cx);
                    } else if let Some(loading) = &mut this.loading {
                        // The same files: this review state (answers,
                        // seen) shows with them once they are read.
                        loading.skeleton = skeleton;
                    } else {
                        this.skeleton = Some(skeleton.clone());
                        this.shown.borrow_mut().skeleton = Some(skeleton);
                        this.sync_viewed(cx);
                        cx.notify();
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
        let compare = match self.latest() {
            Some(l) if l.skeleton.revision == s.revision => l.compare,
            _ if s.revision > 1 && previous.is_some() => Compare::Previous,
            _ => Compare::WorkingTree,
        };
        self.error = None;
        self.follow_questions(&s.workspace, cx);
        let next = Loading {
            skeleton: Rc::new(s),
            previous: previous.map(Rc::new),
            compare,
        };
        self.load_files(next, window, cx);
        cx.notify();
    }

    /// The newest revision known: the one loading, else the one shown.
    fn latest(&self) -> Option<Loading> {
        self.loading.clone().or_else(|| {
            Some(Loading {
                skeleton: self.skeleton.clone()?,
                previous: self.previous.clone(),
                compare: self.compare,
            })
        })
    }

    /// Read `next`'s files, then show `next` with them.
    fn load_files(&mut self, next: Loading, window: &mut Window, cx: &mut Context<Self>) {
        let load = read_files(
            next.skeleton.clone(),
            next.previous.clone(),
            next.compare,
            cx,
        );
        self.loading = Some(next);
        self._files = Some(cx.spawn_in(window, async move |this, cx| {
            let files = load.await;
            this.update_in(cx, |this, window, cx| {
                let Some(next) = this.loading.take() else {
                    return;
                };
                match files {
                    Ok(files) => this.show(next, files, window, cx),
                    // Nothing shown yet: the error is. Else the revision
                    // shown stays, with the error as a notice.
                    Err(e) if this.skeleton.is_none() => this.error = Some(e),
                    Err(e) => this.notice = Some(e),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Show `next` with its files, and hand them to the diff.
    fn show(
        &mut self,
        next: Loading,
        files: Vec<SkeletonFile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_revision = self
            .skeleton
            .as_ref()
            .is_none_or(|old| old.revision != next.skeleton.revision);
        if new_revision {
            // The comments went back with the revision before.
            self.comments.clear();
            self.composer = None;
            self.open_decision = None;
            self.show_first_decision = true;
            self.own_words = None;
            self.note = None;
            self.notice = None;
            self.edit = None;
            self.seen_time.clear();
            self.reported.clear();
            self.unmarked.clear();
            self.current = None;
        }
        self.skeleton = Some(next.skeleton.clone());
        self.previous = next.previous.clone();
        self.compare = next.compare;
        self.files = Rc::new(files);
        self.probes = model::probes(&next.skeleton, &self.files, self.compare);
        *self.shown.borrow_mut() = Shown {
            skeleton: Some(next.skeleton.clone()),
            previous: next.previous,
            compare: next.compare,
            files: self.files.clone(),
        };
        self.overlay.set_open(next.skeleton.state.is_open());
        self.view.update(cx, |v, cx| v.refresh(cx));
        self.sync_viewed(cx);
        if self.current.is_none() {
            self.current = self
                .files
                .first()
                .and_then(|f| f.elements().next())
                .map(|ix| next.skeleton.elements[ix].id.clone());
        }
        self.show_first_decision(window, cx);
        if self.pending_unseen {
            self.pending_unseen = false;
            self.next_unseen(window, cx);
        }
        cx.notify();
    }

    /// Compare a later revision with the one before, or with the working
    /// tree.
    pub fn set_compare(&mut self, compare: Compare, window: &mut Window, cx: &mut Context<Self>) {
        let Some(latest) = self.latest() else {
            return;
        };
        if latest.compare == compare || (compare == Compare::Previous && latest.previous.is_none())
        {
            return;
        }
        self.load_files(Loading { compare, ..latest }, window, cx);
        cx.notify();
    }

    // ---- the diff -----------------------------------------------------------

    fn view_event(&mut self, event: &DiffViewEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            DiffViewEvent::FileSelected(path) => {
                if let Some(first) = self.elements_at(path).into_iter().next() {
                    self.current = Some(first);
                }
                cx.notify();
            }
            DiffViewEvent::ViewedSet { path, viewed } => {
                for id in self.elements_at(path) {
                    self.set_seen(&id, *viewed, cx);
                }
                // A tick that did not take (a closed revision) goes back.
                self.sync_viewed(cx);
            }
            DiffViewEvent::Loaded => {
                self.apply_reveal(window, cx);
                self.sync_viewed(cx);
            }
            DiffViewEvent::SelectionChanged(_) | DiffViewEvent::ViewedChanged => {}
        }
    }

    /// Hand the seen marks to the diff: a file is seen once every element
    /// of it is.
    fn sync_viewed(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let seen: HashSet<String> = self
            .files
            .iter()
            .filter(|f| {
                let mut elements = f.elements().peekable();
                elements.peek().is_some() && elements.all(|ix| self.is_seen(&s.elements[ix].id))
            })
            .map(|f| f.path.clone())
            .collect();
        self.view
            .update(cx, |v, cx| v.set_external_viewed(seen, cx));
    }

    /// Whether the diff shows the files handed to it, for `path`.
    fn view_has(&self, path: &str, cx: &App) -> bool {
        let Some(f) = self.files.iter().find(|f| f.path == path) else {
            return false;
        };
        self.view.read(cx).file_diff(path) == Some(&f.diff)
    }

    /// Go to `to` once the diff shows the current files (at once if it
    /// does).
    fn reveal(&mut self, to: Reveal, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal = Some(to);
        self.apply_reveal(window, cx);
    }

    fn apply_reveal(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = self.reveal.clone() else {
            return;
        };
        if !self.view_has(to.path(), cx) {
            // A file the view defers loads when asked.
            let path = to.path().to_owned();
            if self.files.iter().any(|f| f.path == path) {
                self.view.update(cx, |v, cx| {
                    if v.file_diff(&path).is_none() && !v.is_requested(&path) {
                        v.load_file(&path, cx)
                    }
                });
            }
            return;
        }
        self.reveal = None;
        let to = match to {
            Reveal::Line(at) => Reveal::Line(self.with_context(at)),
            to => to,
        };
        self.view.update(cx, |v, cx| match &to {
            Reveal::Line(at) => v.scroll_to(at, cx),
            Reveal::File(path) => {
                v.select_file(path, cx);
                v.viewer().scroll_to_file(path, cx);
            }
        });
        cx.notify();
    }

    /// The line to scroll to the top to show `at`: a little above it, so
    /// the lines before it (a removed line over its replacement) show too.
    fn with_context(&self, at: LineRef) -> LineRef {
        let Some(f) = self.files.iter().find(|f| f.path == at.path.as_ref()) else {
            return at;
        };
        let lines = f.lines();
        let hit = |l: &coqo_protocol::methods::git::DiffLine| match at.side {
            Side::New => l.new_line == Some(at.line),
            Side::Old => l.old_line == Some(at.line),
        };
        let Some(ix) = lines.iter().position(hit) else {
            return at;
        };
        let l = &lines[ix.saturating_sub(REVEAL_CONTEXT)];
        match (l.new_line, l.old_line) {
            (Some(n), _) => LineRef::new(at.path.clone(), Side::New, n),
            (None, Some(o)) => LineRef::new(at.path.clone(), Side::Old, o),
            (None, None) => at,
        }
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
        for key in self.visible_probes(cx) {
            *self.seen_time.entry(key).or_default() += step;
        }
        self.check_seen(cx);
    }

    /// The probe keys of what is on screen now: the shown file's header, and
    /// its lines in view. Nothing while a file is being edited, or before
    /// the diff shows the current files.
    pub fn visible_probes(&self, cx: &App) -> Vec<String> {
        if self.edit.is_some() {
            return Vec::new();
        }
        let view = self.view.read(cx);
        let Some(path) = view.selected_file() else {
            return Vec::new();
        };
        if !self.view_has(path, cx) {
            return Vec::new();
        }
        let mut out = vec![model::header_key(self.compare, path)];
        out.extend(
            view.visible_lines(cx)
                .iter()
                .filter(|l| l.path.as_ref() == path)
                .map(|l| model::line_key(self.compare, l)),
        );
        out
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
            .filter(|id| !self.is_seen(id) && !self.unmarked.contains(id))
            .filter(|id| {
                self.probes.get(id).is_some_and(|probes| {
                    !probes.is_empty()
                        && probes
                            .iter()
                            .all(|p| self.seen_time.get(&p.key).is_some_and(|t| *t >= SEEN_AFTER))
                })
            })
            .collect();
        if newly.is_empty() {
            return;
        }
        self.reported.extend(newly.iter().cloned());
        self.sync_viewed(cx);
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
                    this.sync_viewed(cx);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Count what a comment at `at` is on as seen: the user commented there.
    fn touch(&mut self, at: &CommentAt, cx: &mut Context<Self>) {
        let keys: Vec<String> = match at.lines {
            Some((a, b)) => (a..=b)
                .map(|n| {
                    model::line_key(self.compare, &LineRef::new(at.path.clone(), Side::New, n))
                })
                .collect(),
            None => vec![model::header_key(self.compare, &at.path)],
        };
        for key in keys {
            self.seen_time.insert(key, SEEN_AFTER);
        }
        self.check_seen(cx);
    }

    /// Mark element `id` seen, or not seen yet, as the user's choice: the
    /// tick and **Next unseen** on the element it leaves.
    fn set_seen(&mut self, id: &str, seen: bool, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        if !s.state.is_open() || !s.elements.iter().any(|e| e.id == id) || self.is_seen(id) == seen
        {
            return;
        }
        let id = id.to_owned();
        if seen {
            self.unmarked.remove(&id);
            self.reported.insert(id.clone());
        } else {
            self.unmarked.insert(id.clone());
            self.reported.remove(&id);
            // Its lines count again from nothing, so Next unseen goes there.
            if let Some(probes) = self.probes.get(&id) {
                for p in probes {
                    self.seen_time.remove(&p.key);
                }
            }
        }
        self.sync_viewed(cx);
        cx.notify();
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let params = MarkSeenParams {
            id: s.id.clone(),
            revision: s.revision,
            elements: vec![id.clone()],
        };
        let (mark, unmark) = if seen {
            (Some(daemon.read(cx).request::<skm::MarkSeen>(params)), None)
        } else {
            (
                None,
                Some(daemon.read(cx).request::<skm::UnmarkSeen>(params)),
            )
        };
        cx.spawn(async move |this, cx| {
            let result = match (mark, unmark) {
                (Some(r), _) => r.await,
                (_, Some(r)) => r.await,
                (None, None) => return,
            };
            if let Err(e) = result {
                this.update(cx, |this, cx| {
                    // Back as it was.
                    if seen {
                        this.reported.remove(&id);
                    } else {
                        this.unmarked.remove(&id);
                    }
                    this.notice = Some(message(e));
                    this.sync_viewed(cx);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Mark the current element seen (the user is done with it) and go to
    /// the next element not yet seen, after it in the files' order and
    /// around to the first (#752): its first changed line still to be seen.
    /// Repeated, it walks through every unseen element and marks each seen
    /// as it leaves it. When this compare mode has none, the other one is
    /// tried.
    pub fn next_unseen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        if let Some(cur) = self.current.clone() {
            self.set_seen(&cur, true, cx);
        }
        let order: Vec<usize> = self.files.iter().flat_map(|f| f.elements()).collect();
        let at = self
            .current
            .as_ref()
            .and_then(|id| order.iter().position(|&ix| &s.elements[ix].id == id));
        let n = order.len();
        let next = (1..=n)
            .map(|k| order[(at.unwrap_or(n - 1) + k) % n])
            .find(|&ix| !self.is_seen(&s.elements[ix].id));
        match next {
            Some(ix) => {
                let id = s.elements[ix].id.clone();
                let to = self
                    .probes
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .find(|p| {
                        p.line.is_some()
                            && self.seen_time.get(&p.key).is_none_or(|t| *t < SEEN_AFTER)
                    })
                    .and_then(|p| p.line.clone())
                    .map(Reveal::Line)
                    .or_else(|| self.file_of(&id).map(|f| Reveal::File(f.path.clone())));
                self.current = Some(id);
                if let Some(to) = to {
                    self.reveal(to, window, cx);
                }
                cx.notify();
            }
            None if self.compare == Compare::Previous && !self.gaps().unseen.is_empty() => {
                self.pending_unseen = true;
                self.set_compare(Compare::WorkingTree, window, cx);
            }
            None => {}
        }
    }

    // ---- decisions ------------------------------------------------------------

    /// Where decision `id`'s card goes: (path, new-side line), the line
    /// `None` under the file's header.
    pub fn decision_place(&self, id: &str) -> Option<(String, Option<u32>)> {
        let s = self.skeleton.as_ref()?;
        let d = s.decisions.iter().find(|d| d.id == id)?;
        model::decision_place(s, d, &self.files)
    }

    /// Open decision `id`'s card at its line, and show it.
    pub fn open_decision(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let Some(d) = s.decisions.iter().find(|d| d.id == id) else {
            return;
        };
        self.finish_decision(false, window, cx);
        let text = d
            .answer
            .as_ref()
            .and_then(|a| a.option.is_none().then(|| a.text.clone()).flatten())
            .unwrap_or_default();
        let input = cx.new(|cx| {
            let mut input = PromptInput::new(
                "e.g. B, and log a warning when it happens",
                1,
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
        if let Some((path, line)) = self.decision_place(id) {
            let to = match line {
                Some(n) => Reveal::Line(LineRef::new(path, Side::New, n)),
                None => Reveal::File(path),
            };
            self.reveal(to, window, cx);
        }
        cx.notify();
    }

    /// **Done**: the words typed answer the decision; close the card and
    /// go on to the next decision still open.
    pub fn close_decision(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_decision(true, window, cx);
    }

    /// Close the open decision's card, the words typed answering it; with
    /// `go_on`, open the next one still unanswered once this one is.
    fn finish_decision(&mut self, go_on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(input)) = (self.open_decision.take(), self.own_words.take()) else {
            return;
        };
        let text = input.read(cx).text(cx).trim().to_owned();
        let decision = self
            .skeleton
            .as_ref()
            .and_then(|s| s.decisions.iter().find(|d| d.id == id));
        let current = decision
            .and_then(|d| d.answer.as_ref())
            .filter(|a| a.option.is_none())
            .and_then(|a| a.text.clone())
            .unwrap_or_default();
        let answered = !text.is_empty() || decision.is_some_and(|d| d.answer.is_some());
        if !text.is_empty() && text != current {
            self.answer(&id, None, Some(text), window, cx);
        }
        self.focus_tab_later(cx);
        cx.notify();
        // Answered: on to the next question still open (#561).
        if go_on
            && answered
            && let Some(next) = self.next_unanswered(Some(&id))
        {
            self.open_decision(&next, window, cx);
        }
    }

    /// The first decision not answered yet, after `after` (wrapping), and
    /// never `after` itself.
    fn next_unanswered(&self, after: Option<&str>) -> Option<String> {
        let s = self.skeleton.as_ref()?;
        let start = after
            .and_then(|a| s.decisions.iter().position(|d| d.id == a))
            .map_or(0, |k| k + 1);
        let n = s.decisions.len();
        (0..n)
            .map(|k| &s.decisions[(start + k) % n])
            .find(|d| d.answer.is_none() && Some(d.id.as_str()) != after)
            .map(|d| d.id.clone())
    }

    /// Once a revision's files are in, show its first unanswered decision,
    /// as board 9 opens with it: the agent's questions are where the user
    /// reads, not behind a click (#561).
    fn show_first_decision(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.show_first_decision) || self.open_decision.is_some() {
            return;
        }
        let open = self.skeleton.as_ref().is_some_and(|s| s.state.is_open());
        if open && let Some(first) = self.next_unanswered(None) {
            self.open_decision(&first, window, cx);
        }
    }

    /// Answer decision `id` with an option or the user's own words.
    pub fn answer(
        &mut self,
        id: &str,
        option: Option<String>,
        text: Option<String>,
        window: &mut Window,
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
        cx.spawn_in(window, async move |this, cx| {
            let result = answer.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(_) => this.refresh(window, cx),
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
        self.answer(&id, Some(option), None, window, cx);
    }

    /// **Clear answer**: the open decision has no answer again.
    pub fn clear_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.open_decision.clone() else {
            return;
        };
        if let Some(input) = &self.own_words {
            input.update(cx, |i, cx| i.set_text("", window, cx));
        }
        self.answer(&id, None, None, window, cx);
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

    /// The diff's "+" on lines: a comment on them. Lines of the proposed
    /// text (the new side) take one; old lines alone comment on the file.
    pub fn comment_on(&mut self, range: &LineRange, window: &mut Window, cx: &mut Context<Self>) {
        if !self.skeleton.as_ref().is_some_and(|s| s.state.is_open()) {
            return;
        }
        let news: Vec<u32> = [range.start, range.end]
            .iter()
            .filter(|(side, _)| *side == Side::New)
            .map(|(_, n)| *n)
            .collect();
        let lines = match news.as_slice() {
            [a, b] => Some(((*a).min(*b), (*a).max(*b))),
            [a] => Some((*a, *a)),
            _ => None,
        };
        let at = CommentAt {
            path: range.path.to_string(),
            lines,
        };
        self.open_composer(at, None, window, cx);
    }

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
        let agent = self
            .skeleton
            .as_deref()
            .map_or("the agent", super::agent_name);
        let input = cx.new(|cx| {
            let mut input =
                PromptInput::new(format!("Leave a comment for {agent}"), 2, 8, window, cx);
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
        let to = match at.lines {
            Some((_, end)) => Reveal::Line(LineRef::new(at.path.clone(), Side::New, end)),
            None => Reveal::File(at.path.clone()),
        };
        self.composer = Some(Composer {
            at,
            input,
            editing,
            _events: events,
        });
        self.reveal(to, window, cx);
        cx.notify();
    }

    pub fn close_composer(&mut self, cx: &mut Context<Self>) {
        self.composer = None;
        self.focus_tab_later(cx);
        cx.notify();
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
        self.touch(&composer.at, cx);
        self.focus_tab_later(cx);
        cx.notify();
    }

    pub fn discard_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        self.comments.retain(|c| c.id != id);
        cx.notify();
    }

    /// The pending comments as `skeletons/sendBack` takes them.
    pub fn outgoing_comments(&self) -> Vec<SkeletonComment> {
        self.comments
            .iter()
            .map(|c| SkeletonComment {
                element: self.elements_at(&c.at.path).into_iter().next(),
                step: None,
                lines: c.at.lines.map(|(a, b)| ProtocolLines {
                    start: a.saturating_sub(1),
                    end: b.saturating_sub(1),
                }),
                text: c.text.clone(),
            })
            .collect()
    }

    // ---- editing ----------------------------------------------------------------

    /// Whether the user can edit now: the revision is under review and
    /// nothing is being approved or sent back.
    pub fn can_edit(&self) -> bool {
        self.busy.is_none()
            && self
                .skeleton
                .as_ref()
                .is_some_and(|s| s.state == SkeletonState::Proposed)
    }

    /// Send the user's edit of one element (`None`: drop it). The review
    /// re-renders from the revision the daemon returns, the draft applied
    /// (and the element seen).
    fn send_edit(
        &mut self,
        element: &str,
        stub: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        if !self.can_edit() {
            return;
        }
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon.read(cx).request::<skm::Edit>(EditSkeletonParams {
            id: s.id.clone(),
            revision: s.revision,
            element: element.to_owned(),
            stub,
            steps: None,
        });
        self.edit_seq += 1;
        self.notice = None;
        self.current = Some(element.to_owned());
        let element = element.to_owned();
        self._edit = Some(cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(s) => {
                        let Some(latest) =
                            this.latest().filter(|l| l.skeleton.revision == s.revision)
                        else {
                            return;
                        };
                        this.edit_seq += 1;
                        if this.edit.as_ref().is_some_and(|e| e.element == element) {
                            this.edit = None;
                            this.focus_tab_later(cx);
                        }
                        let skeleton = Rc::new(s);
                        this.load_files(Loading { skeleton, ..latest }, window, cx);
                    }
                    Err(e) => this.notice = Some(message(e)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// **Revert to proposal**: drop the user's edit of element `id`.
    pub fn revert(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit.as_ref().is_some_and(|e| e.element == id) {
            self.edit = None;
        }
        self.send_edit(id, None, window, cx);
    }

    /// The proposed text of element `id` as the review has it (the draft
    /// applied): its new side.
    pub fn stub_text(&self, id: &str) -> Option<String> {
        let s = self.skeleton.as_ref()?;
        let ix = s.elements.iter().position(|e| e.id == id)?;
        let shape = s.elements[ix].shape.as_ref()?;
        if shape.change == skm::ShapeChange::Remove {
            return None;
        }
        if let Some(stub) = &shape.stub {
            return Some(stub.clone());
        }
        // A move without its own text: the file it moves.
        let f = self.files.iter().find(|f| f.shape == Some(ix))?;
        Some(
            f.lines()
                .iter()
                .filter(|l| l.new_line.is_some())
                .map(|l| {
                    if l.newline {
                        format!("{}\n", l.text)
                    } else {
                        l.text.clone()
                    }
                })
                .collect(),
        )
    }

    /// **Edit**: element `id`'s proposed text, whole, in a code editor in
    /// place of the diff.
    pub fn start_stub_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit() {
            return;
        }
        let Some(path) = self.file_of(id).map(|f| f.path.clone()) else {
            return;
        };
        let Some(text) = self.stub_text(id) else {
            return;
        };
        let language = coqo_ui::editor::language_for_path(&path);
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(text, window, cx);
            editor.set_language(language, cx);
            editor
        });
        editor.update(cx, |e, cx| e.focus(window, cx));
        self.edit = Some(CodeEdit {
            element: id.to_owned(),
            path,
            editor,
        });
        self.current = Some(id.to_owned());
        cx.notify();
    }

    /// **Cancel**: close the editor; nothing changes.
    pub fn cancel_stub_edit(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        self.focus_tab_later(cx);
        cx.notify();
    }

    /// **Save**: the editor's text is the element's draft. The proposal's own
    /// text drops the edit (the daemon compares).
    pub fn save_stub_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.edit else {
            return;
        };
        let text = edit.editor.read(cx).text(cx);
        let element = edit.element.clone();
        if self.stub_text(&element).as_deref() == Some(text.as_str()) {
            self.cancel_stub_edit(cx);
            return;
        }
        self.send_edit(&element, Some(text), window, cx);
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
                        this.refresh(window, cx);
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
        let agent = self
            .skeleton
            .as_deref()
            .map_or("the agent", super::agent_name);
        let input = cx.new(|cx| {
            let mut input = PromptInput::new(
                format!("Anything else {agent} should change (optional)"),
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

    /// Show `s` in place of the revision shown, with the same files: what a
    /// revision stored before ADR 0054 looks like, which the daemon can no
    /// longer be made to store.
    #[cfg(test)]
    pub(crate) fn replace_skeleton(&mut self, s: Skeleton, cx: &mut Context<Self>) {
        self.skeleton = Some(Rc::new(s));
        cx.notify();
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
        "Nothing was written, and the skeleton is still under review: {which}. If a file changed since the proposal, send it back so the code is redone against it."
    )
}

fn message(err: DaemonError) -> String {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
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

/// A small flat button: a hairline, `text_muted`.
fn flat_button(cx: &App) -> coqo_ui::gpui::Div {
    let t = cx.tokens();
    let p = &t.palette;
    div()
        .flex()
        .items_center()
        .h(t.metrics.control_height_sm)
        .px(px(8.))
        .rounded(px(7.))
        .border_1()
        .border_color(p.border.hsla())
        .text_size(px(12.))
        .text_color(p.text_muted.hsla())
        .cursor_pointer()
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

impl SkeletonReview {
    fn render_header(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let agent = super::agent_name(s);
        let facts = self.subtitle(cx);
        let questions = self.render_questions_count(cx);
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let segment = |id: &'static str, label: String, which: Compare, cx: &mut Context<Self>| {
            let base = div()
                .flex()
                .items_center()
                .h(m.control_height_sm)
                .px(px(10.))
                .rounded(px(7.))
                .text_size(px(12.))
                .whitespace_nowrap()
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
                .px(px(8.))
                .py(px(2.))
                .rounded(px(7.))
                .bg(p.surface.hsla())
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .child(format!("{who} in plan mode · read-only"))
        });
        let compare = (s.revision > 1 && self.previous.is_some()).then(|| {
            let r = s.revision;
            div()
                .id("skeleton-compare")
                .test_support()
                .flex()
                .p(px(2.))
                .gap(px(2.))
                .rounded(px(9.))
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
        // One header row (#1170): the diff's own header is folded into it,
        // with its counts, file stepper and layout toggle.
        let (files, adds, dels, versions) = {
            let v = self.view.read(cx);
            let (n, adds, dels) = v.totals();
            let source = v.source();
            (
                n,
                adds,
                dels,
                format!("{} vs {}", source.head_label(), source.base_label()),
            )
        };
        let stepper = crate::diff::stepper(&self.view, cx);
        let toggle = crate::diff::mode_toggle(&self.view, cx);
        let full_facts: SharedString = facts.clone().into();
        div()
            .id("skeleton-header")
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .min_h(m.header_height)
            .px(px(12.))
            .py(px(4.))
            .mb(px(8.))
            .border_b_1()
            .border_color(p.border.hsla())
            .child(
                div()
                    .flex_1()
                    .min_w(px(240.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("skeleton-title")
                            .test_support()
                            .flex_none()
                            .max_w(px(360.))
                            .truncate()
                            .text_size(m.text_md)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Skeleton review · {}", s.title)),
                    )
                    .child(
                        div()
                            .id("skeleton-facts")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .truncate()
                            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(full_facts.clone(), cx))
                            .child(facts),
                    ),
            )
            .child(
                div()
                    .id("skeleton-diff-summary")
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .text_size(m.text_xs)
                    .text_color(p.text_muted.hsla())
                    .tooltip(move |_, cx| coqo_ui::widgets::tooltip(versions.clone(), cx))
                    .child(super::count(files, "file", "files"))
                    .child(div().text_color(p.green.hsla()).child(format!("+{adds}")))
                    .child(div().text_color(p.rose.hsla()).child(format!("−{dels}"))),
            )
            .child(stepper)
            .child(toggle)
            .children(plan)
            .children(questions)
            .children(compare)
            .text_size(m.text_md)
            .into_any_element()
    }

    fn render_banners(&self, s: &Skeleton, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = cx.tokens().palette.clone();
        let mut out = Vec::new();
        let banner = |id: &'static str, color: coqo_ui::Rgb| {
            div()
                .id(id)
                .test_support()
                .mx(px(12.))
                .mb(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(12.))
                .bg(color.alpha(0.08))
                .border_1()
                .border_color(color.alpha(0.3))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .text_size(px(12.5))
        };
        if model::is_text_form(s) && s.state.is_open() {
            out.push(
                banner("skeleton-text-form", p.sand)
                    .child(icon(Icon::CircleAlert, px(14.), p.sand.hsla()))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(240.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.sand.hsla())
                                    .child("Written as text by an older Coqo"),
                            )
                            .child(div().text_color(p.text_muted.hsla()).child(format!(
                                "It can't be approved. Send it back, and {} proposes it as code.",
                                super::agent_name(s)
                            ))),
                    )
                    .into_any_element(),
            );
        }
        if let Some(headline) = self.size_text() {
            out.push(
                banner("skeleton-size", p.sand)
                    .child(icon(Icon::CircleAlert, px(14.), p.sand.hsla()))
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
                            .flex()
                            .items_center()
                            .h(cx.tokens().metrics.control_height)
                            .px(px(12.))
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
                    .mb(px(8.))
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(9.))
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

    // ---- the side panel ---------------------------------------------------------

    /// Beside the code: the intent, the decisions, the agent's open
    /// questions, and an older revision's steps.
    /// Fold or unfold the side panel, as the user asked.
    /// The side panel's width on screen, for tests.
    #[cfg(test)]
    pub fn side_width(&self) -> Pixels {
        self.side_width.get()
    }

    fn set_side_folded(&mut self, folded: bool, cx: &mut Context<Self>) {
        let mut c = self.side_fold.get();
        c.set(folded);
        self.side_fold.set(c);
        cx.notify();
    }

    /// The folded side panel: a slim strip with the button that unfolds it,
    /// and how many decisions are answered.
    fn render_side_folded(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let answered = s.decisions.iter().filter(|d| d.answer.is_some()).count();
        div()
            .id("skeleton-side-folded")
            .test_support()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .p(px(6.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .child(collapse::toggle(
                "skeleton-side-unfold",
                Fold::Side,
                true,
                cx.listener(|this, _, _, cx| this.set_side_folded(false, cx)),
                cx,
            ))
            .when(!s.decisions.is_empty(), |strip| {
                strip.child(
                    div()
                        .text_size(m.text_xs)
                        .text_color(p.text_muted.hsla())
                        .child(format!("{answered}/{}", s.decisions.len())),
                )
            })
            .into_any_element()
    }

    fn render_side(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        if self.side_fold.get().collapsed() {
            return self.render_side_folded(s, cx);
        }
        let p = cx.tokens().palette.clone();
        let summary = s.summary.trim().to_owned();
        // The rows keep their height and the panel scrolls.
        let mut list = div().flex_none().flex().flex_col().gap(px(2.));
        list = list
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(12.))
                    .items_center()
                    .px(px(8.))
                    .pb(px(4.))
                    .child(section_label("Intent", cx).px_0())
                    .child(collapse::toggle(
                        "skeleton-side-fold",
                        Fold::Side,
                        false,
                        cx.listener(|this, _, _, cx| this.set_side_folded(true, cx)),
                        cx,
                    )),
            )
            .child(
                div()
                    .id("skeleton-overview-counts")
                    .test_support()
                    .px(px(8.))
                    .text_size(px(11.5))
                    .text_color(p.text_subtle.hsla())
                    .child(self.overview_counts()),
            )
            .child(
                div()
                    .id("skeleton-overview-summary")
                    .test_support()
                    .px(px(8.))
                    .pt(px(6.))
                    .text_size(px(13.))
                    .text_color(p.text.hsla())
                    .child(coqo_ui::text::markdown("skeleton-overview-md", summary)),
            );
        if !s.decisions.is_empty() {
            let answered = s.decisions.iter().filter(|d| d.answer.is_some()).count();
            list = list.child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px(px(8.))
                    .pt(px(12.))
                    .pb(px(4.))
                    .child(section_label("Decisions", cx).px_0())
                    .child(
                        div()
                            .id("skeleton-decisions-count")
                            .test_support()
                            .text_size(px(11.5))
                            .text_color(p.text_subtle.hsla())
                            .child(format!("{answered} of {} answered", s.decisions.len())),
                    ),
            );
            for (k, d) in s.decisions.iter().enumerate() {
                list = list.child(self.render_decision_row(s, k, d, cx));
            }
        }
        list = list.children(self.render_question_cards(cx));
        if s.elements.iter().any(|e| e.flow.is_some()) {
            list = list.child(self.render_text_steps(s, cx));
        }
        div()
            .id("skeleton-side")
            .test_support()
            .track_scroll(&self.side_scroll)
            .overflow_y_scroll()
            .flex_shrink_1()
            .min_w(self.side_width.min())
            .w(self.side_width.get())
            .h_full()
            .p(px(8.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .flex()
            .flex_col()
            .child(list)
            .into_any_element()
    }

    /// A decision's one-line row: its mark, the question and the answer's
    /// letter (or `open`); the rest in the tooltip.
    fn render_decision_row(
        &self,
        s: &Skeleton,
        k: usize,
        d: &Decision,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let answered = d.answer.is_some();
        let open = self.open_decision.as_deref() == Some(d.id.as_str());
        let place = d
            .element_refs
            .first()
            .and_then(|r| s.elements.iter().find(|e| &e.id == r))
            .map(|e| self.label(e).0)
            .unwrap_or_default();
        let id = d.id.clone();
        let card = div()
            .id(("skeleton-decision-card", k))
            .test_support()
            .flex()
            .gap(px(8.))
            .items_center()
            .h(px(28.))
            .px(px(8.))
            .rounded(px(7.))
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
        let tip = format!(
            "{}\n{place}\n{}",
            d.question.trim(),
            answer_label(d).unwrap_or_else(|| "Not answered".to_owned())
        );
        card.tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .child(decision_mark(answered, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(short(&d.question, 80)),
            )
            .child(match answer_label(d) {
                Some(a) => div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(p.sage.hsla())
                    .child(a.split(" · ").next().unwrap_or("").to_owned()),
                None => div()
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(p.sand.hsla())
                    .child("open"),
            })
            .on_click(cx.listener(move |this, _, window, cx| this.open_decision(&id, window, cx)))
            .into_any_element()
    }

    /// An older revision's text steps, read only: what it says, for the
    /// user to answer with a send-back.
    fn render_text_steps(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let mut list = div().flex().flex_col().gap(px(2.)).child(
            div()
                .px(px(8.))
                .pt(px(16.))
                .pb(px(6.))
                .child(section_label("Steps (older form)", cx).px_0()),
        );
        for (ix, e) in s.elements.iter().enumerate() {
            let Some(flow) = &e.flow else {
                continue;
            };
            let (label, _) = self.label(e);
            list = list.child(
                div()
                    .px(px(8.))
                    .pt(px(6.))
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(label),
            );
            for (k, step) in flow.steps.iter().enumerate() {
                let full = step.text.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("skeleton-text-step-{ix}-{k}")))
                        .test_support()
                        .flex()
                        .gap(px(8.))
                        .px(px(8.))
                        .h(px(24.))
                        .items_center()
                        .text_size(px(12.))
                        .text_color(p.text_muted.hsla())
                        .tooltip(move |_, cx| coqo_ui::widgets::tooltip(full.clone(), cx))
                        .child(
                            div()
                                .flex_none()
                                .text_color(p.text_subtle.hsla())
                                .child(format!("{}.", k + 1)),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(step.text.clone())),
                );
            }
        }
        list.into_any_element()
    }

    // ---- the code -----------------------------------------------------------------

    /// A file's editor: the whole proposed text, with **Cancel** and
    /// **Save**, in place of the diff.
    fn render_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(edit) = &self.edit else {
            return div().into_any_element();
        };
        let name = super::file_name(&edit.path).to_owned();
        div()
            .id("skeleton-stub-editor")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .rounded(px(14.))
            .overflow_hidden()
            .bg(p.panel.hsla())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .min_h(px(38.))
                    .px(px(12.))
                    .py(px(4.))
                    .bg(p.panel_raised.hsla())
                    .child(glyph::render(&name, cx))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(edit.path.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.text_subtle.hsla())
                            .child("Your text replaces the proposal's. Nothing is written until you approve."),
                    )
                    .child(
                        flat_button(cx)
                            .id("skeleton-stub-cancel")
                            .test_support()
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_stub_edit(cx))),
                    )
                    .child(
                        primary(div(), cx)
                            .id("skeleton-stub-save")
                            .test_support()
                            .flex()
                            .items_center()
                            .h(px(22.))
                            .px(px(10.))
                            .rounded(px(7.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .child("Save")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.save_stub_edit(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .m(px(12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.blue.alpha(0.6))
                    .overflow_hidden()
                    .py(px(8.))
                    .child(edit.editor.clone()),
            )
            .into_any_element()
    }

    // ---- footer ------------------------------------------------------------------

    fn render_footer(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let blocked = self.approve_blocked();
        let open = s.state == SkeletonState::Proposed;
        let agent = super::agent_name(s);
        let summary: SharedString = match s.state {
            SkeletonState::Proposed if blocked.is_none() => {
                "Approving writes this code, with your edits, to the working tree.".into()
            }
            SkeletonState::Proposed => format!(
                "Your changes so far: {}. Sending back gives them to {agent} with your answers, and {agent} proposes r{}.",
                self.changes_text(),
                s.revision + 1
            )
            .into(),
            SkeletonState::Approved => {
                format!("Approved. The code is written, and {agent} is building from it.").into()
            }
            SkeletonState::ChangesRequested => {
                format!("Sent back. {agent} is revising it; the next revision opens here.").into()
            }
            SkeletonState::Superseded => "A newer revision replaced this one.".into(),
            SkeletonState::Abandoned => "This skeleton was abandoned.".into(),
        };
        let reason = open.then(|| {
            let (text, color, glyph): (String, Hsla, Icon) = match &blocked {
                Some(reason) => (reason.clone(), p.sand.hsla(), Icon::Lock),
                None => (
                    "Every decision answered and every file seen".to_owned(),
                    p.sage.hsla(),
                    Icon::Check,
                ),
            };
            let tip: SharedString = text.clone().into();
            div()
                .id("skeleton-reason")
                .test_support()
                .flex_1()
                .min_w(px(120.))
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(12.5))
                .text_color(color)
                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                .child(icon(glyph, px(14.), color))
                .child(div().min_w_0().truncate().child(text))
        });
        let sending = self.busy == Some(Busy::SendingBack);
        let note = self.note.clone().filter(|_| open);
        let button = |id: &'static str, label: &'static str, cx: &mut Context<Self>| {
            raised(div(), cx)
                .id(id)
                .test_support()
                .flex()
                .items_center()
                .h(px(28.))
                .px(px(12.))
                .rounded(px(9.))
                .text_size(px(12.5))
                .cursor_pointer()
                .child(label)
        };
        // One action bar (#1170): what blocks approval, and the actions.
        // What sending back or approving does is in their tooltips; a
        // closed revision's state stays on the bar.
        let mut footer = div()
            .id("skeleton-footer")
            .test_support()
            .mt(px(8.))
            .px(px(12.))
            .py(px(6.))
            .border_t_1()
            .border_color(p.border.hsla())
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
                                "Send r{} back to {agent} with {} and your answers.",
                                s.revision,
                                self.sent_back_text()
                            )),
                    )
                    .child(
                        div()
                            .min_h(px(26.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(8.))
                            .bg(p.ground.hsla())
                            .border_1()
                            .border_color(p.border.hsla())
                            .text_size(px(12.5))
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
                                    .flex()
                                    .items_center()
                                    .h(px(28.))
                                    .px(px(12.))
                                    .rounded(px(9.))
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
                                button(
                                    "skeleton-send-back-confirm",
                                    if sending { "Sending…" } else { "Send back" },
                                    cx,
                                )
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.send_back(window, cx)),
                                ),
                            ),
                    ),
            );
        }
        let disabled = blocked.is_some();
        let approve_tip: SharedString = match &blocked {
            Some(reason) => format!("Approve once nothing blocks it: {reason}").into(),
            None => "Approving writes this code, with your edits, to the working tree.".into(),
        };
        footer
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .when(!open, |d| {
                        // One line, the whole of it in the tooltip, so the
                        // actions stay on one row (#752).
                        let tip = summary.clone();
                        d.child(
                            div()
                                .id("skeleton-changes")
                                .test_support()
                                .flex_1()
                                .min_w(px(120.))
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(p.text_muted.hsla())
                                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                                .child(summary.clone()),
                        )
                    })
                    .children(reason)
                    .when(open && !self.gaps().unseen.is_empty(), |d| {
                        d.child(button("skeleton-next-unseen", "Next unseen", cx).on_click(
                            cx.listener(|this, _, window, cx| this.next_unseen(window, cx)),
                        ))
                    })
                    .when(open && self.note.is_none(), |d| {
                        let tip: SharedString = format!(
                            "Your changes so far: {}. Sending back gives them to {agent} with your answers, and {agent} proposes r{}.",
                            self.changes_text(),
                            s.revision + 1
                        )
                        .into();
                        d.child(
                            button("skeleton-send-back", "Send back", cx)
                                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.start_send_back("", window, cx)
                                })),
                        )
                    })
                    .when(open, |d| {
                        d.child(
                            primary(div(), cx)
                                .id("skeleton-approve")
                                .test_support()
                                .tooltip(move |_, cx| {
                                    coqo_ui::widgets::tooltip(approve_tip.clone(), cx)
                                })
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .h(px(28.))
                                .px(px(14.))
                                .rounded(px(9.))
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

impl coqo_ui::gpui::Focusable for SkeletonReview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SkeletonReview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let root = div()
            .id("skeleton-review")
            .test_support()
            .track_focus(&self.focus)
            .relative()
            .child(collapse::probe(
                self.side_fold.clone(),
                cx.entity_id(),
                |size| size.width < SIDE_FOLD_BELOW,
            ))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.panel.hsla())
            .font_family(m.font_ui.clone())
            .text_size(m.text_md)
            .text_color(p.text.hsla());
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
        let banners = self.render_banners(&s, cx);
        let side = self.render_side(&s, cx);
        let main = if self.edit.is_some() {
            self.render_editor(cx)
        } else {
            div()
                .id("skeleton-diff")
                .test_support()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(self.view.clone())
                .into_any_element()
        };
        let footer = self.render_footer(&s, cx);
        let folded = self.side_fold.get().collapsed();
        root.child(header)
            .children(banners)
            .child(
                div().flex_1().min_h_0().px(px(12.)).child(
                    div()
                        .size_full()
                        .flex()
                        .on_drag_move(cx.listener(
                            |this, e: &DragMoveEvent<DraggedSideEdge>, _, cx| {
                                this.side_width.drag_from_start(e, SIDE_GRIP, cx);
                            },
                        ))
                        .child(side)
                        .child(if folded {
                            div().w(px(2.)).flex_none().into_any_element()
                        } else {
                            edge(
                                "skeleton-side-handle",
                                Axis::Width,
                                SIDE_GRIP,
                                DraggedSideEdge,
                            )
                            .test_support()
                            .into_any_element()
                        })
                        .child(main),
                ),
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
