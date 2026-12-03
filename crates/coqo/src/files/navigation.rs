// SPDX-License-Identifier: Apache-2.0

//! Moving around a file without a language server (#194): breadcrumbs above
//! the editor and an outline panel beside it, both from `coqo-syntax`'s
//! symbols through [`CodeEditor`]. `documentSymbol` from an LSP (#47) can
//! replace the source later: the views only ask the editor for symbols.
//!
//! - [`Breadcrumbs`]: the file's path, then the symbols around the cursor
//!   (`CheckoutService › checkout`). A symbol crumb opens a dropdown of its
//!   siblings to jump to. The bar ends in the outline toggle.
//! - [`OutlinePanel`]: every symbol of the file as a tree, the one around
//!   the cursor selected and scrolled into view, with a filter. Clicking a
//!   row moves the cursor to the symbol.

use super::preview::PreviewMode;
use coqo_ui::popup::popup;
use coqo_ui::{
    ActiveTokens as _,
    editor::{CodeEditor, Symbol, SymbolKind},
    gpui::{
        AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FontWeight,
        InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render,
        ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
        Window, deferred, div, px,
    },
    input::{PromptInput, PromptInputEvent},
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon},
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derives spell their paths `gpui::…`.

coqo_ui::gpui::actions!(
    outline,
    [
        /// Show or hide the focused file tab's outline panel.
        ToggleOutline,
    ]
);

coqo_ui::gpui::actions!(
    folding,
    [
        /// Fold every region of the focused file tab.
        FoldAll,
        /// Open every fold of the focused file tab.
        UnfoldAll,
        /// Fold the runs of imports of the focused file tab.
        FoldImports,
    ]
);

/// The outline panel's width.
pub const OUTLINE_WIDTH: f32 = 260.;
/// How many sibling rows a crumb's dropdown shows before it scrolls.
const DROPDOWN_ROWS: f32 = 12.;
const ROW_HEIGHT: f32 = 24.;

/// Register the outline and folding commands.
pub fn init(cx: &mut App) {
    use crate::commands::Command;
    let context = super::editor::KEY_CONTEXT;
    crate::commands::register(
        cx,
        [
            Command::new(
                "files.toggle_outline",
                "Toggle outline",
                "File",
                ToggleOutline,
            )
            .context(context),
            Command::new("files.fold_all", "Fold all", "File", FoldAll).context(context),
            Command::new("files.unfold_all", "Unfold all", "File", UnfoldAll).context(context),
            Command::new("files.fold_imports", "Fold imports", "File", FoldImports)
                .context(context),
        ],
    );
}

/// What a symbol of `kind` is called on a row: a short label and its colour.
fn badge(kind: SymbolKind, cx: &App) -> (&'static str, coqo_ui::gpui::Hsla) {
    let p = &cx.tokens().palette;
    let (label, color) = match kind {
        SymbolKind::Module => ("mod", p.text_muted),
        SymbolKind::Class => ("C", p.peach),
        SymbolKind::Interface => ("I", p.blue),
        SymbolKind::Trait => ("T", p.blue),
        SymbolKind::Struct => ("S", p.peach),
        SymbolKind::Enum => ("E", p.sand),
        SymbolKind::EnumMember => ("e", p.sand),
        SymbolKind::TypeAlias => ("T", p.lavender),
        SymbolKind::Impl => ("impl", p.lavender),
        SymbolKind::Function => ("fn", p.blue),
        SymbolKind::Method => ("fn", p.blue),
        SymbolKind::Constructor => ("new", p.blue),
        SymbolKind::Field => ("f", p.text_muted),
        SymbolKind::Constant => ("K", p.sand),
        SymbolKind::Variable => ("v", p.text_muted),
        SymbolKind::Macro => ("!", p.lavender),
        SymbolKind::Heading => ("#", p.sage),
        SymbolKind::Key => ("k", p.text_muted),
        SymbolKind::Table => ("[]", p.text_muted),
        SymbolKind::Element => ("<>", p.peach),
        SymbolKind::Rule => ("{}", p.peach),
    };
    (label, color.hsla())
}

