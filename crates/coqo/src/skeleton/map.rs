// SPDX-License-Identifier: Apache-2.0

//! The skeleton map's shape, apart from drawing it (ADR 0064, board
//! `SkelMap-Map`; many boxes: `SkelMap-Many`, `SkelMap-ManySel`, #1279).
//!
//! Three columns, as the change map lays out a diff (ADR 0052): the callers
//! Coqo computed on the left, the boxes of the change in the middle grouped
//! by file, what they call (and every existing symbol a planned link ends
//! at) on the right. Each side column is ordered by where its links land,
//! so lines cross as little as they can.
//!
//! Four kinds of link: certain and likely (Coqo's, grey, solid and dashed),
//! planned (the agent's, blue) and removed (rose, dotted).
//!
//! Above [`COMPACT_ABOVE`] boxes the map is **compact**: one 32 px row per
//! box, files fold, and while nothing is selected or hovered the links are
//! drawn per file, one plain line without a count. With a box selected or
//! hovered, its own links are drawn in full and what it doesn't touch dims.

use std::collections::{BTreeSet, HashMap, HashSet};

use coqo_protocol::methods::{
    skeletons::{BoxOrigin, GraphEnd, GraphRole, LinkKind as PlannedKind, MapBox, Skeleton},
    symbols::{EdgeConfidence, LinkSource},
    workspace::RootId,
};

/// More boxes than this and the map is compact (#1279: "above about
/// eight").
pub const COMPACT_ABOVE: usize = 8;
/// Around the map.
pub const PAD: f32 = 24.;
/// Above the columns: their captions.
pub const TITLES_H: f32 = 30.;
/// The least room between columns, where the links run.
pub const GAP_MIN: f32 = 72.;
/// A card: two lines; a compact row: one.
pub const CARD_H: f32 = 54.;
pub const ROW_H: f32 = 32.;
/// A file group's heading, and a folded file's single line.
pub const GROUP_HEAD: f32 = 30.;
pub const GROUP_FOLDED: f32 = 34.;
/// Inside a file group, around its boxes.
pub const GROUP_INSET: f32 = 12.;

/// How a link is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Coqo's, a fact: grey, solid.
    Certain,
    /// Coqo's, matched by name: grey, dashed.
    Likely,
    /// The agent's: blue.
    Planned,
    /// A call the change removes: rose, dotted.
    Removed,
}

/// One link of the map: a computed edge or a planned / removed link.
#[derive(Clone, Debug, PartialEq)]
pub struct MapLink {
    pub from: GraphEnd,
    pub to: GraphEnd,
    pub kind: Kind,
    /// The planned or removed link's id; `None` for Coqo's.
    pub planned: Option<String>,
    /// A computed link's source.
    pub source: Option<LinkSource>,
    /// The index says certain, the language server didn't list it.
    pub disputed: bool,
    /// A removed link: how the graph knows the call today.
    pub on_graph: Option<EdgeConfidence>,
}

impl MapLink {
    /// Whether it touches box `id`.
    pub fn touches_box(&self, id: &str) -> bool {
        matches!(&self.from, GraphEnd::Box(b) if b == id)
            || matches!(&self.to, GraphEnd::Box(b) if b == id)
    }

    /// Whether it touches `end`.
    pub fn touches(&self, end: &GraphEnd) -> bool {
        &self.from == end || &self.to == end
    }

    /// Its tooltip: "certain · language server", "likely · matched by
    /// name, index", "planned by the agent", "goes away".
    pub fn describe(&self) -> String {
        let source = |s: Option<LinkSource>| match s {
            Some(LinkSource::Server) => "language server",
            Some(LinkSource::Both) => "index + language server",
            _ => "index",
        };
        match self.kind {
            Kind::Certain if self.disputed => format!(
                "certain · {} · disputed: the language server didn't list it",
                source(self.source)
            ),
            Kind::Certain => format!("certain · {}", source(self.source)),
            Kind::Likely => format!("likely · matched by name, {}", source(self.source)),
            Kind::Planned => "planned by the agent".to_owned(),
            Kind::Removed => match self.on_graph {
                Some(_) => "goes away".to_owned(),
                None => "goes away · not on the graph".to_owned(),
            },
        }
    }
}

