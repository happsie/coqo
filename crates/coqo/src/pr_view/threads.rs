// SPDX-License-Identifier: Apache-2.0

//! A change request's review threads in the shared diff (board 4's thread
//! card, board 5's PR view), and the user's review of it (#107).
//!
//! - **The model.** The threads are the unified thread model's
//!   ([`Thread`], `threads/*`, ADR 0022) with [`Backend::Host`] and their
//!   host side ([`HostThread`]), as `prs/threads` imports them (#257).
//! - **Where a thread shows.** Under its last line, on its side: an `old`
//!   thread (GitHub's `LEFT`) on the base's line (numbered at the merge
//!   base), a `new` one (`RIGHT`) on the head's. A thread on the whole
//!   file, or an outdated one (an orphaned anchor), shows under the file's
//!   header, with the hunk it was written on.
//! - **Outdated** threads say so ("OUTDATED"); **resolved** ones fold to
//!   one line, and "Show" opens them.
//! - **The pending review.** Every comment the user writes here goes into
//!   their pending review on the host and shows "PENDING" until they
//!   submit it from the footer ([`super::review`]): a new thread from the
//!   `+` beside a line or a selection (the composer, with "Suggest a
//!   change" pre-filled with the head's lines), a comment on the file
//!   ("Comment on file" in the diff's header), and replies. The user's
//!   pending comments can be edited and deleted. **Resolve** and
//!   **Unresolve** are the exception: they take effect on the host at
//!   once, and their tooltip says so.
//! - The gutter has a marker on each placed thread's first line; the file
//!   list shows each file's open threads.
//! - **AI drafts** (#110): the comments a review skill proposed, kept by
//!   coqod and never on the host, show in the diff like threads, as board
//!   5's dashed "AI DRAFT" card ([`super::drafts`]). **Add to my review**
//!   makes one pending thread of it (marked "from AI draft"), **Edit**
//!   opens the composer with its text first, **Discard** throws it away.
//!   A draft made for an older head says so and can only be discarded.
//!   Nothing is accepted or posted by itself.
//!
//! [`Backend::Host`]: coqo_protocol::methods::threads::Backend::Host
//! [`HostThread`]: coqo_protocol::methods::threads::HostThread

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::{
    ai_review::{
        AcceptDraftParams, AcceptDraftResult, AiDraft, DraftChange, DraftChangeKind, DraftEdit,
        DraftId, DraftState, DraftsResult,
    },
    git::FileDiff,
    inbox::{ChangeRef, HostCapabilities},
    prs::{CreateThreadParams, PrOverview, PrVerdict, SubmitReviewParams},
    threads::{
        Author, Comment, CommentId, Thread, ThreadId, ThreadLines, ThreadSide, ThreadStatus,
    },
};
use coqo_ui::{
    ActiveTokens as _,
    diff::{GutterMarker, LineRange, LineRef, LineTint, Side, Slot, SlotTarget},
    gpui::{
        AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, EventEmitter,
        Focusable as _, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
        WeakEntity, Window, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    text::markdown,
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, primary, raised, tooltip},
};

use super::backend::{Backend, PrResult};
use super::{author_letter, provider_name};
use crate::alerts::{age, now_ms};
use crate::diff::{DiffOverlay, DiffView};

/// Where a write's error shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// On a thread's card.
    Thread(ThreadId),
    /// In the composer.
    Composer,
    /// In the review footer.
    Review,
    /// On an AI draft's card.
    Draft(DraftId),
}

/// What the state tells the PR view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewEvent {
    /// The review was submitted: read the overview and conversation again.
    Submitted,
}

/// A text field open on a thread: a reply, or an edit of a comment.
struct Field {
    thread: ThreadId,
    comment: Option<CommentId>,
    input: Entity<PromptInput>,
    _events: Subscription,
}

/// The composer of a new thread.
struct Composer {
    path: String,
    side: ThreadSide,
    /// `None`: on the whole file.
    lines: Option<ThreadLines>,
    input: Entity<PromptInput>,
    /// The suggested change, while "Suggest a change" is on.
    suggestion: Option<Entity<PromptInput>>,
    /// The AI draft being edited: the composer adds it, edited.
    draft: Option<DraftId>,
    _events: Vec<Subscription>,
}

/// The threads of one change request, the fields open on them, and the
/// user's review.
pub struct PrThreadsState {
    id: ChangeRef,
    backend: Backend,
    threads: Vec<Thread>,
    expanded: HashSet<ThreadId>,
    /// `GitHub`, for "on GitHub · 1h" and "Submit to GitHub".
    provider: String,
    caps: HostCapabilities,
    /// The overview is in: the capabilities and the viewer are known.
    loaded: bool,
    /// The user opened their own change request.
    own: bool,
    diff: Option<WeakEntity<DiffView>>,
    /// The file the diff shows (its `FileSelected`), for "Comment on file".
    shown: Option<String>,
    reply: Option<Field>,
    edit: Option<Field>,
    composer: Option<Composer>,
    verdict: PrVerdict,
    summary: Entity<PromptInput>,
    confirm_discard: bool,
    busy: bool,
    error: Option<(Place, String)>,
    /// "Submitted to GitHub · Approved", after a submit.
    submitted: Option<String>,
    /// The AI review's drafts (#110), oldest first, and the head coqod
    /// checked them against.
    drafts: Vec<AiDraft>,
    drafts_head: Option<String>,
    _write: Option<Task<()>>,
    _summary: Subscription,
}

impl std::fmt::Debug for PrThreadsState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrThreadsState")
            .field("threads", &self.threads.len())
            .field("verdict", &self.verdict)
            .field("busy", &self.busy)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<ReviewEvent> for PrThreadsState {}

/// The tooltip of Resolve / Unresolve: it is not part of the review.
pub fn resolve_tip(provider: &str, resolved: bool) -> String {
    let what = if resolved { "Reopens" } else { "Resolves" };
    format!("{what} the thread on {provider} right away, not when you submit your review")
}

fn diff_side(s: ThreadSide) -> Side {
    match s {
        ThreadSide::Old => Side::Old,
        ThreadSide::New => Side::New,
    }
}

fn thread_side(s: Side) -> ThreadSide {
    match s {
        Side::Old => ThreadSide::Old,
        Side::New => ThreadSide::New,
    }
}

fn resolved(t: &Thread) -> bool {
    t.status == ThreadStatus::Resolved
}

/// The code it was written on changed since: shown on the file.
fn outdated(t: &Thread) -> bool {
    t.host.as_ref().is_some_and(|h| h.outdated) || t.anchor.is_orphaned()
}

fn can_resolve(t: &Thread) -> bool {
    t.host.as_ref().is_some_and(|h| h.can_resolve)
}

fn can_reply(t: &Thread) -> bool {
    t.host.as_ref().is_some_and(|h| h.can_reply)
}

