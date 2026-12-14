// SPDX-License-Identifier: Apache-2.0

//! A box opened: the 500 px panel beside the map (board `SkelMap-Box`), its
//! steps in parts with filters (`SkelMap-Long`), and **Focus**, the box with
//! the whole tab (`SkelMap-Focus`).
//!
//! The panel shows the signature (the only code), a new type's members,
//! the steps with their numbers (`5`, `6.1`; numbers run through the whole
//! box), a call chip on each step that is a call (hovering it lights the
//! link on the map), each decision's card under the step where it arises,
//! what can go wrong and the data read and written.

use coqo_protocol::methods::skeletons::{
    BoxChange, BoxOrigin, Decision, GraphEnd, MapBox, Part, Skeleton, Step, StepCall, Target,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Context, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div, px,
    },
    resize::{Axis, edge},
    widgets::{
        ButtonKind, ButtonSize, FluentBuilder as _, Icon, TestSupportExt as _, button_frame, chip,
        icon, icon_button_sized,
    },
};

use super::{Hover, SkeletonReview, feedback, side::decision_mark};
use crate::resize::Spec;
use crate::skeleton::{count, map};

/// The open box's panel's width: kept in the workspace state, 320 to 900, 500
/// by default.
pub const BOX_WIDTH: Spec = Spec {
    key: "ui.skeleton.box_width",
    default: 500.,
    min: 320.,
    max: 900.,
};

/// Which steps a box with parts shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepFilter {
    #[default]
    All,
    Calls,
    Decisions,
    Failures,
}

/// A step as listed: the step, its number, how deep it nests, and the
/// part it is in.
#[derive(Clone, Debug)]
pub struct Listed<'a> {
    pub step: &'a Step,
    pub number: String,
    pub depth: usize,
    pub part: Option<&'a Part>,
}

/// Every step of `b` in order, numbered as the user reads them.
pub fn listed(b: &MapBox) -> Vec<Listed<'_>> {
    let numbers: std::collections::HashMap<&str, String> = b
        .body
        .numbered()
        .into_iter()
        .map(|(n, s)| (s.id.as_str(), n))
        .collect();
    fn walk<'a>(
        steps: &'a [Step],
        depth: usize,
        part: Option<&'a Part>,
        numbers: &std::collections::HashMap<&str, String>,
        out: &mut Vec<Listed<'a>>,
    ) {
        for s in steps {
            out.push(Listed {
                step: s,
                number: numbers.get(s.id.as_str()).cloned().unwrap_or_default(),
                depth,
                part,
            });
            walk(&s.steps, depth + 1, part, numbers, out);
        }
    }
    let mut out = Vec::new();
    match &b.body {
        coqo_protocol::methods::skeletons::Body::Steps(steps) => {
            walk(steps, 0, None, &numbers, &mut out)
        }
        coqo_protocol::methods::skeletons::Body::Parts(parts) => {
            for p in parts {
                walk(&p.steps, 0, Some(p), &numbers, &mut out);
            }
        }
    }
    out
}

/// Whether step `st` of `b` passes `filter`.
pub fn passes(s: &Skeleton, b: &MapBox, st: &Step, filter: StepFilter) -> bool {
    match filter {
        StepFilter::All => true,
        StepFilter::Calls => st.call.is_some(),
        StepFilter::Decisions => s.decisions.iter().any(|d| {
            d.box_id.as_deref() == Some(b.id.as_str()) && d.step.as_deref() == Some(&st.id)
        }),
        StepFilter::Failures => b.failures.iter().any(|f| f.step == st.id),
    }
}

/// The link (index in [`map::links`]) a step's call is, if it is on the
/// map.
pub fn call_link(all: &[map::MapLink], b: &MapBox, call: &StepCall) -> Option<usize> {
    match call {
        StepCall::Link(id) => all.iter().position(|l| l.planned.as_deref() == Some(id)),
        StepCall::Computed(key) => all.iter().position(|l| {
            l.planned.is_none()
                && l.from == GraphEnd::Box(b.id.clone())
                && l.to == GraphEnd::Node(key.clone())
        }),
    }
}

