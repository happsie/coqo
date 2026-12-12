// SPDX-License-Identifier: Apache-2.0

//! The skeleton's layer over the shared diff view (ADR 0054): what makes
//! the review surface of board 4 a skeleton review.
//!
//! - **Markers:** a decision's `◆` (sand while unanswered, sage once
//!   answered) on its line; a click opens its card there, or closes it.
//! - **Slots:** the open decision's card under its line (under the file's
//!   header when it has no line), each pending comment under its last line,
//!   and the comment field.
//! - **Tints:** the `TODO(skeleton):` pseudo-code blocks of the proposed
//!   text, set apart from the real code; the open decision's line; the
//!   lines a pending comment is on.
//! - **"+":** a comment on any lines, while the revision is under review.
//! - **The file list:** a badge for a file the user edited, has decisions
//!   still open, or that the revision changed; the file header's **Edit**.
//!
//! It reads the review live, as the threads overlay reads its store: the
//! review redraws the view whenever it changes.

use std::cell::Cell;

use coqo_protocol::methods::git::FileDiff;
use coqo_ui::{
    ActiveTokens as _,
    diff::{GutterMarker, LineAccent, LineRange, LineRef, LineTint, Side, Slot, SlotTarget},
    gpui::{
        AnyElement, App, ElementId, InteractiveElement as _, IntoElement as _, ParentElement as _,
        StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
    },
    widgets::TestSupportExt as _,
};

use super::SkeletonReview;
use crate::{diff::DiffOverlay, skeleton::model};

const DECISION_MARKER: &str = "skeleton-decision-marker";
const DECISION_SLOT: &str = "skeleton-decision-slot";
const COMMENT_SLOT: &str = "skeleton-comment-slot";
const COMPOSER_SLOT: &str = "skeleton-composer-slot";

/// See the module docs.
pub struct SkeletonOverlay {
    review: WeakEntity<SkeletonReview>,
    /// The revision is under review: lines take comments.
    open: Cell<bool>,
}

impl SkeletonOverlay {
    pub fn new(review: WeakEntity<SkeletonReview>) -> Self {
        Self {
            review,
            open: Cell::new(false),
        }
    }

    pub fn set_open(&self, open: bool) {
        self.open.set(open);
    }
}

/// The new-side lines of `diff` (1-based number, text), in order.
fn new_lines(diff: &FileDiff) -> impl Iterator<Item = (u32, &str)> {
    diff.hunks
        .iter()
        .flat_map(|h| &h.lines)
        .filter_map(|l| Some((l.new_line?, l.text.as_str())))
}

fn line_tint(path: &str, n: u32, color: coqo_ui::gpui::Hsla) -> LineTint {
    LineTint {
        range: LineRange::lines(path.to_owned(), Side::New, n, n),
        color,
        accent: None,
    }
}

impl DiffOverlay for SkeletonOverlay {
    fn markers(&self, path: &str, _: &FileDiff, cx: &App) -> Vec<GutterMarker> {
        let Some(review) = self.review.upgrade() else {
            return Vec::new();
        };
        let review = review.read(cx);
        let Some(s) = review.skeleton() else {
            return Vec::new();
        };
        s.decisions
            .iter()
            .enumerate()
            .filter_map(|(k, d)| {
                let (at, line) = review.decision_place(&d.id)?;
                (at == path).then_some(GutterMarker {
                    id: (DECISION_MARKER, k).into(),
                    at: LineRef::new(at, Side::New, line?),
                    label: "Decision".into(),
                })
            })
            .collect()
    }

    fn render_marker(&self, marker: &GutterMarker, _: &mut Window, cx: &mut App) -> AnyElement {
        let ElementId::NamedInteger(_, k) = &marker.id else {
            return div().into_any_element();
        };
        let k = *k as usize;
        let Some(review) = self.review.upgrade() else {
            return div().into_any_element();
        };
        let r = review.read(cx);
        let Some(d) = r.skeleton().and_then(|s| s.decisions.get(k)) else {
            return div().into_any_element();
        };
        let id = d.id.clone();
        let answered = d.answer.is_some();
        let tip = d.question.trim().to_owned();
        let p = cx.tokens().palette.clone();
        let weak = self.review.clone();
        div()
            .id(marker.id.clone())
            .test_support()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_size(px(10.))
            .text_color(if answered {
                p.sage.hsla()
            } else {
                p.sand.hsla()
            })
            .child(if answered { "✓" } else { "◆" })
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .on_click(move |_, window, cx| {
                weak.update(cx, |r, cx| {
                    if r.shown_decision() == Some(id.as_str()) {
                        r.finish_decision(false, window, cx);
                    } else {
                        r.open_decision(&id, window, cx);
                    }
                })
                .ok();
            })
            .into_any_element()
    }