/// Whether `diff` has line `line` (1-based) of `side`.
fn has_line(diff: &FileDiff, side: Side, line: u32) -> bool {
    diff.hunks.iter().any(|h| {
        h.lines.iter().any(|l| match side {
            Side::Old => l.old_line == Some(line),
            Side::New => l.new_line == Some(line),
        })
    })
}

/// The text of `lines` of the head in `diff`, for a suggested change.
pub fn head_lines(diff: &FileDiff, lines: ThreadLines) -> String {
    let mut out: Vec<&str> = Vec::new();
    for l in diff.hunks.iter().flat_map(|h| &h.lines) {
        if l.new_line
            .is_some_and(|n| n >= lines.start && n <= lines.end)
        {
            out.push(&l.text);
        }
    }
    out.join("\n")
}

/// The lines a selection (diff coordinates) comments on: its last side,
/// from its first line on that side.
fn range_lines(r: &LineRange, multi: bool) -> (ThreadSide, ThreadLines) {
    let side = r.end.0;
    let (start, end) = if r.start.0 == side {
        (r.start.1.min(r.end.1), r.start.1.max(r.end.1))
    } else {
        (r.end.1, r.end.1)
    };
    let start = if multi { start } else { end };
    (thread_side(side), ThreadLines { start, end })
}

impl PrThreadsState {
    pub fn new(
        id: ChangeRef,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let summary = cx.new(|cx| PromptInput::new("Leave a summary (optional)", 1, 6, window, cx));
        let events = cx.subscribe(&summary, |this, _, event: &PromptInputEvent, cx| {
            if *event == PromptInputEvent::Changed {
                if this.error.is_some_and_place(Place::Review) {
                    this.error = None;
                }
                cx.notify();
            }
        });
        Self {
            provider: provider_name(&id.repo.provider).to_owned(),
            id,
            backend,
            threads: Vec::new(),
            expanded: HashSet::new(),
            caps: HostCapabilities::default(),
            loaded: false,
            own: false,
            diff: None,
            shown: None,
            reply: None,
            edit: None,
            composer: None,
            verdict: PrVerdict::Comment,
            summary,
            confirm_discard: false,
            busy: false,
            error: None,
            submitted: None,
            drafts: Vec::new(),
            drafts_head: None,
            _write: None,
            _summary: events,
        }
    }

    // ---- AI drafts (#110) ----------------------------------------------------------

    /// The drafts as coqod has them.
    pub fn set_drafts(&mut self, r: DraftsResult, cx: &mut Context<Self>) {
        self.drafts = r.drafts;
        self.drafts_head = Some(r.head_sha);
        cx.notify();
    }

    /// A draft was added, accepted or discarded (`prs/draftChanges`).
    pub fn draft_changed(&mut self, change: DraftChange, cx: &mut Context<Self>) {
        let mut d = change.draft;
        match change.kind {
            DraftChangeKind::Added | DraftChangeKind::Accepted => {
                d.outdated = self.drafts_head.as_ref().is_some_and(|h| *h != d.head_sha);
                match self.drafts.iter_mut().find(|x| x.id == d.id) {
                    Some(x) => *x = d,
                    None => self.drafts.push(d),
                }
            }
            DraftChangeKind::Discarded => self.drafts.retain(|x| x.id != d.id),
        }
        cx.notify();
    }

    pub fn drafts(&self) -> &[AiDraft] {
        &self.drafts
    }

    /// The drafts still to accept or discard.
    pub fn open_drafts(&self) -> impl Iterator<Item = &AiDraft> {
        self.drafts.iter().filter(|d| d.state == DraftState::Open)
    }

    pub fn open_draft_count(&self) -> usize {
        self.open_drafts().count()
    }

    /// Thread `id` was made from an accepted AI draft.
    pub fn is_ai_thread(&self, id: ThreadId) -> bool {
        self.drafts.iter().any(|d| d.thread == Some(id))
    }

