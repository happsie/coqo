// SPDX-License-Identifier: Apache-2.0

//! The `nav-hierarchy` tab kind (#451): the type hierarchy ("Type hierarchy
//! of Cart": its subtypes or supertypes) or the call hierarchy ("Calls of
//! total": its callers or callees) of the symbol at the cursor.
//!
//! The tab asks `lsp/prepare*Hierarchy` once, then expands lazily: a node's
//! children are asked for (`lsp/subtypes`, `lsp/incomingCalls`, …, by the
//! item's handle) only when it is opened. Switching the direction starts
//! again from the prepared items. A handle the server forgot (it restarted:
//! `LSP_STALE_HANDLE`) says so, with Refresh to prepare again. Without a
//! running server the tab says intellisense is off and links to the bolt;
//! it never starts one.

use coqo_protocol::methods::{
    codes,
    lsp::{self as lspm, AtParams, HierarchyItem, HierarchyParams, Location, TextRange},
};
use coqo_ui::{
    ActiveTokens as _,
    dock::TabItem,
    gpui::{
        AnyElement, App, Context, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
        Task, Window, div, px,
    },
    serde_json::Value,
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

use super::{Navigator, Origin, display_parts, language_of, navigator};
use crate::daemon::{Daemon, DaemonError};

/// The tab kind.
pub const KIND: &str = "nav-hierarchy";

/// A request to the daemon.
type Boxed<T> = std::pin::Pin<Box<dyn Future<Output = Result<T, DaemonError>> + Send>>;
/// A node's children, with their call sites.
type Expansion = Boxed<Vec<(HierarchyItem, Vec<TextRange>)>>;

/// Which hierarchy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HierarchyKind {
    Type,
    Call,
}

/// Which way the tree grows from the symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Subtypes, or callers: what depends on the symbol (the default).
    Dependents,
    /// Supertypes, or callees: what the symbol depends on.
    Dependencies,
}

impl HierarchyKind {
    /// The direction's label in the header's switch.
    fn label(self, direction: Direction) -> &'static str {
        match (self, direction) {
            (HierarchyKind::Type, Direction::Dependents) => "Subtypes",
            (HierarchyKind::Type, Direction::Dependencies) => "Supertypes",
            (HierarchyKind::Call, Direction::Dependents) => "Callers",
            (HierarchyKind::Call, Direction::Dependencies) => "Callees",
        }
    }
}

/// A node of the tree.
#[derive(Clone, Debug)]
pub struct Node {
    pub item: HierarchyItem,
    /// The call sites (a call hierarchy).
    pub calls: Vec<TextRange>,
    pub depth: usize,
    /// Its children's indexes, once asked for.
    pub children: Option<Vec<usize>>,
    pub open: bool,
    pub loading: bool,
    /// Why expanding it failed (shown under its row; a click tries again).
    pub error: Option<String>,
}

/// What the tab shows instead of (or above) the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Preparing,
    Ready,
    /// No running server for the file's language.
    Off(String),
    /// The server forgot the items (it restarted).
    Stale,
    Failed(String),
}

/// A hierarchy tab.
pub struct HierarchyTab {
    kind: HierarchyKind,
    origin: Origin,
    direction: Direction,
    state: State,
    /// The prepared items: the roots, always nodes `0..roots`.
    roots: usize,
    nodes: Vec<Node>,
    focus: FocusHandle,
    _prepare: Task<()>,
    _expanding: Vec<Task<()>>,
}