fn kind_badge(kind: SymbolKind, cx: &App) -> AnyElement {
    let (label, color) = badge(kind, cx);
    div()
        .flex_none()
        .w(px(22.))
        .text_size(px(10.))
        .font_family(cx.tokens().metrics.font_mono.clone())
        .text_color(color)
        .child(label)
        .into_any_element()
}

// ---- breadcrumbs -----------------------------------------------------------

/// The outline toggle was clicked.
pub struct OutlineToggled;

/// A preview mode was picked on a markdown file's bar (#596).
pub struct PreviewSelected(pub PreviewMode);

/// The breadcrumb bar of a file tab.
pub struct Breadcrumbs {
    editor: Entity<CodeEditor>,
    path: String,
    /// The symbols around the cursor, outermost first.
    crumbs: Vec<Symbol>,
    /// The crumb whose siblings are open.
    open: Option<usize>,
    outline_open: bool,
    /// The preview mode, for a markdown file (it shows the mode toggle).
    preview: Option<PreviewMode>,
    _editor: Subscription,
}

impl EventEmitter<OutlineToggled> for Breadcrumbs {}
impl EventEmitter<PreviewSelected> for Breadcrumbs {}

impl Breadcrumbs {
    pub fn new(editor: Entity<CodeEditor>, path: String, cx: &mut Context<Self>) -> Self {
        coqo_ui::dismiss::on_window_deactivated(cx, |this, cx| {
            if this.open.take().is_some() {
                cx.notify();
            }
        });
        let subscription = CodeEditor::observe_state(&editor, cx, |this, cx| this.follow(cx));
        let mut bar = Self {
            editor,
            path,
            crumbs: Vec::new(),
            open: None,
            outline_open: false,
            preview: None,
            _editor: subscription,
        };
        bar.follow(cx);
        bar
    }

