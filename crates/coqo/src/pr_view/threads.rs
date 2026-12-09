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
//! - **Saving.** A new thread or reply shows at once, marked "SAVING", and
//!   its field closes: the host write (a round trip of a second or more)
//!   runs behind it, several at a time, and the host's answer takes its
//!   place. A failed one stays on its card, "NOT SAVED", with the error,
//!   **Retry** and **Discard**, so nothing typed is lost. Submit and
//!   Discard review wait until nothing is saving.
//! - The gutter has a marker on each placed thread's first line; the file
//!   list shows each file's open threads.
//!
//! [`Backend::Host`]: coqo_protocol::methods::threads::Backend::Host
//! [`HostThread`]: coqo_protocol::methods::threads::HostThread

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::{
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
        AnyElement, App, AppContext as _, Context, ElementId, Entity, EventEmitter, Focusable as _,
        FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div,
        px,
    },
    input::{PromptInput, PromptInputEvent},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use super::backend::{Backend, PrResult};
use super::{author_letter, provider_name};
use crate::alerts::{age, now_ms};
use crate::diff::{DiffOverlay, DiffView};
use crate::threads::body::{
    self, Badge, CardBackend, CardLook, CommentView, Controls, FooterLook, Frame, Part, Reply,
    Resolve, ThreadView,
};
use crate::threads::card;
use crate::threads::card::{FieldLook, field_box, lines_label};
pub(super) use crate::threads::card::{flat, go_button, raised_button};

/// Where a write's error shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// On a thread's card.
    Thread(ThreadId),
    /// In the review footer.
    Review,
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
    _events: Vec<Subscription>,
}

/// A new thread or reply on its way to the host's pending review.
enum OutgoingKind {
    Thread(CreateThreadParams),
    Reply { thread: ThreadId, body: String },
}

/// An [`OutgoingKind`] write and its placeholder: the thread (a new thread's
/// own, or the one replied to) and the comment that show until the host
/// answers.
struct Outgoing {
    kind: OutgoingKind,
    thread: ThreadId,
    comment: Comment,
    /// The placeholder thread of a new thread.
    placeholder: Option<Thread>,
    /// The host refused it: why.
    failed: Option<String>,
    _task: Option<Task<()>>,
}

