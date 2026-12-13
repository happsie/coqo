// SPDX-License-Identifier: Apache-2.0

//! Questions in place on a step (ADR 0064 §7, #1277): the user asks the
//! agent about a step from its hover actions, in the box panel and in
//! Focus. It is the user's thread of ADR 0016 (`questions/ask`, by the
//! user) on the skeleton instead of code: the prompt names the box and the
//! step and says nothing is written. The thread shows under the step with
//! the reply as it streams; **Resolve** closes it. It is no feedback and
//! never gates Approve.

use coqo_protocol::methods::questions::{self as qm, Question, QuestionStatus, SkeletonPlace};
use coqo_protocol::methods::skeletons::{Skeleton, Target};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, Context, Focusable as _, FontWeight,
        InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
        StatefulInteractiveElement as _, Styled as _, Window, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    widgets::{ButtonKind, ButtonSize, TestSupportExt as _, button_frame_sized},
};

use super::{SkeletonReview, agent_name, feedback, message};
use crate::questions::thread::{ThreadReplies, TurnReply};

impl SkeletonReview {
    /// Open the field to ask the agent about step `t`.
    pub fn start_ask(&mut self, t: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let placeholder = format!("Ask {} about {}", agent_name(&s), feedback::place(&s, &t));
        let input = cx.new(|cx| PromptInput::new(placeholder, 1, 8, window, cx));
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            PromptInputEvent::Submit => this.save_compose(window, cx),
            PromptInputEvent::Cancel => this.cancel_compose(cx),
            _ => {}
        });
        self._subscriptions.push(sub);
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.composing = Some(feedback::Compose {
            target: t,
            edit: false,
            ask: true,
        });
        self.composer = Some(input);
        cx.notify();
    }

    /// `questions/ask` on step `t` of the revision shown, to the session
    /// that proposed it.
    pub(super) fn send_ask(&mut self, t: Target, body: String, cx: &mut Context<Self>) {
        let (Some(s), Some(store)) = (self.skeleton.as_ref(), self.asked.clone()) else {
            return;
        };
        let params = qm::AskParams {
            workspace: s.workspace.clone(),
            session: s.created_by.session.clone(),
            body,
            anchors: Vec::new(),
            skeleton: Some(SkeletonPlace {
                skeleton: s.id.clone(),
                revision: s.revision,
                target: t,
            }),
        };
        self.follow_replies(cx);
        let call = crate::questions::ask(&store, params, cx);
        self.notice = None;
        self._feedback.push(cx.spawn(async move |this, cx| {
            if let Err(e) = call.await {
                this.update(cx, |this, cx| {
                    this.notice = Some(message(e));
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    /// Follow the proposing session's replies, once.
    pub(super) fn follow_replies(&mut self, cx: &mut Context<Self>) {
        if self.replies.is_some() {
            return;
        }
        let Some(session) = self.skeleton.as_ref().map(|s| s.created_by.session.clone()) else {
            return;
        };
        let replies = cx.new(|cx| ThreadReplies::follow(session, cx));
        self._subscriptions
            .push(cx.observe(&replies, |_, _, cx| cx.notify()));
        self.replies = Some(replies);
    }

    /// The open threads on step `t` of the revision shown.
    pub fn threads_on(&self, s: &Skeleton, t: &Target, cx: &App) -> Vec<Question> {
        let mut all: Vec<Question> = self
            .asked
            .as_ref()
            .map(|a| a.read(cx).open().into_iter().cloned().collect())
            .unwrap_or_default();
        #[cfg(test)]
        all.extend(self.test_threads.iter().cloned());
        all.retain(|q| {
            q.status == QuestionStatus::Open
                && q.skeleton.as_ref().is_some_and(|on| {
                    on.skeleton == s.id
                        && on.revision == s.revision
                        && on.target.box_id == t.box_id
                        && on.target.step == t.step
                })
        });
        all
    }

    /// Show `threads` without the daemon, with `replies` by turn: tests
    /// and screenshots.
    #[cfg(test)]
    pub fn set_threads(
        &mut self,
        threads: Vec<Question>,
        replies: Vec<(u64, TurnReply)>,
        cx: &mut Context<Self>,
    ) {
        self.test_threads = threads;
        self.test_replies = replies;
        cx.notify();
    }

    fn reply_of(&self, turn: u64, cx: &App) -> Option<TurnReply> {
        #[cfg(test)]
        if let Some((_, r)) = self.test_replies.iter().find(|(t, _)| *t == turn) {
            return Some(r.clone());
        }
        self.replies
            .as_ref()
            .and_then(|r| r.read(cx).reply(turn).cloned())
    }

    /// The threads on step `t`, each a card under the step: the user's
    /// messages, the agent's reply as it streams, and **Resolve**.
    pub(super) fn render_threads(
        &self,
        s: &Skeleton,
        t: &Target,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let threads = self.threads_on(s, t, cx);
        let agent = agent_name(s);
        let tokens = cx.tokens();
        let (p, m) = (tokens.palette.clone(), tokens.metrics.clone());
        let mut out = Vec::new();
        for q in threads {
            let id = q.id;
            let mut card = div()
                .id(("skeleton-thread", id.0 as usize))
                .test_support()
                .flex()
                .flex_col()
                .gap(px(6.))
                .mt(px(4.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(p.blue.alpha(0.06))
                .border_1()
                .border_color(p.blue.alpha(0.3))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .text_size(px(11.5))
                        .text_color(p.text_subtle.hsla())
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text.hsla())
                                .child(format!("You asked {agent}")),
                        )
                        .child(crate::questions::ago(q.created_at))
                        .child(div().flex_1())
                        .child(
                            button_frame_sized(ButtonKind::Ghost, ButtonSize::Compact, cx)
                                .id(("skeleton-thread-resolve", id.0 as usize))
                                .test_support()
                                .child("Resolve")
                                .tooltip(|_, cx| {
                                    coqo_ui::widgets::tooltip(
                                        "Close the thread. It stays in the questions list.",
                                        cx,
                                    )
                                })
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.resolve_thread(id, cx)),
                                ),
                        ),
                );
            for (k, msg) in q.thread.iter().enumerate() {
                card = card.child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .child(msg.text.clone()),
                );
                let reply = self.reply_of(msg.turn, cx);
                let text = reply.as_ref().map(|r| r.text.trim().to_owned());
                let done = reply.as_ref().is_some_and(|r| r.done);
                let failed = reply.as_ref().and_then(|r| r.error.clone());
                let mut answer = div()
                    .id(SharedString::from(format!(
                        "skeleton-thread-reply-{}-{k}",
                        id.0
                    )))
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .pl(px(10.))
                    .border_l_2()
                    .border_color(p.blue.alpha(0.5))
                    .text_size(px(13.))
                    .line_height(px(19.))
                    .child(
                        div()
                            .text_size(m.text_label)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.blue.hsla())
                            .child(agent),
                    );
                if let Some(text) = text.filter(|t| !t.is_empty()) {
                    answer = answer.child(div().text_color(p.text_muted.hsla()).child(text));
                }
                if let Some(why) = failed {
                    answer = answer.child(div().text_color(p.rose.hsla()).child(why));
                } else if !done {
                    answer =
                        answer.child(div().text_color(p.text_subtle.hsla()).child("answering…"));
                }
                card = card.child(answer);
            }
            out.push(card.into_any_element());
        }
        out
    }

    /// **Resolve**: close the thread (`questions/dismiss`).
    fn resolve_thread(&mut self, id: qm::QuestionId, cx: &mut Context<Self>) {
        #[cfg(test)]
        self.test_threads.retain(|q| q.id != id);
        let Some(store) = self.asked.clone() else {
            cx.notify();
            return;
        };
        let call = crate::questions::dismiss(&store, id, cx);
        self._feedback.push(cx.spawn(async move |this, cx| {
            if let Err(e) = call.await {
                this.update(cx, |this, cx| {
                    this.notice = Some(message(e));
                    cx.notify();
                })
                .ok();
            }
        }));
        cx.notify();
    }
}
