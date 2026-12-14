// SPDX-License-Identifier: Apache-2.0

//! The side panel (Intent, Decisions, Questions, the link legend), the
//! decision card, and the proposing session's questions (board
//! `SkelMap-Map`; the card from ADR 0064 §11).

use coqo_protocol::methods::questions::{Question, QuestionId};
use coqo_protocol::methods::skeletons::{Decision, Skeleton, SkeletonState};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, PathBuilder, StatefulInteractiveElement as _, Styled as _, Window,
        canvas, div, point, px,
    },
    widgets::{
        ButtonKind, FluentBuilder as _, Icon, TestSupportExt as _, button_frame,
        field_frame_multiline, icon,
    },
};

use super::{SkeletonReview, agent_name};
use crate::questions::OpenQuestion;
use crate::resize::Spec;
use crate::skeleton::{OpenSkeletonChat, count, map};

/// The side panel's width: kept in the workspace state, 200 to 520, 262 by
/// default.
pub const SIDE_WIDTH: Spec = Spec {
    key: "ui.skeleton.side_width",
    default: 262.,
    min: 200.,
    max: 520.,
};
/// The folded strip's width.
pub const STRIP_W: f32 = 40.;

/// A decision's answer, short: its option, or its own words.
pub fn answer_label(d: &Decision) -> Option<String> {
    let a = d.answer.as_ref()?;
    match (&a.option, &a.text) {
        (Some(o), Some(t)) => Some(format!("{o} · {t}")),
        (Some(o), None) => Some(o.clone()),
        (None, Some(t)) => Some(t.clone()),
        (None, None) => None,
    }
}

/// The answered option's letter ("A"), or "own words".
pub fn answer_letter(d: &Decision) -> Option<String> {
    let a = d.answer.as_ref()?;
    match &a.option {
        Some(o) => d
            .options
            .iter()
            .position(|x| x == o)
            .map(|k| char::from(b'A' + (k % 26) as u8).to_string()),
        None => Some("own words".to_owned()),
    }
}

/// A section caption with its count on the right.
fn caption(label: &'static str, right: Option<String>, cx: &App) -> impl IntoElement {
    let p = cx.tokens().palette.clone();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text_subtle.hsla())
        .child(div().flex_1().child(label.to_uppercase()))
        .children(right.map(|r| {
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .child(r)
        }))
}

/// A 34 px stroke sample of a link kind, for the legend and the lists.
pub fn stroke_sample(kind: Option<map::Kind>, w: f32, cx: &App) -> impl IntoElement {
    let p = cx.tokens().palette.clone();
    let (colour, width, on, off) = match kind {
        Some(map::Kind::Certain) | None => (p.text_subtle.hsla(), 1.5, 0f32, 0f32),
        Some(map::Kind::Likely) => (p.text_subtle.hsla(), 1.5, 4., 4.),
        Some(map::Kind::Planned) => (p.blue.hsla(), 1.8, 0., 0.),
        Some(map::Kind::Removed) => (p.rose.hsla(), 1.5, 2., 5.),
    };
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let o = bounds.origin;
            let y = bounds.size.height / px(1.) / 2.;
            let pts = [(0., y), (w, y)];
            for piece in map::dashes(&pts, on.max(0.1), off) {
                let mut path = PathBuilder::stroke(px(width));
                path.move_to(point(o.x + px(piece[0].0), o.y + px(piece[0].1)));
                for q in &piece[1..] {
                    path.line_to(point(o.x + px(q.0), o.y + px(q.1)));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, colour);
                }
            }
        },
    )
    .flex_none()
    .w(px(w))
    .h(px(8.))
}