    fn slots(&self, path: &str, _: &FileDiff, cx: &App) -> Vec<Slot> {
        let Some(review) = self.review.upgrade() else {
            return Vec::new();
        };
        let r = review.read(cx);
        let at = |lines: Option<(u32, u32)>| match lines {
            Some((_, end)) => SlotTarget::Line(LineRef::new(path.to_owned(), Side::New, end)),
            None => SlotTarget::File(path.to_owned().into()),
        };
        let mut out = Vec::new();
        if let Some((place, line)) = r.shown_decision().and_then(|id| r.decision_place(id))
            && place == path
        {
            out.push(Slot {
                id: (DECISION_SLOT, 0usize).into(),
                at: at(line.map(|n| (n, n))),
            });
        }
        for c in r.comments().iter().filter(|c| c.at.path == path) {
            out.push(Slot {
                id: (COMMENT_SLOT, c.id as usize).into(),
                at: at(c.at.lines),
            });
        }
        if let Some(c) = r.composer_at().filter(|c| c.path == path) {
            out.push(Slot {
                id: (COMPOSER_SLOT, 0usize).into(),
                at: at(c.lines),
            });
        }
        out
    }

    fn render_slot(&self, slot: &Slot, _: &mut Window, cx: &mut App) -> AnyElement {
        let ElementId::NamedInteger(name, n) = &slot.id else {
            return div().into_any_element();
        };
        let (name, n) = (name.clone(), *n);
        let content = self
            .review
            .update(cx, |r, cx| {
                let s = r.skeleton.clone()?;
                match name.as_ref() {
                    DECISION_SLOT => {
                        let id = r.open_decision.clone()?;
                        Some(r.render_decision(&s, &id, cx))
                    }
                    COMMENT_SLOT => Some(r.render_comment(n, cx)),
                    COMPOSER_SLOT => Some(r.render_composer(cx)),
                    _ => None,
                }
            })
            .ok()
            .flatten();
        // The diff's annotation row pads 12 px; the card sits 6 px under
        // its line and 8 px over the next (board Next-Skeleton, #1225).
        div()
            .px(px(16.))
            .mt(px(-6.))
            .mb(px(-4.))
            .max_w(px(760.))
            .children(content)
            .into_any_element()
    }

    fn tints(&self, path: &str, diff: &FileDiff, cx: &App) -> Vec<LineTint> {
        let Some(review) = self.review.upgrade() else {
            return Vec::new();
        };
        let r = review.read(cx);
        let p = &cx.tokens().palette;
        let mut out: Vec<LineTint> = model::todo_lines(new_lines(diff))
            .into_iter()
            .map(|n| line_tint(path, n, p.blue.alpha(0.08)))
            .collect();
        for c in r.comments().iter().filter(|c| c.at.path == path) {
            if let Some((a, b)) = c.at.lines {
                out.extend((a..=b).map(|n| line_tint(path, n, p.sand.alpha(0.08))));
            }
        }
        if let Some((place, Some(n))) = r.shown_decision().and_then(|id| r.decision_place(id))
            && place == path
        {
            out.push(LineTint {
                range: LineRange::lines(path.to_owned(), Side::New, n, n),
                color: p.sand.alpha(0.12),
                accent: Some(LineAccent {
                    color: p.sand.hsla(),
                }),
            });
        }
        out
    }

    fn wants_add(&self) -> bool {
        self.open.get()
    }

    fn on_add(&self, range: &LineRange, window: &mut Window, cx: &mut App) {
        self.review
            .update(cx, |r, cx| r.comment_on(range, window, cx))
            .ok();
    }

    fn file_badge(&self, path: &str, cx: &App) -> Option<AnyElement> {
        let review = self.review.upgrade()?;
        let r = review.read(cx);
        let s = r.skeleton()?;
        let p = cx.tokens().palette.clone();
        let ids = r.elements_at(path);
        let open = s
            .decisions
            .iter()
            .filter(|d| d.answer.is_none())
            .filter(|d| d.element_refs.first().is_some_and(|e| ids.contains(e)))
            .count();
        let edited = ids.iter().any(|id| r.is_edited(id));
        let changed = s.revision > 1 && ids.iter().any(|id| crate::skeleton::is_changed(s, id));
        let mut badge = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(cx.tokens().metrics.text_label);
        let mut any = false;
        if open > 0 {
            any = true;
            badge = badge.child(div().text_color(p.sand.hsla()).child(format!("◆{open}")));
        }
        if edited {
            any = true;
            badge = badge.child(div().text_color(p.blue.hsla()).child("edited"));
        }
        if changed {
            any = true;
            badge = badge.child(
                div()
                    .text_color(p.text_subtle.hsla())
                    .child(format!("r{}", s.revision)),
            );
        }
        any.then(|| badge.into_any_element())
    }

    fn file_actions(&self, path: &str, _: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.review
            .update(cx, |r, cx| r.render_file_actions(path, cx))
            .ok()
            .flatten()
    }
}
