// SPDX-License-Identifier: Apache-2.0

//! The `skeleton` tab kind: the review of one skeleton, a map with steps
//! on Coqo's code graph (ADR 0064, boards `SkelMap-*`).
//!
//! One header row (title, revision, counts, where the links came from, the
//! proposing session's questions and plan mode), the body (the side panel
//! with the intent, decisions, questions and the link legend; the map in
//! three columns, [`super::map`]), and the footer (what still blocks
//! approval, **Send back** with its note, **Approve**). Approve waits for
//! every decision and nothing else (ADR 0064 §6).

mod ask;
mod canvas;
mod chrome;
mod drift;
pub(super) mod feedback;
pub(super) mod focus;
mod graph;
mod panel;
#[cfg(test)]
pub use chrome::{SPLIT_NOTE, counts as chrome_counts};
mod side;

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use coqo_protocol::methods::skeletons::{
    self as skm, AnswerDecisionParams, ApproveSkeletonParams, SendBackSkeletonParams, Skeleton,
    SkeletonChangesParams, SkeletonId, SkeletonParams, SkeletonState,
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, DragMoveEvent, Entity, FocusHandle,
        Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
        SharedString, Styled as _, Subscription, Task, Window, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    resize::{Axis, edge},
    serde_json::{Value, json},
    widgets::{Icon, TestSupportExt as _, icon},
};

use crate::daemon::{Daemon, DaemonError, DaemonEvent};
use crate::questions::WorkspaceQuestions;
use crate::resize::PanelSize;

/// The width of a panel's resize handle, and the drag payloads of the side
/// panel's and the box panel's edges.
const GRIP: Pixels = px(6.);

#[derive(Clone, Copy, Debug)]
struct DraggedSideEdge;

#[derive(Clone, Copy, Debug)]
struct DraggedBoxEdge;

/// The least width the map keeps while a panel is dragged wider.
const MAP_MIN_W: f32 = 280.;

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "skeleton";

/// Above this many boxes, or [`LARGE_STEPS`] steps, the review suggests a
/// split (ADR 0064 §11).
pub const LARGE_BOXES: usize = 12;
pub const LARGE_STEPS: usize = 80;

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

/// What the pointer is over on the map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hover {
    Box(String),
    Node(String),
    /// A link, by its index in [`super::map::links`].
    Link(usize),
}

/// A request in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Busy {
    Approving,
    SendingBack,
}

