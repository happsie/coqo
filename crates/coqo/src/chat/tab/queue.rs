// SPDX-License-Identifier: Apache-2.0

//! Messages queued while a turn runs (#764).
//!
//! Sending while the agent works adds the composer's message (its text,
//! mentions and images) to a queue, shown as one-line rows above the
//! composer. Each time a turn ends, the first queued message is sent, one
//! per turn, until the queue is empty. Hovering a row shows a delete icon;
//! Up in an empty composer takes the last queued message back to edit, and
//! sending it queues it again in the same place (it was the last).
//!
//! The queue lives in the tab: the daemon still refuses a prompt while a
//! turn runs (`SESSION_BUSY`), and a message it refuses that way is queued.

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
        prelude::FluentBuilder as _, px,
    },
    input::MentionSpan,
    widgets::{Icon, TestSupportExt as _, icon, tooltip},
};

use super::{ChatTab, composer::GiveBack, images::PendingImage};

/// A message waiting for the turn to end.
#[derive(Clone)]
pub struct Queued {
    /// The composer's text, as typed (mentions' ranges point into it).
    pub text: String,
    pub mentions: Vec<MentionSpan>,
    pub images: Vec<PendingImage>,
}

impl Queued {
    /// The row's one line: the text's first line, or what the images are.
    fn summary(&self) -> String {
        let line = self.text.trim().lines().next().unwrap_or_default();
        match (line.is_empty(), self.images.len()) {
            (false, _) => line.to_owned(),
            (true, 1) => "1 image".to_owned(),
            (true, n) => format!("{n} images"),
        }
    }
}

impl ChatTab {
    /// The queued messages' texts, first to be sent first.
    #[cfg(test)]
    pub fn queued(&self) -> Vec<String> {
        self.queue.iter().map(|q| q.text.clone()).collect()
    }

    /// A turn ended: send the first queued message, if the chat takes one.
    pub(super) fn send_queued(&mut self, cx: &mut Context<Self>) {
        if self.sending && !self.queue.is_empty() && !self.transcript.running {
            self.drain_when_sent = true;
        }
        if self.queue.is_empty()
            || self.transcript.running
            || self.sending
            || self.is_closed()
            || self.transcript.ended.is_some()
            || self.switching
        {
            return;
        }
        let item = self.queue.remove(0);
        self.dispatch(item, GiveBack::Queue, cx);
        cx.notify();
    }

    /// Drop queued message `ix`.
    fn remove_queued(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.queue.len() {
            self.queue.remove(ix);
            cx.notify();
        }
    }

    /// Take the last queued message back into the empty composer, to edit.
    /// Whether there was one.
    pub(super) fn edit_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.composer.read(cx).text(cx).is_empty() || !self.images.pending.is_empty() {
            return false;
        }
        let Some(item) = self.queue.pop() else {
            return false;
        };
        self.images.pending = item.images;
        self.composer.update(cx, |c, cx| {
            c.set_content(item.text, item.mentions, window, cx)
        });
        cx.notify();
        true
    }

    /// The queued messages, above the composer.
    pub(super) fn render_queue(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.queue.is_empty() {
            return None;
        }
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let rows = self.queue.iter().enumerate().map(|(ix, item)| {
            let group: SharedString = format!("chat-queued-{ix}").into();
            let full = item.text.trim().to_owned();
            let summary = item.summary();
            div()
                .id(("chat-queued", ix))
                .test_support()
                .group(group.clone())
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .px(px(10.))
                .py(px(5.))
                .rounded(px(10.))
                .hover(|s| s.bg(p.surface.hsla()))
                .child(icon(Icon::History, px(12.), p.text_subtle.hsla()).flex_none())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(p.text_muted.hsla())
                        .child(summary),
                )
                .when(!full.is_empty(), |d| {
                    d.tooltip(move |_, cx| tooltip(full.clone(), cx))
                })
                .child(
                    div()
                        .id(("chat-queued-delete", ix))
                        .test_support()
                        .flex_none()
                        .p(px(3.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .hover(|s| s.bg(p.surface_strong.hsla()))
                        .child(icon(Icon::Trash, px(12.), p.text_subtle.hsla()))
                        .tooltip(|_, cx| tooltip("Remove from the queue", cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_queued(ix, cx);
                        })),
                )
        });
        Some(
            div()
                .id("chat-queue")
                .test_support()
                .flex()
                .flex_col()
                .gap(px(2.))
                .text_size(m.text_sm)
                .children(rows)
                .into_any_element(),
        )
    }
}