/// What an end is called: a box's or a symbol's qualified name.
pub fn end_name(s: &Skeleton, end: &GraphEnd) -> String {
    match end {
        GraphEnd::Box(b) => s
            .map_box(b)
            .map(MapBox::qualified)
            .unwrap_or_else(|| b.clone()),
        GraphEnd::Node(k) => s
            .shown_graph()
            .and_then(|g| g.node(k))
            .map(|n| n.symbol.qualified())
            .unwrap_or_else(|| k.rsplit(':').nth(1).unwrap_or(k).to_owned()),
    }
}

/// The name a call chip shows: what the step calls.
pub fn call_target(s: &Skeleton, call: &StepCall) -> String {
    match call {
        StepCall::Link(id) => s
            .links
            .iter()
            .find(|l| &l.id == id)
            .map(|l| end_name(s, &l.to))
            .unwrap_or_else(|| id.clone()),
        StepCall::Computed(key) => end_name(s, &GraphEnd::Node(key.clone())),
    }
}

/// The signature the box will have: its own, or a touched box's today.
pub fn signature(b: &MapBox) -> Option<String> {
    b.signature.clone().or_else(|| match &b.origin {
        BoxOrigin::Existing { symbol } => symbol.signature.clone(),
        BoxOrigin::New { .. } => None,
    })
}

