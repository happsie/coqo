// SPDX-License-Identifier: Apache-2.0

//! The PR view tab. See the module docs of [`crate::pr_view`] and
//! `docs/design/pr-inbox.md` ("The PR view").

use std::rc::Rc;
use std::time::Duration;

use coqo_protocol::methods::{
    inbox::{ChangeState, ChecksState, LocalMatch, ReviewRequest},
    pr_worktree::{self as pw, LocalState},
    prs::{
        ChangeRef, CheckOutcome, PrConversation, PrEvent, PrFiles, PrOverview, PrReviewState,
        PrTimelineItem,
    },
};
use coqo_ui::{
    ActiveTokens as _, Rgb,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, FocusHandle, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Stateful,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
        base::ObservedElement, div, px,
    },
    serde_json::{self, Value, json},
    text::markdown,
    widgets::{Icon, TestSupportExt as _, icon, raised},
};

use super::{
    KIND,
    ai_review::PrAiReviewPanel,
    author_letter,
    backend::{Backend, DaemonBackend, PrError},
    key, provider_name,
    review::render_review,
    source::ChangeRequestDiffSource,
    threads::{PrThreadsOverlay, PrThreadsState, ReviewEvent},
    walkthrough::PrWalkthroughPanel,
};
use crate::{
    alerts::{age, now_ms},
    daemon::Daemon,
    diff::{DiffView, DiffViewEvent},
    inbox::Inbox,
    settings::{code_hosts, page::OpenSettingsAt},
};

/// Recreate a saved PR view.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let id: ChangeRef = serde_json::from_value(state.get("id")?.clone()).ok()?;
    Some(AnyTab::new(cx.new(|cx| PrView::new(id, window, cx))))
}

/// The view's tabs (board 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrTab {
    Conversation,
    Files,
    Walkthrough,
    AiReview,
}

impl PrTab {
    pub const ALL: [PrTab; 4] = [
        PrTab::Conversation,
        PrTab::Files,
        PrTab::Walkthrough,
        PrTab::AiReview,
    ];

    /// The tab button's element id.
    pub fn element(self) -> &'static str {
        match self {
            PrTab::Conversation => "pr-tab-conversation",
            PrTab::Files => "pr-tab-files",
            PrTab::Walkthrough => "pr-tab-walkthrough",
            PrTab::AiReview => "pr-tab-ai-review",
        }
    }
}

/// A read, as it stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(PrError),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(t) => Some(t),
            _ => None,
        }
    }

    fn of(r: Result<T, PrError>) -> Self {
        match r {
            Ok(t) => Load::Ready(t),
            Err(e) => Load::Failed(e),
        }
    }
}

/// Where the change request's code is on this machine, for the header's
/// chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalChip {
    /// A worktree is on its head branch.
    Ready,
    /// The worktree Coqo made is behind the change's head (#108).
    Behind,
    /// The worktree Coqo made has work of its own (#108).
    Dirty,
    /// A clone, but no worktree on the branch: "Check out locally".
    CheckOut,
    /// Not cloned.
    NotCloned,
    /// Not known yet (the inbox has no row for it).
    Unknown,
}

impl LocalChip {
    /// From the inbox row's local match (the daemon updates it after every
    /// poll, checkout and update, #108).
    pub fn of(local: Option<Option<&LocalMatch>>) -> Self {
        match local {
            None => LocalChip::Unknown,
            Some(None) => LocalChip::NotCloned,
            Some(Some(m)) => match m.worktree.as_ref().map(|w| &w.state) {
                Some(Some(LocalState::Behind { .. })) => LocalChip::Behind,
                Some(Some(LocalState::Dirty { .. })) => LocalChip::Dirty,
                Some(Some(LocalState::None)) | None => LocalChip::CheckOut,
                Some(_) => LocalChip::Ready,
            },
        }
    }
}

/// The checks line: "all 6 checks passed", "2 of 14 checks failing".
pub fn checks_summary(o: &PrOverview) -> Option<(String, ChecksState)> {
    if !o.capabilities.checks {
        return None;
    }
    let checks = o.checks.as_ref()?;
    let n = checks.checks.len();
    if n == 0 {
        return None;
    }
    let count = |outcome| {
        checks
            .checks
            .iter()
            .filter(|c| c.outcome == outcome)
            .count()
    };
    let (failed, pending) = (count(CheckOutcome::Failed), count(CheckOutcome::Pending));
    let more = if checks.truncated { "+" } else { "" };
    let plural = |k: usize| if k == 1 { "check" } else { "checks" };
    Some(if failed > 0 {
        (
            format!("{failed} of {n}{more} {} failing", plural(n)),
            ChecksState::Failing,
        )
    } else if pending > 0 {
        (
            format!("{pending} of {n}{more} {} running", plural(n)),
            ChecksState::Pending,
        )
    } else if n == 1 {
        ("the check passed".to_owned(), ChecksState::Passing)
    } else {
        (format!("all {n}{more} checks passed"), ChecksState::Passing)
    })
}

