// SPDX-License-Identifier: Apache-2.0

//! The proposing session's questions in the review (#561).
//!
//! While a skeleton is under review the agent may have questions pinned to
//! code open (`ask_question`, ADR 0016). A file tab shows them only when
//! its file is open and on screen, and the Questions pane only when the
//! user looks there, so the review shows them itself:
//!
//! - **in the code**, a marker on every line a question is pinned to, when
//!   that file is in the review, and the file tab's question card on a
//!   click, to answer it right there (#610);
//! - **in the header**, how many are open ("2 questions"), which goes to
//!   the first;
//! - **in the outline**, a card each under the decisions, which goes to
//!   the question's row, or opens it in its file when it is pinned
//!   elsewhere.

use coqo_protocol::methods::questions::{Question, QuestionId};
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
                let lines = qs::span_lines(&a.resolution.range.unwrap_or(a.anchor.range));
                Some(Pinned {
                    id: q.id,
                    root: a.anchor.root,
                    path: a.anchor.path.clone(),
                    line: anchor_line(a),
                    end: lines.end.max(anchor_line(a) + 1),
                })
            })
            .collect()
    }

    /// Show question `id`: its card in the review's code, else its file.
    pub fn go_to_question(&mut self, id: QuestionId, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.questions.get(&id).copied() {
            Some(_) => self.open_card(Card::Question(id), window, cx),
            None => window.dispatch_action(Box::new(OpenQuestion { id: id.0 }), cx),
        }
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