    /// Catch up with the cursor.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let crumbs = editor.symbols_at(editor.cursor_offset(cx), cx);
        if crumbs != self.crumbs {
            self.crumbs = crumbs;
            self.open = None;
            cx.notify();
        }
    }

    /// The file moved.
    pub fn set_path(&mut self, path: String, cx: &mut Context<Self>) {
        if self.path != path {
            self.path = path;
            cx.notify();
        }
    }

    /// Whether the outline is shown (the toggle's look).
    pub fn set_outline_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.outline_open != open {
            self.outline_open = open;
            cx.notify();
        }
    }

    /// The file's preview mode (`None`: it has no preview, no toggle).
    pub fn set_preview(&mut self, mode: Option<PreviewMode>, cx: &mut Context<Self>) {
        if self.preview != mode {
            self.preview = mode;
            cx.notify();
        }
    }

    /// The icon toggle of the preview modes.
    fn render_preview_toggle(&self, current: PreviewMode, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.tokens().palette.clone();
        let button = |id: &'static str, mode: PreviewMode, glyph: Icon, tip: &'static str| {
            let on = current == mode;
            div()
                .id(id)
                .test_support()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(p.surface_selected.hsla()))
                .hover(|s| s.bg(p.surface.hsla()))
                .child(icon(
                    glyph,
                    px(14.),
                    if on { p.text } else { p.text_muted }.hsla(),
                ))
                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip, cx))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(PreviewSelected(mode))))
        };
        div()
            .id("preview-toggle")
            .test_support()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(button(
                "preview-source",
                PreviewMode::Source,
                Icon::FileCode,
                "Source",
            ))
            .child(button(
                "preview-rendered",
                PreviewMode::Preview,
                Icon::Eye,
                "Preview",
            ))
            .child(button(
                "preview-split",
                PreviewMode::Split,
                Icon::Columns,
                "Source and preview",
            ))
            .into_any_element()
    }

    /// The bar's crumbs as text: the path's folders and file, then the
    /// symbols.
    #[cfg(test)]
    pub fn labels(&self) -> Vec<String> {
        self.path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .chain(self.crumbs.iter().map(|s| s.name.clone()))
            .collect()
    }

    /// The symbols next to crumb `ix`: those with the same container.
    pub fn siblings(&self, ix: usize, cx: &App) -> Vec<Symbol> {
        let Some(crumb) = self.crumbs.get(ix) else {
            return Vec::new();
        };
        self.editor
            .read(cx)
            .symbols(cx)
            .iter()
            .filter(|s| s.container == crumb.container)
            .cloned()
            .collect()
    }

    fn toggle_dropdown(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.open = if self.open == Some(ix) {
            None
        } else {
            Some(ix)
        };
        cx.notify();
    }

    fn jump(&mut self, symbol: &Symbol, window: &mut Window, cx: &mut Context<Self>) {
        self.open = None;
        let at = symbol.name_range.start;
        self.editor.update(cx, |editor, cx| {
            editor.go_to(at, window, cx);
            editor.focus(window, cx);
        });
        cx.notify();
    }

    fn render_dropdown(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let current = self.crumbs.get(ix).map(|s| s.range.clone());
        let rows: Vec<AnyElement> = self
            .siblings(ix, cx)
            .into_iter()
            .enumerate()
            .map(|(row, symbol)| {
                let here = current.as_ref() == Some(&symbol.range);
                let name = symbol.name.clone();
                let kind = symbol.kind;
                div()
                    .id(("crumb-item", row))
                    .test_support()
                    .flex()
                    .items_center()
                    .h(px(ROW_HEIGHT))
                    .px(px(10.))
                    .mx(px(4.))
                    .rounded(px(8.))
                    .text_size(m.text_sm)
                    .text_color(if here { p.text } else { p.text_muted }.hsla())
                    .cursor_pointer()
                    .when(here, |d| d.bg(p.surface_selected.hsla()))
                    .hover(|s| s.bg(p.surface_strong.hsla()))
                    .child(kind_badge(kind, cx))
                    .child(div().truncate().child(name))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.jump(&symbol, window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        deferred(
            div().absolute().top(px(24.)).left(px(0.)).child(
                popup("crumb-dropdown", cx)
                    .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
                    .test_support()
                    .min_w(px(180.))
                    .max_w(px(360.))
                    .max_h(px(ROW_HEIGHT * DROPDOWN_ROWS + 8.))
                    .py(px(4.))
                    .overflow_y_scroll()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.open = None;
                        cx.notify();
                    }))
                    .children(rows),
            ),
        )
        .with_priority(4)
        .into_any_element()
    }
}

impl Render for Breadcrumbs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let separator = || icon(Icon::ChevronRight, px(11.), p.text_subtle.hsla());
        let parts: Vec<&str> = self.path.split('/').filter(|s| !s.is_empty()).collect();
        let last = parts.len().saturating_sub(1);
        let mut bar = div()
            .id("breadcrumbs")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .h(px(28.))
            .px(px(14.))
            .gap(px(6.))
            .text_size(m.text_sm)
            .text_color(p.text_muted.hsla());
        // Folders shrink first: the file name and the symbols stay readable.
        bar = bar.child(
            div()
                .id("crumb-path")
                .test_support()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .overflow_hidden()
                .children(parts.iter().enumerate().flat_map(|(ix, part)| {
                    let mut items = Vec::new();
                    if ix > 0 {
                        items.push(separator().into_any_element());
                    }
                    items.push(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(if ix == last { p.text } else { p.text_muted }.hsla())
                            .child(part.to_string())
                            .into_any_element(),
                    );
                    items
                })),
        );
        for (ix, symbol) in self.crumbs.iter().enumerate() {
            let open = self.open == Some(ix);
            let crumb = div()
                .id(("crumb", ix))
                .test_support()
                .flex_none()
                .whitespace_nowrap()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(if open { p.text } else { p.text_muted }.hsla())
                .when(open, |d| d.bg(p.surface_selected.hsla()))
                .hover(|s| s.bg(p.surface.hsla()))
                .child(symbol.name.clone())
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_dropdown(ix, cx)));
            bar = bar.child(separator()).child(
                div()
                    .relative()
                    .flex_none()
                    .child(crumb)
                    .when(open, |d| d.child(self.render_dropdown(ix, cx))),
            );
        }
        let has_outline = self.editor.read(cx).has_outline(cx);
        let toggle = self
            .preview
            .map(|mode| self.render_preview_toggle(mode, cx));
        bar.child(div().flex_1())
            .children(toggle)
            .when(has_outline, |bar| {
                bar.child(
                    div()
                        .id("outline-toggle")
                        .test_support()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(22.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(self.outline_open, |d| d.bg(p.surface_selected.hsla()))
                        .hover(|s| s.bg(p.surface.hsla()))
                        .child(icon(
                            Icon::ListTree,
                            px(14.),
                            if self.outline_open {
                                p.text
                            } else {
                                p.text_muted
                            }
                            .hsla(),
                        ))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(OutlineToggled))),
                )
            })
    }
}

