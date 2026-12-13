// SPDX-License-Identifier: Apache-2.0

//! The map's three columns, drawn (board `SkelMap-Map`; many boxes:
//! `SkelMap-Many`, `SkelMap-ManySel`). The shape is [`map`]'s; this module
//! paints it: column captions, file groups (folding in a compact map),
//! node and box cards, and the links with their arrowheads.

use std::collections::HashMap;
use std::rc::Rc;

use coqo_protocol::methods::skeletons::{BoxChange, GraphEnd, GraphNode, MapBox, Skeleton};
use coqo_protocol::methods::symbols::EdgeConfidence;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Bounds, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement,
        ParentElement as _, PathBuilder, Pixels, Point, SharedString,
        StatefulInteractiveElement as _, Styled as _, canvas, div, point, px,
    },
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, chip, icon},
};

use super::{Hover, SkeletonReview, side::decision_mark};
use crate::git::change_map_tab::curve;
use crate::skeleton::{
    count,
    map::{self, Anchor, Focus, Kind, Layout, MapLink, Rect},
};

/// Dimmed: a box or node a focused box doesn't touch, and a folded file
/// without one (#1279).
const DIM_CARD: f32 = 0.38;
const DIM_FILE: f32 = 0.45;

/// A stroke to paint.
struct Stroke {
    points: Vec<(f32, f32)>,
    colour: Hsla,
    width: f32,
    dash: (f32, f32),
    head: bool,
}

impl SkeletonReview {
    /// The focus: the hovered box, node or link, else the open box.
    pub fn map_focus(&self) -> Option<Focus> {
        match &self.hovered {
            Some(Hover::Box(b)) => Some(Focus::Box(b.clone())),
            Some(Hover::Node(k)) => Some(Focus::Node(k.clone())),
            Some(Hover::Link(i)) => Some(Focus::Link(*i)),
            None => self.selected.clone().map(Focus::Box),
        }
    }

    /// The box a compact map draws in full: the hovered box, else the open
    /// one.
    pub fn compact_focus(&self) -> Option<String> {
        match self.map_focus()? {
            Focus::Box(b) => Some(b),
            _ => self.selected.clone(),
        }
    }

    /// The map laid out at its current width.
    pub fn layout_now(&self, s: &Skeleton) -> Layout {
        map::layout(s, &self.folded, self.avail.get())
    }