    /// Accepted AI drafts still pending in the user's review.
    pub fn accepted_draft_count(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| self.is_ai_thread(t.id))
            .filter(|t| t.comments.first().is_some_and(|c| c.pending))
            .count()
    }

    /// The user's own pending comments (not accepted AI drafts).
    pub fn own_pending_count(&self) -> usize {
        self.pending_count()
            .saturating_sub(self.accepted_draft_count())
    }

    /// Draft `d` can be added to the review (as it is, or edited).
    pub fn can_accept(&self, d: &AiDraft) -> bool {
        self.can_write() && !self.busy && d.state == DraftState::Open && !d.outdated
    }

    /// The draft the composer is editing.
    pub fn editing_draft(&self) -> Option<DraftId> {
        self.composer.as_ref().and_then(|c| c.draft)
    }

    fn draft_accepted(&mut self, done: AcceptDraftResult) {
        self.upsert(done.thread);
        let mut d = done.draft;
        d.outdated = false;
        match self.drafts.iter_mut().find(|x| x.id == d.id) {
            Some(x) => *x = d,
            None => self.drafts.push(d),
        }
    }

    /// "Add to my review": the draft as it is becomes a pending thread.
    /// Only ever on the user's click.
    pub fn accept_draft(&mut self, id: DraftId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.drafts.iter().find(|d| d.id == id) else {
            return;
        };
        if !self.can_accept(d) {
            return;
        }
        let params = AcceptDraftParams {
            draft: id,
            edit: None,
        };
        let task = self.backend.accept_draft(&self.id, params, cx);
        self.run(Place::Draft(id), task, window, cx, |this, done, _, _| {
            this.draft_accepted(done);
        });
    }

    /// "Edit": the composer on the draft's lines, with its text (and its
    /// suggested change) to change before adding it.
    pub fn edit_draft(&mut self, id: DraftId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.drafts.iter().find(|d| d.id == id).cloned() else {
            return;
        };
        if !self.can_accept(&d) {
            return;
        }
        self.open_composer_on(
            d.path.clone(),
            d.side,
            d.lines,
            Some((id, d.comment_body(), d.suggestion.clone())),
            window,
            cx,
        );
    }

    /// "Discard": coqod forgets the draft. Nothing reaches the host.
    pub fn discard_draft(&mut self, id: DraftId, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let task = self.backend.discard_draft(&self.id, id, cx);
        self.run(
            Place::Draft(id),
            task,
            window,
            cx,
            move |this, (), _, cx| {
                this.drafts.retain(|d| d.id != id);
                if this.editing_draft() == Some(id) {
                    this.close_composer(cx);
                }
            },
        );
    }

    pub fn set_threads(&mut self, threads: Vec<Thread>, cx: &mut Context<Self>) {
        self.threads = threads;
        let ids: HashSet<ThreadId> = self.threads.iter().map(|t| t.id).collect();
        if self
            .reply
            .as_ref()
            .is_some_and(|f| !ids.contains(&f.thread))
        {
            self.reply = None;
        }
        if self.edit.as_ref().is_some_and(|f| !ids.contains(&f.thread)) {
            self.edit = None;
        }
        cx.notify();
    }

    /// What the host can do, and whose change request it is.
    pub fn set_overview(&mut self, o: &PrOverview, cx: &mut Context<Self>) {
        self.caps = o.capabilities;
        self.own = match (&o.viewer, &o.details.author) {
            (Some(viewer), Some(author)) => viewer.eq_ignore_ascii_case(&author.login),
            _ => false,
        };
        self.loaded = true;
        if !self.verdicts().contains(&self.verdict) {
            self.verdict = PrVerdict::Comment;
        }
        cx.notify();
    }

    /// The file the diff shows.
    pub fn set_shown(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.shown = path;
        cx.notify();
    }

    /// The Files tab's diff, for the lines of a suggested change.
    pub fn set_diff(&mut self, diff: WeakEntity<DiffView>) {
        self.diff = Some(diff);
    }

    /// Open a folded resolved thread, or fold it again.
    pub fn toggle_expanded(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        cx.notify();
    }

    pub fn is_expanded(&self, id: ThreadId) -> bool {
        self.expanded.contains(&id)
    }

    /// Where each thread of `path` shows in `diff`.
    pub fn placed(&self, path: &str, diff: &FileDiff) -> Vec<Placed> {
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, t)| t.anchor.path == path)
            .map(|(ix, t)| place(ix, t, diff))
            .collect()
    }

    // ---- what the footer reads -------------------------------------------------

    /// The host's display name ("GitHub").
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Comments can be written: the host holds them in a pending review.
    pub fn can_write(&self) -> bool {
        self.loaded && self.caps.pending_reviews
    }

    /// The user's pending comments.
    pub fn pending_count(&self) -> usize {
        self.threads.iter().flat_map(|t| t.pending()).count()
    }

    /// The verdicts the user can pick: no approval or request for changes
    /// on their own change request, and only what the host has.
    pub fn verdicts(&self) -> Vec<PrVerdict> {
        let mut v = vec![PrVerdict::Comment];
        if self.caps.review_verdicts && !self.own {
            v.push(PrVerdict::Approve);
            if self.caps.request_changes {
                v.push(PrVerdict::RequestChanges);
            }
        }
        v
    }

    pub fn verdict(&self) -> PrVerdict {
        self.verdict
    }

    pub fn summary(&self) -> &Entity<PromptInput> {
        &self.summary
    }

    pub fn confirming_discard(&self) -> bool {
        self.confirm_discard
    }

    pub fn submitted(&self) -> Option<&str> {
        self.submitted.as_deref()
    }

    /// The error of the last write at `place`.
    pub fn error_at(&self, place: Place) -> Option<&str> {
        self.error
            .as_ref()
            .filter(|(p, _)| *p == place)
            .map(|(_, e)| e.as_str())
    }

    /// Something to submit: a pending comment, a summary, or an approval.
    pub fn can_submit(&self, cx: &App) -> bool {
        self.can_write()
            && !self.busy
            && (self.pending_count() > 0
                || self.verdict == PrVerdict::Approve
                || !self.summary.read(cx).text(cx).trim().is_empty())
    }

    #[cfg(test)]
    pub fn reply_input(&self) -> Option<&Entity<PromptInput>> {
        self.reply.as_ref().map(|f| &f.input)
    }

    #[cfg(test)]
    pub fn edit_input(&self) -> Option<&Entity<PromptInput>> {
        self.edit.as_ref().map(|f| &f.input)
    }

    #[cfg(test)]
    pub fn composer_inputs(&self) -> Option<(&Entity<PromptInput>, Option<&Entity<PromptInput>>)> {
        self.composer
            .as_ref()
            .map(|c| (&c.input, c.suggestion.as_ref()))
    }

    // ---- writes ------------------------------------------------------------------

    /// Run `task` (one write), then `done` with its answer; its error shows
    /// at `at`. One write at a time.
    fn run<T: 'static>(
        &mut self,
        at: Place,
        task: PrResult<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.busy = true;
        self.error = None;
        self._write = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(v) => done(this, v, window, cx),
                    Err(e) => this.error = Some((at, e.message())),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Put `t` in the list (in place of its old self).
    fn upsert(&mut self, t: Thread) {
        match self.threads.iter_mut().find(|x| x.id == t.id) {
            Some(x) => *x = t,
            None => self.threads.push(t),
        }
    }

    fn field(
        &mut self,
        placeholder: &'static str,
        text: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        submit: fn(&mut Self, &mut Window, &mut Context<Self>),
        cancel: fn(&mut Self, &mut Context<Self>),
    ) -> (Entity<PromptInput>, Subscription) {
        let input = cx.new(|cx| {
            let mut i = PromptInput::new(placeholder, 1, 8, window, cx);
            if let Some(text) = text {
                i.set_text(text, window, cx);
            }
            i
        });
        let events = cx.subscribe_in(
            &input,
            window,
            move |this, _, event: &PromptInputEvent, window, cx| match event {
                PromptInputEvent::Submit => submit(this, window, cx),
                PromptInputEvent::Cancel => cancel(this, cx),
                _ => {}
            },
        );
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        (input, events)
    }

    /// Open the reply field of thread `id`.
    pub fn start_reply(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_write() {
            return;
        }
        let (input, events) = self.field(
            "Add to this thread",
            None,
            window,
            cx,
            Self::send_reply,
            Self::cancel_reply,
        );
        self.reply = Some(Field {
            thread: id,
            comment: None,
            input,
            _events: events,
        });
        cx.notify();
    }

    pub fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        self.reply = None;
        cx.notify();
    }

    /// Add the reply field's text to the thread, in the pending review.
    pub fn send_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &self.reply else { return };
        let (thread, body) = (f.thread, f.input.read(cx).text(cx));
        if body.trim().is_empty() || self.busy {
            return;
        }
        let task = self.backend.reply(&self.id, thread, body, cx);
        self.run(Place::Thread(thread), task, window, cx, |this, t, _, _| {
            this.upsert(t);
            this.reply = None;
        });
    }

    /// Edit pending comment `comment` of thread `thread` in place.
    pub fn start_edit(
        &mut self,
        thread: ThreadId,
        comment: CommentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(body) = self
            .threads
            .iter()
            .flat_map(|t| &t.comments)
            .find(|c| c.id == comment)
            .map(|c| c.body.clone())
        else {
            return;
        };
        let (input, events) = self.field(
            "Edit your comment",
            Some(body),
            window,
            cx,
            Self::save_edit,
            Self::cancel_edit,
        );
        self.edit = Some(Field {
            thread,
            comment: Some(comment),
            input,
            _events: events,
        });
        cx.notify();
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.edit = None;
        cx.notify();
    }

    pub fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &self.edit else { return };
        let (thread, comment, body) = (f.thread, f.comment, f.input.read(cx).text(cx));
        let Some(comment) = comment else { return };
        if body.trim().is_empty() || self.busy {
            return;
        }
        let task = self.backend.edit_comment(&self.id, comment, body, cx);
        self.run(Place::Thread(thread), task, window, cx, |this, t, _, _| {
            this.upsert(t);
            this.edit = None;
        });
    }

    /// Delete one of the user's pending comments (its thread too, when it
    /// was the only one).
    pub fn delete_comment(
        &mut self,
        thread: ThreadId,
        comment: CommentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let task = self.backend.delete_comment(&self.id, comment, cx);
        self.run(
            Place::Thread(thread),
            task,
            window,
            cx,
            move |this, left, _, _| match left {
                Some(t) => this.upsert(t),
                None => this.threads.retain(|t| t.id != thread),
            },
        );
    }

    /// Resolve thread `id`, or reopen it: at once, on the host.
    pub fn toggle_resolved(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.threads.iter().find(|t| t.id == id) else {
            return;
        };
        if self.busy || !self.caps.resolvable_threads || !can_resolve(t) {
            return;
        }
        let task = self.backend.set_resolved(&self.id, id, !resolved(t), cx);
        self.run(Place::Thread(id), task, window, cx, move |this, t, _, _| {
            this.expanded.remove(&id);
            this.upsert(t);
        });
    }

    // ---- the composer ----------------------------------------------------------

    /// Open the composer on `range` (diff coordinates) and focus it.
    pub fn open_composer(
        &mut self,
        range: &LineRange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (side, lines) = range_lines(range, self.caps.multi_line_threads);
        self.open_composer_on(range.path.to_string(), side, Some(lines), None, window, cx);
    }

    /// Open the composer on the whole of file `path`.
    pub fn open_file_composer(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.caps.file_threads {
            return;
        }
        self.open_composer_on(path, ThreadSide::New, None, None, window, cx);
    }

    /// `draft`: the AI draft being edited, with its text and suggested
    /// change.
    fn open_composer_on(
        &mut self,
        path: String,
        side: ThreadSide,
        lines: Option<ThreadLines>,
        draft: Option<(DraftId, String, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_write() {
            return;
        }
        let (draft, text, suggested) = match draft {
            Some((id, text, suggestion)) => (Some(id), Some(text), suggestion),
            None => (None, None, None),
        };
        let suggestion = suggested.map(|text| {
            cx.new(|cx| {
                let mut i = PromptInput::new("The lines as they should read", 2, 14, window, cx);
                i.set_text(text, window, cx);
                i
            })
        });
        let (input, events) = self.field(
            "Leave a comment",
            text,
            window,
            cx,
            Self::submit_composer,
            Self::close_composer,
        );
        self.composer = Some(Composer {
            path,
            side,
            lines,
            input,
            suggestion,
            draft,
            _events: vec![events],
        });
        self.error = None;
        cx.notify();
    }

    pub fn close_composer(&mut self, cx: &mut Context<Self>) {
        self.composer = None;
        if self.error.is_some_and_place(Place::Composer) {
            self.error = None;
        }
        cx.notify();
    }

    /// Whether the composer can suggest a change: lines of the head, on a
    /// host with suggestions.
    fn can_suggest(&self) -> bool {
        self.caps.suggestions
            && self
                .composer
                .as_ref()
                .is_some_and(|c| c.side == ThreadSide::New && c.lines.is_some())
    }

    /// Turn "Suggest a change" on (an editor pre-filled with the lines as
    /// they are at the head) or off.
    pub fn toggle_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_suggest() {
            return;
        }
        let Some(c) = self.composer.as_mut() else {
            return;
        };
        if c.suggestion.take().is_some() {
            cx.notify();
            return;
        }
        let text = match (&self.diff, c.lines) {
            (Some(diff), Some(lines)) => diff
                .upgrade()
                .and_then(|d| d.read(cx).file_diff(&c.path).map(|f| head_lines(f, lines)))
                .unwrap_or_default(),
            _ => String::new(),
        };
        let input = cx.new(|cx| {
            let mut i = PromptInput::new("The lines as they should read", 2, 14, window, cx);
            i.set_text(text, window, cx);
            i
        });
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        c.suggestion = Some(input);
        cx.notify();
    }

    /// Add the composer's thread to the pending review.
    pub fn submit_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.composer else { return };
        let body = c.input.read(cx).text(cx);
        let suggestion = c.suggestion.as_ref().map(|s| s.read(cx).text(cx));
        if self.busy || (suggestion.is_none() && body.trim().is_empty()) {
            return;
        }
        if let Some(draft) = c.draft {
            let params = AcceptDraftParams {
                draft,
                edit: Some(DraftEdit { body, suggestion }),
            };
            let task = self.backend.accept_draft(&self.id, params, cx);
            self.run(Place::Composer, task, window, cx, |this, done, _, _| {
                this.draft_accepted(done);
                this.composer = None;
            });
            return;
        }
        let params = CreateThreadParams {
            id: self.id.clone(),
            path: c.path.clone(),
            side: c.side,
            lines: c.lines,
            body,
            suggestion,
        };
        let task = self.backend.create_thread(params, cx);
        self.run(Place::Composer, task, window, cx, |this, t, _, _| {
            this.upsert(t);
            this.composer = None;
        });
    }

    // ---- the review ------------------------------------------------------------

    pub fn set_verdict(&mut self, verdict: PrVerdict, cx: &mut Context<Self>) {
        if self.verdicts().contains(&verdict) {
            self.verdict = verdict;
            if self.error.is_some_and_place(Place::Review) {
                self.error = None;
            }
            cx.notify();
        }
    }

    /// Ask, in the page, before discarding the pending review.
    pub fn ask_discard(&mut self, cx: &mut Context<Self>) {
        self.confirm_discard = true;
        cx.notify();
    }

    pub fn keep_review(&mut self, cx: &mut Context<Self>) {
        self.confirm_discard = false;
        cx.notify();
    }

    /// Throw the pending review away on the host (after the confirmation).
    pub fn discard_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.confirm_discard = false;
        let task = self.backend.discard_review(&self.id, cx);
        self.run(Place::Review, task, window, cx, |this, list, _, cx| {
            this.composer = None;
            this.reply = None;
            this.edit = None;
            this.set_threads(list.threads, cx);
        });
    }

    /// Submit the review with the verdict and the summary. Only ever on
    /// the user's click.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_submit(cx) {
            return;
        }
        let body = self.summary.read(cx).text(cx);
        let params = SubmitReviewParams {
            id: self.id.clone(),
            verdict: self.verdict,
            body: (!body.trim().is_empty()).then_some(body),
        };
        let task = self.backend.submit_review(params, cx);
        self.run(Place::Review, task, window, cx, |this, done, window, cx| {
            use coqo_protocol::methods::prs::PrReviewState as S;
            let what = match done.review.state {
                S::Approved => "Approved",
                S::ChangesRequested => "Changes requested",
                _ => "Commented",
            };
            this.submitted = Some(format!("Submitted to {} · {what}", this.provider));
            this.verdict = PrVerdict::Comment;
            this.summary.update(cx, |s, cx| s.set_text("", window, cx));
            this.composer = None;
            this.reply = None;
            this.edit = None;
            this.set_threads(done.threads.threads, cx);
            cx.emit(ReviewEvent::Submitted);
        });
    }
}

