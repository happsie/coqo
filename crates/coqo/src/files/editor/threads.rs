// SPDX-License-Identifier: Apache-2.0

//! Review threads in an ordinary file tab (#258, board 4): a marker on each
//! thread pinned to the work tree's version of the file, and the diff
//! view's thread card in place on a click ([`ThreadCard`]), with **Open in
//! diff**.
//!
//! - **Which threads:** the workspace's ([`WorkspaceThreads`]) whose anchor
//!   is this root and path at `version: worktree`, found (not orphaned),
//!   with lines. Threads on the index or a revision are not shown: their
//!   text is not the buffer's. Resolved threads show only while "Toggle
//!   resolved review threads in files" shows them, or while their card is
//!   open.
//! - **Where:** the daemon resolves anchors against the saved file. A
//!   marker follows edits while the daemon's lines stay what they were when
//!   it was placed; saving lists the threads again, and the new lines win.
//! - **Starting one** (#311, [`FileEditor::comment_on`]): "Add review
//!   comment" or Alt-click on the ask button opens the diff's composer
//!   ([`ThreadComposer`]) under the lines; "Add to review" starts a pending
//!   thread on them at `version: worktree`, in the root's unstaged diff, and
//!   its card follows. With unsaved edits it waits for a save: the daemon
//!   pins the thread to the saved file.

use std::ops::Range;

use coqo_protocol::methods::{
    git::DiffSide,
    threads::{Thread, ThreadId, ThreadLines, ThreadStatus},
    workspace::RootId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, Hsla, Subscription,
        Window,
    },
};

use super::{
    FileEditor, StepOverlay,
    overlays::{Overlay, OverlayKind},
};
use crate::threads::{
    OpenReviewDiff, ThreadsEvent, WorkspaceThreads,
    overlay::{CardEvent, ComposerEvent, FileLines, ReviewState, ThreadCard, ThreadComposer},
};

/// Marker ids from here up to [`super::STEP_MARKER_BASE`] are review
/// threads' (`THREAD_MARKER_BASE + thread id`); questions' are below.
pub const THREAD_MARKER_BASE: u64 = 1 << 60;

/// The band over a pending thread's lines (as the diff's tint).
const PENDING_BAND: f32 = 0.10;

/// A review thread's marker in this file.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadMark {
    /// At least [`THREAD_MARKER_BASE`].
    pub id: u64,
    pub thread: ThreadId,
    /// 0-based, `end` exclusive, as the daemon resolved them.
    pub lines: Range<u32>,
    pub color: Hsla,
    /// The band's strength over its lines (0: none).
    pub band: f32,
    pub resolved: bool,
}

/// The thread card open in a file tab.
pub(super) struct OpenCard {
    pub(super) card: Entity<ThreadCard>,
    _events: Subscription,
}

/// The composer of a new thread open in a file tab (#311).
pub(super) struct OpenComposer {
    #[cfg(test)]
    pub(super) view: Entity<ThreadComposer>,
    /// Its field's focus, to give the keyboard back to the code on close.
    pub(super) field: FocusHandle,
    _events: Subscription,
}

/// Why "Add to review" waits while the tab has unsaved edits.
pub const UNSAVED_NOTE: &str = "Save the file first: review comments are pinned to the saved file.";

/// The 0-based lines `t` is on in the work tree's `root`/`path`, if it
/// shows in that file's tab.
pub fn file_lines(t: &Thread, root: RootId, path: &str) -> Option<Range<u32>> {
    let a = &t.anchor;
    if a.root != root || a.path != path || a.version != DiffSide::Worktree || a.is_orphaned() {
        return None;
    }
    // 1-based, inclusive.
    let l = a.lines?;
    let start = l.start.saturating_sub(1);
    Some(start..l.end.max(start + 1))
}

