// SPDX-License-Identifier: Apache-2.0

//! The review's in-code card (#610): what opens over the code at a marker,
//! as a walkthrough step or a question does in a file tab.
//!
//! One card at a time, drawn by the shown file's editor
//! ([`CodeEditor::set_overlay`](coqo_ui::editor::CodeEditor::set_overlay)):
//!
//! - **a decision** (board 9, the board-2 card): the `DECISION` badge,
//!   "Needed to approve", the question, lettered options, "Or answer in your
//!   own words", **Open in chat** and **Done**;
//! - **a flow step**: its number and words, its decisions, and what can be
//!   done to it (comment, reword, move, delete, add a step after it, revert
//!   the flow);
//! - **a pending comment**, with **Edit** and **Discard**, and the comment
//!   field;
//! - **the step being added**, its field where it will go.
//!
//! A pinned question opens the file tab's own question card instead.

use coqo_ui::gpui::{Render, WeakEntity};

use super::*;

/// What the card shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Card {
    /// A decision (by id).
    Decision(String),
    /// A flow step: its element, its id and which side of a change it is.
    Step {
        element: String,
        step: String,
        change: StepChange,
    },
    /// A pending comment (by id).
    Comment(u64),
    /// The comment field.
    Composer,
    /// The field of the step being added.
    NewStep,
    /// A question of the proposing session pinned to the code.
    Question(QuestionId),
}

/// The card's view: it draws whatever the review's [`Card`] is.
pub struct ReviewCard {
    review: WeakEntity<SkeletonReview>,
    _observe: Subscription,
}