/// `Option<(Place, _)>` helpers.
trait PlaceError {
    fn is_some_and_place(&self, place: Place) -> bool;
}

impl PlaceError for Option<(Place, String)> {
    fn is_some_and_place(&self, place: Place) -> bool {
        self.as_ref().is_some_and(|(p, _)| *p == place)
    }
}

/// A thread's place in a file's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// Its index in the state's threads.
    pub ix: usize,
    /// `None`: under the file's header.
    pub at: Option<(Side, u32, u32)>,
}

/// Where thread `t` (index `ix`) goes in `diff`.
pub fn place(ix: usize, t: &Thread, diff: &FileDiff) -> Placed {
    let side = diff_side(t.anchor.side);
    let at = t
        .anchor
        .lines
        .filter(|_| !outdated(t))
        .filter(|l| has_line(diff, side, l.end))
        .map(|l| (side, l.start.min(l.end), l.end));
    Placed { ix, at }
}

/// The element id of thread `id`'s card.
pub fn thread_element(id: ThreadId) -> ElementId {
    ElementId::Name(format!("pr-thread-{id}").into())
}

pub(super) fn named(id: String) -> ElementId {
    ElementId::Name(id.into())
}

/// The overlay. See the module docs.
pub struct PrThreadsOverlay {
    state: Entity<PrThreadsState>,
    /// Slot and marker ids → thread index, per render.
    owners: std::cell::RefCell<HashMap<ElementId, usize>>,
    /// Slot and marker ids → AI draft.
    drafts: std::cell::RefCell<HashMap<ElementId, DraftId>>,
}

