// SPDX-License-Identifier: Apache-2.0

//! The review's header row, banners and footer (board `SkelMap-Map`).

use coqo_protocol::methods::skeletons::{GraphRole, MapBox, Skeleton, SkeletonState};
use coqo_protocol::methods::symbols::LinksFrom;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
    },
    widgets::{
        ButtonKind, FluentBuilder as _, Icon, TestSupportExt as _, button, button_frame,
        button_frame_enabled, field_frame_multiline, icon,
    },
};

use super::{Busy, LARGE_BOXES, LARGE_STEPS, SkeletonReview, agent_name};
use crate::skeleton::count;

/// What the agent is asked when the user suggests a split.
pub const SPLIT_NOTE: &str = "This skeleton is too large to review well. Please split it into smaller skeletons, each one reviewable on its own, and propose the first.";

/// The header's counts: "4 in the change · 3 new · 3 callers · 4 called".
pub fn counts(s: &Skeleton) -> String {
    let new = s
        .boxes
        .iter()
        .filter(|b| b.change == coqo_protocol::methods::skeletons::BoxChange::Add)
        .count();
    let (callers, called) = s.shown_graph().map_or((0, 0), |g| {
        let callers = g
            .nodes
            .iter()
            .filter(|n| n.role == GraphRole::Caller)
            .count();
        (callers, g.nodes.len() - callers)
    });
    format!(
        "{} in the change · {new} new · {} · {called} called",
        s.boxes.len(),
        count(callers, "caller", "callers"),
    )
}

/// "A large skeleton: 14 boxes · 96 steps" above the split threshold.
pub fn size_text(s: &Skeleton) -> Option<String> {
    let steps: usize = s.boxes.iter().map(MapBox::step_count).sum();
    (s.boxes.len() > LARGE_BOXES || steps > LARGE_STEPS).then(|| {
        format!(
            "A large skeleton: {} · {}",
            count(s.boxes.len(), "box", "boxes"),
            count(steps, "step", "steps")
        )
    })
}

