// SPDX-License-Identifier: Apache-2.0

//! Drift in the UI (ADR 0064 §8, #1274): how the build compares with the
//! approved skeleton. A report, never a gate: nothing here blocks or
//! rewrites anything.
//!
//! The words and the one-line item rows are shared by the three places
//! that show a report: the skeleton map of an approved revision (marks on
//! the boxes and links, the side panel's list), the walkthrough player's
//! drift chip and its list, and the session panel's stage line.
//!
//! `differs` is a fact and reads `sand`; `cant_confirm` may differ and
//! reads visibly weaker: `text_subtle`, an outline instead of a fill, with
//! why in its tooltip. The agent's explanation goes with its item.

use coqo_protocol::methods::{
    lsp::{Location, Pos, Target as LspTarget, TextRange},
    skeletons::{DriftCertainty, DriftCounts, DriftItem, DriftKind, DriftReport, Skeleton, Target},
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, ClickEvent, Div, ElementId, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
        px,
    },
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use crate::codenav::Navigator;
use crate::skeleton::count;

/// What an item says, in a few words.
pub fn kind_label(k: DriftKind) -> &'static str {
    match k {
        DriftKind::BoxMissing => "not written",
        DriftKind::BoxExtra => "not in the skeleton",
        DriftKind::BoxNotRemoved => "not removed",
        DriftKind::SignatureChanged => "another signature",
        DriftKind::LinkMissing => "planned call missing",
        DriftKind::LinkUnplanned => "unplanned call",
        DriftKind::LinkNotRemoved => "call not removed",
        DriftKind::ChangeOutside => "outside every box",
    }
}

/// What an item is about, short: the symbol, the call, the file.
pub fn subject(item: &DriftItem) -> String {
    match item.kind {
        DriftKind::LinkUnplanned | DriftKind::LinkMissing | DriftKind::LinkNotRemoved => item
            .actual
            .clone()
            .or_else(|| item.expected.clone())
            .unwrap_or_default()
            .replace('`', ""),
        DriftKind::ChangeOutside => item.path.clone().unwrap_or_default(),
        _ => item
            .symbol
            .as_ref()
            .map(|s| s.qualified())
            .or_else(|| item.path.clone())
            .or_else(|| item.target.as_ref().map(Target::describe))
            .unwrap_or_default(),
    }
}

/// A link's mark on the map, short so it fits between the columns:
/// "missing", "still called", or "2 drifts"; and whether any is a fact.
pub fn link_mark_label(items: &[&DriftItem]) -> Option<(String, bool)> {
    let fact = items.iter().any(|i| is_fact(i));
    match items {
        [] => None,
        [one] => Some((
            match one.kind {
                DriftKind::LinkMissing => "missing".to_owned(),
                DriftKind::LinkNotRemoved => "still called".to_owned(),
                k => kind_label(k).to_owned(),
            },
            fact,
        )),
        many => Some((count(many.len(), "drift", "drifts"), fact)),
    }
}

/// Whether an item is a fact.
pub fn is_fact(item: &DriftItem) -> bool {
    item.certainty == DriftCertainty::Differs
}

/// The item in full, for its tooltip: its sentence, what was approved and
/// what the code has, why it can't be confirmed, and the agent's line.
pub fn tip(item: &DriftItem, agent: &str) -> String {
    let mut out = item.text.clone();
    if let Some(e) = &item.expected {
        out.push_str(&format!("\nApproved: {e}"));
    }
    if let (Some(a), DriftKind::SignatureChanged) = (&item.actual, item.kind) {
        out.push_str(&format!("\nIn the code: {a}"));
    }
    if let Some(r) = &item.reason {
        out.push_str(&format!("\nCan't confirm: {r}."));
    }
    if let Some(e) = &item.explanation {
        out.push_str(&format!("\n{agent}: {e}"));
    }
    out
}

/// The report's headline: "2 differences from the skeleton you approved
/// (r2) · 1 can't be confirmed · 3 steps no walkthrough step covers", or
/// that there is no drift, or why it wasn't checked.
pub fn headline(r: &DriftReport) -> String {
    if let Some(why) = &r.unavailable {
        return format!("Drift not checked: {why}");
    }
    if r.is_clean() {
        return format!(
            "No drift: the code matches the skeleton you approved (r{}).",
            r.revision
        );
    }
    let mut parts = vec![match r.differs() {
        0 => format!(
            "Nothing differs for certain from the skeleton you approved (r{})",
            r.revision
        ),
        n => format!(
            "{} from the skeleton you approved (r{})",
            count(n, "difference", "differences"),
            r.revision
        ),
    }];
    if r.cant_confirm() > 0 {
        parts.push(format!("{} can't be confirmed", r.cant_confirm()));
    }
    if !r.uncovered.is_empty() {
        parts.push(format!(
            "{} no walkthrough step covers",
            count(r.uncovered.len(), "approved step", "approved steps")
        ));
    }
    parts.join(" · ")
}

