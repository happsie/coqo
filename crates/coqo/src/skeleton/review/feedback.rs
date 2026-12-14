// SPDX-License-Identifier: Apache-2.0

//! Feedback in the review (ADR 0064 §5, board `SkelMap-Feedback`):
//! comment, edit or remove on a step, a part, a box or a planned link,
//! stored as it is made (`skeletons/feedback`) and sent with Send back or
//! carried by Approve. And what a revision answers: what is new, changed
//! or gone since the one before (`delta`, the words before on hover), and
//! each note of the one before with its outcome and the agent's line.

use coqo_protocol::methods::skeletons::{
    self as skm, FeedbackAction, FeedbackItem, FeedbackOp, FeedbackParams, MapBox, Response,
    ResponseOutcome, Skeleton, SkeletonState, Target,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, AppContext as _, Context, Focusable as _, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, SharedString, StatefulInteractiveElement as _,
        Styled as _, Window, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    widgets::{
        ButtonKind, ButtonSize, FluentBuilder as _, Icon, TestSupportExt as _, button,
        button_frame, field_frame_multiline, icon, icon_button_sized,
    },
};

use super::{SkeletonReview, agent_name, message, panel};
use crate::daemon::Daemon;
use crate::skeleton::count;

/// What a target is: compared with the delta's targets by kind and id.
fn kind(t: &Target) -> u8 {
    if t.step.is_some() {
        1
    } else if t.part.is_some() {
        2
    } else if t.link.is_some() {
        3
    } else if t.decision.is_some() {
        4
    } else {
        0
    }
}

/// Whether `a` and `b` name the same thing: a step or part by its box and
/// id (their ids are unique within a box only).
pub fn same(a: &Target, b: &Target) -> bool {
    kind(a) == kind(b) && a.key() == b.key()
}

/// The user's items on `t` in this revision, oldest first.
pub fn items_on<'a>(s: &'a Skeleton, t: &Target) -> Vec<&'a FeedbackItem> {
    s.feedback
        .iter()
        .filter(|f| f.revision == s.revision && same(&f.target, t))
        .collect()
}

/// The words the user put in place of `t`'s, if they edited it.
pub fn edited<'a>(s: &'a Skeleton, t: &Target) -> Option<(&'a FeedbackItem, &'a str)> {
    items_on(s, t)
        .into_iter()
        .rev()
        .find_map(|f| match &f.action {
            FeedbackAction::Edit { text } => Some((f, text.as_str())),
            _ => None,
        })
}

/// The user's removal of `t`, if they removed it.
pub fn removed<'a>(s: &'a Skeleton, t: &Target) -> Option<&'a FeedbackItem> {
    items_on(s, t)
        .into_iter()
        .find(|f| matches!(f.action, FeedbackAction::Remove))
}

/// The user's comments on `t`.
pub fn comments<'a>(s: &'a Skeleton, t: &Target) -> Vec<(&'a FeedbackItem, &'a str)> {
    items_on(s, t)
        .into_iter()
        .filter_map(|f| match &f.action {
            FeedbackAction::Comment { text } => Some((f, text.as_str())),
            _ => None,
        })
        .collect()
}

/// How many items wait to be sent.
pub fn pending(s: &Skeleton) -> usize {
    s.pending_feedback().count()
}

/// The footer's reason: "3 changes to send · 1 decision open".
pub fn reason(s: &Skeleton, blocked: Option<&str>) -> Option<String> {
    let n = pending(s);
    let to_send = (n > 0).then(|| format!("{} to send", count(n, "change", "changes")));
    match (to_send, blocked) {
        (Some(a), Some(b)) => Some(format!("{a} · {b}")),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b.to_owned()),
        (None, None) => None,
    }
}

/// "Send back", or "Send back · 3" with items waiting.
pub fn send_label(s: &Skeleton) -> String {
    match pending(s) {
        0 => "Send back".to_owned(),
        n => format!("Send back · {n}"),
    }
}

/// "Approve", or "Approve · 2 notes" with items waiting: they go with the
/// approval (ADR 0064 §6).
pub fn approve_label(s: &Skeleton) -> String {
    match pending(s) {
        0 => "Approve".to_owned(),
        n => format!("Approve · {}", count(n, "note", "notes")),
    }
}

/// What a revision says about a target against the one before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revised {
    Added,
    Changed,
}

