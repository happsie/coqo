// SPDX-License-Identifier: Apache-2.0

//! A file tab's markers and the overlays at them: the popovers of the
//! questions pinned to the file, the ask popover (#229) and a walkthrough
//! player's step popover (#100). A file tab's own walkthrough steps are in
//! `steps`, review threads in `threads`; they show in the step popover's
//! slot.
//!
//! The editor has one overlay, and [`Overlay`] says who owns it (#902).
//! Every overlay opens through [`FileEditor::take_slot`], which closes the
//! one that had the slot, and closes through [`FileEditor::close_slot`]:
//!
//! - **Opening one closes the other**, for good, whichever two they are:
//!   a question's popover, the ask popover, the player's step, a file
//!   tab's own step, a review thread's card and the composer of a new one.
//! - **Except the player's step**, which a question's popover or the ask
//!   popover only covers: it comes back when they close. Anything else
//!   opened closes it (the player shows it again on its next step).
//! - **The keyboard** goes back to the code when the overlay it was in
//!   closes, unless the new one takes it.
//! - **A deleted file** closes them all but the player's step, which shows
//!   again when the file is back.

use coqo_protocol::methods::questions::{Question, QuestionId, QuestionStatus};
use coqo_ui::{
    editor::{CodeMarker, OverlayAnchor},
    gpui::{AnyView, App, AppContext as _, Context, Entity, FocusHandle, Subscription, Window},
    widgets::Icon,
};

use super::{
    FileEditor, MARKERS_PER_QUESTION, PendingQuestion, STEP_BAND, STEP_OUTLINE, StepMark,
    StepOverlay, layer, overlay_anchor, steps::FileStepPopover, threads,
};
use crate::questions::{
    self,
    ask::{AskEvent, AskPopover},
    popover::{PopoverEvent, QuestionPopover},
};

/// What owns the editor's one overlay. See the module docs.
#[derive(Default)]
pub(super) enum Overlay {
    #[default]
    None,
    /// A question's popover.
    Question {
        popover: Entity<QuestionPopover>,
        _events: Subscription,
    },
    /// The ask popover (#229).
    Ask {
        popover: Entity<AskPopover>,
        _events: Subscription,
    },
    /// The walkthrough player's step popover, at
    /// [`FileEditor::player_step`].
    PlayerStep,
    /// A file tab's own walkthrough step (#260).
    FileStep {
        open: FileStepPopover,
        at: StepOverlay,
    },
    /// A review thread's card (#258).
    ThreadCard {
        open: threads::OpenCard,
        at: StepOverlay,
    },
    /// The composer of a new review thread (#311).
    Composer {
        open: threads::OpenComposer,
        at: StepOverlay,
    },
}

/// Which overlay: what [`Overlay`] holds, without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayKind {
    Question,
    Ask,
    PlayerStep,
    FileStep,
    ThreadCard,
    Composer,
}

impl OverlayKind {
    #[cfg(test)]
    pub const ALL: [OverlayKind; 6] = [
        OverlayKind::Question,
        OverlayKind::Ask,
        OverlayKind::PlayerStep,
        OverlayKind::FileStep,
        OverlayKind::ThreadCard,
        OverlayKind::Composer,
    ];

    /// Whether the player's step waits behind this one, to come back when
    /// it closes. Anything else closes it.
    pub fn covers_player_step(self) -> bool {
        matches!(self, OverlayKind::Question | OverlayKind::Ask)
    }
}

impl Overlay {
    pub(super) fn kind(&self) -> Option<OverlayKind> {
        Some(match self {
            Overlay::None => return None,
            Overlay::Question { .. } => OverlayKind::Question,
            Overlay::Ask { .. } => OverlayKind::Ask,
            Overlay::PlayerStep => OverlayKind::PlayerStep,
            Overlay::FileStep { .. } => OverlayKind::FileStep,
            Overlay::ThreadCard { .. } => OverlayKind::ThreadCard,
            Overlay::Composer { .. } => OverlayKind::Composer,
        })
    }
}