/// Every link of the map: the shown graph's edges, then the agent's.
pub fn links(s: &Skeleton) -> Vec<MapLink> {
    let mut out = Vec::new();
    let known = |end: &GraphEnd| match end {
        GraphEnd::Box(b) => s.map_box(b).is_some(),
        GraphEnd::Node(k) => s.shown_graph().is_some_and(|g| g.node(k).is_some()),
    };
    if let Some(g) = s.shown_graph() {
        for e in &g.edges {
            if !known(&e.from) || !known(&e.to) {
                continue;
            }
            out.push(MapLink {
                from: e.from.clone(),
                to: e.to.clone(),
                kind: match e.confidence {
                    EdgeConfidence::Certain => Kind::Certain,
                    EdgeConfidence::Likely => Kind::Likely,
                },
                planned: None,
                source: Some(e.source),
                disputed: e.disputed,
                on_graph: None,
            });
        }
    }
    for l in &s.links {
        if !known(&l.from) || !known(&l.to) {
            continue;
        }
        let kind = match l.kind {
            PlannedKind::Planned => Kind::Planned,
            PlannedKind::Removed => Kind::Removed,
        };
        // A removed call is drawn once, as removed, not also as Coqo's.
        if kind == Kind::Removed {
            out.retain(|m: &MapLink| !(m.planned.is_none() && m.from == l.from && m.to == l.to));
        }
        out.push(MapLink {
            from: l.from.clone(),
            to: l.to.clone(),
            kind,
            planned: Some(l.id.clone()),
            source: None,
            disputed: false,
            on_graph: l.on_graph,
        });
    }
    out
}

/// What the map is focused on: the hovered thing, else the open box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Focus {
    Box(String),
    Node(String),
    Link(usize),
}

/// What `focus` lights: the links (by index) it touches, and every end
/// they reach (with the focused box or node itself). The rest dims.
pub fn lit(all: &[MapLink], focus: Option<&Focus>) -> (BTreeSet<usize>, HashSet<GraphEnd>) {
    let mut links = BTreeSet::new();
    let mut ends = HashSet::new();
    let Some(f) = focus else {
        return (links, ends);
    };
    match f {
        Focus::Box(b) => {
            ends.insert(GraphEnd::Box(b.clone()));
        }
        Focus::Node(k) => {
            ends.insert(GraphEnd::Node(k.clone()));
        }
        Focus::Link(_) => {}
    }
    for (i, l) in all.iter().enumerate() {
        let on = match f {
            Focus::Box(b) => l.touches_box(b),
            Focus::Node(k) => l.touches(&GraphEnd::Node(k.clone())),
            Focus::Link(x) => *x == i,
        };
        if on {
            links.insert(i);
            ends.insert(l.from.clone());
            ends.insert(l.to.clone());
        }
    }
    (links, ends)
}

/// The boxes of one file, in the agent's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileGroup {
    pub root: RootId,
    pub path: String,
    /// Indexes into `Skeleton::boxes`.
    pub boxes: Vec<usize>,
    /// The change adds the file.
    pub new_file: bool,
}

impl FileGroup {
    /// Its key, for folding: `root:path`.
    pub fn key(&self) -> String {
        file_key(self.root, &self.path)
    }

