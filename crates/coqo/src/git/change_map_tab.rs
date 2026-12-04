// SPDX-License-Identifier: Apache-2.0

//! The `change-map` tab kind (spike #798, a prototype): the work tree's
//! change as a map. The changed symbols sit in the middle, grouped by file;
//! the code that calls them on the left; what they call on the right. Each
//! side is ordered by where its links land (a barycentre pass), so lines
//! cross as little as they can. Hovering a symbol brings out its links; a
//! click opens it.
//!
//! The map is `symbols/changeMap`: the index's view, no language server.

use std::collections::BTreeMap;

use coqo_protocol::methods::{
    lsp::{Location, Pos, Target, TextRange},
    symbols::{self as sm, ChangeMapNode, ChangeMapResult, ChangeRole, EdgeConfidence},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Bounds, Context, FocusHandle, FontWeight, Hsla,
        InteractiveElement as _, IntoElement, ParentElement as _, PathBuilder, Pixels, Point,
        Render, SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, canvas,
        div, point, px,
    },
    serde_json::{Value, json},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use crate::codenav::Navigator;
use crate::daemon::{Daemon, DaemonError};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "change-map";

/// A column's width.
pub const COL_W: f32 = 220.;
/// The room between columns, where the links run.
pub const GAP: f32 = 100.;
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
    pub width: f32,
    pub height: f32,
}

/// The x of a role's column.
pub fn column_x(role: ChangeRole) -> f32 {
    match role {
        ChangeRole::Caller => PAD,
        ChangeRole::Changed => PAD + COL_W + GAP,
        ChangeRole::Callee => PAD + 2. * (COL_W + GAP),
    }
}

/// Lay the map out: the changed symbols by file and line in the middle,
/// then each side ordered by the mean height of what it links to, each card
/// as close to that height as the cards above it allow.
pub fn layout(map: &ChangeMapResult) -> Layout {
    let n = map.nodes.len();
    let mut placed = vec![Placed { x: 0., y: 0. }; n];
    let mut headers = Vec::new();
    let top = PAD + TITLES_H;
    // The middle: by file, then line.
    let mut by_file: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, node) in map.nodes.iter().enumerate() {
        if node.role == ChangeRole::Changed {
            by_file.entry(node.path.as_str()).or_default().push(i);
        }
    }
    let mut y = top;
    let mid = column_x(ChangeRole::Changed);
    for (path, mut ixs) in by_file {
        ixs.sort_by_key(|&i| map.nodes[i].start_line);
        headers.push((path.to_owned(), Placed { x: mid, y }));
        y += HEADER_H;
        for i in ixs {
            placed[i] = Placed { x: mid, y };
            y += NODE_H + NODE_GAP;
        }
        y += NODE_GAP;
    }
    let mut bottom = y;
    // The sides, by the mean centre of their links into the middle.
    for role in [ChangeRole::Caller, ChangeRole::Callee] {
        let mut side: Vec<(f32, usize)> = map
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.role == role)
            .map(|(i, _)| {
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
                        (map.nodes.get(other)?.role == ChangeRole::Changed).then(|| placed[other].y)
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
        side.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| map.nodes[a.1].name.cmp(&map.nodes[b.1].name))
        });
        let x = column_x(role);
        let mut next = top;
        for (want, i) in side {
            let y = if want == f32::MAX {
                next
            } else {
                want.max(next)
            };
            placed[i] = Placed { x, y };
            next = y + NODE_H + NODE_GAP;
        }
        bottom = bottom.max(next);
    }
    Layout {
        nodes: placed,
        headers,
        width: column_x(ChangeRole::Callee) + COL_W + PAD,
        height: bottom + PAD,
    }
}

/// A link to draw: from, to, and how.
#[derive(Clone, Copy, Debug)]
struct Link {
    a: (f32, f32),
    b: (f32, f32),
    /// Both ends in the middle column: an arc on its right.
    arc: bool,
    /// A fact; otherwise likely, drawn dashed.
    certain: bool,
    lit: bool,
    dim: bool,
}

