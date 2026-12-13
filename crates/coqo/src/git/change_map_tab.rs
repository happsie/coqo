// SPDX-License-Identifier: Apache-2.0

//! The `change-map` tab kind (spike #798, a prototype): the work tree's
//! change as a map. The changed symbols sit in the middle column, grouped
//! by file; the code that calls them to the left; what they call to the
//! right. A caller's ◀ adds *its* callers one column further left, a
//! callee's ▶ what *it* calls one column further right (`symbols/neighbours`),
//! and the same button folds that layer away again. Columns spread over the
//! tab's whole width. Each column is ordered by where its links land (a
//! barycentre pass towards the middle), so lines cross as little as they
//! can. Hovering a symbol brings out its links; a click opens it.
//!
//! The map is the symbol index's view, with the answers of the ready
//! language servers merged in (#1264): certain links are solid, likely ones
//! (matched by name, an import or the package) dashed, and a card known
//! only through likely links says so. A certain link a server didn't list
//! is drawn rose (disputed), and the header says per language where the
//! links came from.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use coqo_protocol::methods::syntax::SymbolKind;
use coqo_protocol::methods::{
    lsp::{Location, Pos, Target, TextRange},
    symbols::{
        self as sm, ChangeMapEdge, ChangeMapNode, ChangeMapResult, ChangeRole, EdgeConfidence,
        NeighbourDirection,
    },
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Bounds, Context, FocusHandle, FontWeight, Hsla,
        InteractiveElement as _, IntoElement, IsZero as _, ParentElement as _, PathBuilder, Pixels,
        Point, Render, ScrollEvent, ScrollHandle, SharedString, StatefulInteractiveElement as _,
        Styled as _, Task, Window, canvas, component::scroll::ScrollableElement as _, div, point,
        px,
    },
    serde_json::{Value, json},
    theme::Metrics,
    widgets::{
        ButtonKind, ButtonSize, FluentBuilder as _, Glyph, Icon, TestSupportExt as _,
        button_frame_sized, chip, glyph, icon,
    },
};

use crate::codenav::Navigator;
use crate::daemon::{Daemon, DaemonError};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "change-map";

/// The narrowest and widest a column gets.
pub const COL_MIN: f32 = 190.;
pub const COL_MAX: f32 = 290.;
/// The least room between columns, where the links run; with less, the
/// map scrolls sideways.
pub const GAP_MIN: f32 = 80.;
/// A symbol's card.
pub const NODE_H: f32 = 44.;
/// Between cards.
pub const NODE_GAP: f32 = 8.;
/// A file's heading in the middle column.
pub const HEADER_H: f32 = 26.;
/// Around the map.
pub const PAD: f32 = 24.;
/// Above the columns: their titles.
const TITLES_H: f32 = 28.;
/// The width laid out for before the tab is measured.
const DEFAULT_WIDTH: f32 = 1100.;

/// The de-duplication key of a change-map tab.
pub fn key(workspace: &WorkspaceId, root: RootId) -> String {
    format!("{workspace}/{root}")
}

/// Recreate a saved change-map tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let workspace = WorkspaceId(state.get("workspace")?.as_str()?.to_owned());
    let root = RootId(u32::try_from(state.get("root")?.as_u64()?).ok()?);
    Some(AnyTab::new(
        cx.new(|cx| ChangeMapTab::new(workspace, root, window, cx)),
    ))
}

/// Where a node's card is, in the map's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub x: f32,
    pub y: f32,
}

/// The map laid out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// Per node, in `nodes` order.
    pub nodes: Vec<Placed>,
    /// The middle column's file headings: path and where.
    pub headers: Vec<(String, Placed)>,
    /// Each column's depth and x, left to right.
    pub columns: Vec<(i32, f32)>,
    pub col_w: f32,
    pub gap: f32,
    pub width: f32,
    pub height: f32,
}

/// The column of a role in a fresh map: callers left of the change, what
/// it calls right of it.
pub fn depth_of(role: ChangeRole) -> i32 {
    match role {
        ChangeRole::Caller => -1,
        ChangeRole::Changed => 0,
        ChangeRole::Callee => 1,
    }
}

