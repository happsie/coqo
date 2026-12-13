// SPDX-License-Identifier: Apache-2.0

//! Skeletons in the chat (#420, PLAN §7.11, design board 9).
//!
//! When the agent proposes a skeleton (`propose_skeleton`), the transcript
//! gets a `skeleton` update and the chat shows a card, "Skeleton proposed:
//! <title> · n boxes", with the revision and where it stands. While it
//! is under review the card counts "n of m decisions" and has
//! a **Review** button that opens the review tab; an approved revision reads
//! "rN · Approved" with an "Open rN" link (approval writes no files, ADR
//! 0051). Each revision is a card of its own, so r2 sits under
//! r1's card, which then reads Superseded.
//!
//! The counts move while the user reviews, without a transcript update, so
//! the card reads the workspace's skeleton store and falls back to what the
//! transcript recorded.

use coqo_protocol::methods::{
    skeletons::{DriftCounts, SkeletonState, SkeletonSummary},
    walkthroughs::WalkthroughSummary,
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
        div, prelude::FluentBuilder as _, px,
    },
    widgets::{ButtonKind, Icon, TestSupportExt as _, button_frame, icon, section_label},
};

use super::ChatTab;
use crate::{
    skeleton::{OpenSkeletonReview, drift},
    skeleton_status::skeletons_for,
};

/// The card's headline.
pub(crate) fn headline(s: &SkeletonSummary) -> String {
    let n = s.boxes;
    let boxes = if n == 1 {
        "1 box".to_owned()
    } else {
        format!("{n} boxes")
    };
    format!("Skeleton proposed: {} · {boxes}", s.title)
}

/// Where the revision stands, as the card names it.
pub(crate) fn state_label(state: SkeletonState) -> &'static str {
    match state {
        SkeletonState::Proposed => "Proposed",
        SkeletonState::ChangesRequested => "Changes requested",
        SkeletonState::Approved => "Approved",
        SkeletonState::Superseded => "Superseded",
        SkeletonState::Abandoned => "Abandoned",
    }
}

/// "3 of 4 decisions", or "n steps" for a skeleton without decisions.
pub(crate) fn progress_label(s: &SkeletonSummary) -> String {
    if s.decisions == 0 {
        if s.steps == 1 {
            "1 step".to_owned()
        } else {
            format!("{} steps", s.steps)
        }
    } else {
        format!("{} of {} decisions", s.answered, s.decisions)
    }
}

/// The card's second line: the revision, its state, and what is left of
/// the review.
pub(crate) fn detail_label(s: &SkeletonSummary) -> String {
    let head = format!("r{} · {}", s.revision, state_label(s.state));
    match s.state {
        SkeletonState::Proposed => format!("{head} · {}", progress_label(s)),
        _ => head,
    }
}

/// The session's stages after an approval: Skeleton → Build → Walkthrough
/// (#1274). The build is done, and the walkthrough there, once the session
/// published a walkthrough that was compared with this revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stages {
    /// The walkthrough's drift in numbers, once there is one.
    pub drift: Option<DriftCounts>,
}

impl Stages {
    /// The stage line's words: "Approved r2 · 12 min ago · 2 drifts".
    pub(crate) fn line(&self, s: &SkeletonSummary, now_label: &str) -> String {
        let mut out = format!("Approved r{}", s.revision);
        if !now_label.is_empty() {
            out.push_str(&format!(" · {now_label}"));
        }
        match &self.drift {
            Some(c) => out.push_str(&format!(" · {}", drift::stage_label(c))),
            None => out.push_str(" · building"),
        }
        out
    }
}

/// Where an approved revision `s` stands, from the session's walkthroughs
/// (newest last).
pub(crate) fn stages(s: &SkeletonSummary, walkthroughs: &[WalkthroughSummary]) -> Option<Stages> {
    if s.state != SkeletonState::Approved {
        return None;
    }
    let drift = walkthroughs
        .iter()
        .rev()
        .filter_map(|w| w.drift.as_ref())
        .find(|d| d.skeleton == s.id && d.revision == s.revision)
        .cloned();
    Some(Stages { drift })
}

impl ChatTab {
    /// Follow the skeletons of the session's workspace, so the cards stay
    /// current.
    pub(super) fn follow_skeletons(&mut self, cx: &mut Context<Self>) {
        if self.skeletons.is_some() {
            return;
        }
        let Some(workspace) = self.info.as_ref().and_then(|i| i.workspace.clone()) else {
            return;
        };
        let Some(store) = skeletons_for(&WorkspaceId(workspace), cx) else {
            return;
        };
        self._subscriptions
            .push(cx.observe(&store, |_, _, cx| cx.notify()));
        self.skeletons = Some(store);
    }

