// SPDX-License-Identifier: Apache-2.0

//! **Focus** (board `SkelMap-Focus`): the open box with the whole tab. Its
//! neighbours as lists on the left, all its steps in the middle, its shape
//! (signature, members, what can go wrong, data) on the right, and "box n
//! of m" with previous and next. The map is one click away.

use coqo_protocol::methods::{
    lsp::{Location, Pos, Target as LspTarget, TextRange},
    skeletons::{BoxChange, BoxOrigin, GraphEnd, MapBox, NewKind, Skeleton},
    syntax::SymbolKind,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
    },
    widgets::{
        ButtonKind, ButtonSize, FluentBuilder as _, Icon, TestSupportExt as _, button_frame, chip,
        icon_button_sized,
    },
};

use super::{SkeletonReview, panel, side::stroke_sample};
use crate::codenav::Navigator;
use crate::skeleton::map::{self, Kind, MapLink};

/// Focus's left column (the neighbours) and right column (the shape).
pub const NEIGHBOURS_W: f32 = 240.;
pub const SHAPE_W: f32 = 380.;

/// Which list a neighbour is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    CalledBy,
    Calls,
    Touches,
}

/// One neighbour of a box: the other end of one of its links.
#[derive(Clone, Debug)]
pub struct Neighbour {
    pub side: Side,
    pub end: GraphEnd,
    pub name: String,
    /// "new · planned", "planned", "likely", "certain", "goes away".
    pub how: String,
    pub kind: Kind,
}

/// Whether `end` is data rather than code: a field, constant or type.
fn is_data(s: &Skeleton, end: &GraphEnd) -> bool {
    match end {
        GraphEnd::Box(b) => s.map_box(b).is_some_and(|b| {
            matches!(
                &b.origin,
                BoxOrigin::New {
                    kind: NewKind::Field | NewKind::Constant | NewKind::Type,
                    ..
                }
            ) || matches!(&b.origin, BoxOrigin::Existing { symbol } if matches!(
                symbol.kind,
                Some(SymbolKind::Field | SymbolKind::Constant | SymbolKind::Variable)
            ))
        }),
        GraphEnd::Node(k) => s.shown_graph().and_then(|g| g.node(k)).is_some_and(|n| {
            matches!(
                n.symbol.kind,
                Some(SymbolKind::Field | SymbolKind::Constant | SymbolKind::Variable)
            )
        }),
    }
}

/// Box `b`'s neighbours: what calls it, what it calls, what it touches.
pub fn neighbours(s: &Skeleton, b: &MapBox) -> Vec<Neighbour> {
    let me = GraphEnd::Box(b.id.clone());
    let mut out = Vec::new();
    for l in map::links(s) {
        let (side, other) = if l.to == me && l.from != me {
            (Side::CalledBy, l.from.clone())
        } else if l.from == me && l.to != me {
            let side = if is_data(s, &l.to) {
                Side::Touches
            } else {
                Side::Calls
            };
            (side, l.to.clone())
        } else {
            continue;
        };
        out.push(Neighbour {
            side,
            how: how(s, &l, &other),
            name: panel::end_name(s, &other),
            end: other,
            kind: l.kind,
        });
    }
    out
}

fn how(s: &Skeleton, l: &MapLink, other: &GraphEnd) -> String {
    let new = matches!(other, GraphEnd::Box(b) if s.map_box(b).is_some_and(|b| b.change == BoxChange::Add));
    let kind = match l.kind {
        Kind::Certain => "certain",
        Kind::Likely => "likely",
        Kind::Planned => "planned",
        Kind::Removed => "goes away",
    };
    if new {
        format!("new · {kind}")
    } else {
        kind.to_owned()
    }
}

