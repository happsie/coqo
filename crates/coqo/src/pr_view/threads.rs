// SPDX-License-Identifier: Apache-2.0

//! A change request's review threads in the shared diff (board 4's thread
//! card, board 5's PR view): a read-only [`DiffOverlay`].
//!
//! - **The model.** The threads are the unified thread model's
//!   ([`Thread`], `threads/*`, ADR 0022) with [`Backend::Host`] and their
//!   host side ([`HostThread`]), as `prs/threads` imports them (#257).
//! - **Where a thread shows.** Under its last line, on its side: an `old`
//!   thread (GitHub's `LEFT`) on the base's line (numbered at the merge
//!   base), a `new` one (`RIGHT`) on the head's. The diff has every line of
//!   both sides, so a current thread always finds its line. A thread on the
//!   whole file, or an outdated one (an orphaned anchor), shows under the
//!   file's header, with the hunk it was written on.
//! - **Outdated** threads say so ("OUTDATED"); **resolved** ones fold to
//!   one line, and "Show" opens them.
//! - **Read-only for now.** The reply field and Resolve are drawn disabled;
//!   writing them is #107.
//! - The gutter has a marker on each placed thread's first line; the file
//!   list shows each file's open threads.
//!
//! [`Backend::Host`]: coqo_protocol::methods::threads::Backend::Host
//! [`HostThread`]: coqo_protocol::methods::threads::HostThread

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::{
    git::FileDiff,
    threads::{Author, Comment, Thread, ThreadId, ThreadSide, ThreadStatus},
};
use coqo_ui::{
    ActiveTokens as _,
    diff::{GutterMarker, LineRef, Side, Slot, SlotTarget},
    gpui::{
        AnyElement, App, Context, ElementId, Entity, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _,
        Styled as _, Window, div, px,
    },
    text::markdown,
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use super::{author_letter, provider_name};
use crate::alerts::{age, now_ms};
use crate::diff::DiffOverlay;

/// The threads of one change request, and which resolved ones are open.
#[derive(Debug, Default)]
pub struct PrThreadsState {
    threads: Vec<Thread>,
    expanded: HashSet<ThreadId>,
    /// `GitHub`, for "on GitHub · 1h".
    provider: String,
    /// The host can resolve threads.
    resolvable: bool,
}

impl PrThreadsState {
    pub fn new(provider: &str, resolvable: bool) -> Self {
        Self {
            provider: provider_name(provider).to_owned(),
            resolvable,
            ..Self::default()
        }
    }

    pub fn set_threads(&mut self, threads: Vec<Thread>, cx: &mut Context<Self>) {
        self.threads = threads;
        cx.notify();
    }

    /// Whether the host can resolve threads (drawn, disabled, until #107).
    pub fn set_resolvable(&mut self, resolvable: bool) {
        self.resolvable = resolvable;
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
}

/// A thread's place in a file's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    /// Its index in the state's threads.
    pub ix: usize,
    /// `None`: under the file's header.
    pub at: Option<(Side, u32, u32)>,
}

fn diff_side(s: ThreadSide) -> Side {
    match s {
        ThreadSide::Old => Side::Old,
        ThreadSide::New => Side::New,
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

/// Whether `diff` has line `line` (1-based) of `side`.
fn has_line(diff: &FileDiff, side: Side, line: u32) -> bool {
    diff.hunks.iter().any(|h| {
        h.lines.iter().any(|l| match side {
            Side::Old => l.old_line == Some(line),
            Side::New => l.new_line == Some(line),
        })
    })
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

/// "line 19", "lines 3–4", "file".
fn lines_label(t: &Thread) -> String {
    match t.anchor.lines {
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

fn render_comment(c: &Comment, first: bool, t: &Thread, provider: &str, cx: &App) -> AnyElement {
    let tk = cx.tokens();
    let (p, m) = (&tk.palette, &tk.metrics);
    let name = author_name(c);
    let mine = c.author == Author::User;
    let meta = format!("on {provider} · {}", age(c.created_at, now_ms()));
    div()
        .id(ElementId::Name(format!("pr-comment-{}", c.id).into()))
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
                            .child(format!("· {}", lines_label(t))),
                    )
                })
                .when(c.edited_at.is_some(), |d| {
                    d.child(div().text_color(p.text_subtle.hsla()).child("· edited"))
                })
                .child(div().flex_1())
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
        .child(
            div()
                .text_size(px(12.5))
                .line_height(px(19.))
                .text_color(p.text.hsla())
                .child(markdown(
                    ElementId::Name(format!("pr-comment-body-{}", c.id).into()),
                    c.body.clone(),
                )),
        )
        .into_any_element()
}

/// One thread's card (or its folded line).
pub fn render_thread(
    t: &Thread,
    state: &PrThreadsState,
    weak: coqo_ui::gpui::WeakEntity<PrThreadsState>,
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
                flat(
                    ElementId::Name(format!("pr-thread-show-{id}").into()),
                    "Show",
                    cx,
                )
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
                    .id(ElementId::Name(
                        format!("pr-thread-outdated-{}", t.id).into(),
                    ))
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
        .map(|(i, c)| render_comment(c, i == 0, t, &state.provider, cx))
        .collect();
    // TODO(#107): reply, resolve and suggestions write through the host.
    // Until then the controls are drawn, disabled.
    let footer = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .px(px(14.))
        .pb(px(12.))
        .child(
            div()
                .id(ElementId::Name(format!("pr-thread-reply-{}", t.id).into()))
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
                .opacity(0.7)
                .child("Reply"),
        )
        .when(state.resolvable && can_resolve(t), |d| {
            d.child(
                flat(
                    ElementId::Name(format!("pr-thread-resolve-{}", t.id).into()),
                    if resolved(t) { "Unresolve" } else { "Resolve" },
                    cx,
                )
                .opacity(0.5)
                .cursor_default(),
            )
        })
        .when(resolved(t), |d| {
            d.child(
                flat(
                    ElementId::Name(format!("pr-thread-hide-{id}").into()),
                    "Hide",
                    cx,
                )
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
        .child(footer)
        .into_any_element()
}

/// A small flat button.
fn flat(
    id: ElementId,
    label: &'static str,
    cx: &App,
) -> coqo_ui::gpui::base::ObservedElement<coqo_ui::gpui::Stateful<coqo_ui::gpui::Div>> {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .test_support()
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
        .child(label)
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
        state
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
            .collect()
    }

    fn render_slot(&self, slot: &Slot, _: &mut Window, cx: &mut App) -> AnyElement {
        let Some(ix) = self.owners.borrow().get(&slot.id).copied() else {
            return div().into_any_element();
        };
        let state = self.state.read(cx);
        match state.threads.get(ix) {
            Some(t) => render_thread(t, state, self.state.downgrade(), cx),
            None => div().into_any_element(),
        }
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
        let open = self
            .state
            .read(cx)
            .threads
            .iter()
            .filter(|t| t.anchor.path == path && !resolved(t))
            .count();
        (open > 0).then(|| {
            let p = &cx.tokens().palette;
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .text_color(p.blue.hsla())
                .child(icon(Icon::MessageCircle, px(11.), p.blue.hsla()))
                .child(open.to_string())
                .into_any_element()
        })
    }
}