    pub(super) fn render_map(&self, s: &Skeleton, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        // Measures the map: a new width lays it out again.
        let avail = Rc::clone(&self.avail);
        let measure = canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                let w = bounds.size.width / px(1.);
                if (avail.get() - w).abs() > 1. {
                    avail.set(w);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full();
        let files = map::files(s);
        let layout = self.layout_now(s);
        let all = map::links(s);
        let compact_focus = layout.compact.then(|| self.compact_focus()).flatten();
        let drawn = map::drawn(s, &files, &layout, &all, compact_focus.as_deref());
        let focus = self.map_focus();
        // What the focus touches: lit links, and the cards they end at.
        let (lit, touched) = map::lit(&all, focus.as_ref());
        let lit_link = |i: usize| lit.contains(&i);
        let dim_end = |end: &GraphEnd| focus.is_some() && !touched.contains(end);
        // The strokes, with links sharing a card's side fanned out.
        let routes = fan_out(&layout, &drawn.lines);
        let mut strokes: Vec<(bool, Stroke)> = Vec::new();
        let mut handles: Vec<(usize, (f32, f32))> = Vec::new();
        for ((link, _, _, kind), route) in drawn.lines.iter().zip(routes) {
            let Some(route) = route else { continue };
            let points = curve(route.a, route.b, route.arc);
            let lit = link.is_some_and(&lit_link);
            let dim = focus.is_some() && !lit && !layout.compact;
            let (base, width, dash) = match kind {
                None => (p.text_subtle, 1.25, (0., 0.)),
                Some(Kind::Certain) => (p.text_subtle, 1.5, (0., 0.)),
                Some(Kind::Likely) => (p.text_subtle, 1.5, (4., 4.)),
                Some(Kind::Planned) => (p.blue, 1.8, (0., 0.)),
                Some(Kind::Removed) => (p.rose, 1.5, (2., 5.)),
            };
            let disputed = link.is_some_and(|i| all[i].disputed);
            let colour = if dim {
                base.alpha(0.15)
            } else if disputed {
                p.sand.hsla()
            } else {
                base.hsla()
            };
            if let Some(i) = link {
                handles.push((*i, points[points.len() / 2]));
            }
            strokes.push((
                lit,
                Stroke {
                    points,
                    colour,
                    width: if lit { width + 0.5 } else { width },
                    dash,
                    head: true,
                },
            ));
        }
        // Plain and dim first, lit on top.
        strokes.sort_by_key(|(lit, _)| *lit);
        let strokes: Vec<Stroke> = strokes.into_iter().map(|(_, s)| s).collect();
        let (width, height) = (layout.width, layout.height);
        let edges = canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let o = bounds.origin;
                let at = |(x, y): (f32, f32)| -> Point<Pixels> { point(o.x + px(x), o.y + px(y)) };
                for s in &strokes {
                    for piece in map::dashes(&s.points, s.dash.0.max(0.1), s.dash.1) {
                        if piece.len() < 2 {
                            continue;
                        }
                        let mut path = PathBuilder::stroke(px(s.width));
                        path.move_to(at(piece[0]));
                        for &q in &piece[1..] {
                            path.line_to(at(q));
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, s.colour);
                        }
                    }
                    if s.head && s.points.len() > 1 {
                        let [a, tip, b] = map::arrowhead(&s.points, 7.);
                        let mut path = PathBuilder::stroke(px(s.width));
                        path.move_to(at(a));
                        path.line_to(at(tip));
                        path.line_to(at(b));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, s.colour);
                        }
                    }
                }
            },
        )
        .absolute()
        .left_0()
        .top_0()
        .w(px(width))
        .h(px(height));
        // Column captions.
        let caption = |x: f32, w: f32, text: String| {
            div()
                .absolute()
                .left(px(x))
                .top(px(map::PAD - 10.))
                .w(px(w))
                .truncate()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_subtle.hsla())
                .child(text)
                .into_any_element()
        };
        let middle_caption = if layout.compact {
            format!(
                "THE CHANGE · {} IN {}",
                count(s.boxes.len(), "box", "boxes").to_uppercase(),
                count(files.len(), "file", "files").to_uppercase()
            )
        } else {
            "THE CHANGE".to_owned()
        };
        let mut children: Vec<AnyElement> = vec![
            caption(layout.left.0, layout.left.1, "CALLS THIS · COMPUTED".into()),
            caption(layout.middle.0, layout.middle.1, middle_caption),
            caption(
                layout.right.0,
                layout.right.1,
                "IS CALLED · COMPUTED".into(),
            ),
        ];
        // File groups.
        for (fi, f) in files.iter().enumerate() {
            let (frame, folded) = layout.groups[fi];
            let boxes: Vec<&MapBox> = f.boxes.iter().map(|&i| &s.boxes[i]).collect();
            let dim = layout.compact
                && focus.is_some()
                && !boxes
                    .iter()
                    .any(|b| touched.contains(&GraphEnd::Box(b.id.clone())));
            children.push(self.render_group(
                s,
                fi,
                f,
                frame,
                folded,
                dim && folded,
                layout.compact,
                cx,
            ));
        }
        // Computed nodes.
        if let Some(g) = s.shown_graph() {
            for (ix, n) in g.nodes.iter().enumerate() {
                let Some((_, rect)) = layout.nodes.get(&n.key) else {
                    continue;
                };
                let end = GraphEnd::Node(n.key.clone());
                let likely = only_likely(&all, &end);
                children.push(self.render_node(
                    ix,
                    n,
                    *rect,
                    likely,
                    dim_end(&end),
                    layout.compact,
                    cx,
                ));
            }
        }
        // Boxes.
        for b in &s.boxes {
            let Some(rect) = layout.boxes.get(&b.id) else {
                continue;
            };
            let end = GraphEnd::Box(b.id.clone());
            children.push(self.render_box(s, b, *rect, dim_end(&end), layout.compact, cx));
        }
        // A hit area at each link's middle: its tooltip, and hovering lights
        // it.
        let mut card_at = None;
        for (i, (x, y)) in handles {
            let tip = all[i].describe();
            let disputed = all[i].disputed;
            let planned = all[i].planned.clone();
            if planned.is_some() && planned == self.link_card {
                card_at = Some((i, x, y));
            }
            children.push(
                div()
                    .id(("skeleton-link", i))
                    .test_support()
                    .when_some(planned, |d, id| {
                        d.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.link_card = if this.link_card.as_ref() == Some(&id) {
                                    None
                                } else {
                                    Some(id.clone())
                                };
                                cx.stop_propagation();
                                cx.notify();
                            }))
                    })
                    .absolute()
                    .left(px(x - 7.))
                    .top(px(y - 7.))
                    .size(px(14.))
                    .rounded_full()
                    .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                    .on_hover(cx.listener(move |this, hovering: &bool, _, cx| {
                        let next = if *hovering {
                            Some(Hover::Link(i))
                        } else if this.hovered == Some(Hover::Link(i)) {
                            None
                        } else {
                            this.hovered.clone()
                        };
                        this.set_hovered(next, cx);
                    }))
                    .into_any_element(),
            );
            if let Some((label, fact, tip)) = all[i]
                .planned
                .as_deref()
                .and_then(|id| self.link_drift_mark(s, id))
            {
                // Centred over the link's middle, clear of the cards.
                children.push(
                    div()
                        .absolute()
                        .left(px(x - 60.))
                        .top(px(y - 26.))
                        .w(px(120.))
                        .flex()
                        .justify_center()
                        .child(
                            crate::skeleton::drift::mark(label, fact, cx)
                                .id(("skeleton-link-drift", i))
                                .test_support()
                                .bg(if fact {
                                    p.panel.mix(p.sand, 0.14).hsla()
                                } else {
                                    p.panel.hsla()
                                })
                                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx)),
                        )
                        .into_any_element(),
                );
            }
            if all[i]
                .planned
                .as_deref()
                .is_some_and(|id| self.link_gone(s, id))
            {
                children.push(
                    div()
                        .absolute()
                        .left(px(x - 70.))
                        .top(px(y - 26.))
                        .w(px(140.))
                        .flex()
                        .justify_center()
                        .child(
                            super::graph::gone_mark(cx)
                                .id(("skeleton-link-gone", i))
                                .test_support()
                                .bg(p.panel.mix(p.rose, 0.14).hsla())
                                .tooltip(|_, cx| {
                                    coqo_ui::widgets::tooltip(
                                        "An end of this link is no longer in the code: the refreshed graph doesn't find it.",
                                        cx,
                                    )
                                }),
                        )
                        .into_any_element(),
                );
            }
            if disputed {
                children.push(
                    div()
                        .absolute()
                        .left(px(x + 6.))
                        .top(px(y - 16.))
                        .text_size(px(10.5))
                        .text_color(p.sand.hsla())
                        .child("disputed")
                        .into_any_element(),
                );
            }
        }
        if let Some((i, x, y)) = card_at {
            children.push(self.render_link_card(s, &all[i], x, y, cx));
        }
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(measure)
            .child(
                div()
                    .id("skeleton-map")
                    .test_support()
                    .size_full()
                    .overflow_scroll()
                    .on_click(cx.listener(|this, _, _, cx| this.select(None, cx)))
                    .child(
                        div()
                            .relative()
                            .w(px(width))
                            .h(px(height))
                            .font_family(m.font_ui.clone())
                            .child(edges)
                            .children(children),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_group(
        &self,
        s: &Skeleton,
        fi: usize,
        f: &map::FileGroup,
        frame: Rect,
        folded: bool,
        dim: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let key = f.key();
        let open_decision = map::file_has_open_decision(s, f);
        let what = folded.then(|| map::file_summary(s, f));
        let head = div()
            .id(("skeleton-file", fi))
            .test_support()
            .flex()
            .items_center()
            .gap(px(7.))
            .h(px(if folded {
                map::GROUP_FOLDED
            } else {
                map::GROUP_HEAD
            }))
            .px(px(10.))
            .text_size(px(11.5))
            .text_color(p.text_subtle.hsla())
            .when(compact, |h| {
                h.cursor_pointer()
                    .child(icon(
                        if folded {
                            Icon::ChevronRight
                        } else {
                            Icon::ChevronDown
                        },
                        px(12.),
                        p.text_subtle.hsla(),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_file(key.clone(), cx)
                    }))
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(m.font_mono.clone())
                    .text_color(p.text_muted.hsla())
                    .child(f.path.clone()),
            )
            .when(f.new_file, |h| {
                h.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.blue.hsla())
                        .child("new file"),
                )
            })
            .child(div().flex_1())
            .children(what)
            .when(folded && open_decision, |h| {
                h.child(decision_mark(false, cx))
            });
        div()
            .absolute()
            .left(px(frame.x))
            .top(px(frame.y))
            .w(px(frame.w))
            .h(px(frame.h))
            .rounded(px(12.))
            .border_1()
            .border_color(p.border.hsla())
            .bg(p.panel_raised.alpha(0.35))
            .when(dim, |d| d.opacity(DIM_FILE))
            .child(head)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_node(
        &self,
        ix: usize,
        n: &GraphNode,
        rect: Rect,
        likely: bool,
        dim: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let key = n.key.clone();
        let name = n.symbol.qualified();
        let second = if likely {
            "likely · matched by name".to_owned()
        } else if n.more_callers > 0 {
            format!("{} · +{} callers not shown", n.symbol.path, n.more_callers)
        } else {
            n.symbol.path.clone()
        };
        let tip = format!("{name}\n{}:{}", n.symbol.path, n.symbol.start_line + 1);
        let name_row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(m.font_mono.clone())
                    .text_size(px(12.))
                    .child(name),
            )
            .when(n.test, |r| r.child(chip("test", p.text_subtle, cx)))
            .when(compact && likely && !n.test, |r| {
                r.child(
                    div()
                        .flex_none()
                        .text_size(px(11.5))
                        .text_color(p.text_subtle.hsla())
                        .child("likely"),
                )
            });
        div()
            .id(("skeleton-node", ix))
            .test_support()
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.w))
            .h(px(rect.h))
            .px(px(10.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(3.))
            .rounded(px(if compact { 9. } else { 10. }))
            .bg(p.panel_raised.hsla())
            .border_1()
            .border_color(p.border.hsla())
            .when(dim, |d| d.opacity(DIM_CARD))
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .on_hover(cx.listener(move |this, hovering: &bool, _, cx| {
                let me = Hover::Node(key.clone());
                let next = if *hovering {
                    Some(me)
                } else if this.hovered.as_ref() == Some(&me) {
                    None
                } else {
                    this.hovered.clone()
                };
                this.set_hovered(next, cx);
            }))
            .child(name_row)
            .when(!compact, |d| {
                d.child(
                    div()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(p.text_muted.hsla())
                        .child(second),
                )
            })
            .into_any_element()
    }

    /// A planned link's card, opened from its handle: its ends, and the
    /// feedback on it.
    fn render_link_card(
        &self,
        s: &Skeleton,
        link: &map::MapLink,
        x: f32,
        y: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let id = link.planned.clone().unwrap_or_default();
        let target = coqo_protocol::methods::skeletons::Target::of_link(&id);
        let kind = match link.kind {
            map::Kind::Removed => "goes away",
            _ => "planned by the agent",
        };
        let ends = format!(
            "{} → {}",
            super::panel::end_name(s, &link.from),
            super::panel::end_name(s, &link.to)
        );
        let hover_target = target.clone();
        div()
            .id("skeleton-link-card")
            .test_support()
            .absolute()
            .left(px(x + 10.))
            .top(px(y + 10.))
            .w(px(320.))
            .p(px(10.))
            .rounded(px(10.))
            .bg(p.panel_raised.hsla())
            .border_1()
            .border_color(p.border_strong.hsla())
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_size(px(12.5))
            .on_hover(cx.listener(move |this, hovering: &bool, _, cx| {
                this.set_actions_on(hovering.then(|| hover_target.clone()), cx)
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(p.text_subtle.hsla())
                            .child(kind),
                    )
                    .children(self.render_actions(s, &target, true, cx)),
            )
            .child(self.render_words(s, &target, ends, cx))
            .children(self.render_link_drift(s, &id, cx))
            .children(self.render_under(s, &target, cx))
            .into_any_element()
    }

    fn render_box(
        &self,
        s: &Skeleton,
        b: &MapBox,
        rect: Rect,
        dim: bool,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let id = b.id.clone();
        let open = self.selected.as_deref() == Some(b.id.as_str());
        let decisions: Vec<bool> = s
            .decisions
            .iter()
            .filter(|d| d.box_id.as_deref() == Some(b.id.as_str()))
            .map(|d| d.answer.is_some())
            .collect();
        let mark = (!decisions.is_empty()).then(|| decisions.iter().all(|a| *a));
        let mut inside = map::inside(s, b);
        if b.unchecked.is_some() {
            inside.push_str(" · not checked");
        }
        let tip = match &b.unchecked {
            Some(why) => format!("{}\n{inside}\n{why}", b.qualified()),
            None => format!("{}\n{inside}", b.qualified()),
        };
        let new = b.change == BoxChange::Add;
        let (fill, line) = if new {
            (p.panel_raised.mix(p.blue, 0.14).hsla(), p.blue.alpha(0.4))
        } else {
            (p.surface.hsla(), p.border_strong.hsla())
        };
        let box_target = coqo_protocol::methods::skeletons::Target::of_box(&b.id);
        let user_removed = super::feedback::removed(s, &box_target).is_some();
        let commented = s.feedback.iter().any(|f| {
            f.revision == s.revision
                && f.target.box_id.as_deref() == Some(b.id.as_str())
                && matches!(
                    f.action,
                    coqo_protocol::methods::skeletons::FeedbackAction::Comment { .. }
                )
        });
        let drift = self.box_drift_mark(s, b);
        let drift_fact = drift.as_ref().is_some_and(|d| d.1);
        let tip = match &drift {
            Some((_, _, d)) => format!("{tip}\n\nAfter the build:\n{d}"),
            None => tip,
        };
        // A refreshed graph no longer finds its symbol (ADR 0064 §3).
        let gone = self.box_gone(s, &b.id);
        let tip = if gone {
            format!("{tip}\n\nNo longer in the code: the refreshed graph doesn't find this symbol.")
        } else {
            tip
        };
        let drift_mark = if gone {
            Some(
                super::graph::gone_mark(cx)
                    .id(SharedString::from(format!("skeleton-box-gone-{}", b.id)))
                    .test_support(),
            )
        } else {
            drift.map(|(label, fact, _)| {
                crate::skeleton::drift::mark(label, fact, cx)
                    .id(SharedString::from(format!("skeleton-box-drift-{}", b.id)))
                    .test_support()
            })
        };
        // On the second line, clear of the name; a compact row has one line.
        let (drift_in_row, drift_mark) = if compact {
            (drift_mark, None)
        } else {
            (None, drift_mark)
        };
        let name_row = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(m.font_mono.clone())
                    .text_size(px(12.5))
                    .when(b.change == BoxChange::Remove || user_removed, |d| {
                        d.line_through().text_color(p.text_muted.hsla())
                    })
                    .child(b.qualified()),
            )
            .when(new, |r| r.child(chip("new", p.blue, cx)))
            .when(user_removed, |r| r.child(chip("you removed", p.rose, cx)))
            .when(commented, |r| {
                r.child(icon(Icon::MessageCircle, px(12.), p.blue.hsla()))
            })
            .when(b.change == BoxChange::Remove, |r| {
                r.child(chip("goes", p.rose, cx))
            })
            .children(drift_in_row)
            .children(mark.map(|answered| {
                div()
                    .id(SharedString::from(format!("skeleton-box-mark-{}", b.id)))
                    .test_support()
                    .flex_none()
                    .child(decision_mark(answered, cx))
            }));
        div()
            .id(SharedString::from(format!("skeleton-box-{}", b.id)))
            .test_support()
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.w))
            .h(px(rect.h))
            .px(px(10.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(3.))
            .rounded(px(if compact { 9. } else { 10. }))
            .bg(fill)
            .border_1()
            .border_color(line)
            .when(drift_fact && !open, |d| d.border_color(p.sand.alpha(0.7)))
            .when(gone && !open, |d| d.border_color(p.rose.alpha(0.7)))
            .when(open, |d| d.border_color(p.blue.hsla()).border(px(1.5)))
            .when(dim, |d| d.opacity(DIM_CARD))
            .cursor_pointer()
            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
            .on_hover(cx.listener({
                let id = id.clone();
                move |this, hovering: &bool, _, cx| {
                    let me = Hover::Box(id.clone());
                    let next = if *hovering {
                        Some(me)
                    } else if this.hovered.as_ref() == Some(&me) {
                        None
                    } else {
                        this.hovered.clone()
                    };
                    this.set_hovered(next, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                let next = (this.selected.as_deref() != Some(id.as_str())).then(|| id.clone());
                this.select(next, cx);
            }))
            .child(name_row)
            .when(!compact, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .children(drift_mark)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(p.text_muted.hsla())
                                .child(inside),
                        ),
                )
            })
            .into_any_element()
    }
}