    /// Revision `recorded` as it stands now: the store's, else the
    /// transcript's.
    fn current_skeleton(&self, recorded: &SkeletonSummary, cx: &App) -> SkeletonSummary {
        self.skeletons
            .as_ref()
            .and_then(|store| store.read(cx).get(&recorded.id, recorded.revision))
            .cloned()
            .unwrap_or_else(|| recorded.clone())
    }

    /// The session panel's "Skeleton" area, like the Walkthroughs one: the
    /// session's newest skeleton revision, opening its review; none until
    /// the agent proposes one.
    pub(super) fn render_skeleton_area(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let s = self
            .transcript()
            .entries
            .iter()
            .rev()
            .find_map(|e| match e {
                super::Entry::Skeleton(s) => Some(self.current_skeleton(s, cx)),
                _ => None,
            })?;
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut card = div()
            .id("chat-skeleton-area")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(p.panel_raised.hsla())
            .text_size(m.text_sm)
            .child(section_label("Skeleton", cx));
        let action = OpenSkeletonReview { id: s.id.0.clone() };
        let focus = self.focus.clone();
        let stage = stages(&s, &self.transcript().walkthroughs).map(|st| {
            let when = s.resolved_at.map(crate::questions::ago).unwrap_or_default();
            let text = st.line(&s, &when);
            let built = st.drift.is_some();
            let flagged = st
                .drift
                .as_ref()
                .is_some_and(|c| c.differs > 0 || c.cant_confirm > 0 || c.uncovered > 0);
            let pill = |id: &'static str, label: &'static str, done: bool| {
                div()
                    .id(id)
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_color(if done {
                        p.sage.hsla()
                    } else {
                        p.text_subtle.hsla()
                    })
                    .child(icon(
                        if done { Icon::Check } else { Icon::Circle },
                        px(11.),
                        if done {
                            p.sage.hsla()
                        } else {
                            p.text_subtle.hsla()
                        },
                    ))
                    .child(label)
            };
            let arrow = || div().text_color(p.text_subtle.hsla()).child("→");
            div()
                .id("chat-skeleton-stages")
                .test_support()
                .flex()
                .flex_col()
                .gap(px(3.))
                .pl(px(29.))
                .text_size(m.text_label)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(pill("chat-skeleton-stage-skeleton", "Skeleton", true))
                        .child(arrow())
                        .child(pill("chat-skeleton-stage-build", "Build", built))
                        .child(arrow())
                        .child(pill(
                            "chat-skeleton-stage-walkthrough",
                            "Walkthrough",
                            built,
                        )),
                )
                .child(
                    div()
                        .id("chat-skeleton-stage-line")
                        .test_support()
                        .truncate()
                        .text_color(if flagged {
                            p.sand.hsla()
                        } else {
                            p.text_subtle.hsla()
                        })
                        .child(SharedString::from(text)),
                )
        });
        card = card.child(
            div()
                .id("chat-skeleton-area-row")
                .test_support()
                .flex()
                .items_start()
                .gap(px(8.))
                .px_2()
                .cursor_pointer()
                .text_color(p.text.hsla())
                .child(div().flex_none().pt(px(2.)).child(icon(
                    Icon::ListTree,
                    px(13.),
                    p.blue.hsla(),
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(div().truncate().child(SharedString::from(s.title.clone())))
                        .child(
                            div()
                                .text_size(m.text_label)
                                .text_color(p.text_subtle.hsla())
                                .child(SharedString::from(detail_label(&s))),
                        ),
                )
                .on_click(move |_, window, cx| {
                    window.focus(&focus, cx);
                    window.dispatch_action(Box::new(action.clone()), cx);
                }),
        );
        Some(card.children(stage).into_any_element())
    }

    /// What each skeleton card says: its entry, headline and second line
    /// (tests).
    #[cfg(test)]
    pub fn skeleton_cards(&self, cx: &App) -> Vec<(usize, String, String)> {
        self.transcript()
            .entries
            .iter()
            .enumerate()
            .filter_map(|(ix, e)| match e {
                super::Entry::Skeleton(s) => {
                    let s = self.current_skeleton(s, cx);
                    Some((ix, headline(&s), detail_label(&s)))
                }
                _ => None,
            })
            .collect()
    }

    /// The card of a skeleton revision.
    pub(super) fn render_skeleton_card(
        &self,
        ix: usize,
        recorded: &SkeletonSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let s = self.current_skeleton(recorded, cx);
        let reviewing = s.state == SkeletonState::Proposed;
        let ended = matches!(
            s.state,
            SkeletonState::Superseded | SkeletonState::Abandoned
        );
        let (glyph, tint) = match s.state {
            SkeletonState::Proposed => (Icon::ListTree, p.blue),
            SkeletonState::ChangesRequested => (Icon::Undo, p.sand),
            SkeletonState::Approved => (Icon::Check, p.sage),
            SkeletonState::Superseded | SkeletonState::Abandoned => (Icon::History, p.text_subtle),
        };
        let action = OpenSkeletonReview { id: s.id.0.clone() };
        let focus = self.focus.clone();
        let open = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            window.focus(&focus, cx);
            window.dispatch_action(Box::new(action.clone()), cx);
        };
        let (border, fill) = if reviewing {
            (
                p.panel_raised.mix(p.blue, 0.4),
                p.panel_raised.mix(p.blue, 0.06),
            )
        } else {
            (p.surface, p.panel_raised)
        };
        let title_color = if ended { p.text_muted } else { p.text };
        let revision = s.revision;
        div()
            .id(("chat-skeleton", ix))
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(border.hsla())
            .bg(fill.hsla())
            .text_size(m.text_sm)
            .child(icon(glyph, px(14.), tint.hsla()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .id(("chat-skeleton-title", ix))
                            .test_support()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(title_color.hsla())
                            .child(SharedString::from(headline(&s))),
                    )
                    .child(
                        div()
                            .id(("chat-skeleton-detail", ix))
                            .test_support()
                            .text_size(m.text_label)
                            .text_color(p.text_muted.hsla())
                            .child(SharedString::from(detail_label(&s))),
                    ),
            )
            .when(reviewing, |d| {
                d.child(
                    button_frame(ButtonKind::Primary, false, cx)
                        .id(("chat-skeleton-review", ix))
                        .test_support()
                        .child("Review")
                        .on_click(open.clone()),
                )
            })
            .when(!reviewing && !ended, |d| {
                d.child(
                    div()
                        .id(("chat-skeleton-open", ix))
                        .test_support()
                        .flex_none()
                        .cursor_pointer()
                        .text_size(m.text_label)
                        .text_color(p.blue.hsla())
                        .child(SharedString::from(format!("Open r{revision}")))
                        .on_click(open),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod stage_tests {
    use coqo_protocol::methods::{
        skeletons::{SkeletonState, SkeletonSummary},
        walkthroughs::WalkthroughSummary,
    };
    use coqo_ui::serde_json::{self, json};

    use super::stages;

    fn approved() -> SkeletonSummary {
        serde_json::from_value(json!({
            "id": "partial-refunds-3f2a9c1b", "revision": 2, "workspace": "ws",
            "session": "s-1", "title": "Partial refunds", "state": "approved",
            "boxes": 4, "steps": 16, "decisions": 2, "answered": 2,
            "createdAt": 1, "resolvedAt": 2,
        }))
        .unwrap()
    }

    fn walkthrough(drift: serde_json::Value) -> WalkthroughSummary {
        serde_json::from_value(json!({
            "id": "w-1", "workspace": "ws", "session": "s-1", "title": "Partial refunds",
            "scope": "worktree", "steps": 3, "storage": "local", "createdAt": 3,
            "drift": drift,
        }))
        .unwrap()
    }

    #[test]
    fn the_stage_line_reads_building_until_a_walkthrough_then_its_drift_count() {
        let s = approved();
        let st = stages(&s, &[]).unwrap();
        assert_eq!(
            st.line(&s, "12 min ago"),
            "Approved r2 · 12 min ago · building"
        );
        let w = walkthrough(json!({
            "skeleton": "partial-refunds-3f2a9c1b", "revision": 2,
            "differs": 2, "cantConfirm": 1, "explained": 1, "uncovered": 0,
        }));
        let st = stages(&s, &[w]).unwrap();
        assert_eq!(
            st.line(&s, "12 min ago"),
            "Approved r2 · 12 min ago · 2 drifts · 1 can't confirm"
        );
        // A walkthrough compared with another revision doesn't count.
        let other = walkthrough(json!({ "skeleton": "partial-refunds-3f2a9c1b", "revision": 1 }));
        assert!(stages(&s, &[other]).unwrap().drift.is_none());
        let mut open = approved();
        open.state = SkeletonState::Proposed;
        assert!(stages(&open, &[]).is_none());
    }
}