impl PrThreadsOverlay {
    pub fn new(state: Entity<PrThreadsState>) -> Self {
        Self {
            state,
            owners: Default::default(),
            drafts: Default::default(),
        }
    }
}

/// Where AI draft `d` shows in `diff`: under its last line, or (`None`)
/// under the file's header when it is on the file, outdated, or its line
/// is not in the diff.
pub fn draft_at(d: &AiDraft, diff: &FileDiff) -> Option<(Side, u32, u32)> {
    let side = diff_side(d.side);
    d.lines
        .filter(|_| !d.outdated)
        .filter(|l| has_line(diff, side, l.end))
        .map(|l| (side, l.start.min(l.end), l.end))
}

impl PrThreadsState {
    /// The open drafts of `path` the diff shows (not the one the composer
    /// is editing: the composer stands in its place).
    fn shown_drafts<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a AiDraft> + 'a {
        let editing = self.editing_draft();
        self.open_drafts()
            .filter(move |d| d.path == path && Some(d.id) != editing)
    }
}

/// The composer's slot id.
const COMPOSER_SLOT: &str = "pr-composer-slot";

/// "line 19", "lines 3–4", "file".
pub(super) fn lines_label(lines: Option<ThreadLines>) -> String {
    match lines {
        None => "file".to_owned(),
        Some(l) if l.start < l.end => format!("lines {}–{}", l.start, l.end),
        Some(l) => format!("line {}", l.end),
    }
}

/// Who wrote `c`, as the card names them.
fn author_name(c: &Comment) -> String {
    match &c.author {
        Author::User => "You".to_owned(),
        Author::Host { login, .. } => login.clone(),
        Author::Agent { .. } => "Agent".to_owned(),
    }
}

fn first_line(body: &str) -> String {
    const MAX: usize = 60;
    let line = body
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let mut out: String = line.chars().take(MAX).collect();
    if line.chars().count() > MAX {
        out.push('…');
    }
    out
}

/// The last lines of a diff hunk, for an outdated thread.
fn hunk_tail(hunk: &str) -> String {
    let lines: Vec<&str> = hunk.lines().filter(|l| !l.starts_with("@@")).collect();
    let from = lines.len().saturating_sub(4);
    lines[from..].join("\n")
}

/// A small flat button.
pub(super) fn flat(id: ElementId, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .flex_none()
        .px(px(12.))
        .py(px(6.))
        .rounded(px(9.))
        .border_1()
        .border_color(p.border.hsla())
        .text_size(px(12.))
        .text_color(p.text_muted.hsla())
        .cursor_pointer()
        .hover(|d| d.bg(p.surface_strong.hsla()))
        .child(label.into())
}

/// A small raised button.
pub(super) fn raised_button(
    id: ElementId,
    label: impl Into<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let p = &cx.tokens().palette;
    raised(
        div()
            .flex_none()
            .px(px(12.))
            .py(px(6.))
            .rounded(px(9.))
            .text_size(px(12.))
            .text_color(p.text.hsla())
            .cursor_pointer(),
        cx,
    )
    .id(id)
    .child(label.into())
}

/// The primary ("go") button, small.
pub(super) fn go_button(
    id: ElementId,
    label: impl Into<SharedString>,
    enabled: bool,
    cx: &App,
) -> Stateful<Div> {
    primary(
        div()
            .flex_none()
            .px(px(14.))
            .py(px(6.))
            .rounded(px(9.))
            .text_size(px(12.)),
        cx,
    )
    .when(!enabled, |d| d.opacity(0.5))
    .when(enabled, |d| d.cursor_pointer())
    .id(id)
    .child(label.into())
}

pub(super) fn error_line(id: ElementId, text: &str, cx: &App) -> AnyElement {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .test_support()
        .px(px(14.))
        .pb(px(8.))
        .text_size(px(12.))
        .text_color(p.rose.hsla())
        .child(text.to_owned())
        .into_any_element()
}

/// A field in a card.
fn field_box(input: &Entity<PromptInput>, mono: bool, cx: &App) -> Div {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    div()
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .rounded(px(10.))
        .border_1()
        .border_color(p.border_strong.hsla())
        .bg(p.panel.hsla())
        .text_size(px(12.5))
        .when(mono, |d| d.font_family(m.font_mono.clone()))
        .child(input.clone())
}

