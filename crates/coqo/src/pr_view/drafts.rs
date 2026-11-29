// SPDX-License-Identifier: Apache-2.0

//! The AI draft card (board 5, #110): one comment a review skill proposed,
//! in the diff under its lines and in the AI review tab.
//!
//! - **The card:** a lavender-tinted surface with a dashed border, so it
//!   never reads as a posted comment. Its header is the "AI DRAFT" pill
//!   and "review skill: acme-backend-review · not posted"; its text is the
//!   finding's title in bold, then the body; a suggested change shows as
//!   `+` lines.
//! - **The footer:** **Add to my review** (one pending thread through the
//!   #107 path), **Edit** (the composer, with the draft's text and its
//!   suggestion, then the same), **Discard** (coqod forgets it; the host
//!   never saw it).
//! - **Outdated** (the head moved since the review ran): it says so, and
//!   only **Discard** is offered; run the review again for the new head.
//!
//! Every action is the user's click: nothing here accepts or posts by
//! itself.

use coqo_protocol::methods::ai_review::{AiDraft, DraftSeverity, DraftState};
use coqo_ui::{
    ActiveTokens as _, Rgb,
    gpui::{
        AnyElement, App, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement,
        ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledText, WeakEntity,
        div, px,
    },
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use super::threads::{
    Place, PrThreadsState, error_line, flat, go_button, lines_label, named, raised_button,
};

/// The element id of draft `id`'s card.
pub fn draft_element(id: u64) -> String {
    format!("pr-draft-{id}")
}

/// "review skill: acme-backend-review · not posted".
pub fn provenance(d: &AiDraft) -> String {
    match &d.skill {
        Some(skill) => format!("review skill: {skill} · not posted"),
        None => "Coqo's default review · not posted".to_owned(),
    }
}

/// What severity `s` is called on the card.
pub fn severity_label(s: DraftSeverity) -> &'static str {
    match s {
        DraftSeverity::Blocking => "Blocking",
        DraftSeverity::Important => "Important",
        DraftSeverity::Suggestion => "Suggestion",
        DraftSeverity::Nit => "Nit",
    }
}

fn severity_color(s: DraftSeverity, cx: &App) -> Rgb {
    let p = &cx.tokens().palette;
    match s {
        DraftSeverity::Blocking => p.rose,
        DraftSeverity::Important => p.sand,
        DraftSeverity::Suggestion | DraftSeverity::Nit => p.text_muted,
    }
}