fn links(map: &ChangeMapResult, layout: &Layout, hovered: Option<usize>) -> Vec<Link> {
    let mid_y = |p: Placed| p.y + NODE_H / 2.;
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
                ((pf.x + COL_W, mid_y(pf)), (pt.x + COL_W, mid_y(pt)), true)
            } else if pf.x < pt.x {
                ((pf.x + COL_W, mid_y(pf)), (pt.x, mid_y(pt)), false)
            } else {
                ((pf.x, mid_y(pf)), (pt.x + COL_W, mid_y(pt)), false)
            };
            Some(Link {
                a,
                b,
                arc,
                certain,
                lit,
                dim,
            })
        })
        .collect()
}

/// Points along a link's curve, about 5 px apart: drawn joined for a
/// certain link, every other stretch for a likely one.
fn curve_of(l: &Link) -> Vec<(f32, f32)> {
    let (a, b) = (l.a, l.b);
    let (c1, c2) = if l.arc {
        let reach = (20. + (b.1 - a.1).abs() * 0.25).min(GAP - 20.);
        ((a.0 + reach, a.1), (b.0 + reach, b.1))
    } else {
        let mid = (a.0 + b.0) / 2.;
        ((mid, a.1), (mid, b.1))
    };
    let length = (b.0 - a.0).abs() + (b.1 - a.1).abs() + 2. * (c1.0 - a.0).abs();
    let steps = ((length / 5.).ceil() as usize).clamp(4, 400);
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

/// The prototype change map of a root's work tree against `HEAD`.
pub struct ChangeMapTab {
    workspace: WorkspaceId,
    root: RootId,
    map: Option<ChangeMapResult>,
    layout: Layout,
    loading: bool,
    error: Option<String>,
    hovered: Option<usize>,
    focus: FocusHandle,
    _load: Option<Task<()>>,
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
            layout: Layout::default(),
            loading: false,
            error: None,
            hovered: None,
            focus: cx.focus_handle(),
            _load: None,
        };
        this.refresh(cx);
        this
    }

    /// Ask for the map again.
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

    /// Show `map`.
    pub fn set_map(&mut self, map: ChangeMapResult) {
        self.layout = layout(&map);
        self.hovered = None;
        self.map = Some(map);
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
        let count = |r| m.nodes.iter().filter(|n| n.role == r).count();
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = vec![
            format!("vs {}", m.base),
            format!("{} changed", count(ChangeRole::Changed)),
            plural(count(ChangeRole::Caller), "caller", "callers"),
            plural(count(ChangeRole::Callee), "callee", "callees"),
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
        let note = self.map.as_ref().map(|m| {
            let mut s = String::from(
                "From the symbol index, no language server. Dashed links are likely, not verified",
            );
            if m.ambiguous_calls > 0 {
                s.push_str(&format!(
                    "; {} calls that only matched by name were left out",
                    m.ambiguous_calls
                ));
            }
            if m.truncated {
                s.push_str("; the callers search ran out of time");
            }
            if m.indexing {
                s.push_str("; the index is still being built");
            }
            s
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
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_size(m.text_xs)
                            .text_color(p.text_subtle.hsla())
                            .child(legend(p.blue.hsla(), "certain", false))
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
                        div()
                            .id("change-map-refresh")
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(8.))
                            .text_size(m.text_xs)
                            .text_color(p.text_muted.hsla())
                            .cursor_pointer()
                            .hover(|s| s.bg(p.surface_strong.hsla()))
                            .child(icon(Icon::RefreshCw, px(12.), p.text_muted.hsla()))
                            .child("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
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

    fn render_node(&self, ix: usize, node: &ChangeMapNode, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let at = self.layout.nodes[ix];
        let accent = match node.role {
            ChangeRole::Changed => p.peach,
            ChangeRole::Caller => p.sage,
            ChangeRole::Callee => p.lavender,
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
        let test = node.test;
        // A caller or callee known only through likely links.
        let likely = node.role != ChangeRole::Changed
            && self.map.as_ref().is_some_and(|m| {
                let mut touching = m
                    .edges
                    .iter()
                    .filter(|e| e.from as usize == ix || e.to as usize == ix)
                    .peekable();
                touching.peek().is_some()
                    && touching.all(|e| e.confidence == EdgeConfidence::Likely)
            });
        let badge = match node.role {
            ChangeRole::Changed => Some((format!("+{} −{}", node.added, node.removed), accent)),
            _ if node.more_callers > 0 => Some((format!("+{} callers", node.more_callers), p.sand)),
            _ => None,
        };
        let more = (node.role == ChangeRole::Changed && node.more_callers > 0)
            .then(|| format!("+{} callers not shown", node.more_callers));
        div()
            .id(("change-map-node", ix))
            .test_support()
            .absolute()
            .left(px(at.x))
            .top(px(at.y))
            .w(px(COL_W))
            .h(px(NODE_H))
            .px(px(10.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(1.))
            .rounded(px(8.))
            .bg(p.panel_raised.hsla())
            .border_1()
            .border_color(if lit {
                accent.hsla()
            } else {
                accent.alpha(0.45)
            })
            .border_l(px(3.))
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
                    .when(likely, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .rounded(px(5.))
                                .bg(p.sand.alpha(0.16))
                                .text_size(px(10.))
                                .text_color(p.sand.hsla())
                                .child("likely"),
                        )
                    })
                    .when(test, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .rounded(px(5.))
                                .bg(p.green.alpha(0.16))
                                .text_size(px(10.))
                                .text_color(p.green.hsla())
                                .child("test"),
                        )
                    })
                    .when_some(badge, |d, (text, colour)| {
                        d.child(
                            div()
                                .flex_none()
                                .font_family(m.font_mono.clone())
                                .text_size(px(10.5))
                                .text_color(colour.hsla())
                                .child(text),
                        )
                    }),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(p.text_subtle.hsla())
                    .child(more.unwrap_or(place)),
            )
            .into_any_element()
    }

    fn render_map(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let Some(map) = &self.map else {
            return div().into_any_element();
        };
        let (width, height) = (self.layout.width, self.layout.height);
        let lines = links(map, &self.layout, self.hovered);
        let (blue, sand, muted) = (p.blue, p.sand, p.text_subtle);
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
        let title = |role: ChangeRole, label: &'static str| {
            div()
                .absolute()
                .left(px(column_x(role)))
                .top(px(PAD))
                .w(px(COL_W))
                .text_size(m.text_label)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_subtle.hsla())
                .child(label)
        };
        let headers: Vec<AnyElement> = self
            .layout
            .headers
            .iter()
            .map(|(path, at)| {
                div()
                    .absolute()
                    .left(px(at.x))
                    .top(px(at.y))
                    .w(px(COL_W))
                    .h(px(HEADER_H))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(11.))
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
            .id("change-map-scroll")
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(height))
                    .child(edges)
                    .child(title(ChangeRole::Caller, "CALLERS"))
                    .child(title(ChangeRole::Changed, "CHANGED"))
                    .child(title(ChangeRole::Callee, "CALLS"))
                    .children(headers)
                    .children(nodes),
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
            .bg(p.ground.hsla())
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
        }
    }

    pub fn sample() -> ChangeMapResult {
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
        }
    }

    #[test]
    fn changed_symbols_sit_in_the_middle_by_file_and_the_sides_follow_their_links() {
        let m = sample();
        let l = layout(&m);
        // The middle: cart.rs's `total`, then order.rs's `place`.
        assert_eq!(l.headers.len(), 2);
        assert_eq!(l.headers[0].0, "src/cart.rs");
        assert!(l.nodes[0].y < l.nodes[1].y);
        assert_eq!(l.nodes[0].x, column_x(ChangeRole::Changed));
        // `checkout` calls `total`, `ship` calls `place`: in that order,
        // each level with what it calls.
        assert_eq!(l.nodes[2].x, column_x(ChangeRole::Caller));
        assert_eq!(l.nodes[2].y, l.nodes[0].y);
        assert_eq!(l.nodes[4].y, l.nodes[1].y);
        assert_eq!(l.nodes[3].x, column_x(ChangeRole::Callee));
        assert!(l.height > l.nodes[1].y + NODE_H);
    }

    #[test]
    fn cards_on_a_side_never_overlap() {
        let mut m = sample();
        // Three callers of `total`: stacked, not on top of each other.
        m.nodes.push(node("a", "src/a.rs", 1, ChangeRole::Caller));
        m.nodes.push(node("b", "src/b.rs", 1, ChangeRole::Caller));
        m.edges.push(edge(5, 0));
        m.edges.push(edge(6, 0));
        let l = layout(&m);
        let mut ys: Vec<f32> = [2, 5, 6].iter().map(|&i| l.nodes[i].y).collect();
        ys.sort_by(f32::total_cmp);
        assert!(ys.windows(2).all(|w| w[1] - w[0] >= NODE_H + NODE_GAP));
    }
}
