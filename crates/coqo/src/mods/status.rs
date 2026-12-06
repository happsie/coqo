// SPDX-License-Identifier: Apache-2.0

//! A mod's status item in the status bar (#934, ADR 0055 "UI
//! integration"): what the mod last set with `status/set`, from
//! `mods/statusItems`, drawn like Coqo's own items: one compact line, an
//! optional icon, the text in its tone, the details in the tooltip, which
//! starts with the mod marker and its name and ends with where an
//! `open_url` click goes (#1023). An item the mod hasn't set (or set to
//! `""`) draws nothing. A value set for a workspace (#1000) shows only in
//! windows on it and wins there over the global one. A click performs its
//! `onClick` in this window, through the same rules as a view's actions
//! ([`actions`](super::actions)).

use coqo_protocol::methods::mods::{ModStatusContent, StatusSide};
use coqo_protocol::modview::{Tone, ViewAction};
use coqo_ui::{
    ActiveTokens as _, Palette, Rgb,
    gpui::{
        AnyElement, App, Empty, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
        prelude::FluentBuilder as _, px,
    },
    slots::Slot,
    widgets::{Icon, TestSupportExt as _, icon, tooltip},
};

use super::Mods;
use super::actions::{self, Origin};
use crate::workspace::Workspaces;

/// The status bar slot id of a mod's status item, also its element's id.
pub fn item_id(mod_id: &str, item: &str) -> String {
    format!("mod:{mod_id}:{item}")
}

/// Which end of the status bar `side` is.
pub fn slot(side: StatusSide) -> Slot {
    match side {
        StatusSide::Start => Slot::StatusBarStart,
        StatusSide::End => Slot::StatusBarEnd,
    }
}

/// Widest an item's text gets before it is cut with an ellipsis.
const MAX_WIDTH: f32 = 260.;

/// The text colour of `tone`; `None` keeps the status bar's own.
fn colour(tone: Option<Tone>, p: &Palette) -> Option<Rgb> {
    match tone? {
        Tone::Default => None,
        Tone::Muted => Some(p.text_subtle),
        Tone::Ok => Some(p.sage),
        Tone::Warn => Some(p.sand),
        Tone::Error => Some(p.rose),
        Tone::Info => Some(p.blue),
    }
}

/// A status item's tooltip: whose it is ("Mod · <name>"), then the mod's
/// tooltip (or the whole text), then where an `open_url` click goes, so an
/// item can't pass for one of Coqo's own or hide a link (#1023).
pub fn tooltip_text(name: &str, content: &ModStatusContent) -> String {
    let mut lines = vec![
        format!("Mod · {name}"),
        content
            .tooltip
            .clone()
            .unwrap_or_else(|| content.text.clone()),
    ];
    if let Some(ViewAction::OpenUrl { url }) = content
        .on_click
        .clone()
        .and_then(|a| serde_json::from_value(a).ok())
    {
        lines.push(format!("Opens {url}"));
    }
    lines.join("\n")
}

/// Draw item `item` of mod `mod_id` as it was last set.
pub fn render(mod_id: &str, item: &str, window: &mut Window, cx: &mut App) -> AnyElement {
    // This window's workspace: its own value wins over the global one.
    let workspace =
        Workspaces::for_window(window, cx).and_then(|w| w.read(cx).current().map(|c| c.id.clone()));
    let Some(content) = Mods::global(cx).and_then(|m| {
        m.read(cx)
            .status(mod_id, item, workspace.as_ref().map(|w| w.0.as_str()))
            .cloned()
    }) else {
        return Empty.into_any_element();
    };
    let p = cx.tokens().palette.clone();
    let tone = colour(content.tone, &p);
    let text: SharedString = content.text.clone().into();
    let tip: SharedString = tooltip_text(&super::name_of(mod_id, cx), &content).into();
    let glyph = content
        .icon
        .as_deref()
        .and_then(Icon::from_name)
        .map(|i| icon(i, px(12.), tone.unwrap_or(p.text_muted).hsla()));
    let click = content.on_click.clone();
    let origin = Origin {
        mod_id: mod_id.to_owned(),
        workspace,
    };
    div()
        .id(SharedString::from(item_id(mod_id, item)))
        .test_support()
        .aria_label(text.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .max_w(px(MAX_WIDTH))
        .when_some(tone, |el, c| el.text_color(c.hsla()))
        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
        .children(glyph)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(text),
        )
        .when_some(click, |el, action| {
            let hover = p.text.hsla();
            el.cursor_pointer()
                .hover(move |s| s.text_color(hover))
                .on_click(move |_, window, cx| {
                    let (action, origin) = (action.clone(), origin.clone());
                    // Out of the status bar's draw: it may open tabs.
                    window.defer(cx, move |window, cx| {
                        actions::perform_value(action, &origin, window, cx);
                    });
                })
        })
        .into_any_element()
}
