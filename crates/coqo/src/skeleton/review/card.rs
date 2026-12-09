// SPDX-License-Identifier: Apache-2.0

//! What the review draws inside the diff (board 9, the board-2 card): the
//! open decision's card under its line, pending comments and the comment
//! field, and a file's actions in its header. [`super::SkeletonOverlay`]
//! places them.

use super::*;

impl SkeletonReview {
    /// A small round button with an icon, for the card's head: closes the
    /// decision, the words typed answering it.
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
            .on_click(cx.listener(|this, _, window, cx| this.finish_decision(false, window, cx)))
            .into_any_element()
    }

    /// The shown file's actions, in its header: **Edit**, and for an edited
    /// file **Revert to proposal**.
    pub(super) fn render_file_actions(
        &self,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let s = self.skeleton.as_ref()?;
        let f = self.files.iter().find(|f| f.path == path)?;
        let ix = f.shape?;
        let id = s.elements[ix].id.clone();
        let edited = self.is_edited(&id);
        let editable = self.can_edit() && f.change != Some(skm::ShapeChange::Remove);
        if !editable && !edited {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let revert = id.clone();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .when(edited, |d| {
                    d.child(
                        div()
                            .id("skeleton-edited")
                            .test_support()
                            .text_size(px(11.5))
                            .text_color(p.blue.hsla())
                            .child("edited by you"),
                    )
                })
                .when(edited && self.can_edit(), |d| {
                    d.child(
                        flat_button(cx)
                            .id("skeleton-revert")
                            .test_support()
                            .child("Revert to proposal")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.revert(&revert, window, cx)
                            })),
                    )
                })
                .when(editable, |d| {
                    d.child(
                        flat_button(cx)
                            .id("skeleton-edit")
                            .test_support()
                            .tooltip(|_, cx| {
                                coqo_ui::widgets::tooltip("Edit the proposed code of this file", cx)
                            })
                            .child("Edit")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_stub_edit(&id, window, cx)
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    /// A pending comment, with **Edit** and **Discard**.
    pub(super) fn render_comment(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(c) = self.comments.iter().find(|c| c.id == id) else {
            return div().into_any_element();
        };
        let place = match c.at.lines {
            Some((a, b)) if a == b => format!("line {a}"),
            Some((a, b)) => format!("lines {a}–{b}"),
            None => "the file".to_owned(),
        };
        let agent = self
            .skeleton
            .as_deref()
            .map_or("the agent", super::super::agent_name)
            .to_owned();
        let at = c.at.clone();
        div()
            .child(
                div()
                    .id(("skeleton-comment", id as usize))
                    .test_support()
                    .rounded(px(12.))
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.sand.alpha(0.5))
                    .overflow_hidden()
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(8.))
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
                            .px(px(12.))
                            .py(px(6.))
                            .bg(p.panel_raised.hsla())
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(p.text_subtle.hsla())
                                    .child(format!(
                                        "Goes to {agent} when you send the review back"
                                    )),
                            )
                            .child(
                                raised(div(), cx)
                                    .id(("skeleton-comment-edit", id as usize))
                                    .test_support()
                                    .px(px(12.))
                                    .flex()
                                    .items_center()
                                    .h(px(28.))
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
                                    .flex()
                                    .items_center()
                                    .h(px(28.))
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

    /// The comment field.
    pub(super) fn render_composer(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let Some(composer) = &self.composer else {
            return div().into_any_element();
        };
        div()
            .child(
                div()
                    .id("skeleton-composer")
                    .test_support()
                    .rounded(px(12.))
                    .bg(p.surface.hsla())
                    .border_1()
                    .border_color(p.border_strong.hsla())
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_h(px(26.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(8.))
                            .bg(p.ground.hsla())
                            .border_1()
                            .border_color(p.border.hsla())
                            .text_size(px(12.5))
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
                                    .flex()
                                    .items_center()
                                    .h(px(28.))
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
                                    .flex()
                                    .items_center()
                                    .h(px(28.))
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

    /// A decision's card: the board-2 card.
    pub(super) fn render_decision(
        &self,
        s: &Skeleton,
        id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        let mut options = div().px(px(14.)).pt(px(8.)).flex().flex_col().gap(px(5.));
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
                    .gap(px(10.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .rounded(px(9.))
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
                        .rounded(px(12.))
                        .font_family(m.font_ui.clone())
                        .text_size(m.text_md)
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.))
                                .px(px(14.))
                                .pt(px(12.))
                                .child(
                                    div()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(6.))
                                        .bg(p.sand.hsla())
                                        .text_color(p.panel.hsla())
                                        .text_size(m.text_label)
                                        .font_weight(FontWeight::BOLD)
                                        .child("DECISION"),
                                )
                                .child(
                                    // What the element is for, in the
                                    // tooltip: the card stays short (#871).
                                    div()
                                        .id("skeleton-decision-place")
                                        .test_support()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(p.text_muted.hsla())
                                        .child(format!(
                                            "{agent} · skeleton r{} · {place}",
                                            s.revision
                                        ))
                                        .when_some(context, |d, role| {
                                            d.tooltip(move |_, cx| {
                                                coqo_ui::widgets::tooltip(role.clone(), cx)
                                            })
                                        }),
                                )
                                .child(div().flex_1())
                                .child(
                                    div()
                                        .id("skeleton-decision-needed")
                                        .test_support()
                                        .text_size(px(12.))
                                        .text_color(p.text_subtle.hsla())
                                        .child("Needed to approve"),
                                )
                                .child(self.card_close(cx)),
                        )
                        .child(
                            div()
                                .px(px(14.))
                                .pt(px(8.))
                                .child(
                                    div()
                                        .id("skeleton-decision-question")
                                        .test_support()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .line_height(px(20.))
                                        .child(d.question.clone()),
                                ),
                        )
                        .when(!d.options.is_empty(), |d| d.child(options))
                        .child(
                            div()
                                .px(px(14.))
                                .pt(px(10.))
                                .pb(px(12.))
                                .flex()
                                .flex_col()
                                .gap(px(8.))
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
                                        .gap(px(12.))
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
                                        })
                                        .child(link("skeleton-open-chat", "Open in chat").on_click(
                                            move |_, window, cx| {
                                                window.dispatch_action(
                                                    Box::new(OpenSkeletonChat {
                                                        session: session.clone(),
                                                    }),
                                                    cx,
                                                )
                                            },
                                        )),
                                )
                                // The field and Done on one row: the field
                                // grows as the user writes (#871).
                                .child(
                                    div()
                                        .flex()
                                        .items_end()
                                        .gap(px(8.))
                                        .children(self.own_words.clone().map(|input| {
                                            div()
                                                .id("skeleton-own-words")
                                                .test_support()
                                                .flex_1()
                                                .min_w_0()
                                                .px(px(8.))
                                                .flex()
                                                .items_center()
                                                .h(px(26.))
                                                .rounded(px(8.))
                                                .bg(p.ground.hsla())
                                                .border_1()
                                                .border_color(p.border.hsla())
                                                .child(input)
                                        }))
                                        .when(self.own_words.is_none(), |row| {
                                            row.child(div().flex_1())
                                        })
                                        .child(
                                            raised(div(), cx)
                                                .id("skeleton-decision-done")
                                                .test_support()
                                                .flex_none()
                                                .px(px(16.))
                                                .flex()
                                                .items_center()
                                                .h(px(28.))
                                                .rounded(px(9.))
                                                .text_size(px(12.5))
                                                .cursor_pointer()
                                                .tooltip(move |_, cx| {
                                                    coqo_ui::widgets::tooltip(
                                                        format!("Your answer goes to {agent} with the review"),
                                                        cx,
                                                    )
                                                })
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