/// Lay the map out over `avail` pixels of width: one column per depth
/// (the change at 0, callers below, callees above, always at least -1..=1),
/// as wide as the room allows. The middle holds the changed symbols by file
/// and line; every other column is ordered by the mean height of its links
/// into the column next to it towards the middle, each card as close to
/// that height as the cards above it allow.
pub fn layout(map: &ChangeMapResult, depth: &[i32], avail: f32) -> Layout {
    let n = map.nodes.len();
    let lo = depth.iter().copied().min().unwrap_or(0).min(-1);
    let hi = depth.iter().copied().max().unwrap_or(0).max(1);
    let count = (hi - lo + 1) as f32;
    let room = (avail - 2. * PAD).max(0.);
    let col_w = (room / count * 0.62).clamp(COL_MIN, COL_MAX);
    let gap = ((room - count * col_w) / (count - 1.)).max(GAP_MIN);
    let x_of = |d: i32| PAD + (d - lo) as f32 * (col_w + gap);
    let columns: Vec<(i32, f32)> = (lo..=hi).map(|d| (d, x_of(d))).collect();
    let mut placed = vec![Placed { x: 0., y: 0. }; n];
    let mut done = vec![false; n];
    let mut headers = Vec::new();
    let top = PAD + TITLES_H;
    // The middle: by file, then line.
    let mut by_file: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, node) in map.nodes.iter().enumerate() {
        if depth.get(i) == Some(&0) {
            by_file.entry(node.path.as_str()).or_default().push(i);
        }
    }
    let mut y = top;
    for (path, mut ixs) in by_file {
        ixs.sort_by_key(|&i| map.nodes[i].start_line);
        headers.push((path.to_owned(), Placed { x: x_of(0), y }));
        y += HEADER_H;
        for i in ixs {
            placed[i] = Placed { x: x_of(0), y };
            done[i] = true;
            y += NODE_H + NODE_GAP;
        }
        y += NODE_GAP;
    }
    let mut bottom = y;
    // Outwards from the middle: each column after the one it links into.
    let order: Vec<i32> = (lo..0).rev().chain(1..=hi).collect();
    for d in order {
        let inner = if d < 0 { d + 1 } else { d - 1 };
        let mut column: Vec<(f32, usize)> = (0..n)
            .filter(|&i| depth.get(i) == Some(&d))
            .map(|i| {
                let ys: Vec<f32> = map
                    .edges
                    .iter()
                    .filter_map(|e| {
                        let (a, b) = (e.from as usize, e.to as usize);
                        let other = if a == i {
                            b
                        } else if b == i {
                            a
                        } else {
                            return None;
                        };
                        (done.get(other) == Some(&true) && depth.get(other) == Some(&inner))
                            .then(|| placed[other].y)
                    })
                    .collect();
                let want = if ys.is_empty() {
                    f32::MAX
                } else {
                    ys.iter().sum::<f32>() / ys.len() as f32
                };
                (want, i)
            })
            .collect();
        column.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| map.nodes[a.1].name.cmp(&map.nodes[b.1].name))
        });
        let mut next = top;
        for (want, i) in column {
            let y = if want == f32::MAX {
                next
            } else {
                want.max(next)
            };
            placed[i] = Placed { x: x_of(d), y };
            done[i] = true;
            next = y + NODE_H + NODE_GAP;
        }
        bottom = bottom.max(next);
    }
    Layout {
        nodes: placed,
        headers,
        columns,
        col_w,
        gap,
        width: (x_of(hi) + col_w + PAD).max(avail),
        height: bottom + PAD,
    }
}

/// A link to draw: from, to, and how.
#[derive(Clone, Copy, Debug)]
struct Link {
    a: (f32, f32),
    b: (f32, f32),
    /// Both ends in one column: an arc on its right, reaching this far.
    arc: Option<f32>,
    /// A fact; otherwise likely, drawn dashed.
    certain: bool,
    /// Certain by the index, not listed by the language server (#1264).
    disputed: bool,
    lit: bool,
    dim: bool,
}

fn links(map: &ChangeMapResult, layout: &Layout, hovered: Option<usize>) -> Vec<Link> {
    let mid_y = |p: Placed| p.y + NODE_H / 2.;
    let w = layout.col_w;
    map.edges
        .iter()
        .filter_map(|e| {
            let (f, t) = (e.from as usize, e.to as usize);
            let (pf, pt) = (*layout.nodes.get(f)?, *layout.nodes.get(t)?);
            let lit = hovered.is_some_and(|h| h == f || h == t);
            let dim = hovered.is_some() && !lit;
            let certain = e.confidence == EdgeConfidence::Certain;
            let (a, b, arc) = if (pf.x - pt.x).abs() < 1. {
                // Same column: out of the right side and back in.
                let reach = (20. + (pt.y - pf.y).abs() * 0.25).min(layout.gap - 20.);
                ((pf.x + w, mid_y(pf)), (pt.x + w, mid_y(pt)), Some(reach))
            } else if pf.x < pt.x {
                ((pf.x + w, mid_y(pf)), (pt.x, mid_y(pt)), None)
            } else {
                ((pf.x, mid_y(pf)), (pt.x + w, mid_y(pt)), None)
            };
            Some(Link {
                a,
                b,
                arc,
                certain,
                disputed: e.disputed,
                lit,
                dim,
            })
        })
        .collect()
}

/// Per language, where the map's links came from (#1264), on one line:
/// "Rust: index + language server · Kotlin: index, server not ready".
/// `None` when the map doesn't say (no language servers in the daemon).
pub fn sources_line(sources: &[sm::LanguageSource]) -> Option<String> {
    use sm::{LinksFrom, ServerReadiness};
    if sources.is_empty() {
        return None;
    }
    let parts: Vec<String> = sources
        .iter()
        .map(|s| {
            let name: &str = match coqo_syntax::Language::by_id(&s.language) {
                Some(l) => l.name(),
                None => &s.language,
            };
            let from = match (s.used, s.server) {
                (LinksFrom::IndexAndServer, _) if s.partial => {
                    "index + language server, not all in time"
                }
                (LinksFrom::IndexAndServer, _) => "index + language server",
                (LinksFrom::Index, ServerReadiness::Ready) => "index, server didn't answer in time",
                (LinksFrom::Index, ServerReadiness::Loading) => "index, server not ready",
                (LinksFrom::Index, ServerReadiness::Off) => "index, server off",
                (LinksFrom::Index, ServerReadiness::NotInstalled) => "index, server not installed",
                (LinksFrom::Index, ServerReadiness::None) => "index",
            };
            format!("{name}: {from}")
        })
        .collect();
    Some(parts.join(" · "))
}

/// Points along a link's curve, about 5 px apart: drawn joined for a
/// certain link, every other stretch for a likely one.
fn curve_of(l: &Link) -> Vec<(f32, f32)> {
    curve(l.a, l.b, l.arc)
}

