// SPDX-License-Identifier: Apache-2.0

//! The tab a new chat shows while its agent starts. `sessions/create`
//! answers once the agent is running, which can take seconds; [`new_chat`]
//! opens this tab right away and puts the chat in its place when the session
//! exists (or closes it when the chat couldn't start).
//!
//! It isn't restored: a layout saved while it is open drops it.
//!
//! [`new_chat`]: super::new_chat

use coqo_ui::{
    ActiveTokens as _,
    dock::{TabItem, register_tab_kind},
    gpui::{
        App, Context, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, SharedString, Styled as _, Window, div, px,
    },
    serde_json::Value,
    widgets::{Icon, TestSupportExt as _, spinner},
};

/// The tab kind. Never restored.
pub const KIND: &str = "chat-starting";

pub(super) fn init(cx: &mut App) {
    register_tab_kind(cx, KIND, |_, _, _| None);
}

/// A chat whose agent is starting.
#[derive(Debug)]
pub struct StartingChat {
    focus: FocusHandle,
}

impl StartingChat {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
        }
    }
}

impl TabItem for StartingChat {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        "New chat".into()
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::MessageCircle)
    }

    fn save(&self, _: &App) -> Value {
        Value::Null
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for StartingChat {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &cx.tokens().palette;
        div()
            .id("chat-starting")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .text_color(p.text_muted.hsla())
            .child(spinner(
                "chat-starting-spinner",
                px(14.),
                p.text_muted.hsla(),
            ))
            .child("Starting the agent…")
    }
}