// ---- outline ---------------------------------------------------------------

/// One row of the outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineRow {
    /// How deep the symbol is nested.
    pub depth: usize,
    pub symbol: Symbol,
}

/// The outline panel of a file tab.
pub struct OutlinePanel {
    editor: Entity<CodeEditor>,
    filter: Entity<PromptInput>,
    /// Every symbol, nested.
    rows: Vec<OutlineRow>,
    /// The text revision `rows` is of.
    revision: Option<(u64, usize)>,
    /// The cursor the panel last followed.
    cursor: Option<usize>,
    /// Index into [`shown`](Self::shown) of the symbol around the cursor.
    active: Option<usize>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl OutlinePanel {
    pub fn new(editor: Entity<CodeEditor>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| PromptInput::new("Filter symbols", 1, 1, window, cx));
        let subscriptions = vec![
            CodeEditor::observe_state(&editor, cx, |this, cx| this.follow(cx)),
            cx.subscribe_in(&filter, window, |this, _, event, window, cx| match event {
                PromptInputEvent::Changed => this.follow_filter(cx),
                PromptInputEvent::Submit => {
                    if let Some(row) = this.shown(cx).first().cloned() {
                        this.jump(&row.symbol, window, cx);
                    }
                }
                PromptInputEvent::Cancel => this.clear_filter(window, cx),
                PromptInputEvent::Key(_) | PromptInputEvent::PasteImage => {}
            }),
        ];
        let mut panel = Self {
            editor,
            filter,
            rows: Vec::new(),
            revision: None,
            cursor: None,
            active: None,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        panel.follow(cx);
        panel
    }

    /// Catch up with the text and the cursor.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let revision = editor.text_revision(cx);
        let cursor = editor.cursor_offset(cx);
        if self.revision == Some(revision) && self.cursor == Some(cursor) {
            return;
        }
        if self.revision != Some(revision) {
            self.revision = Some(revision);
            let mut rows = Vec::new();
            fn flatten(
                items: &[coqo_ui::editor::OutlineItem],
                depth: usize,
                out: &mut Vec<OutlineRow>,
            ) {
                for item in items {
                    out.push(OutlineRow {
                        depth,
                        symbol: item.symbol.clone(),
                    });
                    flatten(&item.children, depth + 1, out);
                }
            }
            flatten(&editor.outline(cx), 0, &mut rows);
            self.rows = rows;
        }
        self.cursor = Some(cursor);
        self.update_active(cx);
        cx.notify();
    }