impl FileEditor {
    // ---- the slot (#902) ------------------------------------------------------

    /// What owns the overlay slot, if anything.
    #[cfg(test)]
    pub fn overlay_kind(&self) -> Option<OverlayKind> {
        self.overlay.kind()
    }

    /// Whether the player's step waits behind the overlay that owns the
    /// slot (or shows).
    #[cfg(test)]
    pub fn has_player_step(&self) -> bool {
        self.player_step.is_some()
    }

    /// Where the step-slot view that owns the overlay goes: the player's
    /// step, a file step, a card or the composer.
    fn placement_mut(&mut self) -> Option<&mut StepOverlay> {
        match &mut self.overlay {
            Overlay::PlayerStep => self.player_step.as_mut(),
            Overlay::FileStep { at, .. }
            | Overlay::ThreadCard { at, .. }
            | Overlay::Composer { at, .. } => Some(at),
            Overlay::None | Overlay::Question { .. } | Overlay::Ask { .. } => None,
        }
    }

    fn placement(&self) -> Option<&StepOverlay> {
        match &self.overlay {
            Overlay::PlayerStep => self.player_step.as_ref(),
            Overlay::FileStep { at, .. }
            | Overlay::ThreadCard { at, .. }
            | Overlay::Composer { at, .. } => Some(at),
            Overlay::None | Overlay::Question { .. } | Overlay::Ask { .. } => None,
        }
    }

    /// Whether the keyboard is in the overlay that owns the slot. The
    /// player's step is the player's to manage.
    fn slot_focused(&self, window: &Window, cx: &App) -> bool {
        match &self.overlay {
            Overlay::None | Overlay::PlayerStep => false,
            Overlay::Question { popover, .. } => popover.read(cx).contains_focus(window, cx),
            Overlay::Ask { popover, .. } => popover.read(cx).contains_focus(window, cx),
            Overlay::FileStep { open, .. } => open.popover.read(cx).contains_focus(window, cx),
            Overlay::ThreadCard { open, .. } => open.card.read(cx).contains_focus(window, cx),
            Overlay::Composer { open, .. } => open.field.contains_focused(window, cx),
        }
    }

    /// Let go of the overlay that owns the slot, leaving the editor's
    /// overlay to the caller. What it leaves behind is tidied: a file
    /// step's badge dims, a resolved thread shown only while its card was
    /// open goes, the composer's draft is dropped.
    fn release_slot(&mut self, cx: &mut Context<Self>) {
        match std::mem::take(&mut self.overlay) {
            Overlay::FileStep { .. } => self.sync_file_steps(cx),
            Overlay::ThreadCard { .. } => self.sync_thread_marks(cx),
            Overlay::Composer { .. } => self.composer_closed(cx),
            Overlay::None
            | Overlay::Question { .. }
            | Overlay::Ask { .. }
            | Overlay::PlayerStep => {}
        }
    }