impl FileEditor {
    /// Follow the workspace's review threads (from `new`).
    pub(super) fn follow_threads(
        store: &Entity<WorkspaceThreads>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            store,
            window,
            |this, _, event: &ThreadsEvent, window, cx| match event {
                ThreadsEvent::Changed => this.threads_changed(window, cx),
            },
        )
    }

    /// The review threads marked in this file.
    #[cfg(test)]
    pub fn thread_marks(&self) -> &[ThreadMark] {
        &self.thread_marks
    }

    /// The thread card open in this tab, if any.
    #[cfg(test)]
    pub fn thread_card(&self) -> Option<&Entity<ThreadCard>> {
        self.open_card().map(|c| &c.card)
    }

    /// The card that owns the overlay, if one does.
    fn open_card(&self) -> Option<&OpenCard> {
        match &self.overlay {
            Overlay::ThreadCard { open, .. } => Some(open),
            _ => None,
        }
    }

    /// The markers and the open card follow the store.
    pub(super) fn threads_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(marks) = self.marks_now(cx) else {
            return;
        };
        let open = self.open_card().map(|c| c.card.read(cx).thread());
        let gone = open.is_some_and(|id| !marks.iter().any(|m| m.thread == id));
        self.thread_marks = marks;
        if gone {
            self.close_thread_card(window, cx);
        } else {
            self.sync_markers(cx);
        }
        self.open_pending_card(window, cx);
        cx.notify();
    }

    /// Mark the threads as the store has them now (the open card's
    /// resolved thread among them).
    pub(super) fn sync_thread_marks(&mut self, cx: &mut Context<Self>) {
        if let Some(marks) = self.marks_now(cx) {
            self.thread_marks = marks;
            self.sync_markers(cx);
        }
    }

    /// This file's thread markers as the store has them now. `None` where
    /// threads are not shown.
    fn marks_now(&self, cx: &App) -> Option<Vec<ThreadMark>> {
        if self.walkthrough_host {
            return None;
        }
        let store = self.threads.clone()?;
        let open = self.open_card().map(|c| c.card.read(cx).thread());
        let p = cx.tokens().palette.clone();
        let (root, path) = (self.root, self.path.as_str());
        let store = store.read(cx);
        let shown = store.shows_resolved();
        let marks: Vec<ThreadMark> = store
            .all()
            .into_iter()
            .filter_map(|t| {
                let lines = file_lines(t, root, path)?;
                let resolved = t.status == ThreadStatus::Resolved;
                if resolved && !shown && open != Some(t.id) {
                    return None;
                }
                let pending = t.pending().next().is_some();
                let color = if pending {
                    p.sand
                } else if resolved {
                    p.sage
                } else {
                    p.blue
                };
                Some(ThreadMark {
                    id: THREAD_MARKER_BASE + t.id.0,
                    thread: t.id,
                    lines,
                    color: color.hsla(),
                    band: if pending { PENDING_BAND } else { 0. },
                    resolved,
                })
            })
            .collect();
        Some(marks)
    }

    /// A click on marker `id`: open its thread's card here. `false` if it
    /// isn't one of this tab's threads.
    pub(super) fn thread_clicked(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(thread) = self
            .thread_marks
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.thread)
        else {
            return false;
        };
        self.open_thread_card(thread, window, cx);
        true
    }

    /// Open thread `thread`'s card at its lines, with the keyboard in its
    /// reply field.
    pub fn open_thread_card(
        &mut self,
        thread: ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_thread_card_with(thread, true, window, cx);
    }

    /// Open thread `thread`'s card at its lines, with the keyboard in its
    /// reply field with `reply`, else on the card (`Esc` closes it).
    fn open_thread_card_with(
        &mut self,
        thread: ThreadId,
        reply: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mark) = self.thread_marks.iter().find(|m| m.thread == thread) else {
            return;
        };
        let marker = mark.id;
        let Some(review) = self.review_state(window, cx) else {
            return;
        };
        self.take_slot(OverlayKind::ThreadCard, window, cx);
        if reply && review.read(cx).store().read(cx).get(thread).is_some() {
            // The keyboard goes to its reply field: make it now.
            review.update(cx, |r, cx| {
                r.ensure_reply(thread, window, cx);
            });
        }
        let card = cx.new(|cx| ThreadCard::new(review, thread, cx));
        let events = cx.subscribe_in(&card, window, |this, _, event: &CardEvent, window, cx| {
            this.card_event(*event, window, cx)
        });
        let focus = if reply {
            card.read(cx).focus_target(cx)
        } else {
            card.read(cx).card_focus()
        };
        self.overlay = Overlay::ThreadCard {
            open: OpenCard {
                card: card.clone(),
                _events: events,
            },
            at: StepOverlay {
                view: card.into(),
                marker: Some(marker),
                lines: None,
                reveal: false,
                focus: Some(focus),
                placed: false,
            },
        };
        // A resolved thread shows while its card is open.
        self.sync_thread_marks(cx);
        self.place_step(window, cx);
    }

    /// The state of this tab's cards and composer, made on first use.
    fn review_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ReviewState>> {
        let store = self.threads.clone()?;
        Some(match &self.thread_review {
            Some(review) => review.clone(),
            None => {
                let review = cx.new(|cx| ReviewState::standalone(store, window, cx));
                self.thread_review = Some(review.clone());
                review
            }
        })
    }

    // ---- starting a thread (#311) ---------------------------------------------

    /// The composer open in this tab, if any.
    #[cfg(test)]
    pub fn thread_composer(&self) -> Option<&Entity<ThreadComposer>> {
        match &self.overlay {
            Overlay::Composer { open, .. } => Some(&open.view),
            _ => None,
        }
    }

    /// The state behind this tab's cards and composer, once made.
    #[cfg(test)]
    pub fn review(&self) -> Option<&Entity<ReviewState>> {
        self.thread_review.as_ref()
    }

    /// Start a review comment on the selected lines (the cursor's line
    /// without a selection): [`crate::threads::AddReviewComment`].
    pub(super) fn comment_on_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor() else {
            return;
        };
        let lines = editor.read(cx).selected_lines(cx);
        self.comment_on(lines, window, cx);
    }

    /// Open the diff's composer under `lines` (0-based, `end` exclusive),
    /// with the keyboard in it. "Add to review" starts a pending thread on
    /// them, on the work tree's version of the file, in the root's unstaged
    /// diff. Not in a walkthrough player's own tab, which shows no review
    /// threads.
    pub fn comment_on(&mut self, lines: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.walkthrough_host || self.editor().is_none() {
            return;
        }
        let Some(review) = self.review_state(window, cx) else {
            return;
        };
        self.take_slot(OverlayKind::Composer, window, cx);
        self.card_pending = None;
        let end = lines.end.max(lines.start + 1);
        let target = FileLines {
            root: self.root,
            path: self.path.clone(),
            lines: ThreadLines {
                start: lines.start as u32 + 1,
                end: end as u32,
            },
        };
        review.update(cx, |s, cx| s.open_file_composer(target, window, cx));
        let Some(field) = review
            .read(cx)
            .composer_input()
            .map(|i| i.read(cx).focus_handle(cx))
        else {
            // Nothing to show: what had the slot is gone from the editor too.
            self.close_slot(window, cx);
            return;
        };
        let view = cx.new(|cx| ThreadComposer::new(review.clone(), cx));
        let events = cx.subscribe_in(
            &review,
            window,
            |this, _, event: &ComposerEvent, window, cx| this.composer_event(*event, window, cx),
        );
        self.overlay = Overlay::Composer {
            open: OpenComposer {
                #[cfg(test)]
                view: view.clone(),
                field,
                _events: events,
            },
            at: StepOverlay {
                view: view.into(),
                marker: None,
                lines: Some(lines.start..end),
                reveal: false,
                focus: None,
                placed: false,
            },
        };
        self.sync_composer_blocked(cx);
        self.place_step(window, cx);
    }

    fn composer_event(
        &mut self,
        event: ComposerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            ComposerEvent::Closed => self.close_thread_composer(window, cx),
            ComposerEvent::Added(thread) => {
                // The composer gives way to the new thread's card, once it
                // is marked here.
                self.close_thread_composer(window, cx);
                self.card_pending = Some(thread);
                self.open_pending_card(window, cx);
            }
        }
    }

    /// Open the card of the thread just added here, if it is marked yet.
    fn open_pending_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.card_pending else {
            return;
        };
        if self.thread_marks.iter().any(|m| m.thread == thread) {
            self.card_pending = None;
            self.open_thread_card_with(thread, false, window, cx);
        }
    }

    /// Close the composer; the keyboard goes back to the code if it was in
    /// it.
    pub fn close_thread_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::Composer { .. }) {
            self.close_slot(window, cx);
        }
    }

    /// The composer let go of the slot: its draft goes.
    pub(super) fn composer_closed(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = self.thread_review.clone() {
            review.update(cx, |s, cx| {
                s.close_composer(cx);
                s.set_composer_blocked(None, cx);
            });
        }
    }

    /// "Add to review" waits while the tab has unsaved edits: the daemon
    /// pins the thread to the saved file, whose lines may differ.
    pub(super) fn sync_composer_blocked(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Overlay::Composer { .. }) {
            return;
        }
        let Some(review) = self.thread_review.clone() else {
            return;
        };
        let reason = self.is_dirty().then(|| UNSAVED_NOTE.to_owned());
        review.update(cx, |s, cx| s.set_composer_blocked(reason, cx));
    }

    /// Close the card; the keyboard goes back to the code if it was in it.
    /// A resolved thread shown only while it was open goes.
    pub fn close_thread_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Overlay::ThreadCard { .. }) {
            return;
        }
        self.close_slot(window, cx);
        // A thread added in the composer meanwhile may be marked now.
        self.open_pending_card(window, cx);
    }

    fn card_event(&mut self, event: CardEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            CardEvent::Close => self.close_thread_card(window, cx),
            CardEvent::OpenInDiff => {
                self.close_thread_card(window, cx);
                window.dispatch_action(
                    Box::new(OpenReviewDiff {
                        workspace: self.workspace.0.clone(),
                        diff: crate::threads::unstaged_diff(self.root),
                        path: Some(self.path.clone()),
                    }),
                    cx,
                );
            }
        }
    }

    /// List the threads again: the saved file is what the daemon resolves
    /// their anchors against.
    pub(super) fn relist_threads(&mut self, cx: &mut Context<Self>) {
        if let Some(store) = self.threads.clone() {
            store.update(cx, |store, cx| store.relist(cx));
        }
    }
}
