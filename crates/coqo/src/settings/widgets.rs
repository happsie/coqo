// SPDX-License-Identifier: Apache-2.0

//! The small pieces the settings pages of their own share: a button and the
//! rose box a warning or an error sits in.

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        App, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement, Styled as _, div, px,
    },
    widgets::{TestSupportExt as _, primary, raised},
};

/// A page's button: `strong` is the primary one.
pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    strong: bool,
    cx: &App,
) -> impl StatefulInteractiveElement + IntoElement {
    let t = cx.tokens();
    let base = div()
        .px(px(12.))
        .py(px(5.))
        .rounded(px(10.))
        .text_size(t.metrics.text_sm)
        .cursor_pointer()
        .child(label.into());
    let base = if strong {
        primary(base, cx).font_weight(FontWeight::SEMIBOLD)
    } else {
        raised(base, cx).text_color(t.palette.text.hsla())
    };
    base.id(id).test_support()
}

/// The rose box of a warning inside a row or a card.
pub fn warn(cx: &App) -> Div {
    rose(cx).px(px(12.)).py(px(8.)).rounded(px(10.))
}

/// The rose box of a warning across the page, under its title.
pub fn page_warn(cx: &App) -> Div {
    rose(cx).px(px(14.)).py(px(10.)).rounded(px(12.))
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
