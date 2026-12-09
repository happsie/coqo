// SPDX-License-Identifier: Apache-2.0

//! What a comment thread looks like in a diff, whoever keeps it: the local
//! threads' overlay ([`super::overlay`]) and a pull request's
//! ([`crate::pr_view::threads`]) place threads and draw their cards with
//! these, so host and local threads in the same diff surface read alike.
//!
//! - **Placement:** a thread shows under its last line when the diff has
//!   that line on the thread's side and its code is still there
//!   ([`shown_lines`]); else under the file's header.
//! - **Labels:** "line 19", "lines 3–4", "file" ([`lines_label`]); a
//!   comment's first line, cut short ([`first_line`]).
//! - **Elements:** the gutter marker ([`marker`], [`marker_color`]), a
//!   resolved thread folded to one line ([`resolved_row_marked`]), the code an
//!   outdated thread was written on ([`stale_code`]), the cards' small
//!   buttons ([`flat`], [`raised_button`], [`go_button`]), text fields
//!   ([`field_box`]), avatars ([`avatar`]) and errors ([`error_line`]).
//! - **The body** of a card, comments to footer, is one for both kinds of
//!   thread: [`super::body`].

use coqo_protocol::methods::{git::FileDiff, threads::ThreadLines};
use coqo_ui::{
    ActiveTokens as _, Rgb,
    diff::Side,
    gpui::{
        AnyElement, App, Div, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _,
        IntoElement, ParentElement as _, SharedString, Stateful, Styled as _, div, px,
    },
    input::PromptInput,
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, primary, raised},
};

/// Whether `diff` has line `line` (1-based) of `side`.
pub fn has_line(diff: &FileDiff, side: Side, line: u32) -> bool {
    diff.hunks.iter().any(|h| {
        h.lines.iter().any(|l| match side {
            Side::Old => l.old_line == Some(line),
            Side::New => l.new_line == Some(line),
        })
    })
}

/// The lines a thread shows under in `diff`, on `side`: its `lines`, unless
/// the code they were on is `gone` (orphaned, outdated) or the diff doesn't
/// have the last of them. `None`: under the file's header.
pub fn shown_lines(
    lines: Option<ThreadLines>,
    gone: bool,
    side: Side,
    diff: &FileDiff,
) -> Option<ThreadLines> {
    lines
        .filter(|_| !gone)
        .filter(|l| has_line(diff, side, l.end))
}

/// "line 19", "lines 3–4", "file". A range is named first line to last
/// whichever way round it is stored.
pub fn lines_label(lines: Option<ThreadLines>) -> String {
    match lines {
        None => "file".to_owned(),
        Some(l) if l.start == l.end => format!("line {}", l.end),
        Some(l) => format!("lines {}–{}", l.start.min(l.end), l.start.max(l.end)),
    }
}

/// The first line of a comment, cut short.
pub fn first_line(body: &str) -> String {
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

/// A small flat button.
pub fn flat(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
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
pub fn raised_button(
    id: impl Into<ElementId>,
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
pub fn go_button(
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

/// A failed write's error, on a card.
pub fn error_line(id: ElementId, text: &str, cx: &App) -> AnyElement {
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

/// How a card's text fields look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldLook {
    /// A hairline border: the local threads' fields.
    Plain,
    /// Full width, a stronger border and 12.5 px text: a pull request's.
    Strong,
}

/// `input` in a card's field box.
pub fn field_box(input: &Entity<PromptInput>, look: FieldLook, cx: &App) -> Div {
    let p = &cx.tokens().palette;
    let field = match look {
        FieldLook::Plain => div()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border.hsla())
            .bg(p.panel.hsla())
            .px(px(10.))
            .py(px(6.)),
        FieldLook::Strong => div()
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(px(10.))
            .border_1()
            .border_color(p.border_strong.hsla())
            .bg(p.panel.hsla())
            .text_size(px(12.5)),
    };
    field.child(input.clone())
}

/// An author's avatar: `letter` on a tint of `color`.
pub fn avatar(letter: impl Into<SharedString>, color: Rgb) -> Div {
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
        .child(letter.into())
}

/// A gutter marker's colour: sand while the thread has the user's pending
/// comments (or its code changed), sage once resolved, blue otherwise.
pub fn marker_color(pending: bool, resolved: bool, outdated: bool, cx: &App) -> Hsla {
    let p = &cx.tokens().palette;
    if pending {
        p.sand.hsla()
    } else if resolved {
        p.sage.hsla()
    } else if outdated {
        p.sand.hsla()
    } else {
        p.blue.hsla()
    }
}

/// A thread's gutter marker, in `color`; the caller adds what a click does
/// (and `test_support`).
pub fn marker(id: ElementId, color: Hsla, cx: &App) -> Stateful<Div> {
    let p = &cx.tokens().palette;
    div()
        .id(id)
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|d| d.bg(p.surface_strong.hsla()))
        .child(icon(Icon::MessageCircle, px(12.), color))
}

/// What marks a folded thread's line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoldMark {
    /// An outdated thread: a sand dot instead of the resolved check.
    Outdated,
}

/// A folded thread on one line: a mark (`None`: the resolved check),
/// `summary` ("Resolved · \"…\""), and `show`, the button that opens it. The
/// caller adds `test_support`.
pub fn resolved_row_marked(
    id: impl Into<ElementId>,
    summary: String,
    show: impl IntoElement,
    mark: Option<FoldMark>,
    cx: &App,
) -> Stateful<Div> {
    let p = &cx.tokens().palette;
    let mark = match mark {
        None => div()
            .font_weight(FontWeight::BOLD)
            .text_color(p.sage.hsla())
            .child("✓"),
        Some(FoldMark::Outdated) => div()
            .size(px(7.))
            .flex_none()
            .rounded_full()
            .bg(p.sand.hsla()),
    };
    div()
        .id(id)
        .mx(px(14.))
        .my(px(6.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(12.))
        .bg(p.surface.hsla())
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(12.5))
        .text_color(p.text_muted.hsla())
        .child(mark)
        .child(div().flex_1().min_w_0().truncate().child(summary))
        .child(show)
}

/// The line above an outdated thread's code ("OUTDATED · …").
pub fn stale_label(text: impl Into<SharedString>, cx: &App) -> Div {
    let t = cx.tokens();
    div()
        .text_size(t.metrics.text_label)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(t.palette.sand.hsla())
        .child(text.into())
}

/// `label` ([`stale_label`]) over the code a thread was written on, when
/// it is no longer where the thread points.
pub fn stale_code(label: impl IntoElement, code: Option<String>, cx: &App) -> Div {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    div()
        .px(px(14.))
        .pt(px(10.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(label)
        .children(code.map(|text| {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_labelled_first_line_to_last() {
        let l = |start, end| Some(ThreadLines { start, end });
        assert_eq!(lines_label(None), "file");
        assert_eq!(lines_label(l(19, 19)), "line 19");
        assert_eq!(lines_label(l(3, 4)), "lines 3–4");
        // Stored the other way round: the same range.
        assert_eq!(lines_label(l(4, 3)), "lines 3–4");
    }

    #[test]
    fn a_first_line_is_cut_short() {
        assert_eq!(first_line("\n  Why this?\nMore."), "Why this?");
        let long = "x".repeat(70);
        assert_eq!(first_line(&long), format!("{}…", "x".repeat(60)));
    }
}
