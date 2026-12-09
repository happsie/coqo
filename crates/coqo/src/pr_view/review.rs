// SPDX-License-Identifier: Apache-2.0

//! "Your review", the footer of the PR view's Files tab (board 5, #107).
//!
//! - **The count:** "2 comments · nothing is posted until you submit". The
//!   comments are in the user's pending review on the host, so they are
//!   still there after a restart.
//! - **The verdict:** Comment / Approve / Request changes, a segmented
//!   control. Approve and Request changes are hidden on the user's own
//!   change request, and whatever the host cannot do.
//! - **The summary:** optional, the review's body.
//! - **Submit to GitHub** (the host's name): the one action that posts the
//!   review. Nothing is ever submitted without this click. While it posts
//!   (a few seconds) the button spins and is disabled; a failure shows
//!   under it and keeps the review.
//! - **Discard review** asks in the page first, then deletes the pending
//!   review and its comments on the host.

use coqo_protocol::methods::prs::PrVerdict;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Entity, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
    },
    widgets::{FluentBuilder as _, TestSupportExt as _, raised, spinner, tooltip},
};

use super::threads::{Place, PrThreadsState, flat, go_button};

/// "2 comments · nothing is posted until you submit".
pub fn review_summary(comments: usize) -> String {
    let what = match comments {
        0 => "No comments yet".to_owned(),
        1 => "1 comment".to_owned(),
        n => format!("{n} comments"),
    };
    format!("{what} · nothing is posted until you submit")
}

/// The submit button: "Submit to GitHub", by the host's name.
pub fn submit_label(provider: &str) -> String {
    format!("Submit to {provider}")
}

/// What the verdict control calls `v`.
pub fn verdict_label(v: PrVerdict) -> &'static str {
    match v {
        PrVerdict::Comment => "Comment",
        PrVerdict::Approve => "Approve",
        PrVerdict::RequestChanges => "Request changes",
    }
}

/// The element id of verdict `v`'s segment.
pub fn verdict_element(v: PrVerdict) -> &'static str {
    match v {
        PrVerdict::Comment => "pr-verdict-comment",
        PrVerdict::Approve => "pr-verdict-approve",
        PrVerdict::RequestChanges => "pr-verdict-request-changes",
    }
}