    /// Its file name.
    #[cfg(test)]
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// A file's key: `root:path`.
pub fn file_key(root: RootId, path: &str) -> String {
    format!("{}:{path}", root.0)
}

/// The boxes grouped by file, files in the order their first box comes.
pub fn files(s: &Skeleton) -> Vec<FileGroup> {
    let mut out: Vec<FileGroup> = Vec::new();
    for (i, b) in s.boxes.iter().enumerate() {
        let (root, path) = b.file();
        let new_file = matches!(b.origin, BoxOrigin::New { new_file: true, .. });
        match out.iter_mut().find(|f| f.root == root && f.path == path) {
            Some(f) => {
                f.boxes.push(i);
                f.new_file |= new_file;
            }
            None => out.push(FileGroup {
                root,
                path: path.to_owned(),
                boxes: vec![i],
                new_file,
            }),
        }
    }
    out
}

/// A folded file's line: "3 boxes · 2 new".
pub fn file_summary(s: &Skeleton, f: &FileGroup) -> String {
    use coqo_protocol::methods::skeletons::BoxChange;
    let new = f
        .boxes
        .iter()
        .filter(|&&i| s.boxes[i].change == BoxChange::Add)
        .count();
    let mut parts = vec![super::count(f.boxes.len(), "box", "boxes")];
    if new > 0 {
        parts.push(format!("{new} new"));
    }
    parts.join(" · ")
}

/// Whether a decision on a box of `f` is open.
pub fn file_has_open_decision(s: &Skeleton, f: &FileGroup) -> bool {
    f.boxes.iter().any(|&i| {
        let id = &s.boxes[i].id;
        s.decisions
            .iter()
            .any(|d| d.box_id.as_ref() == Some(id) && d.answer.is_none())
    })
}

/// Whether the map is compact: more than [`COMPACT_ABOVE`] boxes.
pub fn is_compact(s: &Skeleton) -> bool {
    s.boxes.len() > COMPACT_ABOVE
}

/// A placed rectangle, in the map's own coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn mid_y(&self) -> f32 {
        self.y + self.h / 2.
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    #[cfg(test)]
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// Which column a computed node sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// The map laid out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub compact: bool,
    /// The columns' x and width: left, middle (the file groups), right.
    pub left: (f32, f32),
    pub middle: (f32, f32),
    pub right: (f32, f32),
    /// Computed nodes by key.
    pub nodes: HashMap<String, (Side, Rect)>,
    /// Boxes in an open file, by id.
    pub boxes: HashMap<String, Rect>,
    /// The file groups, in [`files`] order: where, and whether folded.
    pub groups: Vec<(Rect, bool)>,
    pub width: f32,
    pub height: f32,
}

/// Lay `s` out over `avail` pixels of width, with the files in `folded`
/// (by [`file_key`]) folded. Folding only takes effect in a compact map.
pub fn layout(s: &Skeleton, folded: &BTreeSet<String>, avail: f32) -> Layout {
    let compact = is_compact(s);
    let files = files(s);
    let room = (avail - 2. * PAD).max(0.);
    let side_w = (room * 0.2).clamp(170., 250.);
    let mid_w = (room * 0.3).clamp(240., 400.);
    let gap = ((room - 2. * side_w - mid_w) / 2.).max(GAP_MIN);
    let left = (PAD, side_w);
    let middle = (PAD + side_w + gap, mid_w);
    let right = (middle.0 + mid_w + gap, side_w);
    let top = PAD + TITLES_H;
    let (card_h, box_gap, node_gap, group_gap) = if compact {
        (ROW_H, 6., 12., 8.)
    } else {
        (CARD_H, 12., 20., 14.)
    };
    // The middle: file groups, one box per row.
    let mut boxes = HashMap::new();
    let mut groups = Vec::new();
    let mut y = top;
    for f in &files {
        let fold = compact && folded.contains(&f.key());
        let h = if fold {
            GROUP_FOLDED
        } else {
            GROUP_HEAD
                + f.boxes.len() as f32 * card_h
                + (f.boxes.len().saturating_sub(1)) as f32 * box_gap
                + GROUP_INSET
        };
        let frame = Rect {
            x: middle.0,
            y,
            w: mid_w,
            h,
        };
        if !fold {
            let mut by = y + GROUP_HEAD;
            for &i in &f.boxes {
                boxes.insert(
                    s.boxes[i].id.clone(),
                    Rect {
                        x: middle.0 + GROUP_INSET,
                        y: by,
                        w: mid_w - 2. * GROUP_INSET,
                        h: card_h,
                    },
                );
                by += card_h + box_gap;
            }
        }
        groups.push((frame, fold));
        y += h + group_gap;
    }
    let mut bottom = y;
    // Where a box's links land: its row, or its folded file's line.
    let box_y = |id: &str| -> Option<f32> {
        if let Some(r) = boxes.get(id) {
            return Some(r.mid_y());
        }
        let fi = files
            .iter()
            .position(|f| f.boxes.iter().any(|&i| s.boxes[i].id == id))?;
        Some(groups[fi].0.mid_y())
    };
    let all = links(s);
    let mut nodes = HashMap::new();
    if let Some(g) = s.shown_graph() {
        for (side, (x, w)) in [(Side::Left, left), (Side::Right, right)] {
            let mut column: Vec<(f32, &str, String)> = g
                .nodes
                .iter()
                .filter(|n| {
                    let on_left = n.role == GraphRole::Caller;
                    (side == Side::Left) == on_left
                })
                .map(|n| {
                    let end = GraphEnd::Node(n.key.clone());
                    let ys: Vec<f32> = all
                        .iter()
                        .filter(|l| l.touches(&end))
                        .filter_map(|l| {
                            let other = if l.from == end { &l.to } else { &l.from };
                            match other {
                                GraphEnd::Box(b) => box_y(b),
                                GraphEnd::Node(_) => None,
                            }
                        })
                        .collect();
                    let want = if ys.is_empty() {
                        f32::MAX
                    } else {
                        ys.iter().sum::<f32>() / ys.len() as f32
                    };
                    (want, n.symbol.name.as_str(), n.key.clone())
                })
                .collect();
            column.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)));
            let mut next = top;
            for (want, _, key) in column {
                let y = if want == f32::MAX {
                    next
                } else {
                    (want - card_h / 2.).max(next)
                };
                nodes.insert(key, (side, Rect { x, y, w, h: card_h }));
                next = y + card_h + node_gap;
            }
            bottom = bottom.max(next);
        }
    }
    Layout {
        compact,
        left,
        middle,
        right,
        nodes,
        boxes,
        groups,
        width: (right.0 + right.1 + PAD).max(avail),
        height: bottom + PAD,
    }
}