/// Whether every link at `end` is likely (a caller or callee known only by
/// name).
fn only_likely(all: &[MapLink], end: &GraphEnd) -> bool {
    let mut at = all.iter().filter(|l| l.touches(end)).peekable();
    at.peek().is_some()
        && at.all(|l| l.kind == Kind::Likely || l.on_graph == Some(EdgeConfidence::Likely))
}

/// Each line's route, with the lines that share a card's side fanned out
/// 6 px apart, ordered by where their other end is.
fn fan_out(
    layout: &Layout,
    lines: &[(Option<usize>, Anchor, Anchor, Option<Kind>)],
) -> Vec<Option<map::Route>> {
    let plain: Vec<Option<map::Route>> = lines
        .iter()
        .map(|(_, a, b, _)| layout.route(a, b, (0., 0.)))
        .collect();
    // (anchor, x of the end) -> [(line, end 0/1, other end's y)]
    // Per anchor side: (line, which end, the other end's height).
    type Ends = Vec<(usize, usize, f32)>;
    let mut sides: HashMap<(Anchor, i32), Ends> = HashMap::new();
    for (i, ((_, a, b, _), r)) in lines.iter().zip(&plain).enumerate() {
        let Some(r) = r else { continue };
        sides
            .entry((a.clone(), r.a.0.round() as i32))
            .or_default()
            .push((i, 0, r.b.1));
        sides
            .entry((b.clone(), r.b.0.round() as i32))
            .or_default()
            .push((i, 1, r.a.1));
    }
    let mut spread = vec![(0f32, 0f32); lines.len()];
    for ((anchor, _), mut ends) in sides {
        if ends.len() < 2 {
            continue;
        }
        ends.sort_by(|x, y| x.2.total_cmp(&y.2));
        let room = match &anchor {
            Anchor::Box(b) => layout.boxes.get(b).map_or(20., |r| r.h - 12.),
            Anchor::Node(k) => layout.nodes.get(k).map_or(20., |(_, r)| r.h - 12.),
            Anchor::File(i) => layout.groups.get(*i).map_or(20., |(r, _)| r.h - 12.),
        };
        let step = (room / ends.len() as f32).min(6.);
        let n = ends.len() as f32;
        for (k, (line, end, _)) in ends.into_iter().enumerate() {
            let off = (k as f32 - (n - 1.) / 2.) * step;
            if end == 0 {
                spread[line].0 = off;
            } else {
                spread[line].1 = off;
            }
        }
    }
    lines
        .iter()
        .zip(spread)
        .map(|((_, a, b, _), sp)| layout.route(a, b, sp))
        .collect()
}
