// SPDX-License-Identifier: Apache-2.0

//! The `mod-proposal` tab kind: an edit a mod proposed (`edits.propose`,
//! #939, ADR 0055), reviewed in the shared [`DiffView`] and accepted or
//! rejected by the user. Nothing is written unless they accept.
//!
//! - **The diff** is a [`ProposalDiffSource`], modelled on the skeleton's
//!   (`SkeletonDiffSource`): the old side is each file as it is now (an
//!   open buffer's text, unsaved edits included), the new side the
//!   proposal; a deleted file has no new side, a new file no old one. The
//!   texts come from `mods/proposal`; nothing goes through file buffers.
//! - **The header** is titled "<Mod name>: <title>" and has **Reject** and
//!   **Accept**. A file that changed since the proposal is marked, since
//!   accepting would then write nothing (the proposal is stale).
//! - **Closed:** once accepted, rejected, stale (with the files that
//!   changed) or withdrawn, the tab says so instead of the diff. A tab
//!   restored after the daemon restarted finds no proposal and says it is
//!   gone. Restoring always builds the tab, so it keeps its place.
//! - It follows `mods/proposals`, so a proposal the mod withdraws, or one
//!   resolved in another window, closes here too.
//!
//! Saved as `{ proposal }`, de-duplicated by the proposal's id. Opened by
//! Coqo's own alert for a proposal made outside a click, and by the mod's
//! `open_proposal` action (its own proposals only).

use std::{cell::RefCell, rc::Rc};

use coqo_protocol::methods::git::{DiffLine, FileChange, FileDiff, FileSide, Hunk};
use coqo_protocol::methods::mods::{
    self as mm, ListParams, ProposalDetail, ProposalId, ProposalParams, ProposalStatus,
    ResolveProposalParams,
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, Dock, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, WeakEntity, Window, div,
        prelude::FluentBuilder as _, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, spinner, tooltip},
};
use futures::future::BoxFuture;
use serde_json::{Value, json};

use super::actions;
use crate::daemon::{Daemon, DaemonEvent};
use crate::diff::{
    DiffOverlay, DiffSource, DiffView, SourceFile, lines::line_diff, source::SourceError,
};
use crate::settings::widgets::button;
use crate::shell::Shell;

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "mod-proposal";

/// The de-duplication key of proposal `id`'s tab.
pub fn key(id: &ProposalId) -> String {
    id.0.clone()
}

/// Recreate a saved tab: always a [`ProposalTab`], whatever became of the
/// proposal.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> AnyTab {
    let id = state
        .get("proposal")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let id = ProposalId(id.to_owned());
    AnyTab::new(cx.new(|cx| ProposalTab::new(id, window, cx)))
}