fn render_comment(
    c: &Comment,
    first: bool,
    t: &Thread,
    state: &PrThreadsState,
    weak: &WeakEntity<PrThreadsState>,
    cx: &App,
) -> AnyElement {
    let tk = cx.tokens();
    let (p, m) = (&tk.palette, &tk.metrics);
    let name = author_name(c);
    let mine = c.author == Author::User;
    let meta = format!("on {} · {}", state.provider, age(c.created_at, now_ms()));
    let editing = state
        .edit
        .as_ref()
        .filter(|f| f.comment == Some(c.id))
        .map(|f| f.input.clone());
    let (thread, comment) = (t.id, c.id);
    let own_pending = mine && c.pending && state.can_write();
    let controls = (own_pending && editing.is_none()).then(|| {
        let (edit, delete) = (weak.clone(), weak.clone());
        div()
            .flex()
            .gap(px(6.))
            .when(state.caps.edit_comments, |d| {
                d.child(
                    flat(named(format!("pr-comment-edit-{comment}")), "Edit", cx)
                        .test_support()
                        .on_click(move |_, window, cx| {
                            edit.update(cx, |s, cx| s.start_edit(thread, comment, window, cx))
                                .ok();
                        }),
                )
            })
            .when(state.caps.delete_comments, |d| {
                d.child(
                    flat(named(format!("pr-comment-delete-{comment}")), "Delete", cx)
                        .test_support()
                        .on_click(move |_, window, cx| {
                            delete
                                .update(cx, |s, cx| s.delete_comment(thread, comment, window, cx))
                                .ok();
                        }),
                )
            })
    });
    let body = match editing {
        Some(input) => {
            let (save, cancel) = (weak.clone(), weak.clone());
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(field_box(&input, false, cx))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            go_button(
                                named(format!("pr-comment-save-{comment}")),
                                "Save",
                                true,
                                cx,
                            )
                            .test_support()
                            .on_click(move |_, window, cx| {
                                save.update(cx, |s, cx| s.save_edit(window, cx)).ok();
                            }),
                        )
                        .child(
                            flat(named(format!("pr-comment-cancel-{comment}")), "Cancel", cx)
                                .test_support()
                                .on_click(move |_, _, cx| {
                                    cancel.update(cx, |s, cx| s.cancel_edit(cx)).ok();
                                }),
                        ),
                )
                .into_any_element()
        }
        None => div()
            .text_size(px(12.5))
            .line_height(px(19.))
            .text_color(p.text.hsla())
            .child(markdown(
                named(format!("pr-comment-body-{}", c.id)),
                c.body.clone(),
            ))
            .into_any_element(),
    };
    div()
        .id(named(format!("pr-comment-{}", c.id)))
        .test_support()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(14.))
        .py(px(12.))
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
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .bg(if mine {
                            p.sage.alpha(0.18)
                        } else {
                            p.blue.alpha(0.18)
                        })
                        .text_color(if mine { p.sage.hsla() } else { p.blue.hsla() })
                        .text_size(px(11.))
                        .font_weight(FontWeight::BOLD)
                        .child(author_letter(&name)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text.hsla())
                        .child(name),
                )
                .when(!c.pending, |d| {
                    d.child(div().text_color(p.text_subtle.hsla()).child(meta))
                })
                .when(first, |d| {
                    d.child(
                        div()
                            .text_color(p.text_subtle.hsla())
                            .child(format!("· {}", lines_label(t.anchor.lines))),
                    )
                })
                .when(c.edited_at.is_some(), |d| {
                    d.child(div().text_color(p.text_subtle.hsla()).child("· edited"))
                })
                .child(div().flex_1())
                .when(first && state.is_ai_thread(t.id), |d| {
                    d.child(
                        div()
                            .id(named(format!("pr-thread-ai-{}", t.id)))
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_size(m.text_label)
                            .text_color(p.lavender.hsla())
                            .child(icon(Icon::Sparkles, px(11.), p.lavender.hsla()))
                            .child("from AI draft"),
                    )
                })
                .when(c.pending, |d| {
                    d.child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(7.))
                            .bg(p.sand.hsla())
                            .text_color(p.ground.hsla())
                            .text_size(m.text_label)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("PENDING"),
                    )
                }),
        )
        .child(body)
        .children(controls)
        .into_any_element()
}

