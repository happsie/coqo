// SPDX-License-Identifier: Apache-2.0

//! The small pieces the settings pages of their own share: a button and the
//! rose box a warning or an error sits in.

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        App, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement, Styled as _, div, px,
    },
    widgets::{ButtonKind, FluentBuilder as _, TestSupportExt as _, button_frame},
};

/// A page's button: `strong` is the primary one. 28 px high, from the
/// shared [`button_frame`].
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    strong: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement {
    let kind = if strong {
        ButtonKind::Primary
    } else {
        ButtonKind::Raised
    };
    button_frame(kind, false, cx)
        .when(strong, |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(label.into())
        .id(id)
        .test_support()
}

/// A page's small button inside a row: 22 px high, from the shared
/// [`button_frame`].
pub fn small_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    strong: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement {
    let kind = if strong {
        ButtonKind::Primary
    } else {
        ButtonKind::Raised
    };
    button_frame(kind, true, cx)
        .when(strong, |d| d.font_weight(FontWeight::SEMIBOLD))
        .child(label.into())
        .id(id)
        .test_support()
}

/// The rose box of a warning inside a row or a card.
pub fn warn(cx: &App) -> Div {
    rose(cx).px(px(10.)).py(px(6.)).rounded(px(9.))
}

/// The rose box of a warning across the page, under its title.
pub fn page_warn(cx: &App) -> Div {
    rose(cx).px(px(12.)).py(px(8.)).rounded(px(9.))
}

fn rose(cx: &App) -> Div {
    let t = cx.tokens();
    let p = &t.palette;
    div()
        .bg(p.surface.mix(p.rose, 0.14).hsla())
        .border_1()
        .border_color(p.rose.alpha(0.35))
        .text_size(t.metrics.text_sm)
}