/// Draft `d`'s card. `in_tab`: in the AI review tab, where it also says
/// which file and lines it is on.
pub fn render_draft(
    d: &AiDraft,
    state: &PrThreadsState,
    weak: WeakEntity<PrThreadsState>,
    in_tab: bool,
    cx: &App,
) -> AnyElement {
    let tk = cx.tokens();
    let (p, m) = (&tk.palette, &tk.metrics);
    let id = d.id.0;
    let accepted = d.state == DraftState::Accepted;
    let can_accept = state.can_accept(d);
    let card_bg = p.surface.mix(p.lavender, 0.08);
    let footer_bg = p.panel.mix(p.lavender, 0.07);

    let pill = div()
        .flex_none()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(7.))
        .bg(p.lavender.alpha(0.24))
        .text_color(p.lavender.mix(p.text, 0.35).hsla())
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .child("AI DRAFT");
    let severity = severity_color(d.severity, cx);
    let header = div()
        .id(named(format!("pr-draft-header-{id}")))
        .test_support()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .text_color(p.text_muted.hsla())
        .child(pill)
        .child(
            div()
                .id(named(format!("pr-draft-severity-{id}")))
                .test_support()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(severity.hsla())
                .child(severity_label(d.severity)),
        )
        .child(
            div()
                .id(named(format!("pr-draft-skill-{id}")))
                .test_support()
                .child(provenance(d)),
        )
        .when(in_tab, |el| {
            el.child(
                div()
                    .id(named(format!("pr-draft-where-{id}")))
                    .test_support()
                    .text_color(p.text_subtle.hsla())
                    .font_family(m.font_mono.clone())
                    .child(format!("{} · {}", d.path, lines_label(d.lines))),
            )
        });

    let text = match (d.title.trim(), d.body.trim()) {
        ("", body) => (body.to_owned(), 0),
        (title, "") => (title.to_owned(), title.len()),
        (title, body) => (format!("{title} {body}"), title.len()),
    };
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        color: Some(p.text.hsla()),
        ..Default::default()
    };
    let body = div()
        .id(named(format!("pr-draft-text-{id}")))
        .test_support()
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(p.text_muted.mix(p.text, 0.5).hsla())
        .child(StyledText::new(text.0).with_highlights([(0..text.1, bold)]));

    let suggestion = d.suggestion.as_ref().map(|s| {
        div()
            .id(named(format!("pr-draft-suggestion-{id}")))
            .test_support()
            .py(px(6.))
            .rounded(px(10.))
            .bg(p.panel.hsla())
            .font_family(m.font_mono.clone())
            .text_size(px(12.))
            .flex()
            .flex_col()
            .children(s.lines().map(|line| {
                div()
                    .px(px(12.))
                    .py(px(1.))
                    .bg(p.sage.alpha(0.12))
                    .flex()
                    .gap(px(10.))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(div().flex_none().text_color(p.sage.hsla()).child("+"))
                    .child(div().text_color(p.text.hsla()).child(line.to_owned()))
            }))
    });

    let outdated = d.outdated.then(|| {
        div()
            .id(named(format!("pr-draft-outdated-{id}")))
            .test_support()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(m.text_label)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.sand.hsla())
            .child(icon(Icon::History, px(12.), p.sand.hsla()))
            .child("OUTDATED · made for an older version of this PR; run the review again")
    });

    let (add, edit, discard) = (weak.clone(), weak.clone(), weak);
    let footer = if accepted {
        div()
            .id(named(format!("pr-draft-accepted-{id}")))
            .test_support()
            .px(px(14.))
            .py(px(10.))
            .rounded_b(px(13.))
            .bg(footer_bg.hsla())
            .text_size(px(12.))
            .text_color(p.sage.hsla())
            .child("In your review · nothing is posted until you submit")
            .into_any_element()
    } else {
        div()
            .px(px(14.))
            .py(px(10.))
            .rounded_b(px(13.))
            .bg(footer_bg.hsla())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .when(!d.outdated, |el| {
                el.child(
                    go_button(
                        named(format!("pr-draft-add-{id}")),
                        "Add to my review",
                        can_accept,
                        cx,
                    )
                    .test_support()
                    .on_click(move |_, window, cx| {
                        add.update(cx, |s, cx| s.accept_draft(d_id(id), window, cx))
                            .ok();
                    }),
                )
                .child(
                    raised_button(named(format!("pr-draft-edit-{id}")), "Edit", cx)
                        .when(!can_accept, |b| b.opacity(0.5))
                        .test_support()
                        .on_click(move |_, window, cx| {
                            edit.update(cx, |s, cx| s.edit_draft(d_id(id), window, cx))
                                .ok();
                        }),
                )
            })
            .child(
                flat(named(format!("pr-draft-discard-{id}")), "Discard", cx)
                    .bg(coqo_ui::gpui::transparent_black())
                    .test_support()
                    .on_click(move |_, window, cx| {
                        discard
                            .update(cx, |s, cx| s.discard_draft(d_id(id), window, cx))
                            .ok();
                    }),
            )
            .into_any_element()
    };

    div()
        .id(named(draft_element(id)))
        .test_support()
        .when(!in_tab, |el| el.mx(px(14.)).my(px(8.)).max_w(px(760.)))
        .flex()
        .flex_col()
        .rounded(px(14.))
        .overflow_hidden()
        .bg(card_bg.hsla())
        .border_1()
        .border_dashed()
        .border_color(p.lavender.alpha(0.5))
        .font_family(m.font_ui.clone())
        .child(
            div()
                .px(px(14.))
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(header)
                .children(outdated)
                .child(body)
                .children(suggestion),
        )
        .children(
            state
                .error_at(Place::Draft(d.id))
                .map(|e| error_line(named(format!("pr-draft-error-{id}")), e, cx)),
        )
        .child(footer)
        .into_any_element()
}

fn d_id(id: u64) -> coqo_protocol::methods::ai_review::DraftId {
    coqo_protocol::methods::ai_review::DraftId(id)
}
