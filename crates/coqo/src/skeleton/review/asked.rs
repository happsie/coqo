// SPDX-License-Identifier: Apache-2.0

//! The proposing session's questions in the review (#561).
//!
//! While a skeleton is under review the agent may have questions pinned to
//! code open (`ask_question`, ADR 0016). A file tab shows them only when
//! its file is open and on screen, and the Questions pane only when the
//! user looks there, so the review shows them itself:
//!
//! - **in the diff**, a row under the line a question is pinned to, when
//!   that file is in the review, with its options to answer right there;
//! - **in the header**, how many are open ("2 questions"), which goes to
//!   the first;
//! - **in the outline**, a card each under the decisions, which goes to
//!   the question's row, or opens it in its file when it is pinned
//!   elsewhere.

use coqo_protocol::methods::questions::{AnswerParams, Question, QuestionId};
use coqo_protocol::methods::workspace::WorkspaceId;

use super::*;
use crate::questions::{
    self as qs, OpenQuestion, anchor_line, location, primary_anchor, questions_for,
};
use crate::skeleton::model::Pinned;

impl SkeletonReview {
    /// Follow `workspace`'s questions, so the review shows the proposing
    /// session's as they come and go.
    pub(super) fn follow_questions(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        if self.asked.is_some() {
            return;
        }
        let Some(store) = questions_for(workspace, cx) else {
            return;
        };
        self._subscriptions
            .push(cx.observe(&store, |this, _, cx| this.rebuild(cx)));
        self.asked = Some(store);
    }

    /// The proposing session's open questions (the agent's own, not its
    /// notes), oldest first.
    pub fn session_questions<'a>(&self, cx: &'a App) -> Vec<&'a Question> {
        let (Some(s), Some(store)) = (&self.skeleton, &self.asked) else {
            return Vec::new();
        };
        let session = &s.created_by.session;
        store
            .read(cx)
            .open()
            .into_iter()
            .filter(|q| &q.session == session && q.author.is_agent() && q.kind.is_question())
            .collect()
    }

    /// Where each of them is pinned, for the rows.
    pub(super) fn pinned(&self, cx: &App) -> Vec<Pinned> {
        self.session_questions(cx)
            .into_iter()
            .filter_map(|q| {
                let a = primary_anchor(q)?;
                Some(Pinned {
                    id: q.id,
                    root: a.anchor.root,
                    path: a.anchor.path.clone(),
                    line: anchor_line(a),
                })
            })
            .collect()
    }

    /// Show question `id`: its row in the diff, else its file.
    pub fn go_to_question(&mut self, id: QuestionId, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.questions.get(&id).copied() {
            Some(ix) => {
                self.scroll_to_row(ix);
                cx.notify();
            }
            None => window.dispatch_action(Box::new(OpenQuestion { id: id.0 }), cx),
        }
    }

    /// Answer question `id` with option `option`.
    fn answer_question(&mut self, id: QuestionId, option: String, cx: &mut Context<Self>) {
        let Some(store) = self.asked.clone() else {
            return;
        };
        let call = qs::answer(
            &store,
            AnswerParams {
                id,
                option: Some(option),
                text: None,
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Err(e) = call.await {
                this.update(cx, |this, cx| {
                    this.notice = Some(format!("Couldn't answer the question: {e}"));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The header's count, "2 questions", while any is open.
    pub(super) fn render_questions_count(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.session_questions(cx);
        let first = open.first()?.id;
        let p = cx.tokens().palette.clone();
        Some(
            div()
                .id("skeleton-questions-count")
                .test_support()
                .flex()
                .items_center()
                .gap(px(5.))
                .text_color(p.sand.hsla())
                .cursor_pointer()
                .child(icon(Icon::MarkerDiamond, px(8.), p.sand.hsla()))
                .child(super::super::count(open.len(), "question", "questions"))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.go_to_question(first, window, cx)),
                )
                .into_any_element(),
        )
    }

    /// The outline's "Questions" section, under the decisions.
    pub(super) fn render_question_cards(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open: Vec<(QuestionId, String, String)> = self
            .session_questions(cx)
            .into_iter()
            .map(|q| {
                (
                    q.id,
                    first_line(&q.body),
                    primary_anchor(q).map(location).unwrap_or_default(),
                )
            })
            .collect();
        if open.is_empty() {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let mut list = div().flex().flex_col().gap(px(6.)).child(
            div()
                .px(px(8.))
                .pt(px(16.))
                .pb(px(6.))
                .child(section_label("Questions", cx).px_0()),
        );
        for (k, (id, text, place)) in open.into_iter().enumerate() {
            list = list.child(
                div()
                    .id(("skeleton-question-card", k))
                    .test_support()
                    .flex()
                    .gap(px(10.))
                    .items_start()
                    .px(px(10.))
                    .py(px(9.))
                    .rounded(px(12.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .bg(p.sand.alpha(0.08))
                    .border_1()
                    .border_color(p.sand.alpha(0.3))
                    .child(icon(Icon::MarkerDiamond, px(9.), p.sand.hsla()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(text)
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.text_subtle.hsla())
                                    .truncate()
                                    .child(place),
                            ),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.go_to_question(id, window, cx)),
                    ),
            );
        }
        Some(list.into_any_element())
    }

    /// A question's row in the diff, under the line it is pinned to.
    pub(super) fn render_question_row(
        &self,
        s: &Skeleton,
        id: QuestionId,
        body_bg: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(q) = self
            .asked
            .as_ref()
            .and_then(|store| store.read(cx).get(id).cloned())
        else {
            return div().into_any_element();
        };
        let p = cx.tokens().palette.clone();
        let agent = super::super::agent_name(s);
        let place = primary_anchor(&q).map(location).unwrap_or_default();
        let mut options = div().flex().flex_wrap().gap(px(8.));
        for (k, option) in q.options.iter().enumerate() {
            let value = option.id.clone();
            options = options.child(
                raised(div(), cx)
                    .id(("skeleton-question-option", k))
                    .test_support()
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .child(option.label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer_question(id, value.clone(), cx)
                    })),
            );
        }
        self.inset(body_bg)
            .child(
                div()
                    .id(("skeleton-question", id.0 as usize))
                    .test_support()
                    .max_w(px(620.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(12.))
                    .rounded(px(14.))
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.sand.alpha(0.4))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .child(icon(Icon::MarkerDiamond, px(9.), p.sand.hsla()))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.sand.hsla())
                                    .child(qs::kind_label(&q)),
                            )
                            .child(format!("{agent} asks · {place}")),
                    )
                    .child(div().line_height(px(20.)).child(q.body.trim().to_owned()))
                    .when(!q.options.is_empty(), |d| d.child(options))
                    .child(
                        div()
                            .id(("skeleton-question-open", id.0 as usize))
                            .test_support()
                            .text_size(px(12.5))
                            .text_color(p.blue.hsla())
                            .cursor_pointer()
                            .child("Answer in the editor")
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(Box::new(OpenQuestion { id: id.0 }), cx)
                            }),
                    ),
            )
            .into_any_element()
    }
}

/// A question's first line, without a heading's `#`s.
fn first_line(body: &str) -> String {
    body.trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim_start_matches('#')
        .trim()
        .to_owned()
}