/// Points along a link from `a` to `b`, about 5 px apart: an S-curve
/// between two columns, or with `arc`, out of one column's right side and
/// back in, reaching that far (the skeleton map draws its links the same
/// way, ADR 0064).
pub fn curve(a: (f32, f32), b: (f32, f32), arc: Option<f32>) -> Vec<(f32, f32)> {
    let (c1, c2) = match arc {
        Some(reach) => ((a.0 + reach, a.1), (b.0 + reach, b.1)),
        None => {
            let mid = (a.0 + b.0) / 2.;
            ((mid, a.1), (mid, b.1))
        }
    };
    let length = (b.0 - a.0).abs() + (b.1 - a.1).abs() + 2. * (c1.0 - a.0).abs();
    let steps = ((length / 5.).ceil() as usize).clamp(4, 600);
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let u = 1. - t;
            let (w0, w1, w2, w3) = (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t);
            (
                w0 * a.0 + w1 * c1.0 + w2 * c2.0 + w3 * b.0,
                w0 * a.1 + w1 * c1.1 + w2 * c2.1 + w3 * b.1,
            )
        })
        .collect()
}

/// A node's identity across layers: its file and where its name starts.
type NodeId = (u32, String, u32, u32);

fn id_of(n: &ChangeMapNode) -> NodeId {
    (
        n.root.0,
        n.path.clone(),
        n.range.start.line,
        n.range.start.character,
    )
}

/// One side's extra layer of a node.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layer {
    #[default]
    Closed,
    Loading,
    Open,
    /// Opened, and nothing was found.
    Empty,
}

/// What the tab knows of a node besides the node.
#[derive(Clone, Debug, Default)]
struct Slot {
    /// Its column: 0 the change, below 0 callers, above 0 callees.
    depth: i32,
    /// The node and side whose layer added it.
    origin: Option<(NodeId, NeighbourDirection)>,
    callers: Layer,
    callees: Layer,
}

/// The prototype change map of a root's work tree against `HEAD`.
pub struct ChangeMapTab {
    workspace: WorkspaceId,
    root: RootId,
    map: Option<ChangeMapResult>,
    /// Per node of `map`.
    slots: Vec<Slot>,
    layout: Layout,
    /// The width `layout` is for.
    laid_for: f32,
    /// The tab's width, as last measured.
    avail: Rc<Cell<f32>>,
    loading: bool,
    error: Option<String>,
    hovered: Option<usize>,
    /// The map's scroll position, both ways.
    scroll: ScrollHandle,
    focus: FocusHandle,
    _load: Option<Task<()>>,
    _layers: HashMap<(NodeId, NeighbourDirection), Task<()>>,
}

impl std::fmt::Debug for ChangeMapTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeMapTab")
            .field("root", &self.root)
            .field("nodes", &self.map.as_ref().map(|m| m.nodes.len()))
            .finish_non_exhaustive()
    }
}