/// A chip's words: "2 differ · 1 can't confirm", "No drift", "Drift not
/// checked".
pub fn chip_label(c: &DriftCounts) -> String {
    if c.unavailable {
        return "Drift not checked".to_owned();
    }
    let mut parts = Vec::new();
    if c.differs > 0 {
        parts.push(format!("{} differ", c.differs));
    }
    if c.cant_confirm > 0 {
        parts.push(format!("{} can't confirm", c.cant_confirm));
    }
    if c.uncovered > 0 {
        parts.push(format!("{} uncovered", c.uncovered));
    }
    if parts.is_empty() {
        "No drift".to_owned()
    } else {
        parts.join(" · ")
    }
}

/// The session panel's words: "2 drifts", "1 drift · 1 can't confirm",
/// "no drift".
pub fn stage_label(c: &DriftCounts) -> String {
    if c.unavailable {
        return "drift not checked".to_owned();
    }
    let mut parts = Vec::new();
    if c.differs > 0 {
        parts.push(count(c.differs as usize, "drift", "drifts"));
    }
    if c.cant_confirm > 0 {
        parts.push(format!("{} can't confirm", c.cant_confirm));
    }
    if c.uncovered > 0 {
        parts.push(format!("{} uncovered", c.uncovered));
    }
    if parts.is_empty() {
        "no drift".to_owned()
    } else {
        parts.join(" · ")
    }
}

/// Where an item has its place on the map: the approved box or link it
/// names, if the revision shown has it. `box_extra` and `change_outside`
/// have none: they are listed in the side panel.
pub fn place_on_map(s: &Skeleton, item: &DriftItem) -> Option<Place> {
    let t = item.target.as_ref()?;
    if let Some(l) = &t.link {
        return s
            .links
            .iter()
            .any(|x| &x.id == l)
            .then(|| Place::Link(l.clone()));
    }
    let b = t.box_id.as_ref()?;
    s.map_box(b).is_some().then(|| Place::Box(b.clone()))
}

/// Where a drift item sits on the map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Box(String),
    Link(String),
}

/// The items on box `id`, facts first.
pub fn on_box<'a>(r: &'a DriftReport, s: &Skeleton, id: &str) -> Vec<&'a DriftItem> {
    sorted(
        r.items
            .iter()
            .filter(|i| place_on_map(s, i) == Some(Place::Box(id.to_owned())))
            .collect(),
    )
}

/// The items on planned or removed link `id`, facts first.
pub fn on_link<'a>(r: &'a DriftReport, s: &Skeleton, id: &str) -> Vec<&'a DriftItem> {
    sorted(
        r.items
            .iter()
            .filter(|i| place_on_map(s, i) == Some(Place::Link(id.to_owned())))
            .collect(),
    )
}

/// The items with no place on the map, facts first.
pub fn placeless<'a>(r: &'a DriftReport, s: &Skeleton) -> Vec<&'a DriftItem> {
    sorted(
        r.items
            .iter()
            .filter(|i| place_on_map(s, i).is_none())
            .collect(),
    )
}

fn sorted(mut v: Vec<&DriftItem>) -> Vec<&DriftItem> {
    v.sort_by_key(|i| !is_fact(i));
    v
}

/// Whether step `step` of box `b` is one no walkthrough step covers.
pub fn uncovered(r: &DriftReport, b: &str, step: &str) -> bool {
    r.uncovered
        .iter()
        .any(|t| t.box_id.as_deref() == Some(b) && t.step.as_deref() == Some(step))
}

/// The label of a box's or link's mark on the map: the one item's words,
/// or "3 drifts"; and whether any is a fact.
pub fn mark_label(items: &[&DriftItem]) -> Option<(String, bool)> {
    let fact = items.iter().any(|i| is_fact(i));
    match items {
        [] => None,
        [one] => Some((kind_label(one.kind).to_owned(), fact)),
        many => Some((count(many.len(), "drift", "drifts"), fact)),
    }
}

/// Where an item is in the code, for the [`Navigator`].
pub fn location(item: &DriftItem) -> Option<Location> {
    let (root, path) = match (&item.symbol, &item.root, &item.path) {
        (Some(s), _, _) => (s.root, s.path.clone()),
        (None, Some(r), Some(p)) => (*r, p.clone()),
        _ => return None,
    };
    let line = item
        .lines
        .map(|l| l.start)
        .or_else(|| item.symbol.as_ref().map(|s| s.start_line))
        .unwrap_or(0);
    let at = Pos { line, col: 0 };
    Some(Location {
        target: LspTarget::Workspace { root, path },
        uri: String::new(),
        range: TextRange::new(at, at),
        selection: None,
        origin: None,
        server: String::new(),
    })
}

/// Open an item's place in the code.
pub fn open(workspace: &WorkspaceId, item: &DriftItem, window: &mut Window, cx: &mut App) {
    let Some(location) = location(item) else {
        return;
    };
    let workspace = workspace.clone();
    window.defer(cx, move |window, cx| {
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, cx| {
                nav.jump(&workspace, &location, None, window, cx)
            });
        }
    });
}