/// Where a link starts and ends, and whether it arcs out of the middle
/// column (both ends boxes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Route {
    pub a: (f32, f32),
    pub b: (f32, f32),
    pub arc: Option<f32>,
}

/// A link's end as drawn: a box row, a folded file's line, or a node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    Box(String),
    File(usize),
    Node(String),
}

impl Layout {
    /// Where `end` is drawn: its box row, the line of its folded file, or
    /// its node.
    pub fn anchor(&self, s: &Skeleton, files: &[FileGroup], end: &GraphEnd) -> Option<Anchor> {
        match end {
            GraphEnd::Node(k) => self.nodes.contains_key(k).then(|| Anchor::Node(k.clone())),
            GraphEnd::Box(b) if self.boxes.contains_key(b) => Some(Anchor::Box(b.clone())),
            GraphEnd::Box(b) => files
                .iter()
                .position(|f| f.boxes.iter().any(|&i| &s.boxes[i].id == b))
                .map(Anchor::File),
        }
    }

    fn rect(&self, a: &Anchor) -> Option<(Option<Side>, Rect)> {
        match a {
            Anchor::Box(b) => self.boxes.get(b).map(|r| (None, *r)),
            Anchor::File(i) => self.groups.get(*i).map(|(r, _)| (None, *r)),
            Anchor::Node(k) => self.nodes.get(k).map(|(s, r)| (Some(*s), *r)),
        }
    }

    /// The route of a link from `from` to `to`, with `spread` px of
    /// vertical offset at each end (links sharing a card fan out).
    pub fn route(&self, from: &Anchor, to: &Anchor, spread: (f32, f32)) -> Option<Route> {
        let (fs, fr) = self.rect(from)?;
        let (ts, tr) = self.rect(to)?;
        let ya = fr.mid_y() + spread.0;
        let yb = tr.mid_y() + spread.1;
        let gap = self.right.0 - (self.middle.0 + self.middle.1);
        Some(match (fs, ts) {
            // Both in the middle: out of the right side and back in.
            (None, None) => {
                let reach = (24. + (yb - ya).abs() * 0.25).min(gap - 16.).max(16.);
                Route {
                    a: (fr.right(), ya),
                    b: (tr.right(), yb),
                    arc: Some(reach),
                }
            }
            (Some(Side::Left), _) => Route {
                a: (fr.right(), ya),
                b: (tr.x, yb),
                arc: None,
            },
            (_, Some(Side::Left)) => Route {
                a: (fr.x, ya),
                b: (tr.right(), yb),
                arc: None,
            },
            (None, Some(Side::Right)) | (Some(Side::Right), Some(Side::Right)) => Route {
                a: (fr.right(), ya),
                b: (tr.x, yb),
                arc: None,
            },
            (Some(Side::Right), None) => Route {
                a: (fr.x, ya),
                b: (tr.right(), yb),
                arc: None,
            },
        })
    }
}