/// Show proposal `id` in `dock`: its tab, or a new one.
pub fn open(
    dock: &Entity<Dock>,
    id: ProposalId,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<ProposalTab>> {
    let open = dock.read(cx).find_tab(KIND, &key(&id), cx);
    match open {
        Some(tab) => {
            dock.update(cx, |dock, cx| dock.activate_tab(tab, window, cx));
            dock.read(cx)
                .tab(tab)
                .and_then(AnyTab::downcast::<ProposalTab>)
        }
        None => {
            let tab = cx.new(|cx| ProposalTab::new(id, window, cx));
            dock.update(cx, |dock, cx| {
                dock.open_tab(AnyTab::new(tab.clone()), window, cx)
            });
            Some(tab)
        }
    }
}

/// The `open_proposal` action of `origin`'s mod, in `window`: only one of
/// its own proposals opens.
pub fn open_own(origin: actions::Origin, id: ProposalId, window: &mut Window, cx: &mut App) {
    let Some(daemon) = Daemon::global(cx) else {
        return;
    };
    let request = daemon.read(cx).request::<mm::Proposal>(ProposalParams {
        proposal: id.clone(),
    });
    window
        .spawn(cx, async move |cx| {
            let result = request.await;
            cx.update(|window, cx| match result {
                Ok(detail) if detail.proposal.mod_id == origin.mod_id => {
                    if let Some(dock) = Shell::dock_of(window.window_handle(), cx) {
                        open(&dock, id, window, cx);
                    }
                }
                Ok(_) => actions::refuse(&origin, "it can open only its own proposals", window, cx),
                Err(e) => actions::refuse(
                    &origin,
                    &format!("its proposal can't be opened: {e}"),
                    window,
                    cx,
                ),
            })
            .ok();
        })
        .detach();
}

/// "<Mod name>: <title>".
fn title_of(detail: &ProposalDetail) -> String {
    format!("{}: {}", detail.proposal.mod_name, detail.proposal.title)
}

/// A file of an open proposal, with its diff.
#[derive(Clone, Debug, PartialEq)]
pub struct ProposalFile {
    pub path: String,
    pub change: FileChange,
    /// Old side (now) against new (proposed), every line in one hunk.
    pub diff: FileDiff,
    /// It changed since the proposal.
    pub changed: bool,
}

/// The files of an open proposal, in the mod's order.
pub fn build(detail: &ProposalDetail) -> Vec<ProposalFile> {
    detail
        .proposal
        .files
        .iter()
        .zip(&detail.texts)
        .map(|(f, t)| {
            let old = t.current.as_deref();
            let new = t.proposed.as_deref();
            let (lines, additions, deletions) = line_diff(old.unwrap_or(""), new.unwrap_or(""));
            let side = |present: bool| {
                present.then_some(FileSide {
                    mode: 0o100644,
                    oid: None,
                })
            };
            let count = |side: fn(&DiffLine) -> bool| lines.iter().filter(|l| side(l)).count();
            let hunk = Hunk {
                old_start: u32::from(!lines.is_empty()),
                old_lines: count(|l| l.old_line.is_some()) as u32,
                new_start: u32::from(!lines.is_empty()),
                new_lines: count(|l| l.new_line.is_some()) as u32,
                section: None,
                lines,
            };
            let change = match (old, new) {
                (_, None) => FileChange::Deleted,
                (None, Some(_)) => FileChange::Added,
                _ => FileChange::Modified,
            };
            ProposalFile {
                path: f.path.clone(),
                change,
                diff: FileDiff {
                    path: f.path.clone(),
                    orig_path: None,
                    old: side(old.is_some()),
                    new: side(new.is_some()),
                    binary: false,
                    hunks: vec![hunk],
                    additions,
                    deletions,
                },
                changed: f.changed,
            }
        })
        .collect()
}

/// What a [`ProposalDiffSource`] serves; the tab keeps it and refreshes
/// the view when it changes.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub id: String,
    pub title: String,
    pub files: Rc<Vec<ProposalFile>>,
}

/// A proposal as a diff. See the module docs.
pub struct ProposalDiffSource {
    shown: Rc<RefCell<Shown>>,
}

impl std::fmt::Debug for ProposalDiffSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProposalDiffSource")
            .field("id", &self.shown.borrow().id)
            .finish_non_exhaustive()
    }
}

impl ProposalDiffSource {
    pub fn new(shown: Rc<RefCell<Shown>>) -> Self {
        Self { shown }
    }
}

impl DiffSource for ProposalDiffSource {
    fn identity(&self) -> String {
        format!("mod-proposal:{}", self.shown.borrow().id)
    }

    fn title(&self) -> SharedString {
        self.shown.borrow().title.clone().into()
    }

    fn base_label(&self) -> SharedString {
        "working tree".into()
    }

    fn head_label(&self) -> SharedString {
        "proposal".into()
    }

    fn files(&self, _: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let files: Vec<SourceFile> = self
            .shown
            .borrow()
            .files
            .iter()
            .map(|f| SourceFile {
                path: f.path.clone(),
                change: f.change,
                orig_path: None,
                additions: f.diff.additions,
                deletions: f.diff.deletions,
                binary: false,
                hash: None,
            })
            .collect();
        Box::pin(async move { Ok(files) })
    }

    fn file(
        &self,
        file: &SourceFile,
        _: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let path = file.path.clone();
        let diff = self
            .shown
            .borrow()
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.diff.clone());
        Box::pin(async move { diff.ok_or_else(|| format!("{path} is not in the proposal")) })
    }
}