    /// Make room for a `next` overlay: the one way an overlay opens. Closes
    /// whatever owns the slot, and the player's step too unless `next` only
    /// covers it. The keyboard goes to the code if it was in what closed
    /// (`next` takes it from there if it wants it). The caller then puts
    /// `next` in [`Self::overlay`] and shows it.
    pub(super) fn take_slot(
        &mut self,
        next: OverlayKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = self.slot_focused(window, cx);
        self.release_slot(cx);
        if !next.covers_player_step() {
            self.player_step = None;
        }
        if focused && let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| editor.focus(window, cx));
        }
    }

    /// Close the overlay that owns the slot: the one way an overlay closes.
    /// The player's step comes back if it waited behind; the keyboard goes
    /// back to the code if it was in what closed.
    pub(super) fn close_slot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.slot_focused(window, cx);
        self.release_slot(cx);
        if self.player_step.is_some() {
            self.overlay = Overlay::PlayerStep;
            self.place_step(window, cx);
        } else if let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| editor.clear_overlay(cx));
        }
        if focused && let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| editor.focus(window, cx));
        }
        cx.notify();
    }

    /// Close every overlay but the player's step, which shows again once
    /// placed (the file was deleted, or this tab became a player's).
    pub(super) fn reset_slot(&mut self, cx: &mut Context<Self>) {
        let shown = self.overlay.kind().is_some();
        self.release_slot(cx);
        if let Some(step) = self.player_step.as_mut() {
            step.placed = false;
            self.overlay = Overlay::PlayerStep;
        }
        if shown && let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| editor.clear_overlay(cx));
        }
    }

    // ---- questions ----------------------------------------------------------

    /// The open questions and notes pinned to this file.
    pub(super) fn file_questions(&self, cx: &App) -> Vec<Question> {
        self.questions
            .as_ref()
            .map(|store| {
                store
                    .read(cx)
                    .open_in(self.root, &self.path)
                    .into_iter()
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(super) fn questions_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_markers(cx);
        // Close the popover of a question answered or dismissed elsewhere.
        let closed = self.question_popover().is_some_and(|popover| {
            let id = popover.read(cx).question_id();
            self.questions
                .as_ref()
                .and_then(|s| s.read(cx).get(id).map(|q| q.status != QuestionStatus::Open))
                .unwrap_or(false)
        });
        if closed {
            self.close_popover(window, cx);
        } else if let Some(editor) = self.editor().cloned()
            && let Some(popover) = self.question_popover()
        {
            // The question's anchor in this file may have appeared or gone.
            let anchor = self.overlay_anchor(popover.read(cx).question_id(), cx);
            let view = popover.clone();
            editor.update(cx, |editor, cx| {
                if editor.overlay_anchor() != Some(anchor) {
                    editor.set_overlay(anchor, view.into(), cx);
                }
            });
        }
        self.show_pending_question(window, cx);
    }

    /// Place a marker on every anchor in this file of its open questions.
    pub(super) fn sync_markers(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else {
            return;
        };
        let questions = self.file_questions(cx);
        let editor = session.editor.clone();
        let buffer = session.replica.buffer();
        let exact_rev = session.replica.is_synced().then(|| session.replica.rev());
        let mut markers = Vec::new();
        {
            let code = editor.read(cx);
            for q in &questions {
                let color = questions::marker_color(q, cx).hsla();
                for (ix, a) in q.anchors.iter().enumerate() {
                    if a.anchor.root != self.root || a.anchor.path != self.path {
                        continue;
                    }
                    let Some(span) = a.resolution.range else {
                        continue; // Orphaned: shown in the popover only.
                    };
                    let id = q.id.0 * MARKERS_PER_QUESTION + ix as u64;
                    let ours = a.resolution.buffer == Some(buffer);
                    let range =
                        if ours && a.resolution.rev.is_some() && a.resolution.rev == exact_rev {
                            // In this very text.
                            span.start.offset as usize..span.end.offset as usize
                        } else if let Some(tracked) = code.marker_range(id, cx).filter(|_| ours) {
                            // Edits since: the marker followed them.
                            tracked
                        } else {
                            let lines = questions::span_lines(&span);
                            code.line_start(lines.start as usize, cx)
                                ..code.line_start(lines.end as usize, cx)
                        };
                    let priority = if q.waiting {
                        layer::WAITING
                    } else if q.origin.is_some() {
                        layer::FINDING
                    } else if q.author.is_agent() {
                        layer::QUESTION
                    } else {
                        layer::OWN_THREAD
                    };
                    markers.push(CodeMarker {
                        id,
                        range,
                        color,
                        pulse: q.waiting,
                        priority,
                        ..CodeMarker::default()
                    });
                }
            }
            for mark in &self.step_marks {
                // Kept where edits took it while the daemon's lines agree
                // with the ones it was placed at.
                let tracked = (session.step_placed.get(&mark.id) == Some(&mark.lines))
                    .then(|| code.marker_range(mark.id, cx))
                    .flatten();
                let range = tracked.unwrap_or_else(|| {
                    code.line_start(mark.lines.start as usize, cx)
                        ..code.line_start(mark.lines.end.max(mark.lines.start + 1) as usize, cx)
                });
                markers.push(CodeMarker {
                    id: mark.id,
                    range,
                    color: mark.color,
                    label: Some(mark.label.clone()),
                    priority: layer::STEP,
                    // Only the active step's lines are marked (#529).
                    band: Some(if mark.active { STEP_BAND } else { 0. }),
                    outline: mark.active.then(|| mark.color.opacity(STEP_OUTLINE)),
                    ..CodeMarker::default()
                });
            }
            for mark in &self.thread_marks {
                // As steps: the daemon's lines are of the saved file.
                let tracked = (session.thread_placed.get(&mark.id) == Some(&mark.lines))
                    .then(|| code.marker_range(mark.id, cx))
                    .flatten();
                let range = tracked.unwrap_or_else(|| {
                    code.line_start(mark.lines.start as usize, cx)
                        ..code.line_start(mark.lines.end as usize, cx)
                });
                markers.push(CodeMarker {
                    id: mark.id,
                    range,
                    color: mark.color,
                    icon: Some(Icon::MessageCircle),
                    priority: if mark.resolved {
                        layer::RESOLVED_THREAD
                    } else {
                        layer::REVIEW_THREAD
                    },
                    band: Some(mark.band),
                    ..CodeMarker::default()
                });
            }
        }
        let step_placed = self
            .step_marks
            .iter()
            .map(|m| (m.id, m.lines.clone()))
            .collect();
        let thread_placed = self
            .thread_marks
            .iter()
            .map(|m| (m.id, m.lines.clone()))
            .collect();
        if let Some(session) = self.session.as_mut() {
            session.step_placed = step_placed;
            session.thread_placed = thread_placed;
        }
        if editor.read(cx).markers() != markers {
            editor.update(cx, |editor, cx| editor.set_markers(markers, cx));
        }
    }

    /// Where the popover of question `id` goes: at its first marker in this
    /// file, else (orphaned) at the top.
    pub(super) fn overlay_anchor(&self, id: QuestionId, cx: &App) -> OverlayAnchor {
        let Some(editor) = self.editor() else {
            return OverlayAnchor::Top;
        };
        let first = id.0 * MARKERS_PER_QUESTION;
        editor
            .read(cx)
            .markers()
            .iter()
            .map(|m| m.id)
            .filter(|m| (first..first + MARKERS_PER_QUESTION).contains(m))
            .min()
            .map_or(OverlayAnchor::Top, OverlayAnchor::Marker)
    }

    /// Show question `id`'s popover at its code (scrolled into view with
    /// `reveal`), with the keyboard in it with `focus`. Waits for the file to
    /// open.
    pub fn show_question(
        &mut self,
        id: QuestionId,
        focus: bool,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_question = Some(PendingQuestion { id, focus, reveal });
        self.show_pending_question(window, cx);
    }

    pub(super) fn show_pending_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_question else {
            return;
        };
        let (Some(editor), Some(store)) = (self.editor().cloned(), self.questions.clone()) else {
            return;
        };
        // Wait for the question (a fresh one may not be listed yet).
        let Some(status) = store.read(cx).get(pending.id).map(|q| q.status) else {
            return;
        };
        self.pending_question = None;
        if status != QuestionStatus::Open {
            return; // Answered or dismissed meanwhile: nothing to ask.
        }
        let reused = self
            .question_popover()
            .filter(|p| p.read(cx).question_id() == pending.id)
            .cloned();
        let popover = match reused {
            Some(popover) => popover,
            None => {
                self.take_slot(OverlayKind::Question, window, cx);
                let (root, path) = (self.root, self.path.clone());
                let popover = cx.new(|cx| {
                    QuestionPopover::new(pending.id, store.clone(), root, path, window, cx)
                });
                let events =
                    cx.subscribe_in(&popover, window, |this, _, event, window, cx| match event {
                        PopoverEvent::Close => this.close_popover(window, cx),
                    });
                self.overlay = Overlay::Question {
                    popover: popover.clone(),
                    _events: events,
                };
                popover
            }
        };
        self.sync_markers(cx);
        let anchor = self.overlay_anchor(pending.id, cx);
        let view = popover.clone();
        editor.update(cx, |editor, cx| {
            editor.set_overlay(anchor, view.into(), cx);
            if pending.reveal
                && let OverlayAnchor::Marker(marker) = anchor
                && let Some(range) = editor.marker_range(marker, cx)
            {
                editor.reveal(range.start..range.start, window, cx);
                editor.scroll_marker_to_top(marker, cx);
            }
        });
        if pending.focus {
            popover.update(cx, |popover, cx| popover.focus(window, cx));
        }
        cx.notify();
    }

    /// Close the question's popover; the keyboard goes back to the code if
    /// it was in it, and the player's step comes back if it waited.
    pub fn close_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::Question { .. }) {
            self.close_slot(window, cx);
        }
    }

    /// The open question popover.
    fn question_popover(&self) -> Option<&Entity<QuestionPopover>> {
        match &self.overlay {
            Overlay::Question { popover, .. } => Some(popover),
            _ => None,
        }
    }

    /// Ask an agent about `lines` (0-based, `end` exclusive): open the ask
    /// popover under them, with the keyboard in it.
    pub fn ask_about(
        &mut self,
        lines: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(editor), Some(store)) = (self.editor().cloned(), self.questions.clone()) else {
            return;
        };
        self.take_slot(OverlayKind::Ask, window, cx);
        let shown = crate::shell::shown_chats(&self.workspace, cx);
        let sessions = questions::ask::choices(&self.workspace, &shown, cx);
        let (workspace, root, path) = (self.workspace.clone(), self.root, self.path.clone());
        let range = lines.clone();
        let ask =
            cx.new(|cx| AskPopover::new(workspace, root, path, range, store, sessions, window, cx));
        let events = cx.subscribe_in(&ask, window, |this, _, event, window, cx| match event {
            AskEvent::Cancel => this.close_ask(window, cx),
            AskEvent::Asked(id) => {
                this.close_ask(window, cx);
                this.show_question(*id, true, false, window, cx);
            }
        });
        self.overlay = Overlay::Ask {
            popover: ask.clone(),
            _events: events,
        };
        let view = ask.clone();
        editor.update(cx, |editor, cx| {
            // Edits above or in the lines before it is sent move them (#248).
            let anchor = OverlayAnchor::Tracked {
                start: lines.start,
                end: lines.end,
            };
            editor.set_overlay(anchor, view.into(), cx);
        });
        ask.update(cx, |ask, cx| ask.focus(window, cx));
        cx.notify();
    }

    /// Keep the ask popover's lines where edits took them (its overlay
    /// follows them).
    pub(super) fn follow_ask(&mut self, cx: &mut Context<Self>) {
        let (Overlay::Ask { popover: ask, .. }, Some(editor)) = (&self.overlay, self.editor())
        else {
            return;
        };
        if let Some(OverlayAnchor::Tracked { start, end }) = editor.read(cx).overlay_anchor() {
            ask.update(cx, |ask, cx| ask.set_lines(start..end, cx));
        }
    }

    /// Whether the ask button's Alt-click starts a review comment here
    /// (#311): not in a walkthrough player's own tab.
    pub(super) fn comments_here(&self) -> bool {
        self.threads.is_some() && !self.walkthrough_host
    }

    /// The ask button's tooltip. It names no key: the Alt-click's review
    /// comment is not explained in the UI (#372).
    pub(in crate::files) const ASK_TIP: &'static str = "Ask an agent";

    /// Ask about the selected lines ([`AskAboutCode`]).
    pub(super) fn ask_about_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor() else {
            return;
        };
        let lines = editor.read(cx).selected_lines(cx);
        self.ask_about(lines, window, cx);
    }

    /// Close the ask popover; the keyboard goes back to the code if it was
    /// in it, and the player's step comes back if it waited.
    pub fn close_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::Ask { .. }) {
            self.close_slot(window, cx);
        }
    }

    /// The ask popover, if open.
    #[cfg(test)]
    pub fn ask_popover(&self) -> Option<&Entity<AskPopover>> {
        match &self.overlay {
            Overlay::Ask { popover, .. } => Some(popover),
            _ => None,
        }
    }

    /// The question whose popover is open.
    pub fn popover_question(&self, cx: &App) -> Option<QuestionId> {
        self.question_popover()
            .map(|popover| popover.read(cx).question_id())
    }

    /// The popover, if open.
    #[cfg(test)]
    pub fn popover(&self) -> Option<&Entity<QuestionPopover>> {
        self.question_popover()
    }

    // ---- walkthrough steps (#100) ---------------------------------------------

    /// Show these step markers (replacing the previous ones).
    pub fn set_step_marks(&mut self, marks: Vec<StepMark>, cx: &mut Context<Self>) {
        if self.step_marks != marks {
            self.step_marks = marks;
            self.sync_markers(cx);
            cx.notify();
        }
    }

    /// Show the walkthrough player's step popover `view` at step marker
    /// `marker` (at the top without one), scrolling it near the top with
    /// `reveal` and putting the keyboard in `focus`. Closes any other
    /// overlay. Waits for the file to open.
    pub fn show_step(
        &mut self,
        view: AnyView,
        marker: Option<u64>,
        reveal: bool,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.overlay, Overlay::PlayerStep) {
            self.take_slot(OverlayKind::PlayerStep, window, cx);
            self.overlay = Overlay::PlayerStep;
        }
        self.player_step = Some(StepOverlay {
            view,
            marker,
            lines: None,
            reveal,
            focus,
            placed: false,
        });
        self.place_step(window, cx);
    }

    /// Remove the player's step popover (the markers stay). An overlay that
    /// covers it stays.
    pub fn clear_step(&mut self, cx: &mut Context<Self>) {
        self.player_step = None;
        if matches!(self.overlay, Overlay::PlayerStep) {
            self.overlay = Overlay::None;
            if let Some(editor) = self.editor().cloned() {
                editor.update(cx, |editor, cx| editor.clear_overlay(cx));
            }
        }
        cx.notify();
    }

    /// Whether a view in the step popover's slot (the player's step, a file
    /// step, a thread card or the composer) is shown in the editor.
    pub fn shows_step(&self) -> bool {
        self.placement().is_some_and(|s| s.placed)
    }

    /// Put the step-slot view that owns the overlay in the editor, if the
    /// file is open: at its marker if placed, else at its lines, else at
    /// the top.
    pub(super) fn place_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        if self.placement().is_none() {
            return;
        }
        self.sync_markers(cx);
        let Some(step) = self.placement_mut() else {
            return;
        };
        let marker = step
            .marker
            .filter(|id| editor.read(cx).markers().iter().any(|m| m.id == *id));
        let anchor = overlay_anchor(marker, step.lines.clone());
        let view = step.view.clone();
        let reveal = std::mem::take(&mut step.reveal);
        let focus = step.focus.take();
        step.placed = true;
        editor.update(cx, |editor, cx| {
            editor.set_shrinking_overlay(anchor, view, cx);
            if reveal
                && let Some(marker) = marker
                && let Some(range) = editor.marker_range(marker, cx)
            {
                editor.reveal(range.start..range.start, window, cx);
                editor.scroll_marker_to_top(marker, cx);
            }
        });
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        cx.notify();
    }
}