/// One thread's card (or its folded line).
pub fn render_thread(
    t: &Thread,
    state: &PrThreadsState,
    weak: WeakEntity<PrThreadsState>,
    cx: &App,
) -> AnyElement {
    let tk = cx.tokens();
    let (p, m) = (&tk.palette, &tk.metrics);
    let id = t.id;
    if resolved(t) && !state.is_expanded(t.id) {
        let first = t
            .comments
            .first()
            .map(|c| first_line(&c.body))
            .unwrap_or_default();
        return div()
            .id(thread_element(t.id))
            .test_support()
            .mx(px(14.))
            .my(px(6.))
            .max_w(px(760.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(12.))
            .bg(p.surface.hsla())
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(12.5))
            .text_color(p.text_muted.hsla())
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.sage.hsla())
                    .child("✓"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("Resolved · \"{first}\"")),
            )
            .child(
                flat(named(format!("pr-thread-show-{id}")), "Show", cx)
                    .test_support()
                    .on_click(move |_, _, cx| {
                        weak.update(cx, |s, cx| s.toggle_expanded(id, cx)).ok();
                    }),
            )
            .into_any_element();
    }
    let outdated_line = outdated(t).then(|| {
        let snippet = t
            .host
            .as_ref()
            .and_then(|h| h.diff_hunk.as_deref())
            .map(hunk_tail)
            .filter(|s| !s.is_empty());
        div()
            .px(px(14.))
            .pt(px(10.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .id(named(format!("pr-thread-outdated-{}", t.id)))
                    .test_support()
                    .text_size(m.text_label)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.sand.hsla())
                    .child("OUTDATED · the code it was on changed since"),
            )
            .children(snippet.map(|text| {
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(p.panel.hsla())
                    .font_family(m.font_mono.clone())
                    .text_size(px(12.))
                    .text_color(p.text_muted.hsla())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(text)
            }))
    });
    let comments: Vec<AnyElement> = t
        .comments
        .iter()
        .enumerate()
        .map(|(i, c)| render_comment(c, i == 0, t, state, &weak, cx))
        .collect();
    let replying = state
        .reply
        .as_ref()
        .filter(|f| f.thread == id)
        .map(|f| f.input.clone());
    let writable = state.can_write() && can_reply(t);
    let reply: AnyElement = match replying {
        Some(input) => {
            let (send, cancel) = (weak.clone(), weak.clone());
            div()
                .flex_1()
                .min_w(px(200.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(field_box(&input, false, cx))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            go_button(
                                named(format!("pr-thread-send-{id}")),
                                "Add to my review",
                                !state.busy,
                                cx,
                            )
                            .test_support()
                            .on_click(move |_, window, cx| {
                                send.update(cx, |s, cx| s.send_reply(window, cx)).ok();
                            }),
                        )
                        .child(
                            flat(named(format!("pr-thread-cancel-{id}")), "Cancel", cx)
                                .test_support()
                                .on_click(move |_, _, cx| {
                                    cancel.update(cx, |s, cx| s.cancel_reply(cx)).ok();
                                }),
                        ),
                )
                .into_any_element()
        }
        None => {
            let open = weak.clone();
            div()
                .id(named(format!("pr-thread-reply-{id}")))
                .test_support()
                .flex_1()
                .min_w(px(200.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(10.))
                .border_1()
                .border_color(p.border.hsla())
                .bg(p.panel.hsla())
                .text_size(px(12.5))
                .text_color(p.text_subtle.hsla())
                .when(!writable, |d| d.opacity(0.6))
                .when(writable, |d| {
                    d.cursor_text()
                        .hover(|d| d.border_color(p.border_strong.hsla()))
                        .on_click(move |_, window, cx| {
                            open.update(cx, |s, cx| s.start_reply(id, window, cx)).ok();
                        })
                })
                .child("Reply")
                .into_any_element()
        }
    };
    let resolve = (state.loaded && state.caps.resolvable_threads && can_resolve(t)).then(|| {
        let (toggle, tip) = (weak.clone(), resolve_tip(&state.provider, resolved(t)));
        flat(
            named(format!("pr-thread-resolve-{id}")),
            if resolved(t) { "Unresolve" } else { "Resolve" },
            cx,
        )
        .test_support()
        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
        .on_click(move |_, window, cx| {
            toggle
                .update(cx, |s, cx| s.toggle_resolved(id, window, cx))
                .ok();
        })
    });
    let footer = div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(8.))
        .px(px(14.))
        .pb(px(12.))
        .child(reply)
        .children(resolve)
        .when(resolved(t), |d| {
            d.child(
                flat(named(format!("pr-thread-hide-{id}")), "Hide", cx)
                    .test_support()
                    .on_click(move |_, _, cx| {
                        weak.update(cx, |s, cx| s.toggle_expanded(id, cx)).ok();
                    }),
            )
        });
    div()
        .id(thread_element(t.id))
        .test_support()
        .mx(px(14.))
        .my(px(8.))
        .max_w(px(760.))
        .flex()
        .flex_col()
        .rounded(px(14.))
        .bg(p.surface.hsla())
        .border_1()
        .border_color(if outdated(t) {
            p.sand.alpha(0.35)
        } else {
            p.border.hsla()
        })
        .font_family(m.font_ui.clone())
        .overflow_hidden()
        .children(outdated_line)
        .children(comments)
        .when(t.host.as_ref().is_some_and(|h| h.comments_truncated), |d| {
            d.child(
                div()
                    .px(px(14.))
                    .pb(px(8.))
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child("More replies on the host"),
            )
        })
        .children(
            state
                .error_at(Place::Thread(id))
                .map(|e| error_line(named(format!("pr-thread-error-{id}")), e, cx)),
        )
        .child(footer)
        .into_any_element()
}

/// The composer's card.
fn render_composer(
    c: &Composer,
    state: &PrThreadsState,
    weak: WeakEntity<PrThreadsState>,
    cx: &App,
) -> AnyElement {
    let tk = cx.tokens();
    let (p, m) = (&tk.palette, &tk.metrics);
    let (add, suggest, cancel) = (weak.clone(), weak.clone(), weak);
    let suggesting = c.suggestion.is_some();
    div()
        .id("pr-composer")
        .test_support()
        .mx(px(14.))
        .my(px(8.))
        .max_w(px(760.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(14.))
        .rounded(px(14.))
        .bg(p.surface.hsla())
        .border_1()
        .border_color(p.sand.alpha(0.45))
        .font_family(m.font_ui.clone())
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.text_subtle.hsla())
                .child(if c.draft.is_some() {
                    format!("Editing an AI draft · {}", lines_label(c.lines))
                } else {
                    format!("New comment · {}", lines_label(c.lines))
                }),
        )
        .child(field_box(&c.input, false, cx))
        .children(c.suggestion.as_ref().map(|s| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(m.text_label)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_muted.hsla())
                        .child("SUGGESTED CHANGE"),
                )
                .child(
                    div()
                        .id("pr-composer-suggestion")
                        .test_support()
                        .child(field_box(s, true, cx)),
                )
        }))
        .children(
            state
                .error_at(Place::Composer)
                .map(|e| error_line("pr-composer-error".into(), e, cx)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    go_button(
                        "pr-composer-add".into(),
                        "Add to my review",
                        !state.busy,
                        cx,
                    )
                    .test_support()
                    .on_click(move |_, window, cx| {
                        add.update(cx, |s, cx| s.submit_composer(window, cx)).ok();
                    }),
                )
                .when(state.can_suggest(), |d| {
                    d.child(
                        raised_button(
                            "pr-composer-suggest".into(),
                            if suggesting {
                                "Remove the suggestion"
                            } else {
                                "Suggest a change"
                            },
                            cx,
                        )
                        .test_support()
                        .on_click(move |_, window, cx| {
                            suggest
                                .update(cx, |s, cx| s.toggle_suggestion(window, cx))
                                .ok();
                        }),
                    )
                })
                .child(
                    flat("pr-composer-cancel".into(), "Cancel", cx)
                        .test_support()
                        .on_click(move |_, _, cx| {
                            cancel.update(cx, |s, cx| s.close_composer(cx)).ok();
                        }),
                ),
        )
        .into_any_element()
}