/// What the map draws while nothing (or something) is selected or
/// hovered.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    /// The links, each with its two anchors; `None` link index for a
    /// compact map's per-file line.
    pub lines: Vec<(Option<usize>, Anchor, Anchor, Option<Kind>)>,
}

/// The lines to draw. A compact map with nothing in `focus` draws one plain
/// line per caller and file, and per file and what it calls, with no count;
/// with a box in `focus`, only that box's links, in full. A map that is not
/// compact draws every link.
pub fn drawn(
    s: &Skeleton,
    files: &[FileGroup],
    layout: &Layout,
    all: &[MapLink],
    focus: Option<&str>,
) -> Drawn {
    let mut lines = Vec::new();
    if layout.compact && focus.is_none() {
        let file_of = |end: &GraphEnd| -> Option<Anchor> {
            match end {
                GraphEnd::Box(b) => files
                    .iter()
                    .position(|f| f.boxes.iter().any(|&i| &s.boxes[i].id == b))
                    .map(Anchor::File),
                GraphEnd::Node(k) => layout
                    .nodes
                    .contains_key(k)
                    .then(|| Anchor::Node(k.clone())),
            }
        };
        let mut seen = BTreeSet::new();
        for l in all {
            let (Some(a), Some(b)) = (file_of(&l.from), file_of(&l.to)) else {
                continue;
            };
            if a == b {
                continue;
            }
            let key = format!("{a:?}>{b:?}");
            if seen.insert(key) {
                lines.push((None, a, b, None));
            }
        }
        return Drawn { lines };
    }
    for (i, l) in all.iter().enumerate() {
        if layout.compact && focus.is_some_and(|f| !l.touches_box(f)) {
            continue;
        }
        let (Some(a), Some(b)) = (
            layout.anchor(s, files, &l.from),
            layout.anchor(s, files, &l.to),
        ) else {
            continue;
        };
        if a == b {
            continue;
        }
        lines.push((Some(i), a, b, Some(l.kind)));
    }
    Drawn { lines }
}

/// The pieces of `points` to stroke for a dash pattern of `on` px drawn and
/// `off` px left out (`off == 0`: one solid piece).
pub fn dashes(points: &[(f32, f32)], on: f32, off: f32) -> Vec<Vec<(f32, f32)>> {
    if off <= 0. || points.len() < 2 {
        return vec![points.to_vec()];
    }
    let mut out = Vec::new();
    let mut current: Vec<(f32, f32)> = vec![points[0]];
    let mut drawing = true;
    let mut left = on;
    for w in points.windows(2) {
        let (mut p, q) = (w[0], w[1]);
        let mut seg = ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt();
        while seg > 0. {
            if seg < left {
                left -= seg;
                if drawing {
                    current.push(q);
                }
                seg = 0.;
            } else {
                let t = left / seg;
                let cut = (p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t);
                if drawing {
                    current.push(cut);
                    out.push(std::mem::take(&mut current));
                } else {
                    current = vec![cut];
                }
                drawing = !drawing;
                seg -= left;
                p = cut;
                left = if drawing { on } else { off };
            }
        }
    }
    if drawing && current.len() > 1 {
        out.push(current);
    }
    out
}

/// A small open arrowhead at the end of `points`: two strokes, `size` px.
pub fn arrowhead(points: &[(f32, f32)], size: f32) -> [(f32, f32); 3] {
    let n = points.len();
    let tip = points[n - 1];
    // Back along the curve about `size` px, for a steady direction.
    let mut back = points[0];
    for &p in points.iter().rev() {
        if ((tip.0 - p.0).powi(2) + (tip.1 - p.1).powi(2)).sqrt() >= size {
            back = p;
            break;
        }
    }
    let (dx, dy) = (tip.0 - back.0, tip.1 - back.1);
    let len = (dx * dx + dy * dy).sqrt().max(0.001);
    let (ux, uy) = (dx / len, dy / len);
    let (nx, ny) = (-uy, ux);
    let half = size * 0.6;
    [
        (tip.0 - ux * size + nx * half, tip.1 - uy * size + ny * half),
        tip,
        (tip.0 - ux * size - nx * half, tip.1 - uy * size - ny * half),
    ]
}