/// Accept and Reject in the diff's header, and the files that changed
/// since the proposal.
struct ProposalActions {
    tab: WeakEntity<ProposalTab>,
    shown: Rc<RefCell<Shown>>,
}

impl ProposalActions {
    fn changed(&self) -> usize {
        self.shown
            .borrow()
            .files
            .iter()
            .filter(|f| f.changed)
            .count()
    }
}

impl DiffOverlay for ProposalActions {
    fn summary(&self, _: &App) -> Option<SharedString> {
        match self.changed() {
            0 => None,
            1 => Some("1 file changed since the proposal".into()),
            n => Some(format!("{n} files changed since the proposal").into()),
        }
    }

    fn header(&self, _: &mut Window, cx: &mut App) -> Option<AnyElement> {
        let tab = self.tab.upgrade()?;
        let busy = tab.read(cx).busy;
        let label = |accept: bool| match (busy, accept) {
            (Some(true), true) => "Accepting…",
            (Some(false), false) => "Rejecting…",
            (_, true) => "Accept",
            (_, false) => "Reject",
        };
        let (reject, accept) = (tab.clone(), tab);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .child(button("proposal-reject", label(false), false, cx).on_click(
                    move |_, window, cx| reject.update(cx, |t, cx| t.resolve(false, window, cx)),
                ))
                .child(button("proposal-accept", label(true), true, cx).on_click(
                    move |_, window, cx| accept.update(cx, |t, cx| t.resolve(true, window, cx)),
                ))
                .into_any_element(),
        )
    }

    fn file_badge(&self, path: &str, cx: &App) -> Option<AnyElement> {
        let changed = self
            .shown
            .borrow()
            .files
            .iter()
            .any(|f| f.path == path && f.changed);
        changed.then(|| {
            div()
                .text_color(cx.tokens().palette.sand.hsla())
                .child("changed")
                .into_any_element()
        })
    }
}

/// A proposed edit's tab. See the module docs.
pub struct ProposalTab {
    id: ProposalId,
    /// The latest answer about it.
    detail: Option<ProposalDetail>,
    /// Why it couldn't be loaded: gone, or the daemon unreachable.
    missing: Option<String>,
    shown: Rc<RefCell<Shown>>,
    /// The diff, while it is open.
    view: Option<Entity<DiffView>>,
    /// Accepting (`true`) or rejecting (`false`) now.
    busy: Option<bool>,
    /// A failed accept or reject.
    notice: Option<String>,
    focus: FocusHandle,
    _fetch: Option<Task<()>>,
    _follow: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ProposalTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProposalTab")
            .field("id", &self.id)
            .field("status", &self.status())
            .finish_non_exhaustive()
    }
}