impl SkeletonReview {
    pub(super) fn render_header(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let agent = agent_name(s);
        let questions = self.render_questions_count(cx);
        let drift = self.render_drift_chip(cx);
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let plan = (s.session_mode.as_deref() == Some("plan") && s.state.is_open()).then(|| {
            let who = match agent {
                "Claude" => "Claude Code",
                "Codex" => "Codex",
                _ => "The agent",
            };
            div()
                .id("skeleton-plan-mode")
                .test_support()
                .flex_none()
                .px(px(8.))
                .py(px(2.))
                .rounded(px(7.))
                .bg(p.surface.hsla())
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .child(format!("{who} in plan mode · read-only"))
        });
        // Where the computed links came from, per language (#1264).
        let source = s.shown_graph().filter(|g| !g.sources.is_empty()).map(|g| {
            let server = g
                .sources
                .iter()
                .any(|l| l.used == LinksFrom::IndexAndServer);
            let mut tip = crate::git::change_map_tab::sources_line(&g.sources).unwrap_or_default();
            if g.truncated {
                tip.push_str(" · the caller search ran out of time: callers may be missing");
            }
            div()
                .id("skeleton-source")
                .test_support()
                .flex_none()
                .px(px(7.))
                .py(px(1.))
                .rounded(px(7.))
                .border_1()
                .border_color(p.border.hsla())
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                .child(if server {
                    "index + language server"
                } else {
                    "index"
                })
        });
        div()
            .id("skeleton-header")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.))
            .h(px(40.))
            .px(px(14.))
            .border_b_1()
            .border_color(p.border.hsla())
            .whitespace_nowrap()
            .overflow_hidden()
            .child(
                div()
                    .id("skeleton-title")
                    .test_support()
                    .flex_none()
                    .max_w(px(360.))
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .tooltip({
                        let tip = format!("Skeleton review · {}", s.title);
                        move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx)
                    })
                    .child(s.title.clone()),
            )
            .child(
                div()
                    .id("skeleton-revision")
                    .test_support()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(p.text_muted.hsla())
                    .child(format!("skeleton r{}", s.revision)),
            )
            .child(
                div()
                    .id("skeleton-counts")
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(p.text_muted.hsla())
                    .child(counts(s)),
            )
            .child(div().flex_1())
            .children(drift)
            .children(source)
            .children(questions)
            .children(plan)
            .into_any_element()
    }

    pub(super) fn render_banners(&self, s: &Skeleton, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = cx.tokens().palette.clone();
        let agent = agent_name(s);
        let open = s.state == SkeletonState::Proposed;
        let mut out = Vec::new();
        let banner = |id: &'static str, color: coqo_ui::Rgb| {
            div()
                .id(id)
                .test_support()
                .mx(px(12.))
                .mt(px(8.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(12.))
                .bg(color.alpha(0.08))
                .border_1()
                .border_color(color.alpha(0.3))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(10.))
                .text_size(px(12.5))
        };
        let lines = |head: String, body: String, color: Hsla, muted: Hsla| {
            div()
                .flex_1()
                .min_w(px(240.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(head),
                )
                .child(div().text_color(muted).child(body))
        };
        if s.boxes.is_empty() {
            out.push(
                banner("skeleton-older", p.sand)
                    .child(icon(Icon::CircleAlert, px(14.), p.sand.hsla()))
                    .child(lines(
                        "Proposed by an older Coqo".to_owned(),
                        format!(
                            "It has no map, so it can't be approved. Send it back, and {agent} proposes it again as a map."
                        ),
                        p.sand.hsla(),
                        p.text_muted.hsla(),
                    ))
                    .into_any_element(),
            );
        }
        if let Some(headline) = size_text(s).filter(|_| open) {
            out.push(
                banner("skeleton-size", p.sand)
                    .child(icon(Icon::CircleAlert, px(14.), p.sand.hsla()))
                    .child(lines(
                        headline,
                        "Smaller skeletons are easier to review well. You can still approve this one."
                            .to_owned(),
                        p.sand.hsla(),
                        p.text_muted.hsla(),
                    ))
                    .child(
                        button("skeleton-suggest-split", "Suggest a split", ButtonKind::Raised, cx)
                            .test_support()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.start_send_back(SPLIT_NOTE, window, cx)
                            })),
                    )
                    .into_any_element(),
            );
        }
        out.extend(self.render_graph_notice(cx));
        if let Some(notice) = &self.notice {
            out.push(
                banner("skeleton-notice", p.rose)
                    .text_color(p.rose.hsla())
                    .child(SharedString::from(notice.clone()))
                    .into_any_element(),
            );
        }
        out
    }

    /// The closed revision's state line.
    fn state_text(&self, s: &Skeleton) -> Option<String> {
        let agent = agent_name(s);
        Some(match s.state {
            SkeletonState::Proposed => return None,
            SkeletonState::Approved => {
                format!("Approved. Nothing was written: {agent} writes the code from it.")
            }
            SkeletonState::ChangesRequested => {
                format!("Sent back. {agent} is revising it; the next revision opens here.")
            }
            SkeletonState::Superseded => "A newer revision replaced this one.".to_owned(),
            SkeletonState::Abandoned => "This skeleton was abandoned.".to_owned(),
        })
    }

    pub(super) fn render_footer(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let agent = agent_name(s);
        let open = s.state == SkeletonState::Proposed;
        let blocked = self.approve_blocked();
        let mut footer = div()
            .id("skeleton-footer")
            .test_support()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(14.))
            .py(px(9.))
            .border_t_1()
            .border_color(p.border.hsla());
        if let Some(note) = self.note.clone().filter(|_| open) {
            let sending = self.busy == Some(Busy::SendingBack);
            footer = footer.child(
                div()
                    .id("skeleton-send-back-form")
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.text_muted.hsla())
                            .child(format!(
                                "Send r{} back to {agent} with your answers.",
                                s.revision
                            )),
                    )
                    .child(field_frame_multiline(cx).child(note))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(div().flex_1())
                            .child(
                                button_frame(ButtonKind::Quiet, false, cx)
                                    .id("skeleton-send-back-cancel")
                                    .test_support()
                                    .child("Cancel")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_send_back(cx)),
                                    ),
                            )
                            .child(
                                button(
                                    "skeleton-send-back-confirm",
                                    if sending { "Sending…" } else { "Send back" },
                                    ButtonKind::Raised,
                                    cx,
                                )
                                .test_support()
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.send_back(window, cx)),
                                ),
                            ),
                    ),
            );
        }
        let state = self.state_text(s);
        let left: SharedString = state
            .clone()
            .unwrap_or_else(|| "No code is written until you approve.".to_owned())
            .into();
        let to_send = super::feedback::reason(s, blocked.as_deref());
        let reason = open.then(|| {
            let (text, color, glyph): (String, Hsla, Icon) = match (&blocked, to_send) {
                (Some(_), Some(why)) => (why, p.sand.hsla(), Icon::Lock),
                (None, Some(why)) => (why, p.sand.hsla(), Icon::MessageCircle),
                (Some(why), None) => (why.clone(), p.sand.hsla(), Icon::Lock),
                (None, None) => (
                    "Every decision answered".to_owned(),
                    p.sage.hsla(),
                    Icon::Check,
                ),
            };
            div()
                .id("skeleton-reason")
                .test_support()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.5))
                .text_color(color)
                .child(icon(glyph, px(13.), color))
                .child(text)
        });
        let notes = super::feedback::pending(s);
        let approve_tip: SharedString = match &blocked {
            Some(why) => format!("Approve once every decision is answered: {why}").into(),
            None if notes > 0 => format!(
                "Your {} go with the approval: the edits and removals are applied, and {agent} follows the comments. Nothing is written now.",
                crate::skeleton::count(notes, "change", "changes")
            )
            .into(),
            None => format!(
                "Approving records this map as the contract for the build and lets {agent} write the code. Nothing is written now."
            )
            .into(),
        };
        let send_tip: SharedString = format!(
            "Sending back gives {agent} your answers and notes, and {agent} proposes r{}.",
            s.revision + 1
        )
        .into();
        footer
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .id("skeleton-state")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(p.text_muted.hsla())
                            .tooltip({
                                let tip = left.clone();
                                move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx)
                            })
                            .child(left),
                    )
                    .children(reason)
                    .when(open && self.note.is_none(), |d| {
                        d.child(
                            button(
                                "skeleton-send-back",
                                super::feedback::send_label(s),
                                ButtonKind::Raised,
                                cx,
                            )
                            .test_support()
                            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(send_tip.clone(), cx))
                            .on_click(cx.listener(
                                |this, _, window, cx| this.start_send_back("", window, cx),
                            )),
                        )
                    })
                    .when(open, |d| {
                        d.child(
                            button_frame_enabled(ButtonKind::Primary, false, blocked.is_none(), cx)
                                .id("skeleton-approve")
                                .test_support()
                                .tooltip(move |_, cx| {
                                    coqo_ui::widgets::tooltip(approve_tip.clone(), cx)
                                })
                                .child(if self.busy == Some(Busy::Approving) {
                                    "Approving…".to_owned()
                                } else {
                                    super::feedback::approve_label(s)
                                })
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.approve(window, cx)),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }
}