/// What a box holds, for a card's second line or a compact row's tooltip:
/// "7 steps · 4 calls · 1 decision", "16 steps in 4 parts · 5 calls",
/// "field · Money, starts at zero", or a touched box's note.
pub fn inside(s: &Skeleton, b: &MapBox) -> String {
    use coqo_protocol::methods::skeletons::{BoxChange, NewKind};
    let steps = b.step_count();
    let calls = b
        .body
        .all_steps()
        .iter()
        .filter(|(_, at)| at.step.call.is_some())
        .count();
    let decisions = s
        .decisions
        .iter()
        .filter(|d| d.box_id.as_deref() == Some(b.id.as_str()))
        .count();
    if steps == 0 {
        if let BoxOrigin::New { kind, .. } = &b.origin
            && matches!(kind, NewKind::Field | NewKind::Constant)
        {
            return format!("{} · {}", kind.as_str(), b.note);
        }
        return match b.change {
            BoxChange::Remove => format!("goes: {}", b.note),
            BoxChange::Modify => format!("changes: {}", b.note),
            BoxChange::Add => b.note.clone(),
        };
    }
    let mut parts = vec![match b.body.parts().len() {
        0 => super::count(steps, "step", "steps"),
        n => format!(
            "{} in {}",
            super::count(steps, "step", "steps"),
            super::count(n, "part", "parts")
        ),
    }];
    parts.push(match calls {
        0 => "no calls".to_owned(),
        n => super::count(n, "call", "calls"),
    });
    if decisions > 0 {
        parts.push(super::count(decisions, "decision", "decisions"));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::fixture;

    #[test]
    fn boxes_group_by_file_in_the_agents_order() {
        let s = fixture::refunds();
        let names: Vec<(String, usize, bool)> = files(&s)
            .iter()
            .map(|f| (f.name().to_owned(), f.boxes.len(), f.new_file))
            .collect();
        assert_eq!(
            names,
            vec![
                ("RefundService.kt".to_owned(), 2, false),
                ("RefundPolicy.kt".to_owned(), 1, true),
                ("Payment.kt".to_owned(), 1, false),
            ]
        );
    }

    #[test]
    fn the_four_kinds_of_link_are_drawn_from_the_graph_and_the_agents_links() {
        let s = fixture::refunds();
        let kinds: Vec<Kind> = links(&s).iter().map(|l| l.kind).collect();
        for k in [Kind::Certain, Kind::Likely, Kind::Planned, Kind::Removed] {
            assert!(kinds.contains(&k), "{k:?} in {kinds:?}");
        }
        // A removed call is drawn once, as removed.
        let all = links(&s);
        for r in all.iter().filter(|l| l.kind == Kind::Removed) {
            let same = all
                .iter()
                .filter(|l| l.from == r.from && l.to == r.to)
                .count();
            assert_eq!(same, 1);
        }
    }

    #[test]
    fn callers_sit_left_and_callees_right_and_never_overlap() {
        let s = fixture::refunds();
        let l = layout(&s, &BTreeSet::new(), 1100.);
        assert!(!l.compact);
        let mut left: Vec<Rect> = Vec::new();
        for (side, r) in l.nodes.values() {
            match side {
                Side::Left => {
                    assert!(r.right() <= l.middle.0);
                    left.push(*r);
                }
                Side::Right => assert!(r.x >= l.middle.0 + l.middle.1),
            }
        }
        left.sort_by(|a, b| a.y.total_cmp(&b.y));
        for w in left.windows(2) {
            assert!(w[0].bottom() <= w[1].y, "{w:?}");
        }
        // Every box is in its file's frame.
        for (fi, f) in files(&s).iter().enumerate() {
            let (frame, folded) = l.groups[fi];
            assert!(!folded);
            for &i in &f.boxes {
                let r = l.boxes[&s.boxes[i].id];
                assert!(r.y >= frame.y && r.bottom() <= frame.bottom());
            }
        }
    }

    #[test]
    fn above_eight_boxes_the_map_is_compact_and_rows_are_one_line() {
        assert!(!is_compact(&fixture::refunds()));
        let s = fixture::many();
        assert!(s.boxes.len() > COMPACT_ABOVE);
        let l = layout(&s, &BTreeSet::new(), 1300.);
        assert!(l.compact);
        assert!(l.boxes.values().all(|r| r.h == ROW_H));
    }

    #[test]
    fn a_folded_file_is_one_line_and_its_boxes_land_on_it() {
        let s = fixture::many();
        let fs = files(&s);
        let folded: BTreeSet<String> = [fs[2].key()].into();
        let l = layout(&s, &folded, 1300.);
        assert_eq!(l.groups[2], (l.groups[2].0, true));
        assert_eq!(l.groups[2].0.h, GROUP_FOLDED);
        for &i in &fs[2].boxes {
            assert!(!l.boxes.contains_key(&s.boxes[i].id));
            assert_eq!(
                l.anchor(&s, &fs, &GraphEnd::Box(s.boxes[i].id.clone())),
                Some(Anchor::File(2))
            );
        }
    }

    #[test]
    fn a_folded_file_says_what_is_inside_and_whether_a_decision_is_open() {
        let s = fixture::many();
        let fs = files(&s);
        let payment = fs.iter().find(|f| f.name() == "Payment.kt").unwrap();
        assert_eq!(file_summary(&s, payment), "3 boxes · 2 new");
        assert!(!file_has_open_decision(&s, payment));
        let export = fs.iter().find(|f| f.name() == "RefundExport.kt").unwrap();
        assert_eq!(file_summary(&s, export), "1 box");
        assert!(file_has_open_decision(&s, export));
    }

    #[test]
    fn compact_with_nothing_selected_draws_one_plain_line_per_file() {
        let s = fixture::many();
        let fs = files(&s);
        let l = layout(&s, &BTreeSet::new(), 1300.);
        let all = links(&s);
        let d = drawn(&s, &fs, &l, &all, None);
        assert!(!d.lines.is_empty());
        let mut pairs = BTreeSet::new();
        for (link, a, b, kind) in &d.lines {
            assert_eq!(*link, None);
            assert_eq!(*kind, None, "plain, no kind");
            assert!(
                matches!(a, Anchor::File(_)) || matches!(b, Anchor::File(_)),
                "every line ends at a file: {a:?} {b:?}"
            );
            assert!(pairs.insert(format!("{a:?}{b:?}")), "one line per pair");
        }
    }

    #[test]
    fn compact_with_a_box_selected_draws_its_own_links_in_full() {
        let s = fixture::many();
        let fs = files(&s);
        let l = layout(&s, &BTreeSet::new(), 1300.);
        let all = links(&s);
        let d = drawn(&s, &fs, &l, &all, Some("refund"));
        assert!(!d.lines.is_empty());
        for (link, ..) in &d.lines {
            let link = &all[link.expect("a real link")];
            assert!(link.touches_box("refund"));
        }
        let kinds: BTreeSet<String> = d
            .lines
            .iter()
            .map(|(_, _, _, k)| format!("{k:?}"))
            .collect();
        assert!(kinds.len() > 1, "real kinds: {kinds:?}");
    }

    #[test]
    fn hovering_a_box_lights_its_links_and_what_they_reach() {
        let s = fixture::refunds();
        let all = links(&s);
        let (lit_links, ends) = lit(&all, Some(&Focus::Box("check".into())));
        // check: called by partial, calls amount.
        assert_eq!(lit_links.len(), 2);
        assert!(ends.contains(&GraphEnd::Box("partial".into())));
        assert!(ends.contains(&GraphEnd::Box("amount".into())));
        assert!(
            !ends.contains(&GraphEnd::Box("refund".into())),
            "refund dims"
        );
        let caller = GraphEnd::Node(fixture::key(
            "api/RefundController.kt",
            "RefundController.refund",
            18,
        ));
        assert!(!ends.contains(&caller), "a caller of refund dims");
        let (none, _) = lit(&all, None);
        assert!(none.is_empty());
    }

    #[test]
    fn dashes_alternate_drawn_and_left_out() {
        let line = [(0., 0.), (20., 0.)];
        let d = dashes(&line, 4., 4.);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0], vec![(0., 0.), (4., 0.)]);
        assert_eq!(d[1], vec![(8., 0.), (12., 0.)]);
        assert_eq!(dashes(&line, 4., 0.).len(), 1);
    }
}