impl ChangeMapTab {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            workspace,
            root,
            map: None,
            slots: Vec::new(),
            layout: Layout::default(),
            laid_for: 0.,
            avail: Rc::new(Cell::new(DEFAULT_WIDTH)),
            loading: false,
            error: None,
            hovered: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _load: None,
            _layers: HashMap::new(),
        };
        this.refresh(cx);
        this
    }

    /// Ask for the map again; extra layers are folded away.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx) else {
            self.error = Some("Not connected to coqod".into());
            return;
        };
        let call = daemon
            .read(cx)
            .request::<sm::ChangeMap>(sm::ChangeMapParams {
                workspace: self.workspace.clone(),
                root: self.root,
                base: None,
            });
        self.loading = true;
        self.error = None;
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(map) => this.set_map(map),
                    Err(DaemonError::NotConnected) => {
                        this.error = Some("Not connected to coqod".into())
                    }
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Show `map`, with no extra layers.
    pub fn set_map(&mut self, map: ChangeMapResult) {
        self.slots = map
            .nodes
            .iter()
            .map(|n| Slot {
                depth: depth_of(n.role),
                ..Slot::default()
            })
            .collect();
        self._layers.clear();
        self.hovered = None;
        self.map = Some(map);
        self.relayout();
    }

    fn relayout(&mut self) {
        let Some(map) = &self.map else {
            return;
        };
        let depth: Vec<i32> = self.slots.iter().map(|s| s.depth).collect();
        self.laid_for = self.avail.get();
        self.layout = layout(map, &depth, self.laid_for);
    }

    /// Shift and a vertical wheel scroll sideways, for a mouse without a
    /// horizontal wheel. Some platforms turn it into a horizontal wheel
    /// themselves (then there is no vertical delta left to take).
    fn shift_wheel(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = e.delta.pixel_delta(window.line_height());
        if !e.modifiers.shift || !delta.x.is_zero() || delta.y.is_zero() {
            return;
        }
        let at = self.scroll.offset();
        let max = self.scroll.max_offset().x;
        let x = (at.x + delta.y).clamp(-max, px(0.));
        self.scroll.set_offset(point(x, at.y));
        cx.stop_propagation();
        cx.notify();
    }

    /// How far the map is scrolled (zero or negative, as GPUI keeps it).
    #[cfg(test)]
    pub fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll.offset()
    }

    /// How far the map can scroll in each direction.
    #[cfg(test)]
    pub fn max_scroll(&self) -> Point<Pixels> {
        self.scroll.max_offset()
    }

    /// The map shown, if any.
    #[cfg(test)]
    pub fn map(&self) -> Option<&ChangeMapResult> {
        self.map.as_ref()
    }

    #[cfg(test)]
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Node `ix`'s column. For tests.
    #[cfg(test)]
    pub fn depth(&self, ix: usize) -> Option<i32> {
        self.slots.get(ix).map(|s| s.depth)
    }

    /// Node `ix`'s extra layer on `side`.
    pub fn layer(&self, ix: usize, side: NeighbourDirection) -> Layer {
        self.slots.get(ix).map_or(Layer::Closed, |s| match side {
            NeighbourDirection::Callers => s.callers,
            NeighbourDirection::Callees => s.callees,
        })
    }

    fn set_layer(&mut self, ix: usize, side: NeighbourDirection, layer: Layer) {
        if let Some(s) = self.slots.get_mut(ix) {
            match side {
                NeighbourDirection::Callers => s.callers = layer,
                NeighbourDirection::Callees => s.callees = layer,
            }
        }
    }

    fn index_of(&self, id: &NodeId) -> Option<usize> {
        self.map
            .as_ref()?
            .nodes
            .iter()
            .position(|n| id_of(n) == *id)
    }

    /// Open or fold node `ix`'s extra layer on `side`: its callers one
    /// column further out on the left, or what it calls on the right.
    pub fn toggle_layer(&mut self, ix: usize, side: NeighbourDirection, cx: &mut Context<Self>) {
        match self.layer(ix, side) {
            Layer::Loading => {}
            Layer::Open | Layer::Empty => {
                self.fold(ix, side);
                cx.notify();
            }
            Layer::Closed => self.open_layer(ix, side, cx),
        }
    }

    fn open_layer(&mut self, ix: usize, side: NeighbourDirection, cx: &mut Context<Self>) {
        let Some(node) = self.map.as_ref().and_then(|m| m.nodes.get(ix)).cloned() else {
            return;
        };
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let call = daemon
            .read(cx)
            .request::<sm::Neighbours>(sm::NeighboursParams {
                workspace: self.workspace.clone(),
                root: node.root,
                path: node.path.clone(),
                position: node.range.start,
                direction: side,
            });
        self.set_layer(ix, side, Layer::Loading);
        let id = id_of(&node);
        let task = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                let result = call.await;
                this.update(cx, |this, cx| {
                    this._layers.remove(&(id.clone(), side));
                    let Some(ix) = this.index_of(&id) else {
                        return;
                    };
                    match result {
                        Ok(layer) => this.add_layer(ix, side, layer),
                        Err(_) => this.set_layer(ix, side, Layer::Closed),
                    }
                    cx.notify();
                })
                .ok();
            }
        });
        self._layers.insert((id, side), task);
        cx.notify();
    }

    /// Add `layer` (`symbols/neighbours`' answer for node `ix`) to the map.
    pub fn add_layer(&mut self, ix: usize, side: NeighbourDirection, layer: ChangeMapResult) {
        let Some(map) = &mut self.map else {
            return;
        };
        let Some(focus) = map.nodes.get(ix).cloned() else {
            return;
        };
        let origin = (id_of(&focus), side);
        let step = match side {
            NeighbourDirection::Callers => -1,
            NeighbourDirection::Callees => 1,
        };
        let depth = self.slots[ix].depth + step;
        // The layer's nodes in the map: found by identity, or added.
        let mut at: Vec<usize> = Vec::with_capacity(layer.nodes.len());
        for (j, n) in layer.nodes.into_iter().enumerate() {
            if j == 0 {
                if side == NeighbourDirection::Callers {
                    map.nodes[ix].more_callers = n.more_callers;
                }
                at.push(ix);
                continue;
            }
            let id = id_of(&n);
            match map.nodes.iter().position(|m| id_of(m) == id) {
                Some(k) => at.push(k),
                None => {
                    at.push(map.nodes.len());
                    map.nodes.push(ChangeMapNode {
                        role: if step < 0 {
                            ChangeRole::Caller
                        } else {
                            ChangeRole::Callee
                        },
                        ..n
                    });
                    self.slots.push(Slot {
                        depth,
                        origin: Some(origin.clone()),
                        ..Slot::default()
                    });
                }
            }
        }
        for e in layer.edges {
            let (Some(&from), Some(&to)) = (at.get(e.from as usize), at.get(e.to as usize)) else {
                continue;
            };
            let (from, to) = (from as u32, to as u32);
            if !map.edges.iter().any(|x| x.from == from && x.to == to) {
                map.edges.push(ChangeMapEdge { from, to, ..e });
            }
        }
        let found = at.len() > 1;
        self.set_layer(ix, side, if found { Layer::Open } else { Layer::Empty });
        self.relayout();
    }

    /// Fold node `ix`'s layer on `side`: the nodes it added go, and the
    /// layers those had open.
    fn fold(&mut self, ix: usize, side: NeighbourDirection) {
        let Some(map) = &self.map else {
            return;
        };
        let mut gone = vec![false; map.nodes.len()];
        let mut origins = vec![(id_of(&map.nodes[ix]), side)];
        while let Some(origin) = origins.pop() {
            for (i, slot) in self.slots.iter().enumerate() {
                if !gone[i] && slot.origin.as_ref() == Some(&origin) {
                    gone[i] = true;
                    let id = id_of(&map.nodes[i]);
                    origins.push((id.clone(), NeighbourDirection::Callers));
                    origins.push((id, NeighbourDirection::Callees));
                }
            }
        }
        self.set_layer(ix, side, Layer::Closed);
        self.remove(&gone);
        self.relayout();
    }

    fn remove(&mut self, gone: &[bool]) {
        let Some(map) = &mut self.map else {
            return;
        };
        let mut remap = vec![u32::MAX; gone.len()];
        let mut nodes = Vec::new();
        let mut slots = Vec::new();
        for (i, (n, s)) in map
            .nodes
            .drain(..)
            .zip(std::mem::take(&mut self.slots))
            .enumerate()
        {
            if !gone[i] {
                remap[i] = nodes.len() as u32;
                nodes.push(n);
                slots.push(s);
            }
        }
        map.nodes = nodes;
        self.slots = slots;
        map.edges.retain_mut(|e| {
            let (f, t) = (remap[e.from as usize], remap[e.to as usize]);
            e.from = f;
            e.to = t;
            f != u32::MAX && t != u32::MAX
        });
        self.hovered = None;
    }

    /// Open node `ix`'s symbol.
    pub fn open(&self, ix: usize, window: &mut Window, cx: &mut App) {
        let Some(node) = self.map.as_ref().and_then(|m| m.nodes.get(ix)) else {
            return;
        };
        let at = |p: coqo_protocol::methods::editor::Position| Pos {
            line: p.line,
            col: p.character,
        };
        let location = Location {
            target: Target::Workspace {
                root: node.root,
                path: node.path.clone(),
            },
            uri: String::new(),
            range: TextRange::new(at(node.range.start), at(node.range.end)),
            selection: None,
            origin: None,
            server: String::new(),
        };
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            if let Some(nav) = Navigator::for_window(window, cx) {
                nav.update(cx, |nav, cx| {
                    nav.jump(&workspace, &location, None, window, cx)
                });
            }
        });
    }

    fn summary(&self) -> String {
        let Some(m) = &self.map else {
            return String::new();
        };
        let count = |f: fn(i32) -> bool| self.slots.iter().filter(|s| f(s.depth)).count();
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = vec![
            format!("vs {}", m.base),
            format!("{} changed", count(|d| d == 0)),
            plural(count(|d| d < 0), "caller", "callers"),
            plural(count(|d| d > 0), "callee", "callees"),
            plural(m.edges.len(), "link", "links"),
        ];
        if m.more_changed > 0 {
            parts.push(format!("{} more changed not shown", m.more_changed));
        }
        parts.push(if m.elapsed_ms < 1000 {
            format!("{} ms", m.elapsed_ms)
        } else {
            format!("{:.1} s", m.elapsed_ms as f32 / 1000.)
        });
        parts.join(" · ")
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let legend = |colour: Hsla, label: &'static str, dashed: bool| {
            let line = if dashed {
                div()
                    .flex()
                    .gap(px(3.))
                    .children((0..3).map(|_| div().w(px(4.)).h(px(2.)).bg(colour)))
            } else {
                div().w(px(18.)).h(px(2.)).rounded(px(1.)).bg(colour)
            };
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(line)
                .child(label)
        };
        // Where the map comes from is an explanation: it is in the legend's
        // tooltip (rule 3). What this map left out, or that the index is
        // still being built, stays on screen.
        let sources = self.map.as_ref().and_then(|m| sources_line(&m.sources));
        let served = self.map.as_ref().is_some_and(|m| {
            m.sources
                .iter()
                .any(|s| s.used == sm::LinksFrom::IndexAndServer)
        });
        let disputed = self
            .map
            .as_ref()
            .is_some_and(|m| m.edges.iter().any(|e| e.disputed));
        let note = self.map.as_ref().and_then(|m| {
            let mut parts = Vec::new();
            if m.ambiguous_calls > 0 {
                parts.push(format!(
                    "{} calls that only matched by name were left out",
                    m.ambiguous_calls
                ));
            }
            if m.truncated {
                parts.push("the callers search ran out of time".to_owned());
            }
            if m.indexing {
                parts.push("the index is still being built".to_owned());
            }
            let s = parts.join("; ");
            let mut chars = s.chars();
            let first = chars.next()?;
            Some(first.to_uppercase().chain(chars).collect::<String>())
        });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(4.))
            .mx(px(16.))
            .mt(px(12.))
            .mb(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(icon(Icon::ListTree, px(14.), p.text_muted.hsla()))
                    .child(
                        div()
                            .text_size(m.text_md)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child("Change map"),
                    )
                    .child(
                        div()
                            .id("change-map-summary")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .child(self.summary()),
                    )
                    .child(
                        div()
                            .id("change-map-legend")
                            .test_support()
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .tooltip(move |_, cx| {
                                super::pane::tooltip(
                                    if served {
                                        "From the symbol index and the ready language servers. \
                                         Dashed links are likely, not verified"
                                    } else {
                                        "From the symbol index, no language server. Dashed \
                                         links are likely, not verified"
                                    }
                                    .into(),
                                    cx,
                                )
                            })
                            .child(legend(p.blue.hsla(), "certain", false))
                            .when(disputed, |d| {
                                d.child(
                                    div()
                                        .id("change-map-disputed")
                                        .test_support()
                                        .child(legend(p.rose.hsla(), "disputed", false))
                                        .tooltip(|_, cx| {
                                            super::pane::tooltip(
                                                "Certain by the symbol index, but the language \
                                                 server didn't list it"
                                                    .into(),
                                                cx,
                                            )
                                        }),
                                )
                            })
                            .child(
                                div()
                                    .id("change-map-likely")
                                    .child(legend(p.sand.hsla(), "likely", true))
                                    .tooltip(|_, cx| {
                                        super::pane::tooltip(
                                            "Matched by name, an import or the package, \
                                             not verified: it may point at the wrong symbol"
                                                .into(),
                                            cx,
                                        )
                                    }),
                            ),
                    )
                    .child(
                        button_frame_sized(ButtonKind::Ghost, ButtonSize::Compact, cx)
                            .id("change-map-refresh")
                            .test_support()
                            .child(icon(Icon::RefreshCw, px(12.), p.text_muted.hsla()))
                            .child("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .when_some(sources, |el, line| {
                el.child(
                    div()
                        .id("change-map-sources")
                        .test_support()
                        .truncate()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(line)
                        .tooltip(|_, cx| {
                            super::pane::tooltip(
                                "Where each language's links came from. A ready language server \
                                 is asked about the symbols at the centre; one that is loading, \
                                 off or not installed is not, and Refresh asks again"
                                    .into(),
                                cx,
                            )
                        }),
                )
            })
            .when_some(note, |el, note| {
                el.child(
                    div()
                        .text_size(m.text_xs)
                        .text_color(p.text_subtle.hsla())
                        .child(note),
                )
            })
            .into_any_element()
    }

    /// The ◀ or ▶ on a card: opens or folds its layer on `side`.
    fn render_layer_button(
        &self,
        ix: usize,
        side: NeighbourDirection,
        accent: Hsla,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = cx.tokens();
        let p = t.palette.clone();
        let layer = self.layer(ix, side);
        let mark: Glyph = match (side, layer) {
            (_, Layer::Loading) => Glyph::Spinner,
            (_, Layer::Empty) => Icon::Circle.into(),
            (NeighbourDirection::Callers, Layer::Closed)
            | (NeighbourDirection::Callees, Layer::Open) => Icon::ChevronLeft.into(),
            (NeighbourDirection::Callers, Layer::Open)
            | (NeighbourDirection::Callees, Layer::Closed) => Icon::ChevronRight.into(),
        };
        let tip: SharedString = match (side, layer) {
            (_, Layer::Loading) => "Looking…".into(),
            (NeighbourDirection::Callers, Layer::Empty) => "No callers found".into(),
            (NeighbourDirection::Callees, Layer::Empty) => "Calls nothing in the workspace".into(),
            (NeighbourDirection::Callers, Layer::Closed) => "Show its callers".into(),
            (NeighbourDirection::Callers, Layer::Open) => "Hide its callers".into(),
            (NeighbourDirection::Callees, Layer::Closed) => "Show what it calls".into(),
            (NeighbourDirection::Callees, Layer::Open) => "Hide what it calls".into(),
        };
        let open = layer == Layer::Open;
        let id = match side {
            NeighbourDirection::Callers => ("change-map-callers", ix),
            NeighbourDirection::Callees => ("change-map-callees", ix),
        };
        div()
            .id(id)
            .test_support()
            .flex_none()
            .size(cx.tokens().metrics.icon_button_sm)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .when(open, |d| d.bg(accent.alpha(0.22)))
            .hover(|s| s.bg(p.surface_strong.hsla()))
            .cursor_pointer()
            .child(glyph(
                SharedString::from(format!("{}-spinner-{ix}", id.0)),
                mark,
                px(12.),
                p.text_muted.hsla(),
            ))
            .tooltip(move |_, cx| super::pane::tooltip(tip.clone(), cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_layer(ix, side, cx);
            }))
            .into_any_element()
    }

    fn render_node(&self, ix: usize, node: &ChangeMapNode, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let at = self.layout.nodes[ix];
        let depth = self.slots.get(ix).map_or(0, |s| s.depth);
        let accent = match depth.signum() {
            0 => p.peach,
            -1 => p.sage,
            _ => p.lavender,
        };
        let lit = self.hovered == Some(ix);
        let dim = self.hovered.is_some_and(|h| {
            h != ix
                && !self.map.as_ref().is_some_and(|m| {
                    m.edges.iter().any(|e| {
                        (e.from as usize == h && e.to as usize == ix)
                            || (e.to as usize == h && e.from as usize == ix)
                    })
                })
        });
        let file = node.path.rsplit('/').next().unwrap_or(&node.path);
        let place = if node.container.is_empty() {
            format!("{file}:{}", node.start_line + 1)
        } else {
            format!(
                "{} · {file}:{}",
                node.container.join("::"),
                node.start_line + 1
            )
        };
        // A caller or callee known only through likely links.
        let likely = depth != 0
            && self.map.as_ref().is_some_and(|m| {
                let mut touching = m
                    .edges
                    .iter()
                    .filter(|e| e.from as usize == ix || e.to as usize == ix)
                    .peekable();
                touching.peek().is_some()
                    && touching.all(|e| e.confidence == EdgeConfidence::Likely)
            });
        let badge = match depth {
            0 => Some((format!("+{} −{}", node.added, node.removed), accent)),
            _ if node.more_callers > 0 => Some((format!("+{} callers", node.more_callers), p.sand)),
            _ => None,
        };
        let more = (depth == 0 && node.more_callers > 0)
            .then(|| format!("+{} callers not shown", node.more_callers));
        let before = (depth < 0)
            .then(|| self.render_layer_button(ix, NeighbourDirection::Callers, accent.hsla(), cx));
        // A type calls nothing: only callables get ▶.
        let callable = matches!(
            node.kind,
            SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor
        );
        let after = (depth > 0 && callable)
            .then(|| self.render_layer_button(ix, NeighbourDirection::Callees, accent.hsla(), cx));
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(1.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(m.font_mono.clone())
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(node.name.clone()),
                    )
                    .when(likely, |d| d.child(chip("likely", p.sand, cx)))
                    .when(node.test, |d| d.child(chip("test", p.green, cx)))
                    .when_some(badge, |d, (text, colour)| {
                        d.child(
                            div()
                                .flex_none()
                                .font_family(m.font_mono.clone())
                                .text_size(m.text_label)
                                .text_color(colour.hsla())
                                .child(text),
                        )
                    }),
            )
            .child(
                div()
                    .truncate()
                    .text_size(m.text_label)
                    .line_height(Metrics::tight_line(m.text_label))
                    .text_color(p.text_subtle.hsla())
                    .child(more.unwrap_or(place)),
            );
        div()
            .id(("change-map-node", ix))
            .test_support()
            .absolute()
            .left(px(at.x))
            .top(px(at.y))
            .w(px(self.layout.col_w))
            .h(px(NODE_H))
            .pl(px(if before.is_some() { 4. } else { 10. }))
            .pr(px(if after.is_some() { 4. } else { 10. }))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(8.))
            .bg(p.panel_raised.hsla())
            .border_1()
            .border_color(if lit {
                accent.hsla()
            } else {
                accent.alpha(0.45)
            })
            .when(depth <= 0, |d| d.border_l(px(3.)))
            .when(depth > 0, |d| d.border_r(px(3.)))
            .when(dim, |d| d.opacity(0.35))
            .cursor_pointer()
            .on_hover(cx.listener(move |this, hovering: &bool, _, cx| {
                let next = if *hovering {
                    Some(ix)
                } else if this.hovered == Some(ix) {
                    None
                } else {
                    this.hovered
                };
                if next != this.hovered {
                    this.hovered = next;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.open(ix, window, cx)))
            .children(before)
            .child(text)
            .children(after)
            .into_any_element()
    }

    fn render_map(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        // Measures the tab: a new width lays the map out again.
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
        let Some(map) = &self.map else {
            return div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(measure)
                .into_any_element();
        };
        let (width, height) = (self.layout.width, self.layout.height);
        let lines = links(map, &self.layout, self.hovered);
        let (blue, sand, rose, muted) = (p.blue, p.sand, p.rose, p.text_subtle);
        let edges = canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let o = bounds.origin;
                let at = |(x, y): (f32, f32)| -> Point<Pixels> { point(o.x + px(x), o.y + px(y)) };
                // Dim and plain first, lit on top.
                let mut order: Vec<&Link> = lines.iter().collect();
                order.sort_by_key(|l| (l.lit, l.certain));
                for l in order {
                    let colour = match (l.certain, l.lit, l.dim) {
                        (_, _, true) => muted.alpha(0.12),
                        _ if l.disputed && l.lit => rose.hsla(),
                        _ if l.disputed => rose.alpha(0.65),
                        (true, true, _) => blue.hsla(),
                        (false, true, _) => sand.hsla(),
                        (true, false, _) => blue.alpha(0.65),
                        (false, false, _) => sand.alpha(0.55),
                    };
                    let width = if l.lit { 2. } else { 1.25 };
                    let mut path = PathBuilder::stroke(px(width));
                    let curve = curve_of(l);
                    if l.certain {
                        path.move_to(at(curve[0]));
                        for &q in &curve[1..] {
                            path.line_to(at(q));
                        }
                    } else {
                        // Dashed: every other stretch of the curve.
                        for (i, pair) in curve.windows(2).enumerate() {
                            if i % 2 == 0 {
                                path.move_to(at(pair[0]));
                                path.line_to(at(pair[1]));
                            }
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, colour);
                    }
                }
            },
        )
        .absolute()
        .left_0()
        .top_0()
        .w(px(width))
        .h(px(height));
        let col_w = self.layout.col_w;
        let titles: Vec<AnyElement> = self
            .layout
            .columns
            .iter()
            .map(|&(d, x)| {
                let label = match d {
                    0 => "Changed".to_owned(),
                    -1 => "Callers".to_owned(),
                    1 => "Calls".to_owned(),
                    d if d < 0 => format!("Callers · {} steps", -d),
                    d => format!("Calls · {d} steps"),
                };
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(PAD))
                    .w(px(col_w))
                    .text_size(m.text_label)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text_subtle.hsla())
                    .child(label)
                    .into_any_element()
            })
            .collect();
        let headers: Vec<AnyElement> = self
            .layout
            .headers
            .iter()
            .map(|(path, at)| {
                div()
                    .absolute()
                    .left(px(at.x))
                    .top(px(at.y))
                    .w(px(col_w))
                    .h(px(HEADER_H))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(cx.tokens().metrics.text_label)
                    .text_color(p.text_muted.hsla())
                    .child(icon(Icon::FileCode, px(12.), p.text_subtle.hsla()))
                    .child(div().truncate().child(path.clone()))
                    .into_any_element()
            })
            .collect();
        let nodes: Vec<AnyElement> = map
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| self.render_node(i, n, cx))
            .collect();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(measure)
            .child(
                div()
                    .id("change-map-scroll")
                    .test_support()
                    .size_full()
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                        this.shift_wheel(e, window, cx)
                    }))
                    .horizontal_scrollbar(&self.scroll)
                    .child(
                        div()
                            .relative()
                            .w(px(width))
                            .h(px(height))
                            .child(edges)
                            .children(titles)
                            .children(headers)
                            .children(nodes),
                    ),
            )
            .into_any_element()
    }
}