impl std::fmt::Debug for HierarchyTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HierarchyTab")
            .field("kind", &self.kind)
            .field("origin", &self.origin)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl HierarchyTab {
    pub fn new(kind: HierarchyKind, origin: Origin, cx: &mut Context<Self>) -> Self {
        let mut tab = Self {
            kind,
            origin,
            direction: Direction::Dependents,
            state: State::Preparing,
            roots: 0,
            nodes: Vec::new(),
            focus: cx.focus_handle(),
            _prepare: Task::ready(()),
            _expanding: Vec::new(),
        };
        tab.prepare(cx);
        tab
    }

    /// A tree already expanded: `(depth, item, call sites)` in display
    /// order (screenshots).
    #[cfg(test)]
    pub fn prepared(
        kind: HierarchyKind,
        origin: Origin,
        rows: Vec<(usize, HierarchyItem, Vec<TextRange>)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut nodes: Vec<Node> = Vec::new();
        let mut parents: Vec<usize> = Vec::new();
        let mut roots = 0;
        for (depth, item, calls) in rows {
            parents.truncate(depth);
            let ix = nodes.len();
            match parents.last() {
                Some(&parent) => {
                    let p: &mut Node = &mut nodes[parent];
                    p.children.get_or_insert_with(Vec::new).push(ix);
                    p.open = true;
                }
                None => roots += 1,
            }
            nodes.push(Node {
                item,
                calls,
                depth,
                children: None,
                open: false,
                loading: false,
                error: None,
            });
            parents.push(ix);
        }
        Self {
            kind,
            origin,
            direction: Direction::Dependents,
            state: State::Ready,
            roots,
            nodes,
            focus: cx.focus_handle(),
            _prepare: Task::ready(()),
            _expanding: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn state(&self) -> &State {
        &self.state
    }

    #[cfg(test)]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The rows shown: open nodes' children under them.
    pub fn visible(&self) -> Vec<usize> {
        fn walk(tab: &HierarchyTab, ix: usize, out: &mut Vec<usize>) {
            out.push(ix);
            let node = &tab.nodes[ix];
            if node.open
                && let Some(children) = &node.children
            {
                for &c in children {
                    walk(tab, c, out);
                }
            }
        }
        let mut out = Vec::new();
        for ix in 0..self.roots {
            walk(self, ix, &mut out);
        }
        out
    }

    /// Ask for the items at the origin (again).
    pub fn prepare(&mut self, cx: &mut Context<Self>) {
        self.state = State::Preparing;
        self.nodes.clear();
        self.roots = 0;
        self._expanding.clear();
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let params = AtParams {
            workspace: self.origin.workspace.clone(),
            root: self.origin.root,
            path: self.origin.path.clone(),
            at: self.origin.at,
            rev: self.origin.rev,
        };
        let request: Boxed<lspm::PrepareHierarchyResult> = match self.kind {
            HierarchyKind::Type => Box::pin(
                daemon
                    .read(cx)
                    .request::<lspm::PrepareTypeHierarchy>(params),
            ),
            HierarchyKind::Call => Box::pin(
                daemon
                    .read(cx)
                    .request::<lspm::PrepareCallHierarchy>(params),
            ),
        };
        let language = coqo_syntax::Language::for_path(&self.origin.path)
            .map(coqo_syntax::Language::name)
            .unwrap_or("this file");
        self._prepare = cx.spawn(async move |this, cx| {
            let answer = request.await;
            this.update(cx, |this, cx| {
                match answer {
                    Ok(result) => {
                        this.nodes = result
                            .items
                            .into_iter()
                            .map(|item| Node {
                                item,
                                calls: Vec::new(),
                                depth: 0,
                                children: None,
                                open: false,
                                loading: false,
                                error: None,
                            })
                            .collect();
                        this.roots = this.nodes.len();
                        this.state = State::Ready;
                        // The symbol itself, opened one level.
                        for ix in 0..this.roots {
                            this.toggle(ix, cx);
                        }
                    }
                    Err(e) => this.state = failed(&e, language),
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Show the other direction, from the prepared items.
    pub fn set_direction(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if self.direction == direction {
            return;
        }
        self.direction = direction;
        self._expanding.clear();
        self.nodes.truncate(self.roots);
        for ix in 0..self.roots {
            let node = &mut self.nodes[ix];
            node.children = None;
            node.open = false;
            node.loading = false;
            self.toggle(ix, cx);
        }
        cx.notify();
    }

    /// Open or close node `ix`, asking for its children the first time.
    pub fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(node) = self.nodes.get_mut(ix) else {
            return;
        };
        if node.children.is_some() || node.loading {
            node.open = !node.open;
            cx.notify();
            return;
        }
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        node.loading = true;
        node.open = true;
        node.error = None;
        let params = HierarchyParams {
            workspace: self.origin.workspace.clone(),
            item: node.item.handle.clone(),
        };
        let depth = node.depth + 1;
        let daemon = daemon.read(cx);
        let dependents = self.direction == Direction::Dependents;
        let request: Expansion = match self.kind {
            HierarchyKind::Type => {
                let request: Boxed<lspm::TypeHierarchyResult> = if dependents {
                    Box::pin(daemon.request::<lspm::Subtypes>(params))
                } else {
                    Box::pin(daemon.request::<lspm::Supertypes>(params))
                };
                Box::pin(async move {
                    Ok(request
                        .await?
                        .items
                        .into_iter()
                        .map(|i| (i, Vec::new()))
                        .collect())
                })
            }
            HierarchyKind::Call => {
                let request: Boxed<lspm::CallsResult> = if dependents {
                    Box::pin(daemon.request::<lspm::IncomingCalls>(params))
                } else {
                    Box::pin(daemon.request::<lspm::OutgoingCalls>(params))
                };
                Box::pin(async move {
                    Ok(request
                        .await?
                        .calls
                        .into_iter()
                        .map(|c| (c.item, c.ranges))
                        .collect())
                })
            }
        };
        let language = coqo_syntax::Language::for_path(&self.origin.path)
            .map(coqo_syntax::Language::name)
            .unwrap_or("this file");
        let direction = self.direction;
        self._expanding.push(cx.spawn(async move |this, cx| {
            let answer = request.await;
            this.update(cx, |this, cx| {
                if this.direction != direction || ix >= this.nodes.len() {
                    return; // Switched meanwhile.
                }
                this.nodes[ix].loading = false;
                match answer {
                    Ok(items) => {
                        let first = this.nodes.len();
                        this.nodes
                            .extend(items.into_iter().map(|(item, calls)| Node {
                                item,
                                calls,
                                depth,
                                children: None,
                                open: false,
                                loading: false,
                                error: None,
                            }));
                        this.nodes[ix].children = Some((first..this.nodes.len()).collect());
                    }
                    Err(e) => {
                        this.nodes[ix].open = false;
                        // A dead server or a forgotten handle is the tab's
                        // problem; any other failure belongs to the node.
                        match failed(&e, language) {
                            State::Failed(text) => this.nodes[ix].error = Some(text),
                            state => this.state = state,
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Open node `ix`'s symbol.
    pub fn open(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(node) = self.nodes.get(ix) else {
            return;
        };
        let location = location_of(&node.item);
        let workspace = self.origin.workspace.clone();
        window.defer(cx, move |window, cx| {
            if let Some(nav) = Navigator::for_window(window, cx) {
                nav.update(cx, |nav, cx| {
                    nav.jump(&workspace, &location, None, window, cx)
                });
            }
        });
    }

    fn title_text(&self) -> String {
        let word = self.origin.word.as_deref();
        match (self.kind, word) {
            (HierarchyKind::Type, Some(w)) => format!("Type hierarchy of {w}"),
            (HierarchyKind::Type, None) => "Type hierarchy".to_owned(),
            (HierarchyKind::Call, Some(w)) => format!("Calls of {w}"),
            (HierarchyKind::Call, None) => "Call hierarchy".to_owned(),
        }
    }

    fn render_node(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let node = &self.nodes[ix];
        let location = location_of(&node.item);
        let (file, _) = display_parts(&location);
        let leaf = node.children.as_ref().is_some_and(Vec::is_empty);
        let chevron = if node.loading {
            div()
                .w(px(12.))
                .text_size(m.text_xs)
                .text_color(p.text_subtle.hsla())
                .child("…")
                .into_any_element()
        } else if leaf {
            div().w(px(12.)).into_any_element()
        } else {
            div()
                .id(("nav-hier-toggle", ix))
                .test_support()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle(ix, cx)
                }))
                .child(icon(
                    if node.open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    px(12.),
                    p.text_subtle.hsla(),
                ))
                .into_any_element()
        };
        div()
            .id(("nav-hier-node", ix))
            .test_support()
            .flex_none()
            .h(m.row_height)
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(6. + 16. * node.depth as f32))
            .pr(px(10.))
            .rounded(px(9.))
            .cursor_pointer()
            .hover(|d| d.bg(p.surface.hsla()))
            .on_click(cx.listener(move |this, _, window, cx| this.open(ix, window, cx)))
            .child(chevron)
            .child(
                div()
                    .flex_none()
                    .text_size(m.text_sm)
                    .font_weight(if node.depth == 0 {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(p.text.hsla())
                    .child(SharedString::from(node.item.name.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(SharedString::from(
                        node.item.detail.clone().unwrap_or_default(),
                    )),
            )
            .when(!node.calls.is_empty(), |row| {
                let n = node.calls.len();
                row.child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .rounded(px(7.))
                        .bg(p.surface_strong.hsla())
                        .text_size(m.text_xs)
                        .text_color(p.text_muted.hsla())
                        .child(SharedString::from(if n == 1 {
                            "1 call".to_owned()
                        } else {
                            format!("{n} calls")
                        })),
                )
            })
            .children(language_of(&location).map(|l| navigator::language_chip(l, cx)))
            .child(
                div()
                    .flex_none()
                    .text_size(m.text_xs)
                    .text_color(p.text_subtle.hsla())
                    .child(SharedString::from(format!(
                        "{file}:{}",
                        super::line_label(&node.item.selection)
                    ))),
            )
            .into_any_element()
    }
}

/// What a failed request means for the tab.
fn failed(e: &DaemonError, language: &str) -> State {
    match e.code() {
        Some(codes::LSP_NOT_RUNNING | codes::LSP_NO_SERVER | codes::LSP_SERVER_MISSING) => {
            State::Off(format!("Intellisense is off for {language}"))
        }
        Some(codes::LSP_STALE_HANDLE) => State::Stale,
        _ => State::Failed(e.to_string()),
    }
}

/// Where a hierarchy item is, to open it.
pub fn location_of(item: &HierarchyItem) -> Location {
    Location {
        target: item.target.clone(),
        uri: item.uri.clone(),
        range: item.selection,
        selection: None,
        origin: None,
        server: item.server.clone(),
    }
}

impl TabItem for HierarchyTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.title_text().into()
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(
            format!(
                "{:?}/{}/{}/{}:{}:{}",
                self.kind,
                self.origin.workspace,
                self.origin.root,
                self.origin.path,
                self.origin.at.line,
                self.origin.at.col
            )
            .into(),
        )
    }

    fn save(&self, _: &App) -> Value {
        Value::Null
    }

    fn render_label(&self, _: bool, _: &mut Window, cx: &App) -> Option<AnyElement> {
        let p = &cx.tokens().palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(icon(Icon::GitBranch, px(12.), p.text_muted.hsla()))
                .child(self.title_text())
                .into_any_element(),
        )
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for HierarchyTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let switch = [Direction::Dependents, Direction::Dependencies]
            .into_iter()
            .enumerate()
            .map(|(i, d)| {
                let on = self.direction == d;
                div()
                    .id(("nav-hier-direction", i))
                    .test_support()
                    .px(px(10.))
                    .h(m.control_height_compact)
                    .flex()
                    .flex_none()
                    .whitespace_nowrap()
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_size(m.text_xs)
                    .when(on, |el| {
                        el.bg(p.surface_selected.hsla())
                            .text_color(p.text.hsla())
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!on, |el| {
                        el.text_color(p.text_muted.hsla())
                            .hover(|el| el.bg(p.surface_strong.hsla()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_direction(d, cx)))
                    .child(self.kind.label(d))
            })
            .collect::<Vec<_>>();
        let message = |text: String| {
            div()
                .id("nav-hier-message")
                .test_support()
                .px(px(6.))
                .text_size(m.text_sm)
                .text_color(p.text_muted.hsla())
                .child(text)
                .into_any_element()
        };
        let body: Vec<AnyElement> = match &self.state {
            State::Preparing => Vec::new(),
            State::Ready if self.nodes.is_empty() => vec![message(match self.kind {
                HierarchyKind::Type => "No type here".to_owned(),
                HierarchyKind::Call => "No function or method here".to_owned(),
            })],
            State::Ready => self
                .visible()
                .into_iter()
                .flat_map(|ix| {
                    let error = self.nodes[ix].error.clone();
                    let row = self.render_node(ix, cx);
                    let depth = self.nodes[ix].depth;
                    let note = error.map(|text| {
                        div()
                            .pl(px(28. + 16. * depth as f32))
                            .text_size(cx.tokens().metrics.text_xs)
                            .text_color(cx.tokens().palette.text_subtle.hsla())
                            .child(SharedString::from(text))
                            .into_any_element()
                    });
                    std::iter::once(row).chain(note)
                })
                .collect(),
            State::Off(text) => vec![
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(message(text.clone()))
                    .child(
                        div()
                            .id("nav-hier-bolt")
                            .test_support()
                            .cursor_pointer()
                            .text_size(m.text_sm)
                            .text_color(p.bolt.hsla())
                            .on_click(|_, window, cx| navigator::open_bolt(window, cx))
                            .child("Turn on intellisense"),
                    )
                    .into_any_element(),
            ],
            State::Stale => vec![
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(message(
                        "The language server restarted since this was asked.".to_owned(),
                    ))
                    .child(
                        div()
                            .id("nav-hier-refresh")
                            .test_support()
                            .cursor_pointer()
                            .text_size(m.text_sm)
                            .text_color(p.blue.hsla())
                            .on_click(cx.listener(|this, _, _, cx| this.prepare(cx)))
                            .child("Refresh"),
                    )
                    .into_any_element(),
            ],
            State::Failed(text) => vec![message(text.clone())],
        };
        div()
            .id("nav-hierarchy")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.))
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(m.text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text.hsla())
                            .child(self.title_text()),
                    )
                    .children(switch),
            )
            .child(
                div()
                    .id("nav-hier-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(body),
            )
    }
}

#[cfg(test)]
mod unit {
    use super::*;
    use coqo_protocol::ErrorObject;

    #[test]
    fn a_forgotten_handle_asks_for_a_refresh_and_no_server_is_off() {
        let rpc = |code| DaemonError::Rpc(ErrorObject::new(code, "x"));
        assert_eq!(
            failed(&rpc(codes::LSP_STALE_HANDLE), "Kotlin"),
            State::Stale
        );
        assert_eq!(
            failed(&rpc(codes::LSP_NOT_RUNNING), "Kotlin"),
            State::Off("Intellisense is off for Kotlin".into())
        );
        assert!(matches!(
            failed(&rpc(coqo_protocol::codes::INTERNAL_ERROR), "Kotlin"),
            State::Failed(_)
        ));
    }
}