/// A long signature wrapped one parameter a line.
pub fn wrap_signature(sig: &str) -> String {
    if sig.chars().count() <= 60 || sig.contains('\n') {
        return sig.to_owned();
    }
    let Some(open) = sig.find('(') else {
        return sig.to_owned();
    };
    let mut depth = 0i32;
    let mut close = None;
    for (i, c) in sig.char_indices().skip_while(|(i, _)| *i < open) {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => {
                depth -= 1;
                if depth == 0 && c == ')' {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return sig.to_owned();
    };
    let inner = &sig[open + 1..close];
    let mut params = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    for (i, c) in inner.char_indices() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                params.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    params.push(inner[start..].trim());
    params.retain(|p| !p.is_empty());
    let mut out = format!("{}(\n", &sig[..open]);
    for p in params {
        out.push_str(&format!("    {p},\n"));
    }
    out.push_str(&sig[close..]);
    out
}

impl SkeletonReview {
    /// The filters' counts for `b`: all steps, calls, decisions, failures.
    fn filter_counts(&self, s: &Skeleton, b: &MapBox) -> [(StepFilter, &'static str, usize); 4] {
        let steps = listed(b);
        let n = |f: StepFilter| steps.iter().filter(|l| passes(s, b, l.step, f)).count();
        [
            (StepFilter::All, "All", steps.len()),
            (StepFilter::Calls, "Calls", n(StepFilter::Calls)),
            (StepFilter::Decisions, "Decisions", n(StepFilter::Decisions)),
            (StepFilter::Failures, "Failures", n(StepFilter::Failures)),
        ]
    }

    /// Whether part `p` of a box is open: the user's choice, else open
    /// when a decision in it is open.
    pub fn part_open(&self, s: &Skeleton, b: &MapBox, p: &Part) -> bool {
        if let Some(open) = self.part_open.get(&part_key(&b.id, &p.id)) {
            return *open;
        }
        let ids: Vec<&str> = listed(b)
            .iter()
            .filter(|l| l.part.is_some_and(|x| x.id == p.id))
            .map(|l| l.step.id.as_str())
            .collect();
        s.decisions.iter().any(|d| {
            d.answer.is_none()
                && d.box_id.as_deref() == Some(b.id.as_str())
                && d.step.as_deref().is_some_and(|st| ids.contains(&st))
        })
    }

    pub fn toggle_part(&mut self, s: &Skeleton, box_id: &str, part: &str, cx: &mut Context<Self>) {
        let Some(b) = s.map_box(box_id) else { return };
        let Some(p) = b.body.parts().iter().find(|p| p.id == part) else {
            return;
        };
        let open = self.part_open(s, b, p);
        self.part_open.insert(part_key(box_id, part), !open);
        cx.notify();
    }

    pub fn set_filter(&mut self, filter: StepFilter, cx: &mut Context<Self>) {
        self.filter = filter;
        cx.notify();
    }

    /// The panel of the open box, beside the map.
    pub(super) fn render_box_panel(
        &self,
        s: &Skeleton,
        b: &MapBox,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let file = b.file().1.rsplit('/').next().unwrap_or("").to_owned();
        let box_target = Target::of_box(&b.id);
        let hover_target = box_target.clone();
        let header = div()
            .id("skeleton-box-panel-header")
            .test_support()
            .on_hover(cx.listener(move |this, hovering: &bool, _, cx| {
                if *hovering {
                    this.set_actions_on(Some(hover_target.clone()), cx);
                } else if this
                    .actions_on
                    .as_ref()
                    .is_some_and(|a| feedback::same(a, &hover_target))
                {
                    this.set_actions_on(None, cx);
                }
            }))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(40.))
            .pl(px(14.))
            .pr(px(8.))
            .border_b_1()
            .border_color(p.border.hsla())
            .child({
                let name = b.qualified();
                div()
                    .id("skeleton-box-panel-name")
                    .min_w_0()
                    .truncate()
                    .font_family(m.font_mono.clone())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .tooltip({
                        let name = name.clone();
                        move |_, cx| coqo_ui::widgets::tooltip(name.clone(), cx)
                    })
                    .child(name)
            })
            .when(b.change == BoxChange::Add, |h| {
                h.child(chip("new", p.blue, cx))
            })
            .when(b.change == BoxChange::Remove, |h| {
                h.child(chip("goes", p.rose, cx))
            })
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child(file),
            )
            .children(self.revision_chip(s, &box_target, cx))
            .children(feedback::removed(s, &box_target).map(|_| chip("you removed", p.rose, cx)))
            .child(div().flex_1())
            .children(self.render_actions(s, &box_target, true, cx))
            .child(
                button_frame(ButtonKind::Ghost, false, cx)
                    .id("skeleton-focus")
                    .test_support()
                    .child("Focus")
                    .on_click(cx.listener(|this, _, _, cx| this.set_focus_mode(true, cx))),
            )
            .child(
                icon_button_sized("skeleton-box-close", Icon::X, ButtonSize::Compact, cx)
                    .test_support()
                    .tooltip(|_, cx| coqo_ui::widgets::tooltip("Close", cx))
                    .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
            );
        let body = div()
            .id("skeleton-box-panel-body")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(14.))
            .py(px(12.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(self.render_box_drift(s, b, cx))
            .children({
                let under = self.render_under(s, &box_target, cx);
                (!under.is_empty()).then(|| div().flex().flex_col().children(under))
            })
            .children(self.render_shape_top(s, b, cx))
            .child(self.render_steps_section(s, b, cx))
            .children(self.render_failures(s, b, true, cx))
            .children(self.render_data(b, cx))
            .children(self.render_removed_since(s, b, cx));
        div()
            .id("skeleton-box-panel")
            .test_support()
            .flex_none()
            .relative()
            .w(self.box_width.get())
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(p.border.hsla())
            .child(header)
            .child(body)
            .child(
                edge(
                    "skeleton-box-handle",
                    Axis::Width,
                    super::GRIP,
                    super::DraggedBoxEdge,
                )
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                // Centred on the panel's edge: the border is 1 px, and an
                // absolute child starts inside it.
                .left(px(-4.)),
            )
            .into_any_element()
    }

    /// The signature block and a new type's members.
    fn render_shape_top(
        &self,
        s: &Skeleton,
        b: &MapBox,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut out = Vec::new();
        if let Some(sig) = signature(b) {
            out.push(
                div()
                    .id("skeleton-signature")
                    .test_support()
                    .rounded(px(10.))
                    .bg(p.ground.hsla())
                    .px(px(12.))
                    .py(px(8.))
                    .font_family(m.font_mono.clone())
                    .text_size(px(12.5))
                    .line_height(px(20.))
                    .whitespace_normal()
                    .child(wrap_signature(&sig))
                    .into_any_element(),
            );
        }
        if let Some(why) = &b.unchecked {
            out.push(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child(format!("Not checked: {why}"))
                    .into_any_element(),
            );
        }
        if !b.note.is_empty() {
            out.push(
                div()
                    .id("skeleton-box-note")
                    .test_support()
                    .text_size(px(13.))
                    .text_color(p.text_muted.hsla())
                    .child(self.render_words(s, &Target::of_box(&b.id), b.note.clone(), cx))
                    .into_any_element(),
            );
        }
        if !b.members.is_empty() {
            out.push(self.render_members(b, cx));
        }
        out
    }

    fn render_members(&self, b: &MapBox, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let mut list = div().flex().flex_col().gap(px(4.)).child(caption(
            "Members",
            Some(format!("{} · new type", b.qualified())),
            cx,
        ));
        for (k, mem) in b.members.iter().enumerate() {
            list = list.child(
                div()
                    .flex()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .child(
                        div()
                            .flex_none()
                            .font_family(m.font_mono.clone())
                            .text_size(px(12.5))
                            .child(mem.name.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("skeleton-member-{k}")))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_color(p.text_muted.hsla())
                            .child(mem.text.clone()),
                    ),
            );
        }
        list.into_any_element()
    }

    /// "What it will do": the caption, the filters for a box with parts,
    /// and the steps.
    pub(super) fn render_steps_section(
        &self,
        s: &Skeleton,
        b: &MapBox,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let steps = listed(b);
        let calls = steps.iter().filter(|l| l.step.call.is_some()).count();
        let has_parts = !b.body.parts().is_empty();
        let right = (!has_parts && !steps.is_empty()).then(|| {
            format!(
                "{} · {} of them {} on the map",
                count(steps.len(), "step", "steps"),
                calls,
                if calls == 1 { "is a call" } else { "are calls" }
            )
        });
        let mut section =
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(caption("What it will do", right, cx));
        if has_parts {
            let mut filters = div().flex().flex_wrap().gap(px(6.)).pt(px(4.)).pb(px(4.));
            for (f, label, n) in self.filter_counts(s, b) {
                let on = self.filter == f;
                let label = if f == StepFilter::All {
                    format!("{label} {}", count(n, "step", "steps"))
                } else {
                    format!("{label} {n}")
                };
                let colour = if f == StepFilter::Decisions && !on {
                    p.sand.hsla()
                } else if on {
                    p.text.hsla()
                } else {
                    p.text_muted.hsla()
                };
                filters = filters.child(
                    div()
                        .id(SharedString::from(format!(
                            "skeleton-filter-{}",
                            filter_name(f)
                        )))
                        .test_support()
                        .flex()
                        .items_center()
                        .h(px(24.))
                        .px(px(10.))
                        .rounded(px(12.))
                        .text_size(px(12.))
                        .text_color(colour)
                        .cursor_pointer()
                        .when(on, |c| {
                            c.bg(p.surface_selected.hsla())
                                .font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!on, |c| c.border_1().border_color(p.border.hsla()))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_filter(f, cx))),
                );
            }
            section = section.child(filters);
        }
        // Decisions on the box as a whole come first.
        for d in s
            .decisions
            .iter()
            .filter(|d| d.box_id.as_deref() == Some(b.id.as_str()) && d.step.is_none())
        {
            section = section.child(self.render_decision_at_step(s, d, cx));
        }
        if steps.is_empty() {
            section = section.child(
                div()
                    .py(px(4.))
                    .text_size(px(13.))
                    .text_color(p.text_subtle.hsla())
                    .child("No steps: the note says what changes."),
            );
            return section.into_any_element();
        }
        let filtering = has_parts && self.filter != StepFilter::All;
        if has_parts {
            for (k, part) in b.body.parts().iter().enumerate() {
                let in_part: Vec<&Listed> = steps
                    .iter()
                    .filter(|l| l.part.is_some_and(|x| x.id == part.id))
                    .collect();
                let shown: Vec<&Listed> = in_part
                    .iter()
                    .copied()
                    .filter(|l| passes(s, b, l.step, self.filter))
                    .collect();
                if filtering && shown.is_empty() {
                    continue;
                }
                let open = filtering || self.part_open(s, b, part);
                section = section.child(self.render_part_header(s, b, k, part, &in_part, open, cx));
                if open {
                    for l in shown {
                        section = section.children(self.render_step(s, b, l, cx));
                    }
                }
            }
        } else {
            for l in &steps {
                section = section.children(self.render_step(s, b, l, cx));
            }
        }
        section.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_part_header(
        &self,
        s: &Skeleton,
        b: &MapBox,
        k: usize,
        part: &Part,
        in_part: &[&Listed],
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let calls: Vec<&StepCall> = in_part
            .iter()
            .filter_map(|l| l.step.call.as_ref())
            .collect();
        let decisions: Vec<&Decision> = s
            .decisions
            .iter()
            .filter(|d| {
                d.box_id.as_deref() == Some(b.id.as_str())
                    && d.step
                        .as_deref()
                        .is_some_and(|st| in_part.iter().any(|l| l.step.id == st))
            })
            .collect();
        let mut what = vec![count(in_part.len(), "step", "steps")];
        if !calls.is_empty() {
            what.push(count(calls.len(), "call", "calls"));
        }
        if !decisions.is_empty() {
            what.push(count(decisions.len(), "decision", "decisions"));
        }
        let mark = (!decisions.is_empty()).then(|| decisions.iter().all(|d| d.answer.is_some()));
        let (box_id, part_id) = (b.id.clone(), part.id.clone());
        let s2 = s.clone();
        let target = Target::of_part(&b.id, &part.id);
        let header = div()
            .id(SharedString::from(format!(
                "skeleton-part-{}/{}",
                b.id, part.id
            )))
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .px(px(8.))
            .mt(px(4.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(open, |h| h.bg(p.surface.hsla()))
            .child(icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                px(13.),
                p.text_subtle.hsla(),
            ))
            // One line: the title shortens (whole in the tooltip), what
            // the part holds keeps its room.
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.render_words(
                        s,
                        &target,
                        format!("{} · {}", k + 1, one_line(&part.title)),
                        cx,
                    )),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "skeleton-part-what-{}/{}",
                        b.id, part.id
                    )))
                    .test_support()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child(what.join(" · ")),
            )
            .child(div().flex_1())
            .children(mark.map(|answered| decision_mark(answered, cx)))
            .tooltip({
                let tip = format!("{} · {}", k + 1, part.title.trim());
                move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx)
            })
            .on_click(
                cx.listener(move |this, _, _, cx| this.toggle_part(&s2, &box_id, &part_id, cx)),
            );
        let hover_target = target.clone();
        let row = div()
            .id(SharedString::from(format!(
                "skeleton-part-row-{}/{}",
                b.id, part.id
            )))
            .test_support()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(header.flex_1().min_w_0())
            .children(self.render_actions(s, &target, true, cx))
            .on_hover(cx.listener(move |this, hovering: &bool, _, cx| {
                if *hovering {
                    this.set_actions_on(Some(hover_target.clone()), cx);
                } else if this
                    .actions_on
                    .as_ref()
                    .is_some_and(|a| feedback::same(a, &hover_target))
                {
                    this.set_actions_on(None, cx);
                }
            }));
        let mut out = div()
            .flex()
            .flex_col()
            .child(row)
            .children(self.render_under(s, &target, cx));
        if !open {
            let mut line = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .pl(px(29.))
                .pr(px(8.))
                .pb(px(4.))
                .text_size(px(12.5))
                .text_color(p.text_muted.hsla())
                .child(div().flex_1().min_w(px(120.)).child(part.summary.clone()));
            for c in calls {
                line = line.child(call_chip(&call_target(s, c), cx));
            }
            out = out.child(line);
        }
        out.into_any_element()
    }

    /// One step row, and the decision cards at it.
    fn render_step(
        &self,
        s: &Skeleton,
        b: &MapBox,
        l: &Listed,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let all = map::links(s);
        let link = l.step.call.as_ref().and_then(|c| call_link(&all, b, c));
        let strong = !l.step.steps.is_empty() || l.step.text.trim_end().ends_with(':');
        let target = Target::of_step(&b.id, &l.step.id);
        let chip_el = l
            .step
            .call
            .as_ref()
            .map(|c| call_chip(&call_target(s, c), cx));
        let mut row = div()
            .id(SharedString::from(format!(
                "skeleton-step-{}/{}",
                b.id, l.step.id
            )))
            .test_support()
            .flex()
            .items_start()
            .gap(px(9.))
            .py(px(4.))
            .pl(px(l.depth as f32 * 22.))
            .child(
                div()
                    .flex_none()
                    .w(px(26.))
                    .flex()
                    .justify_end()
                    .font_family(m.font_mono.clone())
                    .text_size(px(11.5))
                    .line_height(px(20.))
                    .text_color(p.text_subtle.hsla())
                    .child(l.number.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .when(strong, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(self.render_words(s, &target, l.step.text.clone(), cx)),
            )
            .children(self.render_uncovered_mark(b, &l.step.id, cx))
            .children(self.render_actions(s, &target, true, cx))
            .children(chip_el);
        let hover_target = target.clone();
        row = row.on_hover(cx.listener(move |this, hovering: &bool, _, cx| {
            if *hovering {
                this.set_actions_on(Some(hover_target.clone()), cx);
            } else if this
                .actions_on
                .as_ref()
                .is_some_and(|a| feedback::same(a, &hover_target))
            {
                this.set_actions_on(None, cx);
            }
            let Some(i) = link else { return };
            let me = Hover::Link(i);
            let next = if *hovering {
                Some(me)
            } else if this.hovered.as_ref() == Some(&me) {
                None
            } else {
                this.hovered.clone()
            };
            this.set_hovered(next, cx);
        }));
        let mut out = vec![row.into_any_element()];
        let mut under = self.render_under(s, &target, cx);
        under.extend(self.render_threads(s, &target, cx));
        if !under.is_empty() {
            out.push(
                div()
                    .pl(px(35. + l.depth as f32 * 22.))
                    .flex()
                    .flex_col()
                    .children(under)
                    .into_any_element(),
            );
        }
        for d in s.decisions.iter().filter(|d| {
            d.box_id.as_deref() == Some(b.id.as_str()) && d.step.as_deref() == Some(&l.step.id)
        }) {
            out.push(
                div()
                    .pl(px(35. + l.depth as f32 * 22.))
                    .pb(px(4.))
                    .child(self.render_decision_at_step(s, d, cx))
                    .into_any_element(),
            );
        }
        out
    }

    /// "When it goes wrong": each case naming its step. Folds to one line
    /// in a box with parts.
    pub(super) fn render_failures(
        &self,
        _s: &Skeleton,
        b: &MapBox,
        as_list: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if b.failures.is_empty() {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let numbers: std::collections::HashMap<String, String> = listed(b)
            .into_iter()
            .map(|l| (l.step.id.clone(), l.number))
            .collect();
        // Focus has the room to show them open.
        let folds = !b.body.parts().is_empty() && !self.focus_mode;
        let open = !folds || self.part_open.get("#failures").copied().unwrap_or(false);
        let mut section = div()
            .id("skeleton-failures")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(fold_caption(
                "skeleton-failures-fold",
                "When it goes wrong",
                Some(count(b.failures.len(), "case", "cases")),
                folds.then_some(open),
                "#failures",
                cx,
            ));
        if open {
            for f in &b.failures {
                let at = numbers
                    .get(&f.step)
                    .map(|n| format!(" (step {n})"))
                    .unwrap_or_default();
                let text = format!("{}: {}{at}", f.when, f.then);
                let id = SharedString::from(format!("skeleton-failure-{}", f.id));
                section = section.child(if as_list {
                    div()
                        .flex()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .line_height(px(21.))
                        .child(
                            div()
                                .flex_none()
                                .text_color(p.text_subtle.hsla())
                                .child("•"),
                        )
                        .child(div().id(id).test_support().flex_1().min_w_0().child(text))
                        .into_any_element()
                } else {
                    div()
                        .id(id)
                        .test_support()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(8.))
                        .bg(p.surface.hsla())
                        .text_size(px(12.5))
                        .child(text)
                        .into_any_element()
                });
            }
        }
        Some(section.into_any_element())
    }

    /// "Data": what the box reads and writes, names in mono.
    pub(super) fn render_data(&self, b: &MapBox, cx: &mut Context<Self>) -> Option<AnyElement> {
        let data = b
            .data
            .as_ref()
            .filter(|d| !d.reads.is_empty() || !d.writes.is_empty())?;
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        // Focus has the room to show them open.
        let folds = !b.body.parts().is_empty() && !self.focus_mode;
        let open = !folds || self.part_open.get("#data").copied().unwrap_or(false);
        let names = |what: &str, list: &[String]| {
            let mut row = div().flex_1().min_w_0().flex().flex_wrap().gap(px(6.));
            for (k, n) in list.iter().enumerate() {
                row = row.child(
                    div()
                        .id(SharedString::from(format!("skeleton-data-{what}-{k}")))
                        .test_support()
                        .min_w_0()
                        .font_family(m.font_mono.clone())
                        .text_color(p.text.hsla())
                        .child(n.clone()),
                );
            }
            row
        };
        let mut section = div()
            .id("skeleton-data")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(fold_caption(
                "skeleton-data-fold",
                "Data",
                Some(format!(
                    "reads {} · writes {}",
                    data.reads.len(),
                    data.writes.len()
                )),
                folds.then_some(open),
                "#data",
                cx,
            ));
        if open {
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(12.5))
                    .text_color(p.text_muted.hsla())
                    .when(!data.reads.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child("reads")
                                .child(names("reads", &data.reads)),
                        )
                    })
                    .when(!data.writes.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child("writes")
                                .child(names("writes", &data.writes)),
                        )
                    }),
            );
        }
        Some(section.into_any_element())
    }

    /// A decision where it arises: its card while open, else its row.
    fn render_decision_at_step(
        &self,
        s: &Skeleton,
        d: &Decision,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.decision.as_deref() == Some(d.id.as_str()) {
            self.render_decision_card(s, d, cx)
        } else {
            self.render_decision_row(d, cx)
        }
    }

    pub fn toggle_fold(&mut self, key: &str, cx: &mut Context<Self>) {
        let open = self.part_open.get(key).copied().unwrap_or(false);
        self.part_open.insert(key.to_owned(), !open);
        cx.notify();
    }

    /// Open box `id` (from the side panel, a list or a chip), with the
    /// part holding `step` unfolded and the filter cleared.
    pub fn open_box_at(&mut self, id: &str, step: Option<&str>, cx: &mut Context<Self>) {
        self.filter = StepFilter::All;
        if let (Some(s), Some(step)) = (self.skeleton.clone(), step)
            && let Some(b) = s.map_box(id)
            && let Some(part) = listed(b)
                .iter()
                .find(|l| l.step.id == step)
                .and_then(|l| l.part)
        {
            self.part_open.insert(part_key(id, &part.id), true);
        }
        self.select(Some(id.to_owned()), cx);
    }
}