/// The conversation's count: comments and submitted reviews.
pub fn conversation_count(c: &PrConversation) -> usize {
    c.items
        .iter()
        .filter(|i| matches!(i.event, PrEvent::Comment { .. } | PrEvent::Reviewed { .. }))
        .count()
}

/// How long until `reset_at`, for "until 12 min from now".
fn until(reset_at: i64) -> String {
    let mins = ((reset_at - now_ms()).max(0) + 59_999) / 60_000;
    match mins {
        0 | 1 => "a minute from now".to_owned(),
        2..60 => format!("{mins} min from now"),
        _ => format!("{} h from now", (mins + 59) / 60),
    }
}

/// Draws a comment-like card: id, author, meta line, markdown body.
type Card<'a> = dyn Fn(ElementId, &str, String, &str, &App) -> ObservedElement<Stateful<Div>> + 'a;

/// A "Check out locally" or "Update" (`prs/checkout`,
/// `prs/updateWorktree`, #108) as it stands, from this view's call or the
/// daemon's `prs/progress`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checkout {
    Idle,
    /// Checking out (or updating): the daemon's message.
    Running(String),
    Done,
    Failed(String),
}

/// The PR view tab. See the module docs.
pub struct PrView {
    id: ChangeRef,
    backend: Backend,
    tab: PrTab,
    overview: Load<PrOverview>,
    files: Load<PrFiles>,
    conversation: Load<PrConversation>,
    threads: Entity<PrThreadsState>,
    threads_error: Option<PrError>,
    /// The Files tab's diff, made the first time it is shown, so no file
    /// is read before then.
    diff: Option<Entity<DiffView>>,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    _retry: Option<Task<()>>,
    _reload: Option<Task<()>>,
    checkout: Checkout,
    _checkout: Option<Task<()>>,
    _progress: Option<Task<()>>,
    /// The chip, when the inbox does not know the change request (tests).
    local_override: Option<LocalChip>,
    /// The Walkthrough tab (#109).
    walkthrough: Entity<PrWalkthroughPanel>,
    /// The AI review tab (#110).
    ai_review: Entity<PrAiReviewPanel>,
    _drafts: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for PrView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrView")
            .field("id", &self.id)
            .field("tab", &self.tab)
            .finish_non_exhaustive()
    }
}

impl PrView {
    /// The view of `id`, over the daemon.
    pub fn new(id: ChangeRef, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_backend(id, Rc::new(DaemonBackend), window, cx)
    }

    /// The view of `id`, read through `backend`.
    pub fn with_backend(
        id: ChangeRef,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let threads = cx.new(|cx| PrThreadsState::new(id.clone(), Rc::clone(&backend), window, cx));
        let mut subscriptions = vec![
            cx.observe(&threads, |this, _, cx| {
                if let Some(diff) = &this.diff {
                    diff.update(cx, |_, cx| cx.notify());
                }
                cx.notify();
            }),
            // A submitted review shows in the conversation and the header.
            cx.subscribe(&threads, |this, _, event: &ReviewEvent, cx| {
                if *event == ReviewEvent::Submitted {
                    this.reload_overview(cx);
                }
            }),
        ];
        let walkthrough = cx.new(|_| PrWalkthroughPanel::new(id.clone()));
        subscriptions.push(cx.observe(&walkthrough, |_, _, cx| cx.notify()));
        let ai_review = cx.new(|cx| PrAiReviewPanel::new(id.clone(), threads.clone(), window, cx));
        subscriptions.push(cx.observe(&ai_review, |_, _, cx| cx.notify()));
        if let Some(inbox) = Inbox::global(cx) {
            subscriptions.push(cx.observe(&inbox, |_, _, cx| cx.notify()));
            let read = id.clone();
            inbox.update(cx, |inbox, cx| inbox.mark_read(&read, cx));
        }
        let mut this = Self {
            id,
            backend,
            tab: PrTab::Files,
            overview: Load::Loading,
            files: Load::Loading,
            conversation: Load::Loading,
            threads,
            threads_error: None,
            diff: None,
            focus: cx.focus_handle(),
            _load: None,
            _retry: None,
            _reload: None,
            checkout: Checkout::Idle,
            _checkout: None,
            _progress: None,
            local_override: None,
            walkthrough,
            ai_review,
            _drafts: None,
            _subscriptions: subscriptions,
        };
        this.load(cx);
        this.follow_progress(cx);
        this.follow_drafts(cx);
        this
    }

    #[cfg(test)]
    pub fn id(&self) -> &ChangeRef {
        &self.id
    }

    #[cfg(test)]
    pub fn tab(&self) -> PrTab {
        self.tab
    }

    #[cfg(test)]
    pub fn overview(&self) -> &Load<PrOverview> {
        &self.overview
    }

    #[cfg(test)]
    pub fn diff(&self) -> Option<&Entity<DiffView>> {
        self.diff.as_ref()
    }

    #[cfg(test)]
    pub fn threads(&self) -> &Entity<PrThreadsState> {
        &self.threads
    }