pub fn revised(s: &Skeleton, t: &Target) -> Option<Revised> {
    let d = s.delta.as_ref()?;
    if d.added.iter().any(|x| same(x, t)) {
        Some(Revised::Added)
    } else if d.changed.iter().any(|x| same(x, t)) {
        Some(Revised::Changed)
    } else {
        None
    }
}

/// `t`'s words in revision `s`: a step's text, a part's title and
/// summary, a box's note, a link's ends, a decision's question.
pub fn words(s: &Skeleton, t: &Target) -> Option<String> {
    if let Some(l) = &t.link {
        let l = s.links.iter().find(|x| &x.id == l)?;
        return Some(format!(
            "{} → {}",
            panel::end_name(s, &l.from),
            panel::end_name(s, &l.to)
        ));
    }
    if let Some(d) = &t.decision {
        return s
            .decisions
            .iter()
            .find(|x| &x.id == d)
            .map(|d| d.question.clone());
    }
    let b = s.map_box(t.box_id.as_deref()?)?;
    if let Some(step) = &t.step {
        return b
            .body
            .all_steps()
            .into_iter()
            .find(|x| &x.1.step.id == step)
            .map(|x| x.1.step.text.clone());
    }
    if let Some(part) = &t.part {
        return b
            .body
            .parts()
            .iter()
            .find(|p| &p.id == part)
            .map(|p| format!("{}\n{}", p.title, p.summary));
    }
    match t.field {
        Some(skm::BoxField::Signature) => panel::signature(b),
        _ => Some(if b.note.is_empty() {
            b.qualified()
        } else {
            b.note.clone()
        }),
    }
}

/// What the revision before had in box `b` that is gone now, with its
/// words then.
pub fn removed_from(s: &Skeleton, prev: &Skeleton, b: &str) -> Vec<(Target, String)> {
    let Some(d) = &s.delta else { return Vec::new() };
    d.removed
        .iter()
        .filter(|t| t.box_id.as_deref() == Some(b) && kind(t) != 0)
        .filter_map(|t| Some((t.clone(), words(prev, t)?)))
        .collect()
}

/// The notes of the revision before, each with the agent's answer.
pub fn answered<'a>(s: &'a Skeleton, prev: &'a Skeleton) -> Vec<(&'a FeedbackItem, &'a Response)> {
    prev.feedback
        .iter()
        .filter(|f| f.revision == prev.revision)
        .filter_map(|f| Some((f, s.responses.iter().find(|r| r.feedback == f.id)?)))
        .collect()
}

/// What an item says, in one line.
pub fn said(f: &FeedbackItem) -> String {
    match &f.action {
        FeedbackAction::Comment { text } => text.clone(),
        FeedbackAction::Edit { text } => format!("Rewrite: {text}"),
        FeedbackAction::Remove => "Remove it".to_owned(),
    }
}

/// "step 6.2", "part 2", "the box", "the link", "the decision".
pub fn place(s: &Skeleton, t: &Target) -> String {
    let b = t.box_id.as_deref().and_then(|b| s.map_box(b));
    if let (Some(b), Some(step)) = (b, &t.step) {
        let n = panel::listed(b)
            .into_iter()
            .find(|l| &l.step.id == step)
            .map(|l| l.number);
        return format!("step {}", n.unwrap_or_else(|| step.clone()));
    }
    if let (Some(b), Some(part)) = (b, &t.part) {
        let n = b.body.parts().iter().position(|p| &p.id == part);
        return format!("part {}", n.map_or(part.clone(), |n| (n + 1).to_string()));
    }
    if t.link.is_some() {
        return "the link".to_owned();
    }
    if t.decision.is_some() {
        return "the decision".to_owned();
    }
    match (b, t.field) {
        (_, Some(skm::BoxField::Signature)) => "the signature".to_owned(),
        (Some(b), _) => b.qualified(),
        _ => "the box".to_owned(),
    }
}

/// A comment or edit being written.
#[derive(Clone, Debug)]
pub struct Compose {
    pub target: Target,
    pub edit: bool,
    /// A question for the agent on the step (#1277), not feedback.
    pub ask: bool,
}

impl SkeletonReview {
    fn can_give_feedback(&self) -> bool {
        self.skeleton
            .as_ref()
            .is_some_and(|s| s.state == SkeletonState::Proposed && !s.boxes.is_empty())
    }

    /// Show the actions for `t` (it is hovered), or none.
    pub fn set_actions_on(&mut self, t: Option<Target>, cx: &mut Context<Self>) {
        if self.actions_on.as_ref().map(|x| (kind(x), x.key()))
            != t.as_ref().map(|x| (kind(x), x.key()))
        {
            self.actions_on = t;
            cx.notify();
        }
    }

