// SPDX-License-Identifier: Apache-2.0

//! The chat's way to its agent's own CLI and back (#1081): a terminal button
//! in the composer's row, and while the session runs in the CLI, a bar in
//! place of the composer. coqod does the move (`sessions/openInTerminal`,
//! `sessions/backToChat`); the chat shows where the session is from its
//! info's `terminal`.

use coqo_protocol::methods::agents::{BackToChat, OpenInTerminal, OpenInTerminalParams};
use coqo_protocol::methods::terminal::TerminalId;
use coqo_ui::gpui::Focusable as _;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
        StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, primary, raised, tooltip},
};

use super::ChatTab;
use crate::chat::{CloseTerminal, OpenTerminal};

impl ChatTab {
    /// The terminal the session continues in, while it does.
    pub(super) fn cli_terminal(&self, cx: &App) -> Option<TerminalId> {
        self.latest_info(cx).and_then(|i| i.terminal)
    }

    /// Whether the session's agent has a CLI to continue in.
    fn has_cli(&self, cx: &App) -> bool {
        let Some(provider) = self.latest_info(cx).map(|i| i.provider.as_str()) else {
            return false;
        };
        self.providers
            .iter()
            .any(|p| p.id == provider && p.capabilities.is_some_and(|c| c.terminal))
    }

    /// Why the session can't move to the CLI right now, if it can't: only
    /// between turns, and once the agent has a session to continue.
    pub(super) fn cli_blocked(&self) -> Option<&'static str> {
        let tr = &self.transcript;
        if tr.running || self.sending || tr.pending_permissions().next().is_some() {
            Some("Continue in the terminal once the turn ends")
        } else if self.handing_off {
            Some("Opening the terminal…")
        } else if !Self::has_prompts(tr) {
            Some("Continue in the terminal once the agent has answered")
        } else {
            None
        }
    }

    /// [`Self::cli_blocked`], for tests.
    #[cfg(test)]
    pub fn terminal_blocked(&self) -> Option<&'static str> {
        self.cli_blocked()
    }

    /// Moves the session to its agent's CLI and shows the terminal.
    pub(super) fn open_in_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cli_blocked().is_some() {
            return;
        }
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<OpenInTerminal>(OpenInTerminalParams {
                session: self.session.clone(),
                size: None,
            });
        self.handing_off = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                this.handing_off = false;
                match result {
                    Ok(terminal) => {
                        window.dispatch_action(Box::new(OpenTerminal { id: terminal.0 }), cx);
                    }
                    Err(e) => this.error = Some(format!("Couldn't continue in the terminal: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Brings the session back from the CLI, and closes its terminal tab.
    pub(super) fn back_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Self::daemon(cx) else {
            return;
        };
        let terminal = self.cli_terminal(cx);
        let call = daemon.read(cx).request::<BackToChat>(self.params());
        self.handing_off = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                this.handing_off = false;
                match result {
                    Ok(_) => {
                        if let Some(terminal) = terminal {
                            window.dispatch_action(Box::new(CloseTerminal { id: terminal.0 }), cx);
                        }
                        let focus = this.composer.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    }
                    Err(e) => this.error = Some(format!("Couldn't come back to the chat: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The composer row's terminal icon, for an agent with a CLI: a small
    /// ghost button, with a background on hover. Dimmed, with the reason in
    /// its tooltip, while it can't be used.
    pub(super) fn render_cli_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_cli(cx) {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let blocked = self.cli_blocked();
        let tip = blocked.unwrap_or("Continue in the terminal");
        Some(
            div()
                .id("chat-terminal")
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(26.))
                .rounded(px(7.))
                .child(icon(Icon::Terminal, px(15.), p.text_muted.hsla()))
                .tooltip(move |_, cx| tooltip(tip, cx))
                .when(blocked.is_some(), |d| d.opacity(0.4))
                .when(blocked.is_none(), |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(p.surface_selected.hsla()))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_in_terminal(window, cx)),
                        )
                })
                .into_any_element(),
        )
    }

    /// The composer row's wrench: hides or shows the transcript's tool
    /// calls (#1114). Lit while they are hidden.
    pub(super) fn render_tool_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let hidden = crate::settings::get(cx).bool(crate::settings::HIDE_TOOL_CALLS, None);
        let tip = if hidden {
            "Show tool calls"
        } else {
            "Hide tool calls"
        };
        div()
            .id("chat-hide-tools")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(hidden, |d| d.bg(p.surface_selected.hsla()))
            .hover(|s| s.bg(p.surface_selected.hsla()))
            .child(icon(
                Icon::Wrench,
                px(15.),
                (if hidden { p.text } else { p.text_muted }).hsla(),
            ))
            .tooltip(move |_, cx| tooltip(tip, cx))
            .on_click(cx.listener(|_, _, _, cx| {
                crate::settings::toggle(cx, crate::settings::HIDE_TOOL_CALLS)
            }))
            .into_any_element()
    }

    /// In place of the composer while the session runs in the CLI: where it
    /// is, the way to its terminal and the way back.
    pub(super) fn render_in_terminal(
        &self,
        terminal: TerminalId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let button = || {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(12.))
                .py(px(5.))
                .rounded(px(8.))
                .text_size(m.text_sm)
        };
        let show = raised(button(), cx)
            .id("chat-show-terminal")
            .test_support()
            .cursor_pointer()
            .text_color(p.text.hsla())
            .child(icon(Icon::Terminal, px(12.), p.text_muted.hsla()))
            .child("Show terminal")
            .on_click(move |_, window, cx| {
                window.dispatch_action(Box::new(OpenTerminal { id: terminal.0 }), cx);
            });
        let back = primary(button(), cx)
            .id("chat-back-to-chat")
            .test_support()
            .when(self.handing_off, |d| d.opacity(0.8))
            .when(!self.handing_off, |d| {
                d.cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| this.back_to_chat(window, cx)))
            })
            .child("Back to chat");
        div()
            .id("chat-in-terminal")
            .test_support()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(18.))
            .bg(p.surface.hsla())
            .text_size(m.text_sm)
            .text_color(p.text_subtle.hsla())
            .child(div().flex_1().child("This chat continues in the terminal."))
            .child(show)
            .child(back)
            .into_any_element()
    }
}