    /// Read the change request: its header, files, threads and
    /// conversation, in parallel. No file's contents.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self._retry = None;
        let get = self.backend.get(&self.id, cx);
        let files = self.backend.files(&self.id, cx);
        let threads = self.backend.threads(&self.id, cx);
        let conversation = self.backend.conversation(&self.id, cx);
        let drafts = self.backend.drafts(&self.id, cx);
        self._load = Some(cx.spawn(async move |this, cx| {
            let (get, files, threads, conversation, drafts) =
                futures::join!(get, files, threads, conversation, drafts);
            this.update(cx, |this, cx| {
                this.overview = Load::of(get);
                this.files = Load::of(files);
                this.conversation = Load::of(conversation);
                match threads {
                    Ok(t) => {
                        this.threads_error = None;
                        this.threads
                            .update(cx, |s, cx| s.set_threads(t.threads, cx));
                    }
                    Err(e) => this.threads_error = Some(e),
                }
                // Drafts are coqod's; without them the rest still shows.
                if let Ok(d) = drafts {
                    this.threads.update(cx, |s, cx| s.set_drafts(d, cx));
                }
                if let Load::Ready(o) = &this.overview {
                    this.threads.update(cx, |s, cx| s.set_overview(o, cx));
                    let (title, urls) = (&o.details.title, &o.details.clone_urls);
                    this.walkthrough
                        .update(cx, |w, _| w.set_change(title, urls));
                    this.ai_review.update(cx, |a, _| a.set_change(o));
                }
                this.diff = None;
                this.retry_after_rate_limit(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Load again once a rate limit resets.
    fn retry_after_rate_limit(&mut self, cx: &mut Context<Self>) {
        let reset = [&self.overview.failed(), &self.files.failed()]
            .into_iter()
            .flatten()
            .find_map(|e| match e {
                PrError::RateLimited { reset_at } => Some(*reset_at),
                _ => None,
            });
        if let Some(reset_at) = reset {
            let wait = Duration::from_millis(u64::try_from(reset_at - now_ms()).unwrap_or(0))
                + Duration::from_secs(1);
            self._retry = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                this.update(cx, |this, cx| this.load(cx)).ok();
            }));
        }
    }

    /// Make the Files tab's diff, once it is shown and the files are in.
    fn ensure_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab != PrTab::Files || self.diff.is_some() {
            return;
        }
        let (Some(o), Some(files)) = (self.overview.ready(), self.files.ready()) else {
            return;
        };
        let source = ChangeRequestDiffSource::new(
            self.id.clone(),
            &o.details.base_ref,
            &o.details.head_ref,
            &o.details.head_sha,
            files.files.clone(),
            Rc::clone(&self.backend),
        );
        let overlay = Rc::new(PrThreadsOverlay::new(self.threads.clone()));
        let diff = cx.new(|cx| {
            let mut view = DiffView::new(Rc::new(source), None, window, cx);
            view.add_overlay(overlay, cx);
            view
        });
        cx.observe(&diff, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&diff, |this, _, event: &DiffViewEvent, cx| {
            if let DiffViewEvent::FileSelected(path) = event {
                let path = path.clone();
                this.threads.update(cx, |s, cx| s.set_shown(Some(path), cx));
            }
        })
        .detach();
        let (weak, shown) = (
            diff.downgrade(),
            diff.read(cx).selected_file().map(str::to_owned),
        );
        self.threads.update(cx, |s, cx| {
            s.set_diff(weak);
            s.set_shown(shown, cx);
        });
        self.diff = Some(diff);
    }

    /// Read the header and the conversation again (after a review was
    /// submitted), keeping the diff as it is.
    fn reload_overview(&mut self, cx: &mut Context<Self>) {
        let get = self.backend.get(&self.id, cx);
        let conversation = self.backend.conversation(&self.id, cx);
        self._reload = Some(cx.spawn(async move |this, cx| {
            let (get, conversation) = futures::join!(get, conversation);
            this.update(cx, |this, cx| {
                if let Ok(o) = get {
                    this.threads.update(cx, |s, cx| s.set_overview(&o, cx));
                    this.overview = Load::Ready(o);
                }
                if let Ok(c) = conversation {
                    this.conversation = Load::Ready(c);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Show tab `tab`.
    pub fn select_tab(&mut self, tab: PrTab, cx: &mut Context<Self>) {
        if tab == PrTab::Walkthrough {
            // Looked for the first time it shows, not before.
            self.walkthrough.update(cx, |w, cx| w.shown(cx));
        }
        if tab == PrTab::AiReview {
            self.ai_review.update(cx, |a, cx| a.shown(cx));
        }
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        cx.notify();
    }

    /// "Open walkthrough": the Walkthrough tab, playing the walkthrough (a
    /// committed one too), or offering to generate one (#109).
    pub fn open_walkthrough(&mut self, cx: &mut Context<Self>) {
        self.select_tab(PrTab::Walkthrough, cx);
        self.walkthrough.update(cx, |w, cx| w.open(cx));
    }

    #[cfg(test)]
    pub fn walkthrough(&self) -> &Entity<PrWalkthroughPanel> {
        &self.walkthrough
    }

    #[cfg(test)]
    pub fn ai_review(&self) -> &Entity<PrAiReviewPanel> {
        &self.ai_review
    }

    /// The chip: the inbox row's local state (the daemon keeps it current),
    /// or "ready" just after a checkout the row has not caught up with.
    fn local_chip(&self, cx: &App) -> LocalChip {
        let chip = self.local_override.clone().unwrap_or_else(|| {
            let inbox = Inbox::global(cx);
            let row = inbox.as_ref().and_then(|i| i.read(cx).row(&self.id));
            LocalChip::of(row.map(|r| r.local.as_ref()))
        });
        match chip {
            LocalChip::CheckOut | LocalChip::Unknown if self.checkout == Checkout::Done => {
                LocalChip::Ready
            }
            chip => chip,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_local(&mut self, chip: LocalChip, cx: &mut Context<Self>) {
        self.local_override = Some(chip);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn checkout(&self) -> &Checkout {
        &self.checkout
    }

    /// Check the change request out locally: its one worktree, made by the
    /// daemon (#108). Nothing else changes; the inbox row follows.
    pub fn check_out(&mut self, cx: &mut Context<Self>) {
        if matches!(self.checkout, Checkout::Running(_)) {
            return;
        }
        let message = format!("Checking out #{} locally…", self.id.number);
        let call = self.backend.checkout(&self.id, cx);
        self.run(message, async move { call.await.map(drop) }, cx);
    }

    /// Fast-forward the worktree to the change's head (#108). Refused
    /// while it has work in it; the chip says why.
    pub fn update_worktree(&mut self, cx: &mut Context<Self>) {
        if matches!(self.checkout, Checkout::Running(_)) {
            return;
        }
        let message = format!("Updating #{} locally…", self.id.number);
        let call = self.backend.update_worktree(&self.id, cx);
        self.run(message, async move { call.await.map(drop) }, cx);
    }

    fn run(
        &mut self,
        message: String,
        call: impl std::future::Future<Output = Result<(), PrError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        self.checkout = Checkout::Running(message);
        self._checkout = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.checkout = match result {
                    Ok(()) => Checkout::Done,
                    Err(e) => Checkout::Failed(e.message()),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Follow `prs/progress` for this change request: a checkout started
    /// elsewhere (a walkthrough, an agent) shows here too.
    fn follow_progress(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let events = daemon.read(cx).subscribe::<pw::Progress>(());
        let id = self.id.clone();
        self._progress = Some(cx.spawn(async move |this, cx| {
            let Ok(mut events) = events.await else {
                return;
            };
            while let Some(event) = events.next().await {
                let Ok(event) = event else {
                    return;
                };
                if event.id != id {
                    continue;
                }
                let alive = this.update(cx, |this, cx| {
                    this.on_progress(event, cx);
                });
                if alive.is_err() {
                    return;
                }
            }
        }));
    }

    /// Follow coqod's AI drafts of this change request (#110): an agent's
    /// new drafts show as it proposes them.
    fn follow_drafts(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let events = daemon
            .read(cx)
            .subscribe::<coqo_protocol::methods::ai_review::DraftChanges>(());
        let id = self.id.clone();
        self._drafts = Some(cx.spawn(async move |this, cx| {
            let Ok(mut events) = events.await else {
                return;
            };
            while let Some(Ok(event)) = events.next().await {
                if event.draft.change != id {
                    continue;
                }
                let alive = this.update(cx, |this, cx| {
                    this.threads.update(cx, |s, cx| s.draft_changed(event, cx));
                });
                if alive.is_err() {
                    return;
                }
            }
        }));
    }

    pub(crate) fn on_progress(&mut self, event: pw::ProgressEvent, cx: &mut Context<Self>) {
        self.checkout = match event.phase {
            pw::Phase::Started => Checkout::Running(event.message),
            pw::Phase::Done | pw::Phase::Updated => Checkout::Done,
            pw::Phase::Failed => Checkout::Failed(event.message),
            pw::Phase::Removed => Checkout::Idle,
        };
        cx.notify();
    }

    fn open_code_hosts(window: &mut Window, cx: &mut App) {
        window.dispatch_action(
            Box::new(OpenSettingsAt {
                section: code_hosts::PAGE.into(),
            }),
            cx,
        );
    }
}

impl<T> Load<T> {
    fn failed(&self) -> Option<&PrError> {
        match self {
            Load::Failed(e) => Some(e),
            _ => None,
        }
    }
}

// ---- rendering ------------------------------------------------------------------

/// A small mono chip: a branch name.
fn branch(name: &str, cx: &App) -> Div {
    let t = cx.tokens();
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(6.))
        .bg(t.palette.surface.hsla())
        .font_family(t.metrics.font_mono.clone())
        .text_size(px(11.5))
        .text_color(t.palette.text_muted.hsla())
        .child(name.to_owned())
}

fn raised_button(
    id: &'static str,
    label: &'static str,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let p = &cx.tokens().palette;
    raised(div(), cx)
        .id(id)
        .test_support()
        .flex_none()
        .px(px(12.))
        .py(px(7.))
        .rounded(px(10.))
        .text_size(px(12.))
        .text_color(p.text.hsla())
        .cursor_pointer()
        .child(label)
}

fn link(id: &'static str, label: &'static str, cx: &App) -> ObservedElement<Stateful<Div>> {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .test_support()
        .text_color(p.blue.hsla())
        .cursor_pointer()
        .hover(|d| d.underline())
        .child(label)
}

fn avatar(login: &str, color: Rgb) -> Div {
    div()
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(color.alpha(0.18))
        .text_color(color.hsla())
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .child(author_letter(login))
}

impl PrView {
    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let repo = format!(
            "{}/{} · #{}",
            self.id.repo.owner, self.id.repo.name, self.id.number
        );
        let overview = self.overview.ready();
        let title = overview.map_or_else(
            || match &self.overview {
                Load::Loading => "Loading…".to_owned(),
                _ => format!("Pull request #{}", self.id.number),
            },
            |o| o.details.title.clone(),
        );
        let state_chip = overview.and_then(|o| {
            let (label, color) = match (o.details.state, o.details.draft) {
                (ChangeState::Merged, _) => ("Merged", p.lavender),
                (ChangeState::Closed, _) => ("Closed", p.rose),
                (ChangeState::Open, true) if o.capabilities.drafts => ("Draft", p.text_muted),
                _ => return None,
            };
            Some(
                div()
                    .id("pr-state")
                    .test_support()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(7.))
                    .bg(color.alpha(0.16))
                    .text_color(color.hsla())
                    .text_size(m.text_label)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label),
            )
        });
        let merge_line = overview.map(|o| {
            let d = &o.details;
            let author = d.author.as_ref().map_or("someone", |a| a.login.as_str());
            let checks = checks_summary(o).map(|(text, state)| {
                let color = match state {
                    ChecksState::Failing => p.rose,
                    ChecksState::Pending => p.blue,
                    _ => p.green,
                };
                div()
                    .id("pr-checks")
                    .test_support()
                    .text_color(color.hsla())
                    .child(text)
            });
            div()
                .id("pr-merge-line")
                .test_support()
                .mt(px(6.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.))
                .text_color(p.text_muted.hsla())
                .child(format!("{author} wants to merge"))
                .child(branch(&d.head_ref, cx))
                .child("into")
                .child(branch(&d.base_ref, cx))
                .children(checks.map(|c| div().flex().gap(px(5.)).child("·").child(c)))
        });
        let status = |dot: Rgb, label: String| {
            div()
                .id("pr-local")
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(10.))
                .bg(p.surface.hsla())
                .text_size(px(12.))
                .text_color(p.text_muted.hsla())
                .child(div().size(px(7.)).rounded_full().bg(dot.hsla()))
                .child(label)
                .into_any_element()
        };
        let failed = match &self.checkout {
            Checkout::Failed(m) => Some(m.clone()),
            _ => None,
        };
        let error = |m: String| {
            div()
                .id("pr-local-error")
                .test_support()
                .max_w(px(260.))
                .truncate()
                .text_size(px(12.))
                .text_color(p.rose.hsla())
                .child(m)
        };
        let chip = match (self.local_chip(cx), &self.checkout) {
            (LocalChip::Unknown, _) => None,
            (LocalChip::NotCloned, _) => Some(
                div()
                    .id("pr-local")
                    .test_support()
                    .flex_none()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .bg(p.surface.hsla())
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child("Not cloned")
                    .into_any_element(),
            ),
            (_, Checkout::Running(message)) => Some(status(p.blue, message.clone())),
            (LocalChip::Ready, _) => Some(status(p.sage, "Local worktree ready".into())),
            (LocalChip::Dirty, _) => Some(status(p.sand, "Local worktree has changes".into())),
            (LocalChip::Behind, _) => Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .children(failed.clone().map(error))
                    .child(status(p.sand, "Local worktree behind".into()))
                    .child(
                        raised_button("pr-local-update", "Update", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.update_worktree(cx))),
                    )
                    .into_any_element(),
            ),
            (LocalChip::CheckOut, _) => Some(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .children(failed.map(error))
                    .child(
                        raised_button("pr-local", "Check out locally", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.check_out(cx))),
                    )
                    .into_any_element(),
            ),
        };
        let tabs = PrTab::ALL.map(|tab| self.render_tab(tab, cx));
        div()
            .id("pr-header")
            .test_support()
            .flex()
            .flex_none()
            .flex_col()
            .gap(px(12.))
            .px(px(18.))
            .py(px(16.))
            .rounded(px(16.))
            .bg(p.panel_raised.hsla())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .id("pr-repo")
                                    .test_support()
                                    .text_size(px(12.))
                                    .text_color(p.text_muted.hsla())
                                    .child(repo),
                            )
                            .child(
                                div()
                                    .mt(px(4.))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .id("pr-title")
                                            .test_support()
                                            .min_w_0()
                                            .text_size(px(18.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.text.hsla())
                                            .child(title),
                                    )
                                    .children(state_chip),
                            )
                            .children(merge_line),
                    )
                    .children(chip)
                    .child(
                        raised_button("pr-open-walkthrough", "Open walkthrough", cx)
                            .on_click(cx.listener(|this, _, _, cx| this.open_walkthrough(cx))),
                    ),
            )
            .child(div().flex().flex_wrap().gap(px(4.)).children(tabs))
            .into_any_element()
    }

    fn render_tab(&self, tab: PrTab, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let count = match tab {
            PrTab::Conversation => self.conversation.ready().map(conversation_count),
            PrTab::Files => self.files.ready().map(|f| f.files.len()).or_else(|| {
                self.overview
                    .ready()
                    .map(|o| usize::try_from(o.details.changed_files).unwrap_or(0))
            }),
            _ => None,
        };
        // "AI review 3 drafts": the drafts still to accept or discard.
        let drafts = (tab == PrTab::AiReview)
            .then(|| self.threads.read(cx).open_draft_count())
            .filter(|n| *n > 0)
            .map(|n| {
                if n == 1 {
                    "1 draft".to_owned()
                } else {
                    format!("{n} drafts")
                }
            });
        let label = match tab {
            PrTab::Conversation => "Conversation",
            PrTab::Files => "Files",
            PrTab::Walkthrough => "Walkthrough",
            PrTab::AiReview => "AI review",
        };
        let selected = self.tab == tab;
        let base = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(10.))
            .text_size(px(12.5))
            .cursor_pointer();
        let base = if selected {
            raised(base, cx)
                .text_color(p.text.hsla())
                .font_weight(FontWeight::SEMIBOLD)
        } else {
            base.border_1()
                .border_color(coqo_ui::gpui::transparent_black())
                .text_color(p.text_muted.hsla())
        };
        base.id(tab.element())
            .test_support()
            .child(label)
            .children(count.map(|n| {
                div()
                    .text_color(p.text_subtle.hsla())
                    .font_weight(FontWeight::NORMAL)
                    .child(n.to_string())
            }))
            .children(drafts.map(|n| {
                div()
                    .id("pr-tab-ai-review-drafts")
                    .test_support()
                    .text_color(p.lavender.hsla())
                    .font_weight(FontWeight::NORMAL)
                    .child(n)
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.select_tab(tab, cx)))
            .into_any_element()
    }

    /// The card for a failed read: what happened and what to do.
    fn render_problem(&self, e: &PrError, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let host = self.id.repo.host.clone();
        let provider = provider_name(&self.id.repo.provider).to_owned();
        let (glyph, color, text, action): (Icon, Rgb, String, Option<AnyElement>) = match e {
            PrError::SignedOut { rejected, .. } => (
                Icon::LogIn,
                p.sand,
                if *rejected {
                    format!(
                        "{host} didn't accept Coqo's sign-in. Sign in again to read this pull request."
                    )
                } else {
                    format!("Not signed in to {host}. Sign in to read this pull request.")
                },
                Some(
                    link("pr-sign-in", "Sign in from Settings", cx)
                        .on_click(|_, window, cx| Self::open_code_hosts(window, cx))
                        .into_any_element(),
                ),
            ),
            PrError::RateLimited { reset_at } => (
                Icon::CircleAlert,
                p.sand,
                format!(
                    "{host} is rate limited until {}. The pull request loads again then.",
                    until(*reset_at)
                ),
                None,
            ),
            PrError::Forbidden(message) => (
                Icon::ShieldAlert,
                p.rose,
                format!(
                    "{provider} doesn't allow this account to read it: {message}. If the organisation uses SAML single sign-on, authorise the token for it, or sign in again."
                ),
                Some(
                    link("pr-sign-in", "Code hosts in Settings", cx)
                        .on_click(|_, window, cx| Self::open_code_hosts(window, cx))
                        .into_any_element(),
                ),
            ),
            PrError::NotFound => (
                Icon::CircleAlert,
                p.rose,
                format!("This pull request isn't on {host}, or this account can't see it."),
                None,
            ),
            PrError::NotConnected => (
                Icon::CircleAlert,
                p.rose,
                "Not connected to coqod.".to_owned(),
                None,
            ),
            PrError::Other(message) => (
                Icon::CircleAlert,
                p.rose,
                format!("Couldn't load the pull request: {message}"),
                None,
            ),
        };
        let retry = (!matches!(e, PrError::SignedOut { .. })).then(|| {
            link("pr-retry", "Try again", cx).on_click(cx.listener(|this, _, _, cx| this.load(cx)))
        });
        div()
            .id("pr-problem")
            .test_support()
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(16.))
            .py(px(14.))
            .rounded(px(12.))
            .bg(p.surface.hsla())
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla())
            .child(div().pt(px(2.)).child(icon(glyph, px(14.), color.hsla())))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().id("pr-problem-text").test_support().child(text))
                    .child(div().flex().gap(px(14.)).children(action).children(retry)),
            )
            .into_any_element()
    }

    fn render_files(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(diff) = &self.diff {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(self.threads_error.as_ref().map(|e| {
                    let p = &cx.tokens().palette;
                    div()
                        .id("pr-threads-error")
                        .test_support()
                        .mx(px(10.))
                        .mt(px(6.))
                        .text_size(px(12.))
                        .text_color(p.rose.hsla())
                        .child(format!("Couldn't read the review threads: {}", e.message()))
                }))
                .child(div().flex_1().min_h_0().child(diff.clone()))
                .children(render_review(&self.threads, cx))
                .into_any_element();
        }
        match &self.files {
            Load::Failed(e) => self.render_problem(&e.clone(), cx),
            _ => self.message("pr-files-loading", "Loading files…", cx),
        }
    }

    fn message(&self, id: &'static str, text: &'static str, cx: &App) -> AnyElement {
        let t = cx.tokens();
        div()
            .id(id)
            .test_support()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(t.metrics.text_sm)
            .text_color(t.palette.text_subtle.hsla())
            .child(text)
            .into_any_element()
    }

    fn render_conversation(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(o) = self.overview.ready() else {
            return self.message("pr-conversation-loading", "Loading…", cx);
        };
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let provider = provider_name(&self.id.repo.provider).to_owned();
        let d = &o.details;
        let author = d.author.as_ref().map_or("ghost", |a| a.login.as_str());
        let card = |id: ElementId, login: &str, meta: String, body: &str, cx: &App| {
            div()
                .id(id.clone())
                .test_support()
                .flex()
                .flex_col()
                .gap(px(8.))
                .px(px(16.))
                .py(px(14.))
                .rounded(px(14.))
                .bg(p.surface.hsla())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(12.))
                        .child(avatar(login, p.blue))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text.hsla())
                                .child(login.to_owned()),
                        )
                        .child(div().text_color(p.text_subtle.hsla()).child(meta)),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(20.))
                        .text_color(if body.trim().is_empty() {
                            cx.tokens().palette.text_subtle.hsla()
                        } else {
                            cx.tokens().palette.text.hsla()
                        })
                        .child(if body.trim().is_empty() {
                            div().child("No description.").into_any_element()
                        } else {
                            markdown(
                                ElementId::Name(format!("{id}-body").into()),
                                body.to_owned(),
                            )
                            .into_any_element()
                        }),
                )
        };
        let mut entries: Vec<AnyElement> = vec![
            card(
                "pr-description".into(),
                author,
                format!("opened on {provider} · {}", age(d.created_at, now_ms())),
                &d.body,
                cx,
            )
            .into_any_element(),
        ];
        match &self.conversation {
            Load::Loading => entries.push(self.message("pr-timeline-loading", "Loading…", cx)),
            Load::Failed(e) => entries.push(
                div()
                    .id("pr-timeline-error")
                    .test_support()
                    .text_size(m.text_sm)
                    .text_color(p.rose.hsla())
                    .child(format!("Couldn't read the conversation: {}", e.message()))
                    .into_any_element(),
            ),
            Load::Ready(c) => {
                for item in &c.items {
                    entries.push(self.render_item(item, &provider, &card, cx));
                }
                if c.truncated {
                    entries.push(
                        div()
                            .text_size(m.text_sm)
                            .text_color(p.text_subtle.hsla())
                            .child(format!("Older entries are on {provider}."))
                            .into_any_element(),
                    );
                }
            }
        }
        // TODO(#107): the comment box and the review footer (verdict and
        // "Submit to GitHub") go here.
        div()
            .id("pr-conversation")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(14.))
            .child(
                div()
                    .max_w(px(860.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(entries),
            )
            .into_any_element()
    }

    fn render_item(
        &self,
        item: &PrTimelineItem,
        provider: &str,
        card: &Card<'_>,
        cx: &App,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let login = item.actor.as_ref().map_or("ghost", |a| a.login.as_str());
        let when = age(item.at, now_ms());
        let id = ElementId::Name(format!("pr-item-{}", item.id).into());
        let line = |text: String, color: Rgb| {
            div()
                .id(id.clone())
                .test_support()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(4.))
                .text_size(px(12.))
                .text_color(p.text_muted.hsla())
                .child(div().size(px(7.)).rounded_full().bg(color.hsla()))
                .child(div().min_w_0().truncate().child(text))
                .child(div().text_color(p.text_subtle.hsla()).child(when.clone()))
                .into_any_element()
        };
        match &item.event {
            PrEvent::Comment {
                body, edited_at, ..
            } => card(
                id.clone(),
                login,
                format!(
                    "on {provider} · {when}{}",
                    if edited_at.is_some() {
                        " · edited"
                    } else {
                        ""
                    }
                ),
                body,
                cx,
            )
            .into_any_element(),
            PrEvent::Reviewed { state, body } => {
                let (verb, color) = match state {
                    PrReviewState::Approved => ("approved", p.green),
                    PrReviewState::ChangesRequested => ("requested changes", p.sand),
                    PrReviewState::Dismissed => ("had a review dismissed", p.text_subtle),
                    _ => ("reviewed", p.blue),
                };
                if body.trim().is_empty() {
                    line(format!("{login} {verb}"), color)
                } else {
                    card(id.clone(), login, format!("{verb} · {when}"), body, cx).into_any_element()
                }
            }
            PrEvent::Committed { sha, headline } => line(
                format!(
                    "{login} pushed {} {headline}",
                    sha.chars().take(7).collect::<String>()
                ),
                p.text_subtle,
            ),
            PrEvent::ForcePushed => line(format!("{login} force-pushed the branch"), p.sand),
            PrEvent::ReviewRequested { reviewer } => {
                let whom = match reviewer {
                    Some(ReviewRequest::User { login }) => login.clone(),
                    Some(ReviewRequest::Team { org, slug }) => format!("{org}/{slug}"),
                    None => "someone".to_owned(),
                };
                line(format!("{login} asked {whom} for a review"), p.blue)
            }
            PrEvent::ReadyForReview => line(format!("{login} marked it ready for review"), p.sage),
            PrEvent::ConvertedToDraft => line(format!("{login} made it a draft"), p.text_subtle),
            PrEvent::Merged => line(format!("{login} merged it"), p.lavender),
            PrEvent::Closed => line(format!("{login} closed it"), p.rose),
            PrEvent::Reopened => line(format!("{login} reopened it"), p.sage),
        }
    }
}

