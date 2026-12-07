// SPDX-License-Identifier: Apache-2.0

//! Skeletons in the chat (#420, PLAN §7.11, design board 9).
//!
//! When the agent proposes a skeleton (`propose_skeleton`), the transcript
//! gets a `skeleton` update and the chat shows a card, "Skeleton proposed:
//! <title> · n elements", with the revision and where it stands. While it
//! is under review the card counts "n of m decisions · n of k seen" and has
//! a **Review** button that opens the review tab; an approved revision reads
//! "rN · Approved" with an "Open rN" link (approval writes no files, ADR
//! 0051). Each revision is a card of its own, so r2 sits under
//! r1's card, which then reads Superseded.
//!
//! The counts move while the user reviews, without a transcript update, so
//! the card reads the workspace's skeleton store and falls back to what the
//! transcript recorded.

use coqo_protocol::methods::{
    skeletons::{SkeletonState, SkeletonSummary},
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
        div, prelude::FluentBuilder as _, px,
    },
    widgets::{Icon, TestSupportExt as _, icon, primary, section_label},
};

use super::ChatTab;
use crate::{skeleton::OpenSkeletonReview, skeleton_status::skeletons_for};

/// The card's headline.
pub(crate) fn headline(s: &SkeletonSummary) -> String {
    let n = s.elements();
    let elements = if n == 1 {
        "1 element".to_owned()
    } else {
        format!("{n} elements")
    };
    format!("Skeleton proposed: {} · {elements}", s.title)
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

/// "3 of 4 decisions · 5 of 7 seen" (a skeleton without decisions leaves
/// the first part out).
pub(crate) fn progress_label(s: &SkeletonSummary) -> String {
    let seen = format!("{} of {} seen", s.seen, s.elements());
    if s.decisions == 0 {
        seen
    } else {
        format!("{} of {} decisions · {seen}", s.answered, s.decisions)
    }
}

/// "1 file written", "5 files written".
pub(crate) fn written_label(n: u32) -> String {
    if n == 1 {
        "1 file written".to_owned()
    } else {
        format!("{n} files written")
    }
}

/// The card's second line: the revision, its state, and what is left of
/// the review (or what the approval wrote).
pub(crate) fn detail_label(s: &SkeletonSummary) -> String {
    let head = format!("r{} · {}", s.revision, state_label(s.state));
    match s.state {
        SkeletonState::Proposed => format!("{head} · {}", progress_label(s)),
        SkeletonState::Approved => format!("{head} · {}", written_label(s.written)),
        _ => head,
    }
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
    /// session's newest skeleton revision, opening its review.
    pub(super) fn render_skeleton_area(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let latest = self
            .transcript()
            .entries
            .iter()
            .rev()
            .find_map(|e| match e {
                super::Entry::Skeleton(s) => Some(self.current_skeleton(s, cx)),
                _ => None,
            });
        let mut card = div()
            .id("chat-skeleton-area")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .rounded(px(14.))
            .bg(p.panel_raised.hsla())
            .text_size(m.text_sm)
            .child(section_label("Skeleton", cx));
        let Some(s) = latest else {
            return card
                .child(
                    div()
                        .px_2()
                        .text_color(p.text_subtle.hsla())
                        .child("None yet: the agent proposes one before a big change"),
                )
                .into_any_element();
        };
        let action = OpenSkeletonReview { id: s.id.0.clone() };
        let focus = self.focus.clone();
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
        card.into_any_element()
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
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(12.))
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
                    primary(div(), cx)
                        .id(("chat-skeleton-review", ix))
                        .test_support()
                        .flex_none()
                        .px(px(14.))
                        .py(px(6.))
                        .rounded(px(10.))
                        .cursor_pointer()
                        .text_size(px(12.5))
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