impl DiffOverlay for PrThreadsOverlay {
    fn markers(&self, path: &str, diff: &FileDiff, cx: &App) -> Vec<GutterMarker> {
        let state = self.state.read(cx);
        let mut owners = self.owners.borrow_mut();
        state
            .placed(path, diff)
            .into_iter()
            .filter_map(|pl| {
                let (side, start, _) = pl.at?;
                let id: ElementId = ("pr-thread-marker", pl.ix).into();
                owners.insert(id.clone(), pl.ix);
                Some(GutterMarker {
                    id,
                    at: LineRef::new(path.to_owned(), side, start),
                    label: "Review thread".into(),
                })
            })
            .chain({
                let mut drafts = self.drafts.borrow_mut();
                state
                    .shown_drafts(path)
                    .filter_map(|d| {
                        let (side, start, _) = draft_at(d, diff)?;
                        let id: ElementId = named(format!("pr-draft-marker-{}", d.id.0));
                        drafts.insert(id.clone(), d.id);
                        Some(GutterMarker {
                            id,
                            at: LineRef::new(path.to_owned(), side, start),
                            label: "AI draft".into(),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn render_marker(&self, marker: &GutterMarker, _: &mut Window, cx: &mut App) -> AnyElement {
        if self.drafts.borrow().contains_key(&marker.id) {
            let p = cx.tokens().palette.clone();
            return div()
                .id(marker.id.clone())
                .test_support()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Sparkles, px(12.), p.lavender.hsla()))
                .into_any_element();
        }
        let Some(ix) = self.owners.borrow().get(&marker.id).copied() else {
            return div().into_any_element();
        };
        let state = self.state.read(cx);
        let Some(t) = state.threads.get(ix) else {
            return div().into_any_element();
        };
        let p = cx.tokens().palette.clone();
        let color = if resolved(t) {
            p.sage
        } else if t.pending().next().is_some() || outdated(t) {
            p.sand
        } else {
            p.blue
        };
        let (folded, id, weak) = (resolved(t), t.id, self.state.downgrade());
        div()
            .id(marker.id.clone())
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|d| d.bg(p.surface_strong.hsla()))
            .child(icon(Icon::MessageCircle, px(12.), color.hsla()))
            .on_click(move |_, _, cx| {
                if folded {
                    weak.update(cx, |s, cx| s.toggle_expanded(id, cx)).ok();
                }
            })
            .into_any_element()
    }

    fn slots(&self, path: &str, diff: &FileDiff, cx: &App) -> Vec<Slot> {
        let state = self.state.read(cx);
        let mut owners = self.owners.borrow_mut();
        let mut slots: Vec<Slot> = state
            .placed(path, diff)
            .into_iter()
            .map(|pl| {
                let id: ElementId = ("pr-thread-slot", pl.ix).into();
                owners.insert(id.clone(), pl.ix);
                Slot {
                    id,
                    at: match pl.at {
                        Some((side, _, end)) => {
                            SlotTarget::Line(LineRef::new(path.to_owned(), side, end))
                        }
                        None => SlotTarget::File(SharedString::from(path.to_owned())),
                    },
                }
            })
            .collect();
        let mut drafts = self.drafts.borrow_mut();
        for d in state.shown_drafts(path) {
            let id = named(format!("pr-draft-slot-{}", d.id.0));
            drafts.insert(id.clone(), d.id);
            slots.push(Slot {
                id,
                at: match draft_at(d, diff) {
                    Some((side, _, end)) => {
                        SlotTarget::Line(LineRef::new(path.to_owned(), side, end))
                    }
                    None => SlotTarget::File(SharedString::from(path.to_owned())),
                },
            });
        }
        if let Some(c) = state.composer.as_ref().filter(|c| c.path == path) {
            slots.push(Slot {
                id: COMPOSER_SLOT.into(),
                at: match c.lines {
                    Some(l) => {
                        SlotTarget::Line(LineRef::new(path.to_owned(), diff_side(c.side), l.end))
                    }
                    None => SlotTarget::File(SharedString::from(path.to_owned())),
                },
            });
        }
        slots
    }

    fn render_slot(&self, slot: &Slot, _: &mut Window, cx: &mut App) -> AnyElement {
        let state = self.state.read(cx);
        if slot.id == ElementId::from(COMPOSER_SLOT) {
            return match &state.composer {
                Some(c) => render_composer(c, state, self.state.downgrade(), cx),
                None => div().into_any_element(),
            };
        }
        if let Some(id) = self.drafts.borrow().get(&slot.id).copied() {
            return match state.drafts.iter().find(|d| d.id == id) {
                Some(d) => super::drafts::render_draft(d, state, self.state.downgrade(), false, cx),
                None => div().into_any_element(),
            };
        }
        let Some(ix) = self.owners.borrow().get(&slot.id).copied() else {
            return div().into_any_element();
        };
        match state.threads.get(ix) {
            Some(t) => render_thread(t, state, self.state.downgrade(), cx),
            None => div().into_any_element(),
        }
    }

    fn tints(&self, path: &str, _: &FileDiff, cx: &App) -> Vec<LineTint> {
        let state = self.state.read(cx);
        let sand = cx.tokens().palette.sand.alpha(0.12);
        state
            .composer
            .as_ref()
            .filter(|c| c.path == path)
            .and_then(|c| {
                let l = c.lines?;
                Some(LineTint {
                    range: LineRange::lines(path.to_owned(), diff_side(c.side), l.start, l.end),
                    color: sand,
                    accent: None,
                })
            })
            .into_iter()
            .collect()
    }

    fn wants_add(&self) -> bool {
        true
    }

    fn on_add(&self, range: &LineRange, window: &mut Window, cx: &mut App) {
        self.state
            .update(cx, |s, cx| s.open_composer(range, window, cx));
    }

    fn header(&self, _: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let state = self.state.read(cx);
        if !state.can_write() || !state.caps.file_threads {
            return None;
        }
        // Not read from the diff: it is being drawn.
        let path = state.shown.clone()?;
        let weak = self.state.downgrade();
        Some(
            flat("pr-comment-file".into(), "Comment on file", cx)
                .test_support()
                .on_click(move |_, window, cx| {
                    let path = path.clone();
                    weak.update(cx, |s, cx| s.open_file_composer(path, window, cx))
                        .ok();
                })
                .into_any_element(),
        )
    }

    fn summary(&self, cx: &App) -> Option<SharedString> {
        let threads = &self.state.read(cx).threads;
        if threads.is_empty() {
            return None;
        }
        let open = threads.iter().filter(|t| !resolved(t)).count();
        let n = threads.len();
        Some(
            format!(
                "{n} {} · {open} open",
                if n == 1 { "thread" } else { "threads" }
            )
            .into(),
        )
    }

    fn file_badge(&self, path: &str, cx: &App) -> Option<AnyElement> {
        let state = self.state.read(cx);
        let open = state
            .threads
            .iter()
            .filter(|t| t.anchor.path == path && !resolved(t))
            .count();
        let drafts = state.open_drafts().filter(|d| d.path == path).count();
        (open > 0 || drafts > 0).then(|| {
            let p = &cx.tokens().palette;
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .when(open > 0, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .text_color(p.blue.hsla())
                            .child(icon(Icon::MessageCircle, px(11.), p.blue.hsla()))
                            .child(open.to_string()),
                    )
                })
                .when(drafts > 0, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .text_color(p.lavender.hsla())
                            .child(icon(Icon::Sparkles, px(11.), p.lavender.hsla()))
                            .child(drafts.to_string()),
                    )
                })
                .into_any_element()
        })
    }
}

/// The composer's card, wherever it is open (the AI review tab shows it in
/// place of the draft it edits).
pub(super) fn composer_card(state: &Entity<PrThreadsState>, cx: &App) -> Option<AnyElement> {
    let s = state.read(cx);
    s.composer
        .as_ref()
        .map(|c| render_composer(c, s, state.downgrade(), cx))
}