/// The footer; `None` until the host is known to hold pending reviews.
pub fn render_review(state: &Entity<PrThreadsState>, cx: &App) -> Option<AnyElement> {
    let s = state.read(cx);
    if !s.can_write() {
        return None;
    }
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let pending = s.pending_count();
    let provider = s.provider().to_owned();
    let segment = |v: PrVerdict| {
        let selected = s.verdict() == v;
        let base = div()
            .flex()
            .items_center()
            .h(m.control_height_sm)
            .px(px(10.))
            .rounded(px(7.))
            .text_size(px(12.))
            .whitespace_nowrap()
            .cursor_pointer();
        let base = match (selected, v) {
            (false, _) => base
                .border_1()
                .border_color(coqo_ui::gpui::transparent_black())
                .text_color(p.text_muted.hsla()),
            (true, PrVerdict::RequestChanges) => base
                .bg(p.sand.alpha(0.22))
                .border_1()
                .border_color(p.sand.alpha(0.45))
                .text_color(p.sand.hsla())
                .font_weight(FontWeight::SEMIBOLD),
            (true, PrVerdict::Approve) => base
                .bg(p.sage.alpha(0.2))
                .border_1()
                .border_color(p.sage.alpha(0.45))
                .text_color(p.sage.hsla())
                .font_weight(FontWeight::SEMIBOLD),
            (true, PrVerdict::Comment) => raised(base, cx)
                .text_color(p.text.hsla())
                .font_weight(FontWeight::SEMIBOLD),
        };
        let weak = state.downgrade();
        base.id(verdict_element(v))
            .test_support()
            .child(verdict_label(v))
            .on_click(move |_, _, cx| {
                weak.update(cx, |s, cx| s.set_verdict(v, cx)).ok();
            })
    };
    let verdicts = s.verdicts();
    let (submit, ask, keep, discard) = (
        state.downgrade(),
        state.downgrade(),
        state.downgrade(),
        state.downgrade(),
    );
    let confirm = s.confirming_discard().then(|| {
        let comments = if pending == 1 { "comment" } else { "comments" };
        div()
            .id("pr-discard-confirm-row")
            .test_support()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(12.))
            .bg(p.rose.alpha(0.1))
            .border_1()
            .border_color(p.rose.alpha(0.35))
            .child(
                div()
                    .flex_1()
                    .min_w(px(220.))
                    .text_size(px(12.5))
                    .text_color(p.text.hsla())
                    .child(format!(
                        "Discard your pending review? Its {pending} {comments} will be deleted from {provider}."
                    )),
            )
            .child(
                div()
                    .id("pr-discard-confirm")
                    .test_support()
                    .flex()
                    .items_center()
                    .h(m.control_height)
                    .px(px(12.))
                    .rounded(m.radius_control)
                    .bg(p.rose.hsla())
                    .text_color(p.ground.hsla())
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .child("Discard")
                    .on_click(move |_, window, cx| {
                        discard
                            .update(cx, |s, cx| s.discard_review(window, cx))
                            .ok();
                    }),
            )
            .child(
                flat("pr-discard-cancel", "Keep it", cx)
                    .test_support()
                    .on_click(move |_, _, cx| {
                        keep.update(cx, |s, cx| s.keep_review(cx)).ok();
                    }),
            )
    });
    let full_summary: SharedString = format!("Your review · {}", review_summary(pending)).into();
    let count = match pending {
        0 => "No comments".to_owned(),
        1 => "1 comment".to_owned(),
        n => format!("{n} comments"),
    };
    Some(
        div()
            .id("pr-review")
            .test_support()
            .flex_none()
            .mx(px(8.))
            .mb(px(8.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(12.))
            .bg(p.panel_raised.hsla())
            .font_family(m.font_ui.clone())
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(10.))
            .gap_y(px(6.))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .id("pr-review-summary")
                            .test_support()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(count)
                            .tooltip(move |_, cx| tooltip(full_summary.clone(), cx)),
                    )
                    .children(s.submitted().map(|done| {
                        div()
                            .id("pr-review-submitted")
                            .test_support()
                            .text_size(px(12.))
                            .text_color(p.sage.hsla())
                            .child(done.to_owned())
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(160.))
                    .min_h(m.field_height)
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(m.radius_field)
                    .border_1()
                    .border_color(p.border.hsla())
                    .bg(p.ground.hsla())
                    .text_size(m.text_sm)
                    .child(
                        div()
                            .id("pr-review-body")
                            .test_support()
                            .child(s.summary().clone()),
                    ),
            )
            .when(verdicts.len() > 1, |d| {
                d.child(
                    div()
                        .id("pr-verdict")
                        .test_support()
                        .flex()
                        .p(px(2.))
                        .gap(px(2.))
                        .rounded(px(9.))
                        .bg(p.ground.hsla())
                        .children(verdicts.iter().map(|v| segment(*v))),
                )
            })
            .when(pending > 0 && !s.saving() && !s.confirming_discard(), |d| {
                d.child(
                    flat("pr-discard-review", "Discard review", cx)
                        .test_support()
                        .on_click(move |_, _, cx| {
                            ask.update(cx, |s, cx| s.ask_discard(cx)).ok();
                        }),
                )
            })
            .child(
                go_button(
                    "pr-submit-review".into(),
                    if s.is_submitting() {
                        "Submitting…".to_owned()
                    } else {
                        submit_label(&provider)
                    },
                    s.can_submit(cx),
                    cx,
                )
                .py(px(3.))
                .px(px(14.))
                .test_support()
                .when(s.is_submitting(), |d| {
                    d.flex().items_center().gap(px(6.)).child(
                        div().id("pr-submit-spinner").test_support().child(spinner(
                            "pr-submit-spinner-glyph",
                            px(13.),
                            p.text.hsla(),
                        )),
                    )
                })
                .on_click(move |_, window, cx| {
                    submit.update(cx, |s, cx| s.submit(window, cx)).ok();
                }),
            )
            .children(s.error_at(Place::Review).map(|e| {
                div()
                    .id("pr-review-error")
                    .test_support()
                    .w_full()
                    .text_size(px(12.))
                    .text_color(p.rose.hsla())
                    .child(e.to_owned())
            }))
            .children(confirm)
            .into_any_element(),
    )
}