impl TabItem for PrView {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        match self.overview.ready() {
            Some(o) => format!("#{} {}", self.id.number, o.details.title).into(),
            None => format!("#{}", self.id.number).into(),
        }
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.id).into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "id": self.id })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let t = cx.tokens();
        let p = &t.palette;
        let title = self
            .overview
            .ready()
            .map(|o| o.details.title.clone())
            .unwrap_or_default();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .max_w(px(260.))
                .child(icon(Icon::GitPullRequest, px(12.), p.sage.hsla()))
                .child(
                    div()
                        .text_color(p.text_muted.hsla())
                        .child(format!("#{}", self.id.number)),
                )
                .child(div().min_w_0().truncate().child(title))
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for PrView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The diff is made the first time Files shows with the files in, so
        // nothing is read for a view that is never on Files.
        self.ensure_diff(window, cx);
        let p = cx.tokens().palette.clone();
        let header = self.render_header(cx);
        let body = match (&self.overview, self.tab) {
            (Load::Failed(e), _) => {
                let e = e.clone();
                div()
                    .flex_1()
                    .p(px(4.))
                    .child(self.render_problem(&e, cx))
                    .into_any_element()
            }
            (_, PrTab::Files) => self.render_files(cx),
            (_, PrTab::Conversation) => self.render_conversation(cx),
            (_, PrTab::Walkthrough) => self.walkthrough.clone().into_any_element(),
            (_, PrTab::AiReview) => self.ai_review.clone().into_any_element(),
        };
        div()
            .id("pr-view")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .p(px(10.))
            .bg(p.ground.hsla())
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .rounded(px(16.))
                    .bg(p.panel.hsla())
                    .overflow_hidden()
                    .child(body),
            )
    }
}