/// A mark: `sand` on `sand` 14 % for a fact; an outline in `text_subtle`
/// for what can't be confirmed.
pub fn mark(label: impl Into<coqo_ui::gpui::SharedString>, fact: bool, cx: &App) -> Div {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let base = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(m.chip_height)
        .px(px(6.))
        .rounded_full()
        .text_size(m.text_label)
        .whitespace_nowrap();
    if fact {
        base.bg(p.sand.alpha(0.14))
            .text_color(p.sand.hsla())
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.into())
    } else {
        base.border_1()
            .border_color(p.text_subtle.alpha(0.5))
            .text_color(p.text_subtle.hsla())
            .child(label.into())
    }
}

/// One item as a one-line row: its marker, what it is in a few words and
/// what it is about; the agent's explanation under it; the rest in the
/// tooltip. A click opens its place in the code, when it has one.
pub fn row(
    id: impl Into<ElementId>,
    item: &DriftItem,
    agent: &str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let fact = is_fact(item);
    let tip = tip(item, agent);
    let link = location(item).is_some();
    let marker = if fact {
        icon(Icon::CircleAlert, px(12.), p.sand.hsla()).into_any_element()
    } else {
        div()
            .size(px(10.))
            .m(px(1.))
            .rounded_full()
            .border_1()
            .border_color(p.text_subtle.hsla())
            .into_any_element()
    };
    let explanation = item.explanation.clone().map(|e| {
        div()
            .pl(px(20.))
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(p.text_muted.hsla())
            .child(format!("{agent}: {e}"))
    });
    div()
        .id(id)
        .test_support()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(6.))
        .py(px(3.))
        .rounded(px(7.))
        .when(link, |d| {
            d.cursor_pointer()
                .hover(|d| d.bg(p.surface.hsla()))
                .on_click(on_click)
        })
        .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .min_w_0()
                .text_size(px(12.5))
                .child(div().flex_none().child(marker))
                .child(
                    div()
                        .flex_none()
                        .font_weight(if fact {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if fact {
                            p.sand.hsla()
                        } else {
                            p.text_subtle.hsla()
                        })
                        .child(kind_label(item.kind)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(m.font_mono.clone())
                        .text_size(px(12.))
                        .text_color(if fact {
                            p.text.hsla()
                        } else {
                            p.text_muted.hsla()
                        })
                        .child(subject(item)),
                ),
        )
        .children(explanation)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::fixture;

    #[test]
    fn the_headline_says_what_differs_what_cant_be_confirmed_and_what_is_uncovered() {
        let r = fixture::drift_report();
        assert_eq!(
            headline(&r),
            "4 differences from the skeleton you approved (r1) · 1 can't be confirmed · 1 approved step no walkthrough step covers"
        );
        assert_eq!(
            chip_label(&r.counts()),
            "4 differ · 1 can't confirm · 1 uncovered"
        );
        assert_eq!(
            stage_label(&r.counts()),
            "4 drifts · 1 can't confirm · 1 uncovered"
        );
    }

    #[test]
    fn no_drift_and_an_unavailable_report_say_so_plainly() {
        let mut r = fixture::drift_report();
        r.items.clear();
        r.uncovered.clear();
        assert_eq!(
            headline(&r),
            "No drift: the code matches the skeleton you approved (r1)."
        );
        assert_eq!(chip_label(&r.counts()), "No drift");
        r.unavailable = Some("the scope has no diff".into());
        assert_eq!(headline(&r), "Drift not checked: the scope has no diff");
        assert_eq!(chip_label(&r.counts()), "Drift not checked");
    }

    #[test]
    fn items_on_a_box_or_link_have_their_place_and_the_rest_are_listed() {
        let s = fixture::approved();
        let r = fixture::drift_report();
        assert_eq!(on_box(&r, &s, "check").len(), 1);
        assert_eq!(on_box(&r, &s, "partial").len(), 1);
        assert_eq!(on_link(&r, &s, "l-ledger").len(), 1);
        let rest: Vec<DriftKind> = placeless(&r, &s).iter().map(|i| i.kind).collect();
        assert_eq!(rest, vec![DriftKind::BoxExtra, DriftKind::ChangeOutside]);
        assert!(uncovered(&r, "partial", "s13"));
        assert!(!uncovered(&r, "partial", "s12"));
    }

    #[test]
    fn a_cant_confirm_items_tooltip_says_why_and_the_agents_line() {
        let r = fixture::drift_report();
        let weak = r.items.iter().find(|i| !is_fact(i)).unwrap();
        let t = tip(weak, "Claude");
        assert!(
            t.contains("Can't confirm: the index matches it by name only"),
            "{t}"
        );
        let explained = r.items.iter().find(|i| i.explanation.is_some()).unwrap();
        assert!(tip(explained, "Claude").contains("Claude: "));
    }

    #[test]
    fn an_item_with_a_place_in_the_code_has_a_location() {
        let r = fixture::drift_report();
        for i in &r.items {
            assert!(location(i).is_some(), "{:?}", i.kind);
        }
    }
}