    fn follow_filter(&mut self, cx: &mut Context<Self>) {
        self.update_active(cx);
        cx.notify();
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |filter, cx| filter.set_text("", window, cx));
        self.update_active(cx);
        cx.notify();
    }

    /// The rows the filter lets through. With a filter the tree is flat: a
    /// match shows where it lives instead of its container.
    pub fn shown(&self, cx: &App) -> Vec<OutlineRow> {
        let filter = self.filter.read(cx).text(cx).trim().to_lowercase();
        if filter.is_empty() {
            return self.rows.clone();
        }
        self.rows
            .iter()
            .filter(|row| row.symbol.name.to_lowercase().contains(&filter))
            .map(|row| OutlineRow {
                depth: 0,
                symbol: row.symbol.clone(),
            })
            .collect()
    }

    /// The innermost symbol around the cursor, among the rows shown.
    fn update_active(&mut self, cx: &App) {
        let cursor = self.cursor.unwrap_or(0);
        let active = self
            .shown(cx)
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                let r = &row.symbol.range;
                r.start <= cursor && cursor < r.end.max(r.start + 1)
            })
            .max_by_key(|(_, row)| row.symbol.range.start)
            .map(|(ix, _)| ix);
        if active != self.active {
            self.active = active;
            if let Some(ix) = active {
                self.scroll.scroll_to_item(ix);
            }
        }
    }

    /// The row of the symbol around the cursor.
    #[cfg(test)]
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    fn jump(&mut self, symbol: &Symbol, window: &mut Window, cx: &mut Context<Self>) {
        let at = symbol.name_range.start;
        self.editor.update(cx, |editor, cx| {
            editor.go_to(at, window, cx);
            editor.focus(window, cx);
        });
    }
}

impl Render for OutlinePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let shown = self.shown(cx);
        let filtered = !self.filter.read(cx).text(cx).trim().is_empty();
        let rows: Vec<AnyElement> = shown
            .into_iter()
            .enumerate()
            .map(|(ix, row)| {
                let active = self.active == Some(ix);
                let symbol = row.symbol.clone();
                div()
                    .id(("outline-row", ix))
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(ROW_HEIGHT))
                    .pl(px(8. + 12. * row.depth as f32))
                    .pr(px(8.))
                    .mx(px(6.))
                    .rounded(px(8.))
                    .text_size(m.text_sm)
                    .text_color(if active { p.text } else { p.text_muted }.hsla())
                    .cursor_pointer()
                    .when(active, |d| d.bg(p.surface_selected.hsla()))
                    .hover(|s| s.bg(p.surface.hsla()))
                    .child(kind_badge(row.symbol.kind, cx))
                    .child(div().truncate().child(row.symbol.name.clone()))
                    .when(filtered && !row.symbol.container.is_empty(), |d| {
                        d.child(
                            div()
                                .ml(px(8.))
                                .truncate()
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child(SharedString::from(row.symbol.container.join(" › "))),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.jump(&symbol, window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .id("outline-panel")
            .test_support()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(OUTLINE_WIDTH))
            .h_full()
            .border_l_1()
            .border_color(p.border.hsla())
            .bg(p.panel.hsla())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .px(px(14.))
                    .pt(px(10.))
                    .pb(px(6.))
                    .text_size(m.text_label)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_subtle.hsla())
                    .child("OUTLINE"),
            )
            .child(
                div()
                    .flex_none()
                    .mx(px(10.))
                    .mb(px(6.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(p.border.hsla())
                    .text_size(m.text_sm)
                    .child(self.filter.clone()),
            )
            .child(
                div()
                    .id("outline-rows")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pb(px(8.))
                    .children(rows)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .id("outline-empty")
                                .test_support()
                                .px(px(14.))
                                .py(px(6.))
                                .text_size(m.text_sm)
                                .text_color(p.text_subtle.hsla())
                                .child(if filtered {
                                    "No matching symbols"
                                } else {
                                    "No symbols in this file"
                                }),
                        )
                    }),
            )
    }
}

#[cfg(test)]
impl OutlinePanel {
    /// Type `text` in the filter.
    pub fn set_filter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter
            .update(cx, |filter, cx| filter.set_text(text, window, cx));
        self.follow_filter(cx);
    }
}