/// Synchronous data for screenshots: offscreen renders take one frame.
#[cfg(test)]
impl PrView {
    pub(crate) fn inject(&mut self, b: &super::backend::StaticBackend, cx: &mut Context<Self>) {
        self._load = None;
        self.overview = b.overview.clone().map_or(Load::Loading, Load::of);
        self.files = b.files.clone().map_or(Load::Loading, Load::Ready);
        self.conversation = b.conversation.clone().map_or(Load::Loading, Load::Ready);
        if let Some(t) = &b.threads {
            let threads = t.threads.clone();
            self.threads.update(cx, |s, cx| s.set_threads(threads, cx));
        }
        if let Load::Ready(o) = &self.overview {
            self.threads.update(cx, |s, cx| s.set_overview(o, cx));
            self.ai_review.update(cx, |a, _| a.set_change(o));
        }
        let drafts = coqo_protocol::methods::ai_review::DraftsResult {
            drafts: b.drafts.borrow().clone(),
            head_sha: b.head_sha.clone(),
        };
        if !drafts.drafts.is_empty() {
            self.threads.update(cx, |s, cx| s.set_drafts(drafts, cx));
        }
        cx.notify();
    }

    pub(crate) fn inject_diff(
        &mut self,
        b: &super::backend::StaticBackend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use coqo_protocol::methods::prs::{PrFileContent, PrSide};

        use super::source::{build_diff, source_file};

        self.ensure_diff(window, cx);
        let (Some(diff), Some(o), Some(files)) =
            (self.diff.clone(), self.overview.ready(), self.files.ready())
        else {
            return;
        };
        let list: Vec<_> = files
            .files
            .iter()
            .map(|f| source_file(f, &o.details.head_sha))
            .collect();
        let text = |path: &str, side| match b.contents.get(&(path.to_owned(), side)) {
            Some(PrFileContent::Text { text }) => Some(text.clone()),
            _ => None,
        };
        diff.update(cx, |d, cx| {
            d.listed(list.clone(), cx);
            if let Some(first) = list.first() {
                let old = text(
                    first.orig_path.as_deref().unwrap_or(&first.path),
                    PrSide::Base,
                );
                let new = text(&first.path, PrSide::Head);
                d.file_loaded(
                    &first.path,
                    Ok(build_diff(first, old.as_deref(), new.as_deref())),
                    cx,
                );
            }
        });
    }
}