impl ReviewCard {
    pub fn new(review: &Entity<SkeletonReview>, cx: &mut Context<Self>) -> Self {
        Self {
            review: review.downgrade(),
            _observe: cx.observe(review, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for ReviewCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = self
            .review
            .update(cx, |review, cx| review.render_card(window, cx))
            .ok()
            .flatten();
        div().children(card)
    }
}

impl SkeletonReview {
    /// The card's content.
    fn render_card(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self.skeleton.clone()?;
        Some(match self.card.clone()? {
            Card::Decision(id) => self.render_decision(&s, &id, cx),
            Card::Step {
                element,
                step,
                change,
            } => self.render_step_card(&s, &element, &step, change, cx)?,
            Card::Comment(id) => self.render_comment(id, cx),
            Card::Composer => self.render_composer(cx),
            Card::NewStep => self.render_new_step(&s, cx),
            Card::Question(_) => return None,
        })
    }

    /// A small round button with an icon, for the card's head.
    fn card_close(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        div()
            .id("skeleton-card-close")
            .test_support()
            .flex_none()
            .size(px(24.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|d| d.bg(p.surface_strong.hsla()))
            .tooltip(|_, cx| coqo_ui::widgets::tooltip("Close", cx))
            .child(icon(Icon::X, px(13.), p.text_muted.hsla()))
            .on_click(cx.listener(|this, _, window, cx| this.close_card(window, cx)))
            .into_any_element()
    }

    /// A step's card: its text, its detail (the longer explanation, #753),
    /// its decisions and what can be done with it.
    fn render_step_card(
        &self,
        s: &Skeleton,
        element: &str,
        step: &str,
        change: StepChange,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let ix = s.elements.iter().position(|e| e.id == element)?;
        let e = &s.elements[ix];
        // The step as this side of the compare has it.
        let row = self.rows.rows.iter().position(|r| match &r.kind {
            RowKind::Ghost(g) => g.element == ix && g.step == step && g.change == change,
            _ => false,
        })?;
        let RowKind::Ghost(g) = self.rows.rows[row].kind.clone() else {
            return None;
        };
        let current = g.is_current();
        let total = self.step_lines(element).len();
        let vivid = indicator(&p);
        let color = match change {
            StepChange::Added => p.green.hsla(),
            StepChange::Removed | StepChange::Old => p.rose.hsla(),
            _ => vivid,
        };
        let (label, _) = self.label(e);
        let r = s.revision;
        let what = match change {
            StepChange::Same => None,
            StepChange::Added => Some(format!("Added in r{r}")),
            StepChange::New => Some(format!("Reworded in r{r}")),
            StepChange::Old => Some(format!("As r{} had it", r.saturating_sub(1))),
            StepChange::Removed => Some(format!("Removed in r{r}")),
        };
        let rewording = current
            && self.step_field.as_ref().is_some_and(|f| {
                f.element == element && f.target == StepTarget::Reword(step.to_owned())
            });
        let edited = current && self.step_edited(element, step);
        let editable = self.can_edit() && current;
        let open = s.state.is_open();
        let decisions = self.rows.rows[row].decisions.clone();
        let text = if rewording {
            self.render_step_input(false, cx)
        } else {
            div()
                .id("skeleton-step-text")
                .test_support()
                .font_family(m.font_ui.clone())
                .text_size(px(14.))
                .font_weight(FontWeight::MEDIUM)
                .line_height(px(22.))
                .when(!current, |d| {
                    d.text_color(p.text_muted.hsla()).line_through()
                })
                .child(g.text.clone())
                .when(edited, |d| {
                    d.child(
                        div()
                            .id("skeleton-step-edited")
                            .test_support()
                            .text_size(px(11.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(p.text_subtle.hsla())
                            .child("edited by you"),
                    )
                })
                .into_any_element()
        };
        let detail = g.detail.clone().map(|d| {
            div()
                .id("skeleton-step-detail")
                .test_support()
                .font_family(m.font_ui.clone())
                .text_size(px(13.))
                .line_height(px(20.))
                .text_color(if current {
                    p.text.hsla()
                } else {
                    p.text_muted.hsla()
                })
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(
                    d.split("\n\n")
                        .map(str::trim)
                        .filter(|para| !para.is_empty())
                        .map(|para| div().child(para.to_owned())),
                )
        });
        let mut actions = div().flex().flex_wrap().items_center().gap(px(6.));
        if open && current && !rewording {
            let at = CommentAt::Step {
                element: element.to_owned(),
                step: step.to_owned(),
            };
            actions = actions.child(
                flat_button(cx)
                    .id("skeleton-step-comment")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(Icon::MessageCircle, px(12.), p.text_muted.hsla()))
                    .child("Comment")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_composer(at.clone(), None, window, cx)
                    })),
            );
        }
        if editable && !rewording {
            for (down, name, glyph, tip) in [
                (false, "skeleton-step-up", Icon::ArrowUp, "Move up"),
                (true, "skeleton-step-down", Icon::ArrowDown, "Move down"),
            ] {
                if self.move_target(element, step, down).is_none() {
                    continue;
                }
                let (element, step) = (element.to_owned(), step.to_owned());
                actions = actions.child(
                    div()
                        .id(name)
                        .test_support()
                        .size(px(24.))
                        .rounded(px(7.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|d| d.bg(p.surface_strong.hsla()))
                        .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip, cx))
                        .child(icon(glyph, px(13.), p.text_muted.hsla()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.move_step(&element, &step, down, window, cx)
                        })),
                );
            }
            let (e1, s1) = (element.to_owned(), step.to_owned());
            actions = actions.child(
                raised(div(), cx)
                    .id("skeleton-step-edit")
                    .test_support()
                    .px(px(10.))
                    .py(px(3.))
                    .rounded(px(8.))
                    .text_size(px(11.5))
                    .cursor_pointer()
                    .child("Edit")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_reword(&e1, &s1, window, cx)
                    })),
            );
            if total > 1 {
                let (e2, s2) = (element.to_owned(), step.to_owned());
                actions = actions.child(
                    flat_button(cx)
                        .id("skeleton-step-delete")
                        .test_support()
                        .child("Delete")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete_step(&e2, &s2, window, cx)
                        })),
                );
            }
            let (e3, s3) = (element.to_owned(), step.to_owned());
            actions = actions.child(
                div()
                    .id("skeleton-add-step")
                    .test_support()
                    .px(px(10.))
                    .py(px(2.))
                    .rounded(px(8.))
                    .border_1()
                    .border_dashed()
                    .border_color(p.blue.alpha(0.5))
                    .text_size(px(11.5))
                    .text_color(p.blue.hsla())
                    .cursor_pointer()
                    .child("+ Add a step after it")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_step_after(&e3, &s3, window, cx)
                    })),
            );
        }
        Some(
            popover(cx)
                .id("skeleton-step-card")
                .test_support()
                .rounded(px(18.))
                .font_family(m.font_ui.clone())
                .text_size(m.text_md)
                .px(px(18.))
                .py(px(14.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(badge(g.number, color, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .text_color(p.text_muted.hsla())
                                .child(format!("Step {} of {total} · {label}", g.number)),
                        )
                        .children(what.map(|w| {
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(color)
                                .child(w)
                        }))
                        .child(self.card_close(cx)),
                )
                .child(text)
                .children(detail)
                .when(!decisions.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(decisions.iter().map(|id| self.render_chip(s, id, cx))),
                    )
                })
                .child(actions)
                .into_any_element(),
        )
    }

    /// The step being added: its number and field.
    fn render_new_step(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let at = self.new_step_at(s);
        let number = at.map_or(1, |n| n.index + 1);
        let label = at
            .map(|n| self.label(&s.elements[n.element]).0)
            .unwrap_or_default();
        let input = self.render_step_input(true, cx);
        popover(cx)
            .id("skeleton-new-step")
            .test_support()
            .rounded(px(18.))
            .font_family(m.font_ui.clone())
            .text_size(m.text_md)
            .px(px(18.))
            .py(px(14.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(badge(number, p.blue.hsla(), cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.text_muted.hsla())
                            .child(format!("A new step {number} · {label}")),
                    ),
            )
            .child(input)
            .into_any_element()
    }

    fn render_comment(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(c) = self.comments.iter().find(|c| c.id == id) else {
            return div().into_any_element();
        };
        let place = match &c.at {
            CommentAt::Line { line, .. } => format!("line {line}"),
            CommentAt::Step { element, step } => {
                let n = self
                    .skeleton
                    .as_ref()
                    .and_then(|s| s.elements.iter().find(|e| &e.id == element))
                    .and_then(|e| e.flow.as_ref())
                    .and_then(|f| f.steps.iter().position(|s| &s.id == step))
                    .map_or(0, |k| k + 1);
                format!("step {n}")
            }
        };
        let at = c.at.clone();
        div()
            .child(
                div()
                    .id(("skeleton-comment", id as usize))
                    .test_support()
                    .rounded(px(16.))
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.sand.alpha(0.5))
                    .overflow_hidden()
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(12.))
                                    .child(
                                        div()
                                            .size(px(22.))
                                            .rounded(px(8.))
                                            .bg(p.sage.alpha(0.2))
                                            .text_color(p.sage.hsla())
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::BOLD)
                                            .child("Y"),
                                    )
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child("You"))
                                    .child(div().text_color(p.text_subtle.hsla()).child(place))
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .px(px(8.))
                                            .py(px(2.))
                                            .rounded(px(7.))
                                            .bg(p.sand.hsla())
                                            .text_color(p.panel.hsla())
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("PENDING"),
                                    ),
                            )
                            .child(div().line_height(px(20.)).child(c.text.clone())),
                    )
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(10.))
                            .bg(p.panel_raised.hsla())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(p.text_subtle.hsla())
                                    .child("Goes to Claude when you send the review back"),
                            )
                            .child(
                                raised(div(), cx)
                                    .id(("skeleton-comment-edit", id as usize))
                                    .test_support()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .child("Edit")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_composer(at.clone(), Some(id), window, cx)
                                    })),
                            )
                            .child(
                                div()
                                    .id(("skeleton-comment-discard", id as usize))
                                    .test_support()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .border_1()
                                    .border_color(p.border.hsla())
                                    .text_size(px(12.))
                                    .text_color(p.text_muted.hsla())
                                    .cursor_pointer()
                                    .child("Discard")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.discard_comment(id, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(composer) = &self.composer else {
            return div().into_any_element();
        };
        div()
            .child(
                div()
                    .id("skeleton-composer")
                    .test_support()
                    .rounded(px(16.))
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.border_strong.hsla())
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(12.))
                            .bg(p.panel.hsla())
                            .border_1()
                            .border_color(p.border.hsla())
                            .child(composer.input.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("skeleton-composer-cancel")
                                    .test_support()
                                    .px(px(12.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .border_1()
                                    .border_color(p.border.hsla())
                                    .text_size(px(12.))
                                    .text_color(p.text_muted.hsla())
                                    .cursor_pointer()
                                    .child("Cancel")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.close_composer(cx)),
                                    ),
                            )
                            .child(
                                primary(div(), cx)
                                    .id("skeleton-composer-save")
                                    .test_support()
                                    .px(px(14.))
                                    .py(px(6.))
                                    .rounded(px(9.))
                                    .text_size(px(12.))
                                    .cursor_pointer()
                                    .child(if composer.editing.is_some() {
                                        "Save"
                                    } else {
                                        "Comment"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_composer(window, cx)
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_decision(&self, s: &Skeleton, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let Some(d) = s.decisions.iter().find(|d| d.id == id) else {
            return div().into_any_element();
        };
        let element = d
            .element_refs
            .first()
            .and_then(|r| s.elements.iter().find(|e| &e.id == r));
        let place = element.map(|e| self.label(e).0).unwrap_or_default();
        let context = element.map(|e| e.role.clone());
        let agent = super::super::agent_name(s);
        let selected = d.answer.as_ref().and_then(|a| a.option.clone());
        let mut options = div().px(px(18.)).pt(px(14.)).flex().flex_col().gap(px(8.));
        for (k, option) in d.options.iter().enumerate() {
            let chosen = selected.as_deref() == Some(option.as_str());
            let letter = char::from(b'A' + (k % 26) as u8).to_string();
            let value = option.clone();
            options = options.child(
                raised(div(), cx)
                    .id(("skeleton-option", k))
                    .test_support()
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .px(px(14.))
                    .py(px(11.))
                    .rounded(px(12.))
                    .cursor_pointer()
                    .when(chosen, |d| {
                        d.bg(p.sand.alpha(0.08)).border_color(p.sand.hsla())
                    })
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.sand.hsla())
                            .child(letter),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(option.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_option(value.clone(), window, cx)
                    })),
            );
        }
        let link = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .test_support()
                .text_size(px(12.5))
                .text_color(p.blue.hsla())
                .cursor_pointer()
                .child(label)
        };
        let session = s.created_by.session.0.clone();
        div()
            .child(
                div().child(
                    popover(cx)
                        .id("skeleton-decision")
                        .test_support()
                        .rounded(px(18.))
                        .font_family(m.font_ui.clone())
                        .text_size(m.text_md)
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(10.))
                                .px(px(18.))
                                .pt(px(16.))
                                .child(
                                    div()
                                        .px(px(8.))
                                        .py(px(3.))
                                        .rounded(px(8.))
                                        .bg(p.sand.hsla())
                                        .text_color(p.panel.hsla())
                                        .text_size(m.text_label)
                                        .font_weight(FontWeight::BOLD)
                                        .child("DECISION"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(p.text_muted.hsla())
                                        .child(format!(
                                            "{agent} · skeleton r{} · {place}",
                                            s.revision
                                        )),
                                )
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .id("skeleton-decision-needed")
                                        .test_support()
                                        .text_size(px(12.))
                                        .text_color(p.text_subtle.hsla())
                                        .child("Needed to approve"),
                                ),
                        )
                        .child(
                            div()
                                .px(px(18.))
                                .pt(px(10.))
                                .child(
                                    div()
                                        .id("skeleton-decision-question")
                                        .test_support()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .line_height(px(22.))
                                        .child(d.question.clone()),
                                )
                                .children(context.map(|c| {
                                    div()
                                        .mt(px(6.))
                                        .text_size(px(13.))
                                        .text_color(p.text_muted.hsla())
                                        .child(c)
                                })),
                        )
                        .when(!d.options.is_empty(), |d| d.child(options))
                        .child(
                            div()
                                .px(px(18.))
                                .pt(px(12.))
                                .pb(px(16.))
                                .flex()
                                .flex_col()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .text_size(px(12.))
                                        .text_color(p.text_muted.hsla())
                                        .child(if d.options.is_empty() {
                                            "Your answer"
                                        } else {
                                            "Or answer in your own words"
                                        })
                                        .child(div().flex_1())
                                        .when(d.answer.is_some(), |row| {
                                            row.child(
                                                div()
                                                    .id("skeleton-decision-clear")
                                                    .test_support()
                                                    .hover(|d| d.text_color(p.text.hsla()))
                                                    .cursor_pointer()
                                                    .child("Clear answer")
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.clear_answer(window, cx)
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                .children(self.own_words.clone().map(|input| {
                                    div()
                                        .id("skeleton-own-words")
                                        .test_support()
                                        .px(px(12.))
                                        .py(px(8.))
                                        .rounded(px(12.))
                                        .bg(p.panel.hsla())
                                        .border_1()
                                        .border_color(p.border.hsla())
                                        .child(input)
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(10.))
                                        .child(link("skeleton-open-chat", "Open in chat").on_click(
                                            move |_, window, cx| {
                                                window.dispatch_action(
                                                    Box::new(OpenSkeletonChat {
                                                        session: session.clone(),
                                                    }),
                                                    cx,
                                                )
                                            },
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(p.text_subtle.hsla())
                                                .child(format!(
                                                    "Your answer goes to {agent} with the review"
                                                )),
                                        )
                                        .child(div().flex_1())
                                        .child(
                                            raised(div(), cx)
                                                .id("skeleton-decision-done")
                                                .test_support()
                                                .px(px(18.))
                                                .py(px(8.))
                                                .rounded(px(10.))
                                                .text_size(px(12.5))
                                                .cursor_pointer()
                                                .child("Done")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_decision(window, cx)
                                                })),
                                        ),
                                ),
                        ),
                ),
            )
            .into_any_element()
    }
}