/// The ids placeholders take: from the top of the range, never the
/// daemon's (counted up from 1).
const PLACEHOLDER_IDS: u64 = u64::MAX - (1 << 32);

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
    /// The review is being posted to the host.
    submitting: bool,
    _write: Option<Task<()>>,
    /// New threads and replies being saved (or that failed), oldest first.
    sends: Vec<Outgoing>,
    /// The last placeholder id given.
    placeholder_ids: u64,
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
            submitting: false,
            _write: None,
            sends: Vec::new(),
            placeholder_ids: PLACEHOLDER_IDS,
            _summary: events,
        }
    }

    pub fn set_threads(&mut self, threads: Vec<Thread>, cx: &mut Context<Self>) {
        self.threads = threads;
        self.reattach();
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

    /// A new thread or reply is not saved on the host yet (on its way, or
    /// failed): the review cannot be submitted or discarded until it is.
    pub fn saving(&self) -> bool {
        !self.sends.is_empty()
    }

    /// Comment `id` is a placeholder: `Some(error)` when its write failed,
    /// `Some(None)` while it is on its way.
    pub fn send_state(&self, id: CommentId) -> Option<Option<&str>> {
        self.sends
            .iter()
            .find(|s| s.comment.id == id)
            .map(|s| s.failed.as_deref())
    }

    fn is_placeholder(&self, id: ThreadId) -> bool {
        self.sends
            .iter()
            .any(|s| s.placeholder.is_some() && s.thread == id)
    }

    /// Something to submit: a pending comment, a summary, or an approval.
    /// The review is being posted: the button spins and does nothing.
    pub fn is_submitting(&self) -> bool {
        self.submitting
    }

    pub fn can_submit(&self, cx: &App) -> bool {
        self.can_write()
            && !self.busy
            && !self.saving()
            && (self.pending_count() > 0
                || self.verdict == PrVerdict::Approve
                || !self.summary.read(cx).text(cx).trim().is_empty())
    }

    /// The placeholders' comment ids, oldest first.
    #[cfg(test)]
    pub fn placeholders(&self) -> Vec<CommentId> {
        self.sends.iter().map(|s| s.comment.id).collect()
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
                this.submitting = false;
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
        self.reattach();
    }

    /// Put each send's placeholder back where the host's answers (a whole
    /// thread, or the whole list) left it out.
    fn reattach(&mut self) {
        for s in &self.sends {
            match &s.placeholder {
                Some(p) => {
                    if !self.threads.iter().any(|t| t.id == p.id) {
                        self.threads.push(p.clone());
                    }
                }
                None => {
                    if let Some(t) = self.threads.iter_mut().find(|t| t.id == s.thread)
                        && !t.comments.iter().any(|c| c.id == s.comment.id)
                    {
                        t.comments.push(s.comment.clone());
                    }
                }
            }
        }
    }

    fn next_placeholder(&mut self) -> u64 {
        self.placeholder_ids += 1;
        self.placeholder_ids
    }

    /// Show `kind` at once, as a placeholder, and save it on the host.
    fn send(&mut self, kind: OutgoingKind, cx: &mut Context<Self>) {
        let n = self.next_placeholder();
        let now = now_ms();
        let body = match &kind {
            OutgoingKind::Thread(p) => match &p.suggestion {
                Some(s) => format!("{}\n\n```suggestion\n{s}\n```", p.body),
                None => p.body.clone(),
            },
            OutgoingKind::Reply { body, .. } => body.clone(),
        };
        let comment = Comment {
            id: CommentId(n),
            author: Author::User,
            body,
            pending: true,
            created_at: now,
            edited_at: None,
        };
        let (thread, placeholder) = match &kind {
            OutgoingKind::Thread(p) => {
                let t = Thread {
                    id: ThreadId(n),
                    workspace: coqo_protocol::methods::threads::change_scope(&p.id),
                    backend: coqo_protocol::methods::threads::Backend::Host,
                    diff: None,
                    anchor: coqo_protocol::methods::threads::ThreadAnchor {
                        root: coqo_protocol::methods::workspace::RootId(0),
                        path: p.path.clone(),
                        side: p.side,
                        version: coqo_protocol::methods::git::DiffSide::Rev("HEAD".into()),
                        code: None,
                        resolution: None,
                        lines: p.lines,
                    },
                    status: ThreadStatus::Open,
                    comments: vec![comment.clone()],
                    created_at: now,
                    updated_at: now,
                    resolved_at: None,
                    seq: 0,
                    host: None,
                };
                (t.id, Some(t))
            }
            OutgoingKind::Reply { thread, .. } => (*thread, None),
        };
        self.sends.push(Outgoing {
            kind,
            thread,
            comment,
            placeholder,
            failed: None,
            _task: None,
        });
        self.reattach();
        self.start_send(CommentId(n), cx);
    }

    /// Run send `id`'s write; its answer replaces the placeholder.
    fn start_send(&mut self, id: CommentId, cx: &mut Context<Self>) {
        let Some(ix) = self.sends.iter().position(|s| s.comment.id == id) else {
            return;
        };
        let task = match &self.sends[ix].kind {
            OutgoingKind::Thread(p) => self.backend.create_thread(p.clone(), cx),
            OutgoingKind::Reply { thread, body } => {
                self.backend.reply(&self.id, *thread, body.clone(), cx)
            }
        };
        let s = &mut self.sends[ix];
        s.failed = None;
        s._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sent(id, result.map_err(|e| e.message()));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Send `id`'s answer: the host's thread in place of the placeholder,
    /// or the error on it.
    fn sent(&mut self, id: CommentId, result: Result<Thread, String>) {
        let Some(ix) = self.sends.iter().position(|s| s.comment.id == id) else {
            return;
        };
        let t = match result {
            Ok(t) => t,
            Err(e) => {
                let s = &mut self.sends[ix];
                s.failed = Some(e);
                s._task = None;
                return;
            }
        };
        let s = self.sends.remove(ix);
        let placeholder = self.threads.iter().position(|x| x.id == s.thread);
        match (s.placeholder.is_some(), placeholder) {
            // In the placeholder's place, so the card does not move.
            (true, Some(at)) if !self.threads.iter().any(|x| x.id == t.id) => {
                self.threads[at] = t;
                self.reattach();
            }
            (true, _) => {
                self.threads.retain(|x| x.id != s.thread);
                self.upsert(t);
            }
            (false, _) => self.upsert(t),
        }
    }

    /// Take send `s`'s placeholder (its thread, or its comment) out.
    fn drop_placeholder(&mut self, s: &Outgoing) {
        if s.placeholder.is_some() {
            self.threads.retain(|t| t.id != s.thread);
        } else if let Some(t) = self.threads.iter_mut().find(|t| t.id == s.thread) {
            t.comments.retain(|c| c.id != s.comment.id);
        }
    }

    /// Send the failed comment `id` again.
    pub fn retry_send(&mut self, id: CommentId, cx: &mut Context<Self>) {
        if self.send_state(id).is_some_and(|f| f.is_some()) {
            self.start_send(id, cx);
        }
    }

    /// Throw the failed comment `id` away.
    pub fn discard_send(&mut self, id: CommentId, cx: &mut Context<Self>) {
        let Some(ix) = self
            .sends
            .iter()
            .position(|s| s.comment.id == id && s.failed.is_some())
        else {
            return;
        };
        let s = self.sends.remove(ix);
        self.drop_placeholder(&s);
        cx.notify();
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
        if !self.can_write() || self.is_placeholder(id) {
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
    pub fn send_reply(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &self.reply else { return };
        let (thread, body) = (f.thread, f.input.read(cx).text(cx));
        if body.trim().is_empty() || self.is_placeholder(thread) {
            return;
        }
        self.reply = None;
        self.send(OutgoingKind::Reply { thread, body }, cx);
    }

    /// Edit pending comment `comment` of thread `thread` in place.
    pub fn start_edit(
        &mut self,
        thread: ThreadId,
        comment: CommentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.send_state(comment).is_some() {
            return;
        }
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
        if self.busy || self.send_state(comment).is_some() {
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
        self.open_composer_on(range.path.to_string(), side, Some(lines), window, cx);
    }

    /// Open the composer on the whole of file `path`, and scroll the diff
    /// up to it: it sits under the file's header, which the reader may have
    /// scrolled past. Without the file's own header that row is empty until
    /// the composer fills it, so a diff at its top may still be anchored on
    /// the row below and leave the composer just out of view.
    pub fn open_file_composer(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.caps.file_threads {
            return;
        }
        self.open_composer_on(path.clone(), ThreadSide::New, None, window, cx);
        if self.composer.is_none() {
            return;
        }
        if let Some(diff) = self.diff.as_ref().and_then(WeakEntity::upgrade) {
            diff.update(cx, |d, cx| d.viewer().scroll_to_file(&path, cx));
        }
    }

    fn open_composer_on(
        &mut self,
        path: String,
        side: ThreadSide,
        lines: Option<ThreadLines>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_write() {
            return;
        }
        let (input, events) = self.field(
            "Leave a comment",
            None,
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
            suggestion: None,
            _events: vec![events],
        });
        cx.notify();
    }

    pub fn close_composer(&mut self, cx: &mut Context<Self>) {
        self.composer = None;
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
    pub fn submit_composer(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.composer else { return };
        let body = c.input.read(cx).text(cx);
        let suggestion = c.suggestion.as_ref().map(|s| s.read(cx).text(cx));
        if suggestion.is_none() && body.trim().is_empty() {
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
        self.composer = None;
        self.send(OutgoingKind::Thread(params), cx);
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
        if self.saving() {
            return;
        }
        self.confirm_discard = true;
        cx.notify();
    }

    pub fn keep_review(&mut self, cx: &mut Context<Self>) {
        self.confirm_discard = false;
        cx.notify();
    }

    /// Throw the pending review away on the host (after the confirmation).
    pub fn discard_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.saving() {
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
        self.submitting = true;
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
    let at = card::shown_lines(t.anchor.lines, outdated(t), side, diff)
        .map(|l| (side, l.start.min(l.end), l.end));
    Placed { ix, at }
}

/// The element id of thread `id`'s card.
#[cfg(test)]
pub fn thread_element(id: ThreadId) -> ElementId {
    <PrThreadsState as CardBackend>::element(Part::Thread, id.0)
}

fn named(id: String) -> ElementId {
    ElementId::Name(id.into())
}

/// The overlay. See the module docs.
pub struct PrThreadsOverlay {
    state: Entity<PrThreadsState>,
    /// Slot and marker ids → thread index, per render.
    owners: std::cell::RefCell<HashMap<ElementId, usize>>,
}

impl PrThreadsOverlay {
    pub fn new(state: Entity<PrThreadsState>) -> Self {
        Self {
            state,
            owners: Default::default(),
        }
    }
}

/// The composer's slot id.
const COMPOSER_SLOT: &str = "pr-composer-slot";

/// A folded thread's one line: who, where, "outdated" or "resolved", the
/// replies, and the comment's first words ("sam-r · lines 14–16 · outdated
/// · 2 replies · \"…\""). The row cuts what doesn't fit.
fn folded_line(t: &Thread) -> String {
    let who = t.comments.first().map_or_else(
        || "someone".to_owned(),
        |c| match &c.author {
            Author::User => "You".to_owned(),
            Author::Host { login, .. } => login.clone(),
            Author::Agent { .. } => "Agent".to_owned(),
        },
    );
    let state = if resolved(t) { "resolved" } else { "outdated" };
    let replies = match t.comments.len().saturating_sub(1) {
        0 => String::new(),
        1 => " · 1 reply".to_owned(),
        n => format!(" · {n} replies"),
    };
    format!(
        "{who} · {} · {state}{replies} · \"{}\"",
        lines_label(t.anchor.lines),
        body::folded_first(t)
    )
}

/// The last lines of a diff hunk, for an outdated thread.
fn hunk_tail(hunk: &str) -> String {
    let lines: Vec<&str> = hunk.lines().filter(|l| !l.starts_with("@@")).collect();
    let from = lines.len().saturating_sub(4);
    lines[from..].join("\n")
}

/// A pull request's thread cards: the host's review threads, written into
/// the user's pending review.
impl CardBackend for PrThreadsState {
    const LOOK: CardLook = CardLook {
        radius: 14.,
        max_width: Some(760.),
        ui_font: true,
        gap: 8.,
        line_height: Some(19.),
        dots: true,
        field: FieldLook::Strong,
        primary_save: true,
        controls: Controls::Buttons,
        footer: FooterLook::Plain,
    };

    fn element(part: Part, n: u64) -> ElementId {
        let what = match part {
            Part::Thread => "thread",
            Part::Comment => "comment",
            Part::CommentBody => "comment-body",
            Part::Badge => "comment-state",
            Part::Edit => "comment-edit",
            Part::Delete => "comment-delete",
            Part::Save => "comment-save",
            Part::CancelEdit => "comment-cancel",
            Part::Retry => "comment-retry",
            Part::DiscardSend => "comment-discard",
            Part::SendError => "comment-error",
            Part::Reply => "thread-reply",
            Part::SendReply => "thread-send",
            Part::CancelReply => "thread-cancel",
            Part::Resolve => "thread-resolve",
            Part::DiscardPending => "thread-discard",
            Part::Show => "thread-show",
            Part::Hide => "thread-hide",
            Part::Error => "thread-error",
            Part::Stale => "thread-outdated",
        };
        named(format!("pr-{what}-{n}"))
    }

    fn thread_view(&self, t: &Thread, _: Option<ThreadLines>, cx: &App) -> ThreadView {
        let p = &cx.tokens().palette;
        let id = t.id;
        let reply = match self.reply.as_ref().filter(|f| f.thread == id) {
            Some(f) => Reply::Open(f.input.clone()),
            None => Reply::Closed {
                enabled: self.can_write() && can_reply(t),
            },
        };
        let resolve =
            (self.loaded && self.caps.resolvable_threads && can_resolve(t)).then(|| Resolve {
                label: if resolved(t) { "Unresolve" } else { "Resolve" },
                tip: Some(resolve_tip(&self.provider, resolved(t))),
            });
        // An outdated thread is one line until opened, unless the user's
        // own work is on it (a pending comment, an open reply).
        let fold_outdated = outdated(t)
            && !resolved(t)
            && !self.is_expanded(id)
            && !matches!(reply, Reply::Open(_))
            && !t.comments.iter().any(|c| c.pending);
        let fold_resolved = resolved(t) && !self.is_expanded(id);
        ThreadView {
            folded: (fold_resolved || fold_outdated).then(|| folded_line(t)),
            outdated_fold: fold_outdated,
            stale: outdated(t).then(|| {
                let code = t
                    .host
                    .as_ref()
                    .and_then(|h| h.diff_hunk.as_deref())
                    .map(hunk_tail)
                    .filter(|s| !s.is_empty());
                ("OUTDATED · the code it was on changed since", code)
            }),
            border: if outdated(t) {
                p.sand.alpha(0.35)
            } else {
                p.border.hsla()
            },
            note: t
                .host
                .as_ref()
                .is_some_and(|h| h.comments_truncated)
                .then_some("More replies on the host"),
            error: self.error_at(Place::Thread(id)).map(str::to_owned),
            reply,
            resolve,
            discard: false,
            hide: resolved(t) || outdated(t),
        }
    }

    fn comment_view(&self, _: &Thread, c: &Comment, _: &App) -> CommentView {
        let name = match &c.author {
            Author::User => "You".to_owned(),
            Author::Host { login, .. } => login.clone(),
            Author::Agent { .. } => "Agent".to_owned(),
        };
        let sending = self.send_state(c.id);
        let own_pending =
            c.author == Author::User && c.pending && self.can_write() && sending.is_none();
        CommentView {
            letter: author_letter(&name),
            meta: (!c.pending)
                .then(|| format!("on {} · {}", self.provider, age(c.created_at, now_ms()))),
            name,
            badge: c.pending.then_some(match sending {
                None => Badge::Pending,
                Some(None) => Badge::Saving,
                Some(Some(_)) => Badge::NotSaved,
            }),
            failed: sending.flatten().map(str::to_owned),
            editing: self
                .edit
                .as_ref()
                .filter(|f| f.comment == Some(c.id))
                .map(|f| f.input.clone()),
            can_edit: own_pending && self.caps.edit_comments,
            can_delete: own_pending && self.caps.delete_comments,
        }
    }

    fn toggle_expanded(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        PrThreadsState::toggle_expanded(self, thread, cx);
    }

    fn open_reply(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        self.start_reply(thread, window, cx);
    }

    fn send_reply(&mut self, _: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        PrThreadsState::send_reply(self, window, cx);
    }

    fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        PrThreadsState::cancel_reply(self, cx);
    }

    fn toggle_resolved(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        PrThreadsState::toggle_resolved(self, thread, window, cx);
    }

    fn start_edit(
        &mut self,
        thread: ThreadId,
        comment: CommentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        PrThreadsState::start_edit(self, thread, comment, window, cx);
    }

    fn save_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        PrThreadsState::save_edit(self, window, cx);
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        PrThreadsState::cancel_edit(self, cx);
    }

    fn delete_comment(
        &mut self,
        thread: ThreadId,
        comment: CommentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        PrThreadsState::delete_comment(self, thread, comment, window, cx);
    }

    fn retry_send(&mut self, comment: CommentId, cx: &mut Context<Self>) {
        PrThreadsState::retry_send(self, comment, cx);
    }

    fn discard_send(&mut self, comment: CommentId, cx: &mut Context<Self>) {
        PrThreadsState::discard_send(self, comment, cx);
    }
}

/// One thread's card (or its folded line).
pub fn render_thread(
    t: &Thread,
    state: &PrThreadsState,
    weak: WeakEntity<PrThreadsState>,
    cx: &App,
) -> AnyElement {
    body::render_thread(t, None, Frame::Inline, state, weak, None, cx)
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
                .child(format!("New comment · {}", lines_label(c.lines))),
        )
        .child(field_box(&c.input, FieldLook::Strong, cx))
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
                    div().id("pr-composer-suggestion").test_support().child(
                        field_box(s, FieldLook::Strong, cx).font_family(m.font_mono.clone()),
                    ),
                )
        }))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    go_button("pr-composer-add".into(), "Add to my review", true, cx)
                        .test_support()
                        .on_click(move |_, window, cx| {
                            add.update(cx, |s, cx| s.submit_composer(window, cx)).ok();
                        }),
                )
                .when(state.can_suggest(), |d| {
                    d.child(
                        raised_button(
                            "pr-composer-suggest",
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
                    flat("pr-composer-cancel", "Cancel", cx)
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
            .collect()
    }

    fn render_marker(&self, marker: &GutterMarker, _: &mut Window, cx: &mut App) -> AnyElement {
        let Some(ix) = self.owners.borrow().get(&marker.id).copied() else {
            return div().into_any_element();
        };
        let state = self.state.read(cx);
        let Some(t) = state.threads.get(ix) else {
            return div().into_any_element();
        };
        let color = card::marker_color(t.pending().next().is_some(), resolved(t), outdated(t), cx);
        let (folded, id, weak) = (resolved(t), t.id, self.state.downgrade());
        card::marker(marker.id.clone(), color, cx)
            .test_support()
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
        if let Some(c) = state.composer.as_ref().filter(|c| c.path == path) {
            match c.lines {
                // Under the line's threads, after the conversation.
                Some(l) => slots.push(Slot {
                    id: COMPOSER_SLOT.into(),
                    at: SlotTarget::Line(LineRef::new(path.to_owned(), diff_side(c.side), l.end)),
                }),
                // First under the header, above the file's threads: "Comment
                // on file" scrolls to the header, and the field is in view.
                None => slots.insert(
                    0,
                    Slot {
                        id: COMPOSER_SLOT.into(),
                        at: SlotTarget::File(SharedString::from(path.to_owned())),
                    },
                ),
            }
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
            flat("pr-comment-file", "Comment on file", cx)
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
        (open > 0).then(|| {
            let p = &cx.tokens().palette;
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .text_color(p.blue.hsla())
                        .child(icon(Icon::MessageCircle, px(11.), p.blue.hsla()))
                        .child(open.to_string()),
                )
                .into_any_element()
        })
    }
}