/// The review of one skeleton.
pub struct SkeletonReview {
    id: SkeletonId,
    skeleton: Option<Skeleton>,
    error: Option<String>,
    /// A request's failure, or the daemon's refusal.
    notice: Option<String>,
    focus: FocusHandle,
    /// The box the user opened.
    selected: Option<String>,
    hovered: Option<Hover>,
    /// Folded files of a compact map, by [`super::map::file_key`].
    folded: BTreeSet<String>,
    side_folded: bool,
    /// The side panel's and the open box's panel's widths, dragged by their edges.
    side_width: PanelSize,
    box_width: PanelSize,
    /// The side panel folded itself when a box opened, and unfolds when
    /// it closes.
    side_auto_folded: bool,
    /// Parts (and the folding sections) the user opened or closed, by id.
    part_open: std::collections::HashMap<String, bool>,
    /// Which steps a box with parts shows.
    filter: panel::StepFilter,
    /// The open box has the whole tab.
    focus_mode: bool,
    /// The target whose feedback actions show (it is hovered).
    actions_on: Option<coqo_protocol::methods::skeletons::Target>,
    /// A comment or edit being written, and its field.
    composing: Option<feedback::Compose>,
    composer: Option<Entity<PromptInput>>,
    /// The revision before, for what changed since and the answers to
    /// its notes.
    previous: Option<Skeleton>,
    /// The planned link whose card is open on the map.
    link_card: Option<String>,
    _feedback: Vec<Task<()>>,
    _previous: Option<Task<()>>,
    /// The decision whose card is open.
    decision: Option<String>,
    /// The open decision card's own-words field.
    own_words: Option<Entity<PromptInput>>,
    /// The send-back field, while it is open.
    note: Option<Entity<PromptInput>>,
    busy: Option<Busy>,
    /// The map's width on screen, measured while painting.
    avail: Rc<Cell<f32>>,
    /// The workspace's questions, for the proposing session's open ones.
    asked: Option<Entity<WorkspaceQuestions>>,
    /// An approved revision's drift report (ADR 0064 §8, #1274).
    drift: Option<skm::DriftReport>,
    /// The user asked to check before a walkthrough was published.
    drift_asked: bool,
    /// `skeletons/drift` is running.
    drift_busy: bool,
    _drift: Option<Task<()>>,
    _walkthroughs: Option<Task<()>>,
    /// How the code graph changed since the one shown, by revision (ADR
    /// 0064 §3, #1268).
    graph_changes: Option<(u32, skm::GraphChanges)>,
    /// `skeletons/refreshGraph` is running.
    graph_busy: bool,
    /// A file changed while it ran: compare once more.
    graph_again: bool,
    /// The workspace whose file changes are followed.
    files_of: Option<coqo_protocol::methods::workspace::WorkspaceId>,
    _graph: Option<Task<()>>,
    _files: Option<Task<()>>,
    /// The proposing session's replies, for the threads on steps (#1277).
    replies: Option<Entity<crate::questions::thread::ThreadReplies>>,
    #[cfg(test)]
    test_threads: Vec<coqo_protocol::methods::questions::Question>,
    #[cfg(test)]
    test_replies: Vec<(u64, crate::questions::thread::TurnReply)>,
    _load: Option<Task<()>>,
    _changes: Option<Task<()>>,
    _request: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

fn message(err: DaemonError) -> String {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

impl SkeletonReview {
    /// The side panel's width now (unfolded).
    #[cfg(test)]
    pub fn side_width(&self) -> Pixels {
        self.side_width.get()
    }

    /// The open box's panel's width now.
    #[cfg(test)]
    pub fn box_width(&self) -> Pixels {
        self.box_width.get()
    }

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
            error: None,
            notice: None,
            focus: cx.focus_handle(),
            selected: None,
            hovered: None,
            folded: BTreeSet::new(),
            side_folded: false,
            side_width: PanelSize::load(&side::SIDE_WIDTH, window, cx),
            box_width: PanelSize::load(&panel::BOX_WIDTH, window, cx),
            side_auto_folded: false,
            part_open: std::collections::HashMap::new(),
            filter: panel::StepFilter::All,
            focus_mode: false,
            actions_on: None,
            composing: None,
            composer: None,
            previous: None,
            link_card: None,
            _feedback: Vec::new(),
            _previous: None,
            decision: None,
            own_words: None,
            note: None,
            busy: None,
            avail: Rc::new(Cell::new(1100.)),
            asked: None,
            drift: None,
            drift_asked: false,
            drift_busy: false,
            _drift: None,
            _walkthroughs: None,
            graph_changes: None,
            graph_busy: false,
            graph_again: false,
            files_of: None,
            _graph: None,
            _files: None,
            replies: None,
            #[cfg(test)]
            test_threads: Vec::new(),
            #[cfg(test)]
            test_replies: Vec::new(),
            _load: None,
            _changes: None,
            _request: None,
            _subscriptions: subscriptions,
        };
        this.follow(window, cx);
        this.load(window, cx);
        this
    }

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
                if this
                    .update_in(cx, |this, window, cx| this.load(window, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
        self.follow_walkthroughs(window, cx);
    }

    /// `skeletons/get`, the latest revision.
    pub fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: self.id.clone(),
            revision: None,
        });
        self._load = Some(cx.spawn_in(window, async move |this, cx| {
            let result = get.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(s) => {
                        this.error = None;
                        this.show(s, cx);
                    }
                    Err(e) => this.error = Some(message(e)),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Show revision `s`. A new revision starts afresh: nothing selected,
    /// no card open.
    fn show(&mut self, s: Skeleton, cx: &mut Context<Self>) {
        let fresh = self
            .skeleton
            .as_ref()
            .is_none_or(|old| old.revision != s.revision);
        if fresh {
            if self.side_auto_folded {
                self.side_folded = false;
                self.side_auto_folded = false;
            }
            self.selected = None;
            self.hovered = None;
            self.decision = None;
            self.own_words = None;
            self.part_open.clear();
            self.filter = panel::StepFilter::All;
            self.focus_mode = false;
            self.actions_on = None;
            self.composing = None;
            self.composer = None;
            self.link_card = None;
        }
        // A selection that no longer exists goes.
        if self
            .selected
            .as_ref()
            .is_some_and(|b| s.map_box(b).is_none())
        {
            self.selected = None;
        }
        self.follow_questions(&s.workspace, cx);
        self.follow_files(&s.workspace, cx);
        let compare = s.state == SkeletonState::Proposed && fresh;
        let approved = s.state == SkeletonState::Approved;
        let stale = self
            .drift
            .as_ref()
            .is_some_and(|d| d.revision != s.revision);
        if !approved || stale {
            self.drift = None;
            self.drift_asked = false;
        }
        let check = approved && (fresh || self.drift.is_none()) && !self.drift_busy;
        let wants = (s.revision > 1).then(|| s.revision - 1);
        if wants.is_some() && self.previous.as_ref().map(|p| p.revision) != wants {
            self.previous = None;
            self.load_previous(&s, cx);
        }
        crate::files::finder::RecentFiles::retitle(true, &s.id.0, &s.title, cx);
        self.skeleton = Some(s);
        if check {
            self.check_drift(false, cx);
        }
        if compare {
            self.check_graph(false, cx);
        }
        // The threads on its steps stream their replies.
        if self.asked.is_some() {
            self.follow_replies(cx);
        }
    }

    /// `skeletons/get` of the revision before `s`.
    fn load_previous(&mut self, s: &Skeleton, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let get = daemon.read(cx).request::<skm::Get>(SkeletonParams {
            id: s.id.clone(),
            revision: Some(s.revision - 1),
        });
        self._previous = Some(cx.spawn(async move |this, cx| {
            if let Ok(prev) = get.await {
                this.update(cx, |this, cx| {
                    this.previous = Some(prev);
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    /// The revision before, without the daemon: tests and screenshots.
    #[cfg(test)]
    pub fn set_previous(&mut self, prev: Skeleton, cx: &mut Context<Self>) {
        self.previous = Some(prev);
        cx.notify();
    }

    /// Show `s` without the daemon: tests and screenshots.
    #[cfg(test)]
    pub fn set_skeleton(&mut self, s: Skeleton, cx: &mut Context<Self>) {
        self.show(s, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub fn skeleton(&self) -> Option<&Skeleton> {
        self.skeleton.as_ref()
    }

    #[cfg(test)]
    pub fn hovered(&self) -> Option<&Hover> {
        self.hovered.as_ref()
    }

    #[cfg(test)]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    #[cfg(test)]
    /// The open decision card.
    pub fn open_decision_id(&self) -> Option<&str> {
        self.decision.as_deref()
    }

    #[cfg(test)]
    pub fn note_input(&self) -> Option<&Entity<PromptInput>> {
        self.note.as_ref()
    }

    /// The agent's name for the user: "Claude", "Codex" or "the agent".
    pub fn agent(&self) -> &'static str {
        self.skeleton.as_ref().map_or("the agent", agent_name)
    }

    /// Select (open) box `id`, or nothing.
    /// Opening a box folds the side panel to its strip, to give the box
    /// room; closing it leaves Focus.
    pub fn select(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.selected != id {
            if self.selected.is_none() && id.is_some() && !self.side_folded {
                self.side_folded = true;
                self.side_auto_folded = true;
            }
            if id.is_none() {
                self.focus_mode = false;
                if self.side_auto_folded {
                    self.side_folded = false;
                    self.side_auto_folded = false;
                }
            }
            self.filter = panel::StepFilter::All;
            self.selected = id;
            cx.notify();
        }
    }

    pub fn set_hovered(&mut self, hover: Option<Hover>, cx: &mut Context<Self>) {
        if self.hovered != hover {
            self.hovered = hover;
            cx.notify();
        }
    }

    /// Fold or unfold a file of a compact map.
    pub fn toggle_file(&mut self, key: String, cx: &mut Context<Self>) {
        if !self.folded.remove(&key) {
            self.folded.insert(key);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn is_folded(&self, key: &str) -> bool {
        self.folded.contains(key)
    }

    pub fn set_side_folded(&mut self, folded: bool, cx: &mut Context<Self>) {
        self.side_folded = folded;
        self.side_auto_folded = false;
        cx.notify();
    }

    /// Why Approve is disabled, if it is: open decisions, or a revision
    /// from an older Coqo. Nothing else (ADR 0064 §6).
    pub fn approve_blocked(&self) -> Option<String> {
        let s = self.skeleton.as_ref()?;
        if s.boxes.is_empty() {
            return Some("From an older Coqo: send it back".to_owned());
        }
        let open = s.review_gaps().unanswered.len();
        (open > 0).then(|| format!("{} open", super::count(open, "decision", "decisions")))
    }

    // ---- decisions -------------------------------------------------------------

    /// Open decision `id`'s card (and its box).
    pub fn open_decision(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.skeleton else {
            return;
        };
        let Some(d) = s.decisions.iter().find(|d| d.id == id) else {
            return;
        };
        let given = d
            .answer
            .as_ref()
            .and_then(|a| a.text.clone())
            .unwrap_or_default();
        let open = s.state == SkeletonState::Proposed;
        self.decision = Some(id.to_owned());
        if let Some(b) = d.box_id.clone() {
            let step = d.step.clone();
            self.open_box_at(&b, step.as_deref(), cx);
        }
        self.own_words = open.then(|| {
            let input = cx.new(|cx| {
                let mut input = PromptInput::new("Or answer in your own words", 1, 6, window, cx);
                input.set_text(given, window, cx);
                input
            });
            let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
                if let PromptInputEvent::Submit = event {
                    this.answer_own_words(window, cx);
                }
            });
            self._subscriptions.push(sub);
            input
        });
        cx.notify();
    }

    pub fn close_decision(&mut self, cx: &mut Context<Self>) {
        self.decision = None;
        self.own_words = None;
        cx.notify();
    }

    /// Answer the open decision with `option`.
    pub fn pick_option(&mut self, option: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.decision.clone() else {
            return;
        };
        let text = self.own_words_text(cx);
        self.answer(&id, Some(option), text, window, cx);
    }

    /// Answer the open decision in the user's words (with the option
    /// chosen, if any).
    pub fn answer_own_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.decision.clone() else {
            return;
        };
        let option = self
            .skeleton
            .as_ref()
            .and_then(|s| s.decisions.iter().find(|d| d.id == id))
            .and_then(|d| d.answer.as_ref())
            .and_then(|a| a.option.clone());
        let text = self.own_words_text(cx);
        if option.is_none() && text.is_none() {
            return;
        }
        self.answer(&id, option, text, window, cx);
    }

    /// Clear the open decision's answer.
    pub fn clear_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.decision.clone() else {
            return;
        };
        if let Some(input) = &self.own_words {
            input.update(cx, |i, cx| i.set_text(String::new(), window, cx));
        }
        self.answer(&id, None, None, window, cx);
    }

    fn own_words_text(&self, cx: &App) -> Option<String> {
        self.own_words
            .as_ref()
            .map(|i| i.read(cx).text(cx).trim().to_owned())
            .filter(|t| !t.is_empty())
    }

    fn answer(
        &mut self,
        decision: &str,
        option: Option<String>,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(s), Some(daemon)) = (self.skeleton.as_ref(), Daemon::global(cx)) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<skm::Answer>(AnswerDecisionParams {
                id: s.id.clone(),
                revision: s.revision,
                decision: decision.to_owned(),
                option,
                text,
            });
        self.request(call, None, window, cx);
    }

    // ---- approve and send back -------------------------------------------------

    pub fn approve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.approve_blocked().is_some() || self.busy.is_some() {
            return;
        }
        let (Some(s), Some(daemon)) = (self.skeleton.as_ref(), Daemon::global(cx)) else {
            return;
        };
        if s.state != SkeletonState::Proposed {
            return;
        }
        let with_notes = s.pending_feedback().next().is_some();
        let call = daemon
            .read(cx)
            .request::<skm::Approve>(ApproveSkeletonParams {
                id: s.id.clone(),
                revision: s.revision,
                mode: None,
                note: None,
                with_notes,
            });
        self.request(call, Some(Busy::Approving), window, cx);
    }

    /// **Send back**: open the field for a note, starting with `note`.
    pub fn start_send_back(&mut self, note: &str, window: &mut Window, cx: &mut Context<Self>) {
        let agent = self.agent();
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
        cx.notify();
    }

    /// Send the revision back with the note; the feedback waiting in the
    /// daemon goes with it.
    pub fn send_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.as_ref() else {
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
            });
        self.request(call, Some(Busy::SendingBack), window, cx);
    }

    fn request<T: Send + 'static>(
        &mut self,
        call: impl std::future::Future<Output = Result<T, DaemonError>> + 'static,
        busy: Option<Busy>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        self.busy = busy;
        cx.notify();
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                let was = this.busy.take();
                match result {
                    Err(e) => this.notice = Some(message(e)),
                    Ok(_) if was == Some(Busy::SendingBack) => this.note = None,
                    Ok(_) => {}
                }
                this.load(window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Follow `workspace`'s questions, for the proposing session's open
    /// ones.
    fn follow_questions(
        &mut self,
        workspace: &coqo_protocol::methods::workspace::WorkspaceId,
        cx: &mut Context<Self>,
    ) {
        if self.asked.is_some() {
            return;
        }
        let Some(store) = crate::questions::questions_for(workspace, cx) else {
            return;
        };
        self._subscriptions
            .push(cx.observe(&store, |_, _, cx| cx.notify()));
        self.asked = Some(store);
    }
}

/// The agent's name for the user.
pub fn agent_name(s: &Skeleton) -> &'static str {
    match s.created_by.agent.as_str() {
        "claude-code" | "claude" => "Claude",
        "codex" => "Codex",
        _ => "the agent",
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
        let open = self
            .selected
            .as_deref()
            .and_then(|id| s.map_box(id))
            .cloned();
        let body = match &open {
            Some(b) if self.focus_mode => self.render_focus(&s, b, cx),
            _ => {
                let side = self.render_side(&s, cx);
                let map = self.render_map(&s, cx);
                let panel = open.as_ref().map(|b| self.render_box_panel(&s, b, cx));
                let side_handle = (!self.side_folded).then(|| {
                    edge("skeleton-side-handle", Axis::Width, GRIP, DraggedSideEdge).test_support()
                });
                div()
                    .size_full()
                    .flex()
                    .on_drag_move(
                        cx.listener(|this, e: &DragMoveEvent<DraggedSideEdge>, _, cx| {
                            this.side_width.drag_from_start(e, GRIP, cx);
                        }),
                    )
                    .on_drag_move(
                        cx.listener(|this, e: &DragMoveEvent<DraggedBoxEdge>, _, cx| {
                            // The map keeps some width beside the side panel.
                            let side = if this.side_folded {
                                side::STRIP_W
                            } else {
                                this.side_width.get().as_f32()
                            };
                            let room = px(side + MAP_MIN_W + GRIP.as_f32());
                            this.box_width.drag_from_end(e, room, cx);
                        }),
                    )
                    .child(side)
                    .children(side_handle)
                    .child(map)
                    .children(panel)
                    .into_any_element()
            }
        };
        let footer = self.render_footer(&s, cx);
        root.child(header)
            .children(banners)
            .child(div().flex_1().min_h_0().flex().child(body))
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