impl TabItem for ChangeMapTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        "Change map".into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(key(&self.workspace, self.root).into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "workspace": self.workspace.0, "root": self.root.0 })
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::ListTree, px(12.), p.text_muted.hsla()))
                .child("Change map")
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for ChangeMapTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if (self.avail.get() - self.laid_for).abs() > 1. {
            self.relayout();
        }
        let t = cx.tokens();
        let p = t.palette.clone();
        let message = if let Some(e) = &self.error {
            Some(format!("Couldn't map the change: {e}"))
        } else if let Some(why) = self.map.as_ref().and_then(|m| m.unavailable.clone()) {
            Some(why)
        } else if self.map.is_none() && self.loading {
            Some("Mapping the change…".into())
        } else if self.map.as_ref().is_some_and(|m| m.nodes.is_empty()) {
            Some("No code changed against HEAD.".into())
        } else {
            None
        };
        let header = self.render_header(cx);
        let body = self.render_map(cx);
        div()
            .id("change-map-tab")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            // A view is one panel (#1225).
            .bg(p.panel.hsla())
            .child(header)
            .when_some(message, |el, text| {
                el.child(
                    div()
                        .id("change-map-message")
                        .test_support()
                        .px(px(16.))
                        .pt(px(8.))
                        .text_color(p.text_subtle.hsla())
                        .child(text),
                )
            })
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::editor::{Position, Range};
    use coqo_protocol::methods::symbols::ChangeMapEdge;
    use coqo_protocol::methods::syntax::SymbolKind;

    use super::*;

    fn node(name: &str, path: &str, line: u32, role: ChangeRole) -> ChangeMapNode {
        ChangeMapNode {
            root: RootId(0),
            path: path.into(),
            name: name.into(),
            container: Vec::new(),
            kind: SymbolKind::Function,
            language: "rust".into(),
            range: Range::new(Position::new(line, 3), Position::new(line, 3)),
            start_line: line,
            end_line: line + 3,
            role,
            added: 1,
            removed: 0,
            more_callers: 0,
            test: false,
        }
    }

    fn edge(from: u32, to: u32) -> ChangeMapEdge {
        ChangeMapEdge {
            from,
            to,
            confidence: EdgeConfidence::Likely,
            sites: 1,
            source: sm::LinkSource::Index,
            disputed: false,
        }
    }

    fn sample() -> ChangeMapResult {
        ChangeMapResult {
            base: "HEAD".into(),
            nodes: vec![
                node("total", "src/cart.rs", 10, ChangeRole::Changed),
                node("place", "src/order.rs", 4, ChangeRole::Changed),
                node("checkout", "src/checkout.rs", 2, ChangeRole::Caller),
                node("sum", "src/cart.rs", 30, ChangeRole::Callee),
                node("ship", "src/ship.rs", 3, ChangeRole::Caller),
            ],
            edges: vec![edge(2, 0), edge(0, 3), edge(4, 1), edge(1, 0)],
            files: 2,
            unmapped_hunks: 0,
            more_changed: 0,
            ambiguous_calls: 0,
            truncated: false,
            indexing: false,
            unavailable: None,
            elapsed_ms: 12,
            sources: Vec::new(),
        }
    }

    fn depths(m: &ChangeMapResult) -> Vec<i32> {
        m.nodes.iter().map(|n| depth_of(n.role)).collect()
    }

    #[test]
    fn changed_symbols_sit_in_the_middle_by_file_and_the_sides_follow_their_links() {
        let m = sample();
        let l = layout(&m, &depths(&m), 1200.);
        // The middle: cart.rs's `total`, then order.rs's `place`.
        assert_eq!(l.headers.len(), 2);
        assert_eq!(l.headers[0].0, "src/cart.rs");
        assert!(l.nodes[0].y < l.nodes[1].y);
        // `checkout` calls `total`, `ship` calls `place`: in that order,
        // each level with what it calls.
        assert!(l.nodes[2].x < l.nodes[0].x && l.nodes[0].x < l.nodes[3].x);
        assert_eq!(l.nodes[2].y, l.nodes[0].y);
        assert_eq!(l.nodes[4].y, l.nodes[1].y);
        assert!(l.height > l.nodes[1].y + NODE_H);
    }

    #[test]
    fn the_columns_spread_over_the_whole_width() {
        let m = sample();
        for avail in [900., 1400., 2200.] {
            let l = layout(&m, &depths(&m), avail);
            let right = l.columns.last().unwrap().1 + l.col_w;
            assert!((avail - PAD - right).abs() < 1., "{avail}: {right}");
            assert_eq!(l.width, avail);
        }
        // Too narrow for its columns: it scrolls instead of squeezing.
        let l = layout(&m, &depths(&m), 500.);
        assert!(l.gap >= GAP_MIN && l.col_w >= COL_MIN);
        assert!(l.width > 500.);
    }

    #[test]
    fn a_layer_of_callers_goes_one_column_further_out() {
        let mut m = sample();
        // `checkout`'s own caller, `main`.
        m.nodes
            .push(node("main", "src/main.rs", 1, ChangeRole::Caller));
        m.edges.push(edge(5, 2));
        let mut d = depths(&m);
        d[5] = -2;
        let l = layout(&m, &d, 1600.);
        assert_eq!(l.columns.first().unwrap().0, -2);
        assert!(l.nodes[5].x < l.nodes[2].x);
        // Level with the caller it calls.
        assert_eq!(l.nodes[5].y, l.nodes[2].y);
    }

    #[test]
    fn cards_in_a_column_never_overlap() {
        let mut m = sample();
        // Three callers of `total`: stacked, not on top of each other.
        m.nodes.push(node("a", "src/a.rs", 1, ChangeRole::Caller));
        m.nodes.push(node("b", "src/b.rs", 1, ChangeRole::Caller));
        m.edges.push(edge(5, 0));
        m.edges.push(edge(6, 0));
        let l = layout(&m, &depths(&m), 1200.);
        let mut ys: Vec<f32> = [2, 5, 6].iter().map(|&i| l.nodes[i].y).collect();
        ys.sort_by(f32::total_cmp);
        assert!(ys.windows(2).all(|w| w[1] - w[0] >= NODE_H + NODE_GAP));
    }
}
