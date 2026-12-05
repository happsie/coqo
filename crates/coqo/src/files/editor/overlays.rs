// SPDX-License-Identifier: Apache-2.0

//! A file tab's markers and the overlays at them: the popovers of the
//! questions pinned to the file, the ask popover (#229) and a walkthrough
//! player's step popover (#100). A file tab's own walkthrough steps are in
//! `steps`, review threads in `threads`; they show in the step popover's
//! slot.

use coqo_protocol::methods::questions::{Question, QuestionId, QuestionStatus};
use coqo_ui::{
    editor::{CodeMarker, OverlayAnchor},
    gpui::{AnyView, App, AppContext as _, Context, FocusHandle, Window},
    widgets::Icon,
};

use super::{
    FileEditor, MARKERS_PER_QUESTION, PendingQuestion, STEP_BAND, STEP_OUTLINE, StepMark,
    StepOverlay, layer, overlay_anchor,
};
use crate::questions::{
    self,
    ask::{AskEvent, AskPopover},
    popover::{PopoverEvent, QuestionPopover},
};

impl FileEditor {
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
        let closed = self.popover.as_ref().is_some_and(|(popover, _)| {
            let id = popover.read(cx).question_id();
            self.questions
                .as_ref()
                .and_then(|s| s.read(cx).get(id).map(|q| q.status != QuestionStatus::Open))
                .unwrap_or(false)
        });
        if closed {
            self.close_popover(window, cx);
        } else if let Some(editor) = self.editor().cloned()
            && let Some((popover, _)) = &self.popover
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
                let tracked = (self.step_placed.get(&mark.id) == Some(&mark.lines))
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
                let tracked = (self.thread_placed.get(&mark.id) == Some(&mark.lines))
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
        self.step_placed = self
            .step_marks
            .iter()
            .map(|m| (m.id, m.lines.clone()))
            .collect();
        self.thread_placed = self
            .thread_marks
            .iter()
            .map(|m| (m.id, m.lines.clone()))
            .collect();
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
        self.ask = None;
        // A file tab's step popover gives way for good (the player's comes
        // back once the question closes).
        self.drop_shared_slot(cx);
        self.sync_markers(cx);
        let reused = self
            .popover
            .as_ref()
            .filter(|(p, _)| p.read(cx).question_id() == pending.id)
            .map(|(p, _)| p.clone());
        let popover = match reused {
            Some(popover) => popover,
            None => {
                let (root, path) = (self.root, self.path.clone());
                let popover = cx.new(|cx| {
                    QuestionPopover::new(pending.id, store.clone(), root, path, window, cx)
                });
                let closed =
                    cx.subscribe_in(&popover, window, |this, _, event, window, cx| match event {
                        PopoverEvent::Close => this.close_popover(window, cx),
                    });
                self.popover = Some((popover.clone(), closed));
                popover
            }
        };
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

    /// Close the popover; the keyboard goes back to the code if it was in it.
    pub fn close_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((popover, _)) = self.popover.take() else {
            return;
        };
        let focused = popover.read(cx).contains_focus(window, cx);
        if let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| {
                editor.clear_overlay(cx);
                if focused {
                    editor.focus(window, cx);
                }
            });
        }
        self.restore_step(cx);
        cx.notify();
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
        if self.popover.is_some() {
            self.close_popover(window, cx);
        }
        self.drop_shared_slot(cx);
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
        self.ask = Some((ask.clone(), events));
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
        let (Some((ask, _)), Some(editor)) = (&self.ask, self.editor()) else {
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
    /// in it.
    pub fn close_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ask, _)) = self.ask.take() else {
            return;
        };
        let focused = ask.read(cx).contains_focus(window, cx);
        if let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| {
                editor.clear_overlay(cx);
                if focused {
                    editor.focus(window, cx);
                }
            });
        }
        self.restore_step(cx);
        cx.notify();
    }

    /// The ask popover, if open.
    #[cfg(test)]
    pub fn ask_popover(&self) -> Option<&coqo_ui::gpui::Entity<AskPopover>> {
        self.ask.as_ref().map(|(ask, _)| ask)
    }

    /// The question whose popover is open.
    pub fn popover_question(&self, cx: &App) -> Option<QuestionId> {
        self.popover
            .as_ref()
            .map(|(popover, _)| popover.read(cx).question_id())
    }

    /// The popover, if open.
    #[cfg(test)]
    pub fn popover(&self) -> Option<&coqo_ui::gpui::Entity<QuestionPopover>> {
        self.popover.as_ref().map(|(popover, _)| popover)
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

    /// Show the walkthrough's step popover `view` at step marker `marker`
    /// (at the top without one), scrolling it near the top with `reveal`
    /// and putting the keyboard in `focus`. Replaces a question popover.
    /// Waits for the file to open.
    pub fn show_step(
        &mut self,
        view: AnyView,
        marker: Option<u64>,
        reveal: bool,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask = None;
        self.popover = None;
        self.drop_thread_composer(cx);
        self.step = Some(StepOverlay {
            view,
            marker,
            lines: None,
            reveal,
            focus,
            placed: false,
        });
        self.place_step(window, cx);
    }

    /// Remove the step popover (the markers stay).
    pub fn clear_step(&mut self, cx: &mut Context<Self>) {
        if self.step.take().is_some()
            && self.popover.is_none()
            && self.ask.is_none()
            && let Some(editor) = self.editor().cloned()
        {
            editor.update(cx, |editor, cx| editor.clear_overlay(cx));
        }
        cx.notify();
    }

    /// Whether the step popover is shown in the editor.
    pub fn shows_step(&self) -> bool {
        self.step.as_ref().is_some_and(|s| s.placed) && self.popover.is_none() && self.ask.is_none()
    }

    pub(super) fn place_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor().cloned() else {
            return;
        };
        self.sync_markers(cx);
        let Some(step) = self.step.as_mut() else {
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

    /// Close what shows in the step popover's slot for good: a file tab's
    /// walkthrough step, a review thread's card or its composer.
    pub(super) fn drop_shared_slot(&mut self, cx: &mut Context<Self>) {
        self.drop_file_step(cx);
        self.drop_thread_card(cx);
        self.drop_thread_composer(cx);
    }

    /// Put the step popover back after a question's or the ask popover.
    pub(super) fn restore_step(&mut self, cx: &mut Context<Self>) {
        let (Some(editor), Some(step)) = (self.editor().cloned(), self.step.as_ref()) else {
            return;
        };
        let marker = step
            .marker
            .filter(|id| editor.read(cx).markers().iter().any(|m| m.id == *id));
        let anchor = overlay_anchor(marker, step.lines.clone());
        let view = step.view.clone();
        editor.update(cx, |editor, cx| {
            editor.set_shrinking_overlay(anchor, view, cx)
        });
    }
}