impl SkeletonReview {
    pub(super) fn render_side(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let answered = s.decisions.iter().filter(|d| d.answer.is_some()).count();
        if self.side_folded {
            return div()
                .id("skeleton-side-folded")
                .test_support()
                .flex_none()
                .w(px(STRIP_W))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .pt(px(8.))
                .border_r_1()
                .border_color(p.border.hsla())
                .child(coqo_ui::collapse::toggle(
                    "skeleton-side-unfold",
                    coqo_ui::collapse::Fold::Side,
                    true,
                    cx.listener(|this, _, _, cx| this.set_side_folded(false, cx)),
                    cx,
                ))
                .when(!s.decisions.is_empty(), |strip| {
                    let open = answered < s.decisions.len();
                    strip.child(
                        div()
                            .id("skeleton-side-folded-count")
                            .test_support()
                            .text_size(px(11.5))
                            .text_color(if open { p.sand.hsla() } else { p.sage.hsla() })
                            .child(format!("{answered}/{}", s.decisions.len())),
                    )
                })
                .into_any_element();
        }
        let mut panel = div()
            .id("skeleton-side")
            .test_support()
            .flex_none()
            .w(self.side_width.get())
            .h_full()
            .overflow_y_scroll()
            .px(px(14.))
            .py(px(14.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .border_r_1()
            .border_color(p.border.hsla());
        // Intent.
        panel = panel.child(
            div()
                .flex()
                .flex_col()
                .gap(px(7.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(div().flex_1().child(caption(
                            "Intent",
                            Some(format!(
                                "{} · {}",
                                count(s.boxes.len(), "box", "boxes"),
                                count(s.decisions.len(), "decision", "decisions")
                            )),
                            cx,
                        )))
                        .child(coqo_ui::collapse::toggle(
                            "skeleton-side-fold",
                            coqo_ui::collapse::Fold::Side,
                            false,
                            cx.listener(|this, _, _, cx| this.set_side_folded(true, cx)),
                            cx,
                        )),
                )
                .child(
                    div()
                        .id("skeleton-intent")
                        .test_support()
                        .text_size(px(13.))
                        .child(coqo_ui::text::markdown(
                            "skeleton-intent-md",
                            s.summary.trim().to_owned(),
                        )),
                ),
        );
        // After the build: how the code compares with this map.
        panel = panel.children(self.render_drift_section(s, cx));
        // Decisions.
        if !s.decisions.is_empty() {
            let mut list = div().flex().flex_col().gap(px(6.)).child(caption(
                "Decisions",
                Some(format!("{answered} of {} answered", s.decisions.len())),
                cx,
            ));
            for d in &s.decisions {
                list = list.child(self.render_decision_row(d, cx));
                if self.decision.as_deref() == Some(d.id.as_str()) && self.shows_card_in_side() {
                    list = list.child(self.render_decision_card(s, d, cx));
                }
            }
            panel = panel.child(list);
        }
        // The proposing session's open questions.
        panel = panel.children(self.render_question_cards(cx));
        panel = panel.children(self.render_answers(s, cx));
        // The link legend.
        let legend = |kind: map::Kind, label: &'static str, cx: &App| {
            div()
                .id(coqo_ui::gpui::SharedString::from(format!(
                    "skeleton-legend-{}",
                    label.split(':').next().unwrap_or(label)
                )))
                .test_support()
                .flex()
                .items_start()
                .gap(px(10.))
                .min_h(px(22.))
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(p.text_muted.hsla())
                // The sample sits on the first line; a narrow panel wraps
                // the label and the row grows.
                .child(
                    div()
                        .flex_none()
                        .pt(px(5.))
                        .child(stroke_sample(Some(kind), 34., cx)),
                )
                .child(div().flex_1().min_w_0().child(label))
        };
        panel
            .child(
                div()
                    .id("skeleton-legend")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(caption("Links", None, cx))
                    .child(div().h(px(4.)))
                    .child(legend(map::Kind::Certain, "certain", cx))
                    .child(legend(map::Kind::Likely, "likely: matched by name", cx))
                    .child(legend(map::Kind::Planned, "planned by the agent", cx))
                    .child(legend(map::Kind::Removed, "goes away", cx))
                    .child(
                        div()
                            .pt(px(6.))
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(p.text_subtle.hsla())
                            .child(
                                "Boxes and grey links come from Coqo's code graph. The agent added only the blue boxes and links, and each of its links ends at a real symbol.",
                            ),
                    ),
            )
            .text_size(m.text_md)
            .into_any_element()
    }

    /// Whether the open decision's card sits in the side panel (no box
    /// panel shows it).
    fn shows_card_in_side(&self) -> bool {
        let Some(s) = &self.skeleton else {
            return true;
        };
        let in_box = self
            .decision
            .as_deref()
            .and_then(|id| s.decisions.iter().find(|d| d.id == id))
            .and_then(|d| d.box_id.as_deref());
        in_box.is_none() || in_box != self.selected.as_deref()
    }

    /// A decision's one-line row: its mark, the question and the answer's
    /// letter (or `open`); the rest in the tooltip.
    pub(super) fn render_decision_row(&self, d: &Decision, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let answered = d.answer.is_some();
        let selected = self.decision.as_deref() == Some(d.id.as_str());
        let tip = format!(
            "{}\n{}",
            d.question.trim(),
            answer_label(d).unwrap_or_else(|| "Not answered".to_owned())
        );
        let id = d.id.clone();
        let row = div()
            .id(coqo_ui::gpui::SharedString::from(format!(
                "skeleton-decision-{}",
                d.id
            )))
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(28.))
            .px(px(9.))
            .rounded(px(9.))
            .cursor_pointer()
            .whitespace_nowrap()
            .text_size(px(12.5));
        let row = if selected {
            row.bg(p.surface_selected.hsla())
                .border_1()
                .border_color(p.border_strong.hsla())
        } else if answered {
            row.bg(p.surface.hsla())
        } else {
            row.bg(p.sand.alpha(0.08))
                .border_1()
                .border_color(p.sand.alpha(0.3))
        };
        row.tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .child(decision_mark(answered, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(d.question.lines().next().unwrap_or("").to_owned()),
            )
            .child(match answer_letter(d) {
                Some(a) => div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.sage.hsla())
                    .child(a),
                None => div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.sand.hsla())
                    .child("open"),
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.decision.as_deref() == Some(id.as_str()) {
                    this.close_decision(cx);
                } else {
                    this.open_decision(&id, window, cx);
                }
            }))
            .into_any_element()
    }

    /// The decision card: the question, the options with radios, the
    /// own-words field, Clear answer, Open in chat and Done (ADR 0064 §11).
    pub(super) fn render_decision_card(
        &self,
        s: &Skeleton,
        d: &Decision,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let open = s.state == SkeletonState::Proposed;
        let agent = agent_name(s);
        let chosen = d.answer.as_ref().and_then(|a| a.option.clone());
        let mut options = div().flex().flex_col().gap(px(6.));
        for (k, option) in d.options.iter().enumerate() {
            let on = chosen.as_deref() == Some(option.as_str());
            let letter = char::from(b'A' + (k % 26) as u8).to_string();
            let value = option.clone();
            let radio = div()
                .flex_none()
                .size(px(14.))
                .rounded_full()
                .border_1()
                .border_color(if on {
                    p.sand.hsla()
                } else {
                    p.border_strong.hsla()
                })
                .flex()
                .items_center()
                .justify_center()
                .when(on, |r| {
                    r.child(div().size(px(6.)).rounded_full().bg(p.sand.hsla()))
                });
            options = options.child(
                div()
                    .id(coqo_ui::gpui::SharedString::from(format!(
                        "skeleton-answer-{}-{k}",
                        d.id
                    )))
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(px(9.))
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(p.surface.hsla())
                    .when(on, |r| r.bg(p.sand.alpha(0.1)))
                    .when(open, |r| r.cursor_pointer())
                    .child(div().pt(px(2.)).child(radio))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.sand.hsla())
                            .child(letter),
                    )
                    .child(div().flex_1().min_w_0().child(option.clone()))
                    .when(open, |r| {
                        r.on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_option(value.clone(), window, cx)
                        }))
                    }),
            );
        }
        let session = s.created_by.session.0.clone();
        let own_words = self.own_words.clone().filter(|_| open);
        let own_text = d
            .answer
            .as_ref()
            .and_then(|a| a.text.clone())
            .filter(|_| !open);
        div()
            .id(coqo_ui::gpui::SharedString::from(format!(
                "skeleton-decision-card-{}",
                d.id
            )))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(10.))
            .bg(p.sand.alpha(0.06))
            .border_1()
            .border_color(p.sand.alpha(0.45))
            .text_size(px(13.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        div()
                            .pt(px(2.))
                            .child(decision_mark(d.answer.is_some(), cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(d.question.clone()),
                    ),
            )
            .when(!d.options.is_empty(), |c| c.child(options))
            .children(own_words.map(|input| {
                field_frame_multiline(cx)
                    .id("skeleton-own-words")
                    .test_support()
                    .child(input)
            }))
            .children(own_text.map(|t| {
                div()
                    .text_color(p.text_muted.hsla())
                    .child(format!("In your words: {t}"))
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .when(open && d.answer.is_some(), |row| {
                        row.child(
                            button_frame(ButtonKind::Ghost, true, cx)
                                .id("skeleton-decision-clear")
                                .test_support()
                                .child("Clear answer")
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.clear_answer(window, cx)
                                    }),
                                ),
                        )
                    })
                    .child(
                        button_frame(ButtonKind::Ghost, true, cx)
                            .id("skeleton-open-chat")
                            .test_support()
                            .text_size(m.text_sm)
                            .text_color(p.blue.hsla())
                            .child("Open in chat")
                            .on_click(move |_, window, cx| {
                                window.dispatch_action(
                                    Box::new(OpenSkeletonChat {
                                        session: session.clone(),
                                    }),
                                    cx,
                                )
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        button_frame(ButtonKind::Raised, true, cx)
                            .id("skeleton-decision-done")
                            .test_support()
                            .tooltip(move |_, cx| {
                                coqo_ui::widgets::tooltip(
                                    format!("Your answer goes to {agent} with the review"),
                                    cx,
                                )
                            })
                            .child("Done")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.answer_own_words(window, cx);
                                this.close_decision(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    // ---- the proposing session's questions -------------------------------------

    /// The proposing session's open questions (the agent's own), oldest
    /// first.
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

    fn go_to_question(&mut self, id: QuestionId, window: &mut Window, cx: &mut Context<Self>) {
        window.dispatch_action(Box::new(OpenQuestion { id: id.0 }), cx);
    }

    /// The header's "2 questions", while any is open.
    pub(super) fn render_questions_count(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.session_questions(cx);
        let first = open.first()?.id;
        let n = open.len();
        let p = cx.tokens().palette.clone();
        Some(
            div()
                .id("skeleton-questions-count")
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(5.))
                .text_size(px(12.5))
                .text_color(p.sand.hsla())
                .cursor_pointer()
                .child(icon(Icon::MarkerDiamond, px(8.), p.sand.hsla()))
                .child(count(n, "question", "questions"))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.go_to_question(first, window, cx)),
                )
                .into_any_element(),
        )
    }

    /// The side panel's "Questions" section.
    fn render_question_cards(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open: Vec<(QuestionId, String, String)> = self
            .session_questions(cx)
            .into_iter()
            .map(|q| (q.id, first_line(&q.body), crate::questions::place_of(q)))
            .collect();
        if open.is_empty() {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let mut list = div().flex().flex_col().gap(px(6.)).child(caption(
            "Questions",
            Some(open.len().to_string()),
            cx,
        ));
        for (k, (id, text, place)) in open.into_iter().enumerate() {
            list = list.child(
                div()
                    .id(("skeleton-question-card", k))
                    .test_support()
                    .flex()
                    .gap(px(10.))
                    .items_start()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(9.))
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
                                    .text_size(px(11.5))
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

/// `◆`: `sand` while open, `sage` once answered.
pub fn decision_mark(answered: bool, cx: &App) -> impl IntoElement {
    let p = cx.tokens().palette.clone();
    icon(
        Icon::MarkerDiamond,
        px(9.),
        if answered {
            p.sage.hsla()
        } else {
            p.sand.hsla()
        },
    )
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