impl SkeletonReview {
    /// Focus on, or back to the map from, the open box.
    pub fn set_focus_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.focus_mode = on && self.selected.is_some();
        cx.notify();
    }

    #[cfg(test)]
    pub fn is_focus_mode(&self) -> bool {
        self.focus_mode && self.selected.is_some()
    }

    /// Focus the box `by` places from the open one (wrapping round).
    pub fn step_box(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(s) = &self.skeleton else { return };
        let n = s.boxes.len() as isize;
        if n == 0 {
            return;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|id| s.boxes.iter().position(|b| &b.id == id))
            .unwrap_or(0) as isize;
        let next = s.boxes[((at + by).rem_euclid(n)) as usize].id.clone();
        self.filter = panel::StepFilter::All;
        self.select(Some(next), cx);
    }

    /// Go to a neighbour: focus its box, or open its symbol in the code.
    fn go_to(&mut self, end: &GraphEnd, window: &mut Window, cx: &mut Context<Self>) {
        match end {
            GraphEnd::Box(b) => {
                self.filter = panel::StepFilter::All;
                self.select(Some(b.clone()), cx);
            }
            GraphEnd::Node(k) => {
                let Some(s) = &self.skeleton else { return };
                let Some(n) = s.shown_graph().and_then(|g| g.node(k)) else {
                    return;
                };
                let at = Pos {
                    line: n.symbol.start_line,
                    col: 0,
                };
                let location = Location {
                    target: LspTarget::Workspace {
                        root: n.symbol.root,
                        path: n.symbol.path.clone(),
                    },
                    uri: String::new(),
                    range: TextRange::new(at, at),
                    selection: None,
                    origin: None,
                    server: String::new(),
                };
                let workspace = s.workspace.clone();
                window.defer(cx, move |window, cx| {
                    if let Some(nav) = Navigator::for_window(window, cx) {
                        nav.update(cx, |nav, cx| {
                            nav.jump(&workspace, &location, None, window, cx)
                        });
                    }
                });
            }
        }
    }

    pub(super) fn render_focus(
        &self,
        s: &Skeleton,
        b: &MapBox,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let at = s.boxes.iter().position(|x| x.id == b.id).unwrap_or(0) + 1;
        let file = b.file().1.rsplit('/').next().unwrap_or("").to_owned();
        let header = div()
            .id("skeleton-focus-header")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(10.))
            .h(px(44.))
            .px(px(14.))
            .border_b_1()
            .border_color(p.border.hsla())
            .child(
                button_frame(ButtonKind::Raised, false, cx)
                    .id("skeleton-focus-back")
                    .test_support()
                    .child("‹ Map")
                    .on_click(cx.listener(|this, _, _, cx| this.set_focus_mode(false, cx))),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.text_muted.hsla())
                    .child(format!("{file} ›")),
            )
            .child(
                div()
                    .font_family(m.font_mono.clone())
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(b.qualified()),
            )
            .when(b.change == BoxChange::Add, |h| {
                h.child(chip("new", p.blue, cx))
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("skeleton-focus-position")
                    .test_support()
                    .text_size(px(12.5))
                    .text_color(p.text_muted.hsla())
                    .child(format!("box {at} of {}", s.boxes.len())),
            )
            .child(
                icon_button_sized(
                    "skeleton-focus-previous",
                    Icon::ChevronLeft,
                    ButtonSize::Compact,
                    cx,
                )
                .test_support()
                .tooltip(|_, cx| coqo_ui::widgets::tooltip("Previous box", cx))
                .on_click(cx.listener(|this, _, _, cx| this.step_box(-1, cx))),
            )
            .child(
                icon_button_sized(
                    "skeleton-focus-next",
                    Icon::ChevronRight,
                    ButtonSize::Compact,
                    cx,
                )
                .test_support()
                .tooltip(|_, cx| coqo_ui::widgets::tooltip("Next box", cx))
                .on_click(cx.listener(|this, _, _, cx| this.step_box(1, cx))),
            );
        // Left: the neighbours.
        let all = neighbours(s, b);
        let mut left = div()
            .id("skeleton-focus-neighbours")
            .test_support()
            .flex_none()
            .w(px(NEIGHBOURS_W))
            .h_full()
            .overflow_y_scroll()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .border_r_1()
            .border_color(p.border.hsla());
        for (side, label) in [
            (Side::CalledBy, "Called by"),
            (Side::Calls, "Calls"),
            (Side::Touches, "Touches"),
        ] {
            let rows: Vec<&Neighbour> = all.iter().filter(|n| n.side == side).collect();
            if rows.is_empty() {
                continue;
            }
            let mut list = div().flex().flex_col().gap(px(4.)).child(panel::caption(
                label,
                Some(rows.len().to_string()),
                cx,
            ));
            for (k, n) in rows.into_iter().enumerate() {
                let end = n.end.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!(
                            "skeleton-neighbour-{}-{k}",
                            side_name(side)
                        )))
                        .test_support()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|h| h.bg(p.surface.hsla()))
                        .child(stroke_sample(Some(n.kind), 16., cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(m.font_mono.clone())
                                        .text_size(px(12.))
                                        .child(n.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.text_subtle.hsla())
                                        .child(n.how.clone()),
                                ),
                        )
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.go_to(&end, window, cx)),
                        ),
                );
            }
            left = left.child(list);
        }
        // Middle: every step.
        let middle = div()
            .id("skeleton-focus-steps")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(18.))
            .py(px(14.))
            .child(self.render_steps_section(s, b, cx));
        // Right: the shape.
        let mut right = div()
            .id("skeleton-focus-shape")
            .test_support()
            .flex_none()
            .w(px(SHAPE_W))
            .h_full()
            .overflow_y_scroll()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .border_l_1()
            .border_color(p.border.hsla());
        if let Some(sig) = panel::signature(b) {
            right = right.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(panel::caption("Signature", None, cx))
                    .child(
                        div()
                            .rounded(px(10.))
                            .bg(p.ground.hsla())
                            .px(px(12.))
                            .py(px(8.))
                            .font_family(m.font_mono.clone())
                            .text_size(px(12.5))
                            .line_height(px(20.))
                            .child(panel::wrap_signature(&sig)),
                    ),
            );
        }
        if !b.members.is_empty() {
            let mut list = div().flex().flex_col().gap(px(4.)).child(panel::caption(
                "Returns",
                Some(format!("{} · new type", b.qualified())),
                cx,
            ));
            for (k, mem) in b.members.iter().enumerate() {
                list = list.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .text_size(px(12.5))
                        .child(
                            div()
                                .flex_none()
                                .font_family(m.font_mono.clone())
                                .child(mem.name.clone()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("skeleton-focus-member-{k}")))
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .text_color(p.text_muted.hsla())
                                .child(mem.text.clone()),
                        ),
                );
            }
            right = right.child(list);
        }
        right = right
            .children(self.render_failures(s, b, false, cx))
            .children(self.render_data(b, cx));
        div()
            .id("skeleton-focus")
            .test_support()
            .flex_1()
            // Its width is the tab's, not its widest line's.
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(left)
                    .child(middle)
                    .child(right),
            )
            .into_any_element()
    }
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::CalledBy => "called-by",
        Side::Calls => "calls",
        Side::Touches => "touches",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::fixture;

    #[test]
    fn focus_lists_what_calls_the_box_what_it_calls_and_what_it_touches() {
        let s = fixture::refunds();
        let b = s.map_box("partial").unwrap();
        let ns = neighbours(&s, b);
        let names = |side| -> Vec<String> {
            ns.iter()
                .filter(|n| n.side == side)
                .map(|n| n.name.clone())
                .collect()
        };
        assert_eq!(names(Side::CalledBy), vec!["RefundService.refund"]);
        assert!(names(Side::Calls).contains(&"PspGateway.refund".to_owned()));
        assert!(names(Side::Calls).contains(&"RefundPolicy.check".to_owned()));
        assert_eq!(names(Side::Touches), vec!["Payment.refundedAmount"]);
        let amount = ns.iter().find(|n| n.side == Side::Touches).unwrap();
        assert_eq!(amount.how, "new · planned");
    }
}