/// A part's fold, by its box and id: part ids are unique within a box only.
fn part_key(box_id: &str, part: &str) -> String {
    format!("{box_id}/{part}")
}

fn filter_name(f: StepFilter) -> &'static str {
    match f {
        StepFilter::All => "all",
        StepFilter::Calls => "calls",
        StepFilter::Decisions => "decisions",
        StepFilter::Failures => "failures",
    }
}

/// `text` on one line: a row that truncates still breaks at a newline.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A call chip: `›` and the target's name in mono `blue` on `blue` 10 %.
pub fn call_chip(target: &str, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(px(20.))
        .px(px(7.))
        .rounded(px(6.))
        .bg(p.blue.alpha(0.1))
        .text_color(p.blue.hsla())
        .font_family(m.font_mono.clone())
        .text_size(px(11.5))
        .max_w(px(220.))
        .child("›")
        .child(div().min_w_0().truncate().child(target.to_owned()))
        .into_any_element()
}

/// A section caption with its count on the right.
pub fn caption(label: &str, right: Option<String>, cx: &App) -> impl IntoElement {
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

/// A caption that folds its section when `open` is `Some`.
fn fold_caption(
    id: &'static str,
    label: &'static str,
    right: Option<String>,
    open: Option<bool>,
    key: &'static str,
    cx: &mut Context<SkeletonReview>,
) -> AnyElement {
    let p = cx.tokens().palette.clone();
    match open {
        None => caption(label, right, cx).into_any_element(),
        Some(open) => div()
            .id(id)
            .test_support()
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .child(icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                px(12.),
                p.text_subtle.hsla(),
            ))
            .child(div().flex_1().child(caption(label, right, cx)))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_fold(key, cx)))
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::fixture;

    #[test]
    fn steps_are_numbered_through_the_whole_box_and_branches_nest() {
        let s = fixture::refunds();
        let b = s.map_box("partial").unwrap();
        let rows: Vec<(String, usize)> = listed(b)
            .iter()
            .map(|l| (l.number.clone(), l.depth))
            .collect();
        assert_eq!(rows[0], ("1".into(), 0));
        assert!(rows.contains(&("6".into(), 0)));
        assert!(rows.contains(&("6.1".into(), 1)));
        assert!(rows.contains(&("6.2".into(), 1)));
        assert!(
            rows.contains(&("7".into(), 0)),
            "parts don't restart: {rows:?}"
        );
    }

    #[test]
    fn the_filters_keep_only_their_steps() {
        let s = fixture::refunds();
        let b = s.map_box("partial").unwrap();
        let ids = |f| -> Vec<String> {
            listed(b)
                .iter()
                .filter(|l| passes(&s, b, l.step, f))
                .map(|l| l.step.id.clone())
                .collect()
        };
        assert_eq!(ids(StepFilter::Decisions), vec!["s5"]);
        assert_eq!(ids(StepFilter::Failures), vec!["s7", "s8", "s11"]);
        assert!(ids(StepFilter::Calls).contains(&"s6b".to_owned()));
        assert_eq!(ids(StepFilter::All).len(), b.step_count());
    }

    #[test]
    fn a_call_chip_names_what_the_step_calls_and_finds_its_link() {
        let s = fixture::refunds();
        let b = s.map_box("partial").unwrap();
        let all = map::links(&s);
        let call = StepCall::Link("l-check".into());
        assert_eq!(call_target(&s, &call), "RefundPolicy.check");
        let i = call_link(&all, b, &call).unwrap();
        assert_eq!(all[i].planned.as_deref(), Some("l-check"));
    }

    #[test]
    fn a_long_signature_wraps_one_parameter_a_line() {
        let sig =
            "fun refundPartial(paymentId: PaymentId, amount: Map<String, Money>): RefundResult";
        assert_eq!(
            wrap_signature(sig),
            "fun refundPartial(\n    paymentId: PaymentId,\n    amount: Map<String, Money>,\n): RefundResult"
        );
        assert_eq!(wrap_signature("fn run(a: u64)"), "fn run(a: u64)");
    }
}