    /// Open the field for a comment on `t`, or for new words in its place.
    pub fn start_compose(
        &mut self,
        t: Target,
        edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        let place = place(&s, &t);
        let start = if edit {
            edited(&s, &t)
                .map(|(_, w)| w.to_owned())
                .or_else(|| words(&s, &t))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let placeholder = if edit {
            format!("New words for {place}")
        } else {
            format!("Say what should change in {place}")
        };
        let input = cx.new(|cx| {
            let mut input = PromptInput::new(placeholder, 1, 8, window, cx);
            input.set_text(start, window, cx);
            input
        });
        let sub = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            PromptInputEvent::Submit => this.save_compose(window, cx),
            PromptInputEvent::Cancel => this.cancel_compose(cx),
            _ => {}
        });
        self._subscriptions.push(sub);
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.composing = Some(Compose {
            target: t,
            edit,
            ask: false,
        });
        self.composer = Some(input);
        cx.notify();
    }

    pub fn cancel_compose(&mut self, cx: &mut Context<Self>) {
        self.composing = None;
        self.composer = None;
        cx.notify();
    }

    /// Store what was written: a comment is added; an edit replaces the
    /// user's earlier edit of the same target, if there is one.
    pub fn save_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(c), Some(input), Some(s)) = (
            self.composing.clone(),
            self.composer.clone(),
            self.skeleton.clone(),
        ) else {
            return;
        };
        let text = input.read(cx).text(cx).trim().to_owned();
        self.cancel_compose(cx);
        if text.is_empty() {
            return;
        }
        if c.ask {
            self.send_ask(c.target, text, cx);
            return;
        }
        if c.edit {
            if words(&s, &c.target).as_deref() == Some(text.as_str()) {
                return;
            }
            let action = FeedbackAction::Edit { text };
            match edited(&s, &c.target) {
                Some((f, _)) => self.send_feedback(
                    FeedbackOp::Update,
                    Some(f.id.clone()),
                    None,
                    Some(action),
                    window,
                    cx,
                ),
                None => self.send_feedback(
                    FeedbackOp::Add,
                    None,
                    Some(c.target),
                    Some(action),
                    window,
                    cx,
                ),
            }
        } else {
            self.send_feedback(
                FeedbackOp::Add,
                None,
                Some(c.target),
                Some(FeedbackAction::Comment { text }),
                window,
                cx,
            );
        }
    }

    /// Remove `t`, or take its removal back.
    pub fn toggle_remove(&mut self, t: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.skeleton.clone() else {
            return;
        };
        match removed(&s, &t) {
            Some(f) => self.discard(f.id.clone(), window, cx),
            None => self.send_feedback(
                FeedbackOp::Add,
                None,
                Some(t),
                Some(FeedbackAction::Remove),
                window,
                cx,
            ),
        }
    }

    pub fn discard(&mut self, item: String, window: &mut Window, cx: &mut Context<Self>) {
        self.send_feedback(FeedbackOp::Discard, Some(item), None, None, window, cx);
    }

    fn send_feedback(
        &mut self,
        op: FeedbackOp,
        item: Option<String>,
        target: Option<Target>,
        action: Option<FeedbackAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(s), Some(daemon)) = (self.skeleton.as_ref(), Daemon::global(cx)) else {
            return;
        };
        let call = daemon.read(cx).request::<skm::Feedback>(FeedbackParams {
            id: s.id.clone(),
            revision: s.revision,
            op,
            item,
            target,
            action,
        });
        self.notice = None;
        self._feedback
            .push(cx.spawn_in(window, async move |this, cx| {
                let result = call.await;
                this.update(cx, |this, cx| {
                    match result {
                        Ok(s) => this.show(s, cx),
                        Err(e) => this.notice = Some(message(e)),
                    }
                    cx.notify();
                })
                .ok();
            }));
        // Finished requests' tasks go; the rest keep running.
        if self._feedback.len() > 16 {
            self._feedback.drain(..8);
        }
    }

    /// The three actions on `t` while it is hovered: comment, edit (when
    /// `editable`), remove (or take the removal back).
    pub(super) fn render_actions(
        &self,
        s: &Skeleton,
        t: &Target,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.can_give_feedback() || !self.actions_on.as_ref().is_some_and(|a| same(a, t)) {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let gone = removed(s, t).is_some();
        let (c, e, r, a) = (t.clone(), t.clone(), t.clone(), t.clone());
        let agent = agent_name(s);
        Some(
            div()
                .id("skeleton-fb-actions")
                .test_support()
                .flex()
                .flex_none()
                .gap(px(2.))
                .px(px(3.))
                .rounded(px(7.))
                .bg(p.surface_selected.hsla())
                .child(
                    icon_button_sized(
                        "skeleton-fb-comment",
                        Icon::MessageCircle,
                        ButtonSize::Compact,
                        cx,
                    )
                    .test_support()
                    .tooltip(|_, cx| coqo_ui::widgets::tooltip("Comment", cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_compose(c.clone(), false, window, cx)
                    })),
                )
                .when(editable && !gone, |d| {
                    d.child(
                        icon_button_sized(
                            "skeleton-fb-edit",
                            Icon::FilePen,
                            ButtonSize::Compact,
                            cx,
                        )
                        .test_support()
                        .tooltip(|_, cx| coqo_ui::widgets::tooltip("Edit the words", cx))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.start_compose(e.clone(), true, window, cx)
                            },
                        )),
                    )
                })
                .child(
                    icon_button_sized(
                        "skeleton-fb-remove",
                        if gone { Icon::Undo } else { Icon::Trash },
                        ButtonSize::Compact,
                        cx,
                    )
                    .test_support()
                    .tooltip(move |_, cx| {
                        coqo_ui::widgets::tooltip(if gone { "Keep it" } else { "Remove" }, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_remove(r.clone(), window, cx)
                    })),
                )
                // A question for the agent, in place (#1277): not feedback.
                .when(t.step.is_some(), |d| {
                    d.child(
                        icon_button_sized("skeleton-ask", Icon::Sparkles, ButtonSize::Compact, cx)
                            .test_support()
                            .tooltip(move |_, cx| {
                                coqo_ui::widgets::tooltip(
                                    format!("Ask {agent} about this step"),
                                    cx,
                                )
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_ask(a.clone(), window, cx)
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    /// The words of `t` as the review shows them: the user's edit in
    /// `blue`, a removal struck through, with the marks after them.
    pub(super) fn render_words(
        &self,
        s: &Skeleton,
        t: &Target,
        own: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let id = t.key();
        // The words are a flex item: without `min_w_0` they keep their
        // one-line width (a text's narrowest size is its unwrapped width in
        // GPUI) and run out of the panel instead of wrapping.
        let mut out = div().flex().flex_wrap().items_center().gap(px(6.));
        if let Some(f) = removed(s, t) {
            out = out
                .child(
                    div()
                        .min_w_0()
                        .line_through()
                        .text_color(p.text_subtle.hsla())
                        .child(own),
                )
                .child(self.mark_chip(
                    format!("skeleton-fb-removed-{id}"),
                    "you removed",
                    p.rose,
                    Some(f.id.clone()),
                    cx,
                ));
        } else if let Some((f, text)) = edited(s, t) {
            let was = own.clone();
            out = out
                .child(
                    div()
                        .id(SharedString::from(format!("skeleton-fb-words-{id}")))
                        .min_w_0()
                        .text_color(p.blue.hsla())
                        .tooltip(move |_, cx| {
                            coqo_ui::widgets::tooltip(format!("Before: {was}"), cx)
                        })
                        .child(text.to_owned()),
                )
                .child(self.mark_chip(
                    format!("skeleton-fb-edited-{id}"),
                    "you edited",
                    p.blue,
                    Some(f.id.clone()),
                    cx,
                ));
        } else {
            out = out.child(
                div()
                    .id(SharedString::from(format!("skeleton-words-{id}")))
                    .test_support()
                    .min_w_0()
                    .child(own),
            );
        }
        out = out.children(self.revision_chip(s, t, cx));
        out.into_any_element()
    }

    /// "you edited" / "you removed", with a discard cross while pending.
    fn mark_chip(
        &self,
        id: String,
        label: &'static str,
        colour: coqo_ui::theme::Rgb,
        item: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let can = self.can_give_feedback();
        div()
            .id(SharedString::from(id.clone()))
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(3.))
            .px(px(6.))
            .py(px(1.))
            .rounded(px(7.))
            .bg(p.surface_selected.hsla())
            .text_size(px(10.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colour.hsla())
            .child(label)
            .when_some(item.filter(|_| can), |d, item| {
                d.child(
                    div()
                        .id(SharedString::from(format!("{id}-discard")))
                        .test_support()
                        .cursor_pointer()
                        .tooltip(|_, cx| coqo_ui::widgets::tooltip("Discard", cx))
                        .child(icon(Icon::X, px(10.), p.text_subtle.hsla()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.discard(item.clone(), window, cx)
                        })),
                )
            })
            .into_any_element()
    }

    /// "new in r2", or "r2" with the words before on hover.
    pub(super) fn revision_chip(
        &self,
        s: &Skeleton,
        t: &Target,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = cx.tokens().palette.clone();
        let r = revised(s, t)?;
        let before = self
            .previous
            .as_ref()
            .filter(|_| r == Revised::Changed)
            .and_then(|prev| words(prev, t));
        let against = s.delta.as_ref().map_or(0, |d| d.against);
        let label = match r {
            Revised::Added => format!("new in r{}", s.revision),
            Revised::Changed => format!("r{}", s.revision),
        };
        let tip = match (r, before) {
            (Revised::Added, _) => format!("New since r{against}"),
            (Revised::Changed, Some(w)) => format!("In r{against}: {w}"),
            (Revised::Changed, None) => format!("Changed since r{against}"),
        };
        Some(
            div()
                .id(SharedString::from(format!("skeleton-rev-{}", t.key())))
                .test_support()
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(7.))
                .bg(p.blue.alpha(0.14))
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.blue.hsla())
                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                .child(label)
                .into_any_element(),
        )
    }

    /// Under `t`: the user's comments ("You · on step 6.2 · not sent
    /// yet"), the field being written, and the answers to the notes of
    /// the revision before.
    pub(super) fn render_under(
        &self,
        s: &Skeleton,
        t: &Target,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = cx.tokens().palette.clone();
        let mut out = Vec::new();
        let at = place(s, t);
        let can = self.can_give_feedback();
        for (f, text) in comments(s, t) {
            let item = f.id.clone();
            let state = match f.state {
                skm::FeedbackState::Pending => "not sent yet",
                skm::FeedbackState::Sent => "sent",
                skm::FeedbackState::Applied => "went with the approval",
            };
            out.push(
                div()
                    .id(SharedString::from(format!("skeleton-fb-card-{}", f.id)))
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .mt(px(4.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(p.surface_selected.hsla())
                    .border_1()
                    .border_color(p.border_strong.hsla())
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
                                    .child("You"),
                            )
                            .child(format!("on {at} · {state}"))
                            .child(div().flex_1())
                            .when(can && f.state == skm::FeedbackState::Pending, |d| {
                                d.child(
                                    icon_button_sized(
                                        SharedString::from(format!("skeleton-fb-discard-{}", f.id)),
                                        Icon::X,
                                        ButtonSize::Compact,
                                        cx,
                                    )
                                    .test_support()
                                    .tooltip(|_, cx| coqo_ui::widgets::tooltip("Discard", cx))
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.discard(item.clone(), window, cx)
                                        },
                                    )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .child(text.to_owned()),
                    )
                    .into_any_element(),
            );
        }
        if let (Some(c), Some(input)) = (&self.composing, &self.composer)
            && same(&c.target, t)
        {
            out.push(
                div()
                    .id("skeleton-fb-composer")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .mt(px(4.))
                    .child(field_frame_multiline(cx).child(input.clone()))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(div().flex_1())
                            .child(
                                button_frame(ButtonKind::Quiet, true, cx)
                                    .id("skeleton-fb-cancel")
                                    .test_support()
                                    .child("Cancel")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_compose(cx)),
                                    ),
                            )
                            .child(
                                button(
                                    "skeleton-fb-save",
                                    if c.ask {
                                        format!("Ask {}", agent_name(s))
                                    } else if c.edit {
                                        "Save the words".to_owned()
                                    } else {
                                        "Add comment".to_owned()
                                    },
                                    ButtonKind::Raised,
                                    cx,
                                )
                                .test_support()
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.save_compose(window, cx)
                                    }),
                                ),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if let Some(prev) = &self.previous {
            for (f, r) in answered(s, prev) {
                if same(&f.target, t) {
                    out.push(self.render_outcome(f, r, false, cx));
                }
            }
        }
        out
    }

    /// One note of the revision before and the agent's answer.
    pub(super) fn render_outcome(
        &self,
        f: &FeedbackItem,
        r: &Response,
        with_place: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let (label, colour) = match r.outcome {
            ResponseOutcome::Done => ("done", p.sage),
            ResponseOutcome::DoneDifferently => ("done differently", p.blue),
            ResponseOutcome::Declined => ("declined", p.sand),
        };
        let agent = self.agent();
        let said = said(f);
        let place = with_place
            .then(|| self.previous.as_ref().map(|prev| place(prev, &f.target)))
            .flatten();
        div()
            .id(SharedString::from(if with_place {
                format!("skeleton-answered-{}", f.id)
            } else {
                format!("skeleton-outcome-{}", f.id)
            }))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(3.))
            .mt(px(4.))
            .px(px(10.))
            .py(px(7.))
            .rounded(px(10.))
            .bg(p.surface.hsla())
            .text_size(px(12.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.text_muted.hsla())
                            .child(match place {
                                Some(at) => format!("You, on {at}: {said}"),
                                None => format!("You: {said}"),
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colour.hsla())
                            .child(label),
                    ),
            )
            .child(div().child(format!("{agent}: {}", r.note)))
            .into_any_element()
    }

    /// What box `b` had in the revision before that is gone now, struck
    /// through.
    pub(super) fn render_removed_since(
        &self,
        s: &Skeleton,
        b: &MapBox,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prev = self.previous.as_ref()?;
        let gone = removed_from(s, prev, &b.id);
        if gone.is_empty() {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let mut list = div()
            .id("skeleton-removed-since")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(panel::caption(
                &format!("Gone since r{}", prev.revision),
                Some(gone.len().to_string()),
                cx,
            ));
        for (t, w) in gone {
            list = list.child(
                div()
                    .id(SharedString::from(format!(
                        "skeleton-rev-removed-{}",
                        t.key()
                    )))
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(13.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .line_through()
                            .text_color(p.text_subtle.hsla())
                            .child(w.lines().next().unwrap_or("").to_owned()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.rose.hsla())
                            .child(format!("removed in r{}", s.revision)),
                    ),
            );
        }
        Some(list.into_any_element())
    }

    /// The side panel's list of the notes of the revision before and
    /// their answers.
    pub(super) fn render_answers(
        &self,
        s: &Skeleton,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let prev = self.previous.as_ref()?;
        let all = answered(s, prev);
        if all.is_empty() {
            return None;
        }
        let done = all
            .iter()
            .filter(|(_, r)| r.outcome != ResponseOutcome::Declined)
            .count();
        let mut list = div()
            .id("skeleton-answers")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(panel::caption(
                &format!("Your notes on r{}", prev.revision),
                Some(format!("{done} of {} done", all.len())),
                cx,
            ));
        for (f, r) in all {
            list = list.child(self.render_outcome(f, r, true, cx));
        }
        Some(list.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::fixture;

    fn item(id: &str, target: Target, action: FeedbackAction) -> FeedbackItem {
        FeedbackItem {
            id: id.into(),
            target,
            action,
            state: skm::FeedbackState::Pending,
            revision: 1,
            created_at: 0,
        }
    }

    #[test]
    fn the_footer_counts_what_waits_to_be_sent() {
        let mut s = fixture::refunds();
        assert_eq!(send_label(&s), "Send back");
        assert_eq!(approve_label(&s), "Approve");
        assert_eq!(reason(&s, None), None);
        s.feedback = vec![
            item(
                "f1",
                Target::of_step("partial", "s5"),
                FeedbackAction::Edit { text: "x".into() },
            ),
            item(
                "f2",
                Target::of_step("partial", "s7"),
                FeedbackAction::Remove,
            ),
            item(
                "f3",
                Target::of_step("partial", "s6b"),
                FeedbackAction::Comment { text: "y".into() },
            ),
        ];
        assert_eq!(send_label(&s), "Send back · 3");
        assert_eq!(approve_label(&s), "Approve · 3 notes");
        assert_eq!(
            reason(&s, Some("1 decision open")).as_deref(),
            Some("3 changes to send · 1 decision open")
        );
    }

    #[test]
    fn an_item_lands_on_its_own_target_only() {
        let mut s = fixture::refunds();
        s.feedback = vec![
            item(
                "f1",
                Target::of_step("partial", "s5"),
                FeedbackAction::Edit {
                    text: "half-up".into(),
                },
            ),
            item(
                "f2",
                Target::of_part("partial", "s5"),
                FeedbackAction::Remove,
            ),
        ];
        let step = Target::of_step("partial", "s5");
        assert_eq!(edited(&s, &step).map(|(_, w)| w), Some("half-up"));
        assert!(
            removed(&s, &step).is_none(),
            "a part with the same id is another target"
        );
        assert_eq!(place(&s, &Target::of_step("partial", "s6b")), "step 6.2");
    }
}