impl ProposalTab {
    pub fn new(id: ProposalId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(
                cx.subscribe_in(&daemon, window, |this, _, event, window, cx| {
                    if *event == DaemonEvent::Connected {
                        this.follow(window, cx);
                    }
                }),
            );
        }
        let shown = Rc::new(RefCell::new(Shown {
            id: id.0.clone(),
            ..Shown::default()
        }));
        let mut tab = Self {
            id,
            detail: None,
            missing: None,
            shown,
            view: None,
            busy: None,
            notice: None,
            focus: cx.focus_handle(),
            _fetch: None,
            _follow: None,
            _subscriptions: subscriptions,
        };
        tab.follow(window, cx);
        tab
    }

    /// Where it is, once known.
    pub fn status(&self) -> Option<ProposalStatus> {
        self.detail.as_ref().map(|d| d.proposal.status)
    }

    /// The files that changed since the proposal, as last read.
    pub fn changed_files(&self) -> Vec<String> {
        self.detail
            .iter()
            .flat_map(|d| &d.proposal.files)
            .filter(|f| f.changed)
            .map(|f| f.path.clone())
            .collect()
    }

    /// Follow `mods/proposals`: every change may be this one's, so it is
    /// read again while it is open (or not loaded yet).
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._follow = None;
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            self.fetch(window, cx);
            return;
        };
        let subscribe = daemon.read(cx).subscribe::<mm::Proposals>(ListParams {});
        self._follow = Some(cx.spawn_in(window, async move |this, cx| {
            let mut events = match subscribe.await {
                Ok(events) => events,
                Err(_) => {
                    this.update_in(cx, |this, window, cx| this.fetch(window, cx))
                        .ok();
                    return;
                }
            };
            while let Some(event) = events.next().await {
                let alive = this
                    .update_in(cx, |this, window, cx| {
                        let settled = this.status().is_some_and(|s| s != ProposalStatus::Open);
                        if event.is_ok() && !settled {
                            this.fetch(window, cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
        }));
    }

    /// Read the proposal again.
    fn fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let request = daemon.read(cx).request::<mm::Proposal>(ProposalParams {
            proposal: self.id.clone(),
        });
        self._fetch = Some(cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(detail) => this.apply(detail, window, cx),
                Err(e) => {
                    this.missing = Some(e.to_string());
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn apply(&mut self, detail: ProposalDetail, window: &mut Window, cx: &mut Context<Self>) {
        // A resolved proposal stays resolved: a read sent before it was
        // resolved may answer after the resolve did.
        let settled = self.status().is_some_and(|s| s != ProposalStatus::Open);
        if settled && detail.proposal.status == ProposalStatus::Open {
            return;
        }
        self.missing = None;
        if detail.proposal.status == ProposalStatus::Open {
            {
                let mut shown = self.shown.borrow_mut();
                shown.title = title_of(&detail);
                shown.files = Rc::new(build(&detail));
            }
            match &self.view {
                Some(view) => view.update(cx, |v, cx| v.refresh(cx)),
                None => {
                    let source = Rc::new(ProposalDiffSource::new(self.shown.clone()));
                    let overlay = Rc::new(ProposalActions {
                        tab: cx.entity().downgrade(),
                        shown: self.shown.clone(),
                    });
                    let view = cx.new(|cx| {
                        let mut view = DiffView::new(source, None, window, cx);
                        view.add_overlay(overlay, cx);
                        view
                    });
                    cx.observe(&view, |_, _, cx| cx.notify()).detach();
                    self.view = Some(view);
                }
            }
        } else {
            self.view = None;
        }
        self.detail = Some(detail);
        cx.notify();
    }

    /// **Accept** or **Reject**.
    pub fn resolve(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.status() != Some(ProposalStatus::Open) {
            return;
        }
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let request = daemon
            .read(cx)
            .request::<mm::ResolveProposal>(ResolveProposalParams {
                proposal: self.id.clone(),
                accept,
            });
        self.busy = Some(accept);
        self.notice = None;
        // What it answers is newer than any read on the way.
        self._fetch = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(detail) => this.apply(detail, window, cx),
                    Err(e) => {
                        let what = if accept { "accepted" } else { "rejected" };
                        this.notice = Some(format!("It couldn't be {what}: {e}"));
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    // ---- drawing ----------------------------------------------------------------

    /// What a closed proposal says: an icon, one line, and the files that
    /// changed for a stale one.
    fn closed(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let p = &t.palette;
        let (glyph, color, text): (Option<Icon>, coqo_ui::Rgb, String) =
            match (&self.detail, &self.missing) {
                (Some(d), _) => {
                    let name = &d.proposal.mod_name;
                    let n = d.proposal.files.len();
                    let files = if n == 1 {
                        "1 file".to_owned()
                    } else {
                        format!("{n} files")
                    };
                    match d.proposal.status {
                        ProposalStatus::Open => (None, p.text_muted, String::new()),
                        ProposalStatus::Accepted => (
                            Some(Icon::Check),
                            p.sage,
                            format!("Accepted. Its change to {files} is written."),
                        ),
                        ProposalStatus::Rejected => (
                            Some(Icon::X),
                            p.text_subtle,
                            "Rejected. Nothing was written.".to_owned(),
                        ),
                        ProposalStatus::Stale => {
                            let changed = d.proposal.files.iter().filter(|f| f.changed).count();
                            let which = if changed == 1 {
                                "a file changed".to_owned()
                            } else {
                                format!("{changed} files changed")
                            };
                            (
                                Some(Icon::CircleAlert),
                                p.sand,
                                format!("Nothing was written: {which} since the proposal."),
                            )
                        }
                        ProposalStatus::Withdrawn => (
                            Some(Icon::Undo),
                            p.text_subtle,
                            format!("{name} withdrew it. Nothing was written."),
                        ),
                    }
                }
                (None, Some(_)) => (
                    Some(Icon::CircleAlert),
                    p.text_subtle,
                    "This proposal is gone: Coqo restarted since it was made.".to_owned(),
                ),
                (None, None) => (None, p.text_muted, String::new()),
            };
        let title = self.detail.as_ref().map(title_of);
        let changed = if self.status() == Some(ProposalStatus::Stale) {
            self.changed_files()
        } else {
            Vec::new()
        };
        let full: SharedString = text.clone().into();
        let reason = self.missing.clone().map(SharedString::from);
        div()
            .id("proposal-closed")
            .test_support()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .p(px(16.))
            .children(title.map(|title| {
                let tip: SharedString = title.clone().into();
                div()
                    .id("proposal-title")
                    .test_support()
                    .max_w_full()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                    .child(title)
            }))
            .children(glyph.map(|g| icon(g, px(22.), color.hsla())))
            .child(
                div()
                    .id("proposal-message")
                    .test_support()
                    .max_w_full()
                    .truncate()
                    .text_color(p.text_muted.hsla())
                    .aria_label(full.clone())
                    .tooltip(move |_, cx| {
                        let tip = match &reason {
                            Some(why) => format!("{full}\n{why}").into(),
                            None => full.clone(),
                        };
                        tooltip(tip, cx)
                    })
                    .child(text),
            )
            .when(!changed.is_empty(), |d| {
                d.child(
                    div()
                        .id("proposal-changed")
                        .test_support()
                        .max_w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(9.))
                        .bg(p.surface.hsla())
                        .font_family(t.metrics.font_mono.clone())
                        .text_size(t.metrics.text_xs)
                        .text_color(p.text_muted.hsla())
                        .children(
                            changed
                                .into_iter()
                                .map(|path| div().truncate().child(SharedString::from(path))),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Focusable for ProposalTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ProposalTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let root = div()
            .id("proposal")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.panel.hsla())
            .font_family(t.metrics.font_ui.clone())
            .text_size(t.metrics.text_md)
            .text_color(p.text.hsla());
        if let Some(view) = &self.view {
            let notice = self.notice.clone();
            return root
                .child(
                    div()
                        .id("proposal-diff")
                        .test_support()
                        .flex_1()
                        .min_h_0()
                        .p(px(12.))
                        .child(view.clone()),
                )
                .children(notice.map(|n| {
                    let tip: SharedString = n.clone().into();
                    div()
                        .id("proposal-notice")
                        .test_support()
                        .flex_none()
                        .mx(px(12.))
                        .mb(px(10.))
                        .truncate()
                        .text_size(t.metrics.text_xs)
                        .text_color(p.rose.hsla())
                        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
                        .child(n)
                }));
        }
        if self.detail.is_none() && self.missing.is_none() {
            return root.child(
                div()
                    .id("proposal-loading")
                    .test_support()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(spinner("proposal-spinner", px(18.), p.sand.hsla())),
            );
        }
        root.child(self.closed(cx))
    }
}

impl TabItem for ProposalTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        match &self.detail {
            Some(d) => title_of(d).into(),
            None => "Proposed change".into(),
        }
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::FilePen)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.id).into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "proposal": self.id.0 })
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

#[cfg(test)]
impl ProposalTab {
    /// The proposal.
    pub fn id(&self) -> &ProposalId {
        &self.id
    }

    /// Whether Coqo doesn't know it (any more).
    pub fn is_missing(&self) -> bool {
        self.missing.is_some()
    }

    /// The diff, while it is open.
    pub fn view(&self) -> Option<&Entity<DiffView>> {
        self.view.as_ref()
    }
    /// Show `detail` as if the daemon had answered it.
    pub fn apply_for_tests(
        &mut self,
        detail: ProposalDetail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self._follow = None;
        self._fetch = None;
        self.apply(detail, window, cx);
    }
}
