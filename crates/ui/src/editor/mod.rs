// SPDX-License-Identifier: Apache-2.0

//! The code editor, wrapped for Coqo's replicated buffers (ADR 0006, ADR 0008).
//!
//! [`CodeEditor`] is gpui-component's editor plus what a shared buffer needs:
//!
//! - **Remote edits:** [`CodeEditor::apply_remote_edits`] applies an edit that
//!   an agent or another window made. The user's cursors and selections stay on
//!   the text they were on, nothing enters the user's undo history, and the edit
//!   is reported as [`EditOrigin::Remote`], never as a local edit.
//! - **Local edits:** every edit the user makes is reported as an [`EditorEdits`]
//!   event with [`EditOrigin::Local`], in UTF-8 byte ranges, ready for the
//!   buffer replica.
//! - **Coqo-owned undo:** [`CodeEditor::set_history_handler`] routes `Undo` and
//!   `Redo` (Ctrl+Z / Ctrl+Y, Cmd+Z / Cmd+Shift+Z) to Coqo's per-side undo. The
//!   actions are caught in the capture phase, before they reach the editor's
//!   own history. Without a handler the built-in history is used; a remote edit
//!   clears it, so it can never revert someone else's edit.
//! - **Change highlights:** [`CodeEditor::highlight_changes`] tints ranges and
//!   marks their lines in the gutter, so the user sees what an agent changed.
//! - **Markers and an anchored overlay:** [`CodeEditor::set_markers`] marks
//!   lines (gutter bar, band, a clickable diamond) and
//!   [`CodeEditor::set_overlay`] draws a view over the code next to a marker,
//!   for anchored questions (`markers`).
//! - **A diff as text** (#610): [`CodeEditor::set_line_labels`] puts labels
//!   (a diff's old and new numbers) in place of the line numbers,
//!   [`CodeEditor::set_line_tints`] tints whole lines and
//!   [`CodeEditor::set_text_styles`] styles ranges (`lines`).
//! - **Problems and hover:** [`CodeEditor::set_diagnostics`] underlines
//!   diagnostics and marks their lines; the hover card shows them with the
//!   owner's docs and quick fixes ([`HoverRequested`],
//!   [`CodeEditor::set_hover_content`], `diagnostics`, `hover`).
//! - **Languages:** [`language_for_path`] and [`language_for`] pick the
//!   bundled tree-sitter grammar for a file from `coqo-syntax`'s registry.
//!   Highlighting, folding, indent guides, line numbers and find
//!   (`Ctrl F` / `Cmd F`) come from gpui-component.
//!
//! Offsets are UTF-8 byte offsets, as in the buffer protocol.

use std::{ops::Range, rc::Rc};

use gpui_kit::component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, GutterStyle,
    InputEditsEvent, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, Redo, Undo,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString,
    Styled as _, Subscription, Window, div, hsla, px,
};

use crate::theme::ActiveTokens as _;
use gpui_kit::component::RopeExt as _;

mod diagnostics;
mod hover;
mod lines;
mod markers;
mod navigation;
mod syntax;
mod words;

pub use diagnostics::{Diagnostic, Severity};
pub use hover::{HoverCard, HoverRequested, QuickFix, QuickFixChosen};
pub use markers::{AskClicked, CodeMarker, MarkerClicked, OverlayAnchor};
pub use navigation::{NavigateRequested, word_at};
pub use syntax::{FoldKind, OutlineItem, Symbol, SymbolKind};

/// Code font size and line height, as on design board 2.
const CODE_TEXT_SIZE: f32 = 13.;
const CODE_LINE_HEIGHT: f32 = 23.;
/// Space between the line numbers and the code.
const GUTTER_GAP: f32 = 20.;
/// How many frames [`CodeEditor::reveal`] waits for the first layout.
const REVEAL_FRAMES: usize = 8;
/// Opacity of the tint behind highlighted changes.
const CHANGE_TINT: f32 = 0.16;

/// One edit: a UTF-8 byte range and the text that replaces it.
pub type TextEdit = (Range<usize>, String);

/// The tree-sitter language for a file path (by file name or extension), if
/// Coqo bundles a grammar for it. Other files are edited as plain text. The
/// languages are `coqo-syntax`'s, so the editor and the daemon agree.
pub fn language_for_path(path: &str) -> Option<&'static str> {
    coqo_syntax::Language::for_path(path).map(coqo_syntax::Language::id)
}

/// The syntax highlights of `text` in `language` (a [`language_for_path`]
/// id), with the active theme's colours: byte ranges of `text` and their
/// styles. For code drawn as plain text rows rather than in an editor or
/// the diff body, such as the skeleton review's stub diff.
pub fn highlight_spans(
    language: &str,
    text: &str,
    cx: &App,
) -> Vec<(Range<usize>, gpui_kit::HighlightStyle)> {
    use gpui_kit::component::{Rope, Theme, highlighter::SyntaxHighlighter};
    register_languages();
    let mut highlighter = SyntaxHighlighter::new(language);
    highlighter.update(None, &Rope::from(text), None);
    let theme = Theme::global(cx).highlight_theme.clone();
    highlighter.styles(&(0..text.len()), &*theme)
}

/// Identifies the active syntax theme: it changes when the appearance (or
/// the theme) does, so code that caches [`highlight_spans`] output can tell
/// when its colours have gone stale.
pub fn highlight_theme_id(cx: &App) -> usize {
    use gpui_kit::component::Theme;
    std::sync::Arc::as_ptr(&Theme::global(cx).highlight_theme) as *const () as usize
}

/// Like [`language_for_path`], falling back to the `#!` line of `text` (a
/// script without an extension).
pub fn language_for(path: &str, text: &str) -> Option<&'static str> {
    coqo_syntax::Language::detect(path, text).map(coqo_syntax::Language::id)
}

/// Languages whose gpui-component configuration Coqo replaces with
/// coqo-syntax's: gpui-component 0.11 highlights TSX with TypeScript's query
/// alone, which leaves JavaScript keywords, strings and JSX plain.
const REPLACED_LANGUAGES: &[&str] = &["tsx"];

/// Make every `coqo-syntax` language known to gpui-component's highlighter.
/// Most are bundled with it (the `tree-sitter-*` features); the rest (XML),
/// and those in [`REPLACED_LANGUAGES`], are registered with coqo-syntax's
/// grammar and highlight query.
pub(crate) fn register_languages() {
    use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry};
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        let registry = LanguageRegistry::singleton();
        for lang in coqo_syntax::languages() {
            if registry.language(lang.id()).is_none() || REPLACED_LANGUAGES.contains(&lang.id()) {
                let config = LanguageConfig::new(
                    lang.id(),
                    lang.grammar(),
                    Vec::new(),
                    &lang.highlights_query(),
                    "",
                    "",
                );
                registry.register(lang.id(), &config);
            }
        }
    });
}

/// Who made an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    /// The user, typing in this editor.
    Local,
    /// Someone else: applied through [`CodeEditor::apply_remote_edits`].
    Remote,
}

/// Emitted after the text changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorEdits {
    pub origin: EditOrigin,
    /// For [`EditOrigin::Local`], the edits in the order they were applied, each
    /// in the coordinates of the text left by the one before it. For
    /// [`EditOrigin::Remote`], the edits exactly as they were passed in (all in
    /// pre-edit coordinates).
    pub edits: Vec<TextEdit>,
}

/// An `Undo` or `Redo` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryAction {
    Undo,
    Redo,
}

/// Coqo's per-side undo. It gets the editor, so it can apply the inverse edit.
pub type HistoryHandler =
    Box<dyn FnMut(&mut CodeEditor, HistoryAction, &mut Window, &mut Context<CodeEditor>)>;

/// An item the owner adds to the editor's right-click menu
/// ([`CodeEditor::set_menu_items`]): the action is dispatched from the
/// editor, so it reaches the owner's handlers.
pub struct MenuItem {
    pub label: SharedString,
    pub action: Box<dyn gpui_kit::Action>,
}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>, action: impl gpui_kit::Action) -> Self {
        Self {
            label: label.into(),
            action: Box::new(action),
        }
    }
}

impl std::fmt::Debug for MenuItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MenuItem")
            .field("label", &self.label)
            .field("action", &self.action.name())
            .finish()
    }
}

/// The height of a line of code, the same for every editor.
pub fn line_height() -> gpui_kit::Pixels {
    px(CODE_LINE_HEIGHT)
}

/// A code editor whose text can also be changed by others.
pub struct CodeEditor {
    state: Entity<EditorState>,
    history: Option<HistoryHandler>,
    /// Change highlights (tints and gutter marks), created on first use.
    highlights: Option<(RangeDecorationCollection, GutterDecorationCollection)>,
    /// Markers and the anchored overlay.
    overlays: markers::Overlays,
    /// The text can be selected and copied, not changed.
    read_only: bool,
    /// The owner's items, after the clipboard's in the right-click menu.
    menu_items: Rc<Vec<MenuItem>>,
    /// The text parsed by `coqo-syntax` (outline, breadcrumbs).
    syntax: syntax::Syntax,
    /// Word completion's switch and language, shared with its provider.
    words: Rc<words::Shared>,
    /// The language servers' diagnostics (#498).
    problems: diagnostics::Diagnostics,
    /// The hover card (#498).
    hover: hover::Hover,
    /// Line labels, tints and text styles (a diff shown as text, #610).
    lines: lines::Lines,
    _edits: Subscription,
}

impl std::fmt::Debug for CodeEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeEditor")
            .field("history_handler", &self.history.is_some())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<EditorEdits> for CodeEditor {}
impl EventEmitter<MarkerClicked> for CodeEditor {}
impl EventEmitter<AskClicked> for CodeEditor {}
impl EventEmitter<NavigateRequested> for CodeEditor {}
impl EventEmitter<HoverRequested> for CodeEditor {}
impl EventEmitter<QuickFixChosen> for CodeEditor {}

impl CodeEditor {
    /// An editor with line numbers, showing `text`.
    pub fn new(text: impl Into<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = text.into();
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(true)
                .indent_guides(true)
                .soft_wrap(false)
                .default_value(text)
        });
        // A folded block ends in a small chip; a click opens it. Neutral
        // grey, so it reads on both appearances (the renderer has no theme).
        state.update(cx, |state, cx| {
            state.set_fold_placeholder_renderer(
                Some(Rc::new(|_| {
                    div()
                        .ml(px(6.))
                        .px(px(6.))
                        .rounded(px(4.))
                        .bg(hsla(0., 0., 0.5, 0.22))
                        .text_color(hsla(0., 0., 0.5, 1.))
                        .child("…")
                        .into_any_element()
                })),
                cx,
            )
        });
        let edits = cx.subscribe(&state, |this, _, event: &InputEditsEvent, cx| {
            let edits = event
                .edits()
                .iter()
                .map(|(edit, after)| {
                    let text = after.slice(edit.start_byte..edit.new_end_byte).to_string();
                    (edit.start_byte..edit.old_end_byte, text)
                })
                .collect::<Vec<TextEdit>>();
            let moved: Vec<(Range<usize>, usize)> =
                edits.iter().map(|(r, t)| (r.clone(), t.len())).collect();
            this.follow_diagnostics(&moved, cx);
            this.close_hover(cx);
            this.follow_edits(cx);
            this.sync_folds(cx);
            cx.emit(EditorEdits {
                origin: EditOrigin::Local,
                edits,
            });
        });
        hover::install(&state, cx.entity().downgrade(), cx);
        Self {
            state,
            history: None,
            highlights: None,
            overlays: markers::Overlays::default(),
            read_only: false,
            menu_items: Rc::default(),
            syntax: Default::default(),
            words: Rc::default(),
            problems: Default::default(),
            hover: Default::default(),
            lines: Default::default(),
            _edits: edits,
        }
    }

    /// The whole text.
    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).text().to_string()
    }

    /// Highlight `language` (a name from [`language_for_path`]); `None` is
    /// plain text.
    pub fn set_language(&mut self, language: Option<&str>, cx: &mut Context<Self>) {
        register_languages();
        self.syntax.borrow_mut().set_language(language);
        self.words
            .set_language(language.and_then(coqo_syntax::Language::by_id));
        let language = language.unwrap_or("text").to_owned();
        self.state
            .update(cx, |state, cx| state.set_highlighter(language, cx));
        // Languages `coqo-syntax` knows fold by its queries, others by the
        // highlighter's generic ones.
        let external = self.has_symbols();
        self.state
            .update(cx, |state, cx| state.use_external_folds(external, cx));
        self.sync_folds(cx);
    }

    /// The highlighted language, `"text"` for none.
    pub fn language(&self, cx: &App) -> SharedString {
        self.state.read(cx).language_name()
    }

    /// Put the keyboard focus in the editor.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.focus(window, cx));
    }

    /// Every selection as a byte range, the primary one first. An empty range
    /// is a cursor.
    pub fn selections(&self, cx: &App) -> Vec<Range<usize>> {
        self.state.read(cx).selected_ranges()
    }

    /// Replace the selections. The first range is the primary selection; an
    /// empty range is a cursor. Does nothing if `ranges` is empty.
    pub fn set_selections(&mut self, ranges: &[Range<usize>], cx: &mut Context<Self>) {
        let Some((first, rest)) = ranges.split_first() else {
            return;
        };
        self.state.update(cx, |state, cx| {
            state.set_selected_range(first.clone(), cx);
            for range in rest {
                state.add_selection(range.clone(), cx);
            }
        });
    }

    /// Select `range` (a UTF-8 byte range; empty for a cursor) and scroll it
    /// into view. Before the editor's first layout there is nothing to scroll
    /// yet, so it scrolls again on the next frame.
    pub fn reveal(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_within(range, REVEAL_FRAMES, window, cx);
    }

    fn reveal_within(
        &mut self,
        range: Range<usize>,
        frames: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let laid_out = self.visible_lines(cx).is_some();
        self.set_selections(std::slice::from_ref(&range), cx);
        if !laid_out && frames > 0 {
            cx.on_next_frame(window, move |editor, window, cx| {
                editor.reveal_within(range, frames - 1, window, cx);
            });
        }
    }

    /// The lines on screen in the last layout (0-based, end exclusive);
    /// `None` before the editor was first laid out.
    pub fn visible_lines(&self, cx: &App) -> Option<Range<usize>> {
        self.state.read(cx).visible_row_range()
    }

    /// Call `f` whenever the editor's state changes: text, selections or
    /// scroll position (and the cursor's blink, so compare before acting).
    pub fn observe_state<T: 'static>(
        editor: &Entity<Self>,
        cx: &mut Context<T>,
        mut f: impl FnMut(&mut T, &mut Context<T>) + 'static,
    ) -> Subscription {
        let state = editor.read(cx).state.clone();
        cx.observe(&state, move |this, _, cx| f(this, cx))
    }

    /// Whether an IME composition is in progress. Its text has not been
    /// reported as a local edit yet, so remote edits should wait until it ends.
    pub fn is_composing(&self, cx: &App) -> bool {
        self.state.read(cx).is_composing()
    }

    /// Apply edits made by someone else (an agent, another window).
    ///
    /// `edits` are UTF-8 byte ranges in the coordinates of the current text,
    /// disjoint, applied together like an LSP `TextEdit[]`. Every cursor and
    /// selection is mapped through them: a cursor at an insert point stays left
    /// of the inserted text, and a selection's end sticks right. Nothing is
    /// recorded in the undo history, and the change is reported as
    /// [`EditOrigin::Remote`]. Folds, decorations, diagnostics and highlighting
    /// follow the edits as they do for local edits.
    pub fn apply_remote_edits(
        &mut self,
        edits: &[TextEdit],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edits.is_empty() {
            return;
        }
        debug_assert!(disjoint(edits), "remote edits must not overlap: {edits:?}");
        let anchor = self.viewport_anchor(cx);
        self.state
            .update(cx, |state, cx| state.apply_remote_edits(edits, window, cx));
        self.keep_viewport(anchor, edits, cx);
        // Pre-edit coordinates: the last edit first, so earlier ones stay put.
        let mut moved: Vec<(Range<usize>, usize)> =
            edits.iter().map(|(r, t)| (r.clone(), t.len())).collect();
        moved.sort_by_key(|(r, _)| std::cmp::Reverse((r.start, r.end)));
        self.follow_diagnostics(&moved, cx);
        self.close_hover(cx);
        self.follow_edits(cx);
        self.sync_folds(cx);
        cx.emit(EditorEdits {
            origin: EditOrigin::Remote,
            edits: edits.to_vec(),
        });
    }

    /// The first visible line's start, and where it is on screen, so edits
    /// above it can be undone in the scroll position. `None` at the top of
    /// the file (new lines there are meant to be seen), before the first
    /// layout, and when that line is folded.
    fn viewport_anchor(&self, cx: &App) -> Option<(usize, Pixels)> {
        let state = self.state.read(cx);
        if state.scroll_y_f64() > -1.0 {
            return None;
        }
        let first = state.visible_row_range()?.start;
        let top = state.line_top(first)?;
        Some((state.text().line_start_offset(first), top))
    }

    /// Scroll so the anchored line is where it was on screen, after `edits`
    /// moved it: the user keeps seeing the same text when someone edits above.
    fn keep_viewport(
        &mut self,
        anchor: Option<(usize, Pixels)>,
        edits: &[TextEdit],
        cx: &mut Context<Self>,
    ) {
        let Some((offset, top)) = anchor else {
            return;
        };
        let moved = map_offset(offset, edits);
        let (scroll, now) = {
            let state = self.state.read(cx);
            let text = state.text();
            let line = text.offset_to_point(moved.min(text.len())).row;
            (state.scroll_y_f64(), state.line_top(line))
        };
        let Some(now) = now else {
            return;
        };
        let delta = f64::from(f32::from(now - top));
        if delta.abs() >= 0.5 {
            self.state
                .update(cx, |state, cx| state.set_scroll_y_f64(scroll - delta, cx));
        }
    }

    /// Tint `ranges` (UTF-8 byte ranges of the current text) in `color` and
    /// mark their lines in the gutter, on top of earlier highlights. The
    /// ranges follow later edits. An empty range only marks the gutter (where
    /// text was deleted).
    pub fn highlight_changes(
        &mut self,
        ranges: &[Range<usize>],
        color: Hsla,
        cx: &mut Context<Self>,
    ) {
        if ranges.is_empty() {
            return;
        }
        let fills: Vec<RangeDecoration> = ranges
            .iter()
            .filter(|range| !range.is_empty())
            .map(|range| {
                RangeDecoration::new(range.clone())
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(color.opacity(CHANGE_TINT))
            })
            .collect();
        let marks: Vec<GutterDecoration> = ranges
            .iter()
            .map(|range| GutterDecoration::new(range.clone()).with_color(color))
            .collect();
        match &self.highlights {
            Some((tints, gutter)) => {
                tints.append(fills, cx);
                gutter.append(marks, cx);
            }
            None => {
                let collections = self.state.update(cx, |state, cx| {
                    (
                        state.create_range_decorations_collection(fills, cx),
                        state.create_gutter_decorations_collection(marks, cx),
                    )
                });
                self.highlights = Some(collections);
            }
        }
    }

    /// Remove every change highlight.
    pub fn clear_change_highlights(&mut self, cx: &mut Context<Self>) {
        if let Some((tints, gutter)) = self.highlights.take() {
            tints.dispose(cx);
            gutter.dispose(cx);
        }
    }

    /// The tinted ranges of [`highlight_changes`](Self::highlight_changes), in
    /// the current text.
    pub fn change_highlights(&self, cx: &App) -> Vec<Range<usize>> {
        self.highlights
            .as_ref()
            .map(|(tints, _)| tints.get_ranges(cx))
            .unwrap_or_default()
    }

    /// Type `text` at every cursor, as the keyboard does. For tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::EntityInputHandler as _;
        self.state.update(cx, |state, cx| {
            state.replace_text_in_range(None, text, window, cx)
        });
    }

    /// Start (or continue) an IME composition with `text` marked, as an input
    /// method does. [`type_text`](Self::type_text) commits it. For tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn compose(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::EntityInputHandler as _;
        self.state.update(cx, |state, cx| {
            state.replace_and_mark_text_in_range(None, text, None, window, cx)
        });
    }

    /// Route `Undo` and `Redo` to `handler` instead of the editor's own history.
    pub fn set_history_handler(
        &mut self,
        handler: impl FnMut(&mut CodeEditor, HistoryAction, &mut Window, &mut Context<CodeEditor>)
        + 'static,
    ) {
        self.history = Some(Box::new(handler));
    }

    /// Go back to the editor's own undo history.
    pub fn clear_history_handler(&mut self) {
        self.history = None;
    }

    /// Ctrl/Cmd+click navigation (#451): with it on, holding the platform's
    /// secondary modifier underlines the identifier under the pointer, and
    /// a click on it emits [`NavigateRequested`]. The owner asks the
    /// language servers where to go.
    pub fn set_navigation(&mut self, on: bool, cx: &mut Context<Self>) {
        let me = cx.entity().downgrade();
        navigation::install(&self.state, me, on, cx);
    }

    /// The bounds of `range` (UTF-8 bytes) on screen in the last layout: to
    /// anchor a popover under text (a peek, #451), or point at it in tests.
    pub fn bounds_of(
        &self,
        range: Range<usize>,
        cx: &App,
    ) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        self.state.read(cx).range_to_bounds(&range)
    }

    /// Make the text read-only: it can still be selected, searched and
    /// copied (a file at an old revision, #437).
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.read_only != read_only {
            self.read_only = read_only;
            cx.notify();
        }
    }

    /// Whether the text is read-only.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Scroll the text by `dy` (a wheel's delta: positive shows the lines
    /// above), for a view beside the editor that scrolls with it (the blame
    /// column, #437).
    pub fn scroll_by(&mut self, dy: gpui_kit::Pixels, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.scroll_by_y_f64(f64::from(f32::from(dy)), cx)
        });
    }

    /// The owner's items in the right-click menu, after Cut, Copy, Paste and
    /// Select All.
    pub fn set_menu_items(&mut self, items: Vec<MenuItem>) {
        self.menu_items = Rc::new(items);
    }

    /// The right-click menu as it would show now: each item's label and
    /// whether it is enabled; `None` is a separator.
    pub fn menu(&self, cx: &App) -> Vec<Option<(SharedString, bool)>> {
        menu_entries(self.read_only, self.has_selection(cx), &self.menu_items)
            .into_iter()
            .map(|e| e.map(|(label, enabled, _)| (label, enabled)))
            .collect()
    }

    fn has_selection(&self, cx: &App) -> bool {
        self.selections(cx).iter().any(|r| !r.is_empty())
    }

    fn on_history(&mut self, action: HistoryAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut handler) = self.history.take() else {
            // No handler: let the action reach the editor's own history.
            return;
        };
        cx.stop_propagation();
        handler(self, action, window, cx);
        // The handler may have installed a new one; keep that.
        self.history.get_or_insert(handler);
    }
}

/// A right-click menu entry: label, enabled, action; `None` a separator.
type MenuEntry = Option<(SharedString, bool, Box<dyn gpui_kit::Action>)>;

/// The right-click menu: the clipboard's items (as gpui-component's own
/// menu has them), then the owner's (Go to Definition and the other
/// navigation items come from the file tab, #451).
fn menu_entries(read_only: bool, selection: bool, extra: &[MenuItem]) -> Vec<MenuEntry> {
    use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll};
    let mut entries: Vec<MenuEntry> = vec![
        Some(("Cut".into(), !read_only && selection, Box::new(Cut))),
        Some(("Copy".into(), selection, Box::new(Copy))),
        Some(("Paste".into(), !read_only, Box::new(Paste))),
        None,
        Some(("Select All".into(), true, Box::new(SelectAll))),
    ];
    if !extra.is_empty() {
        entries.push(None);
        entries.extend(
            extra
                .iter()
                .map(|item| Some((item.label.clone(), true, item.action.boxed_clone()))),
        );
    }
    entries
}

/// Where `offset` goes when `edits` (disjoint, in the coordinates of the
/// old text) are applied: text at an insert point moves right with the
/// insert, and an offset inside replaced text goes to the replacement's start.
fn map_offset(offset: usize, edits: &[TextEdit]) -> usize {
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|(range, _)| (range.start, range.end));
    let mut shift = 0isize;
    for (range, text) in sorted {
        if range.end <= offset {
            shift += text.len() as isize - range.len() as isize;
        } else if range.start < offset {
            return (range.start as isize + shift) as usize;
        } else {
            break;
        }
    }
    (offset as isize + shift) as usize
}

/// Whether the edits' ranges don't overlap (touching inserts are fine).
fn disjoint(edits: &[TextEdit]) -> bool {
    let mut ranges: Vec<&Range<usize>> = edits.iter().map(|(range, _)| range).collect();
    ranges.sort_by_key(|range| (range.start, range.end));
    ranges.windows(2).all(|pair| pair[0].end <= pair[1].start)
}

impl Focusable for CodeEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }
}

impl Render for CodeEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Folds follow any change to the text, however it came about.
        self.sync_folds(cx);
        let mut overlays = self.render_lines(cx);
        overlays.extend(self.render_overlays(window, cx));
        overlays.extend(self.render_hover(cx));
        let p = &cx.tokens().palette;
        // Labels in place of the numbers take their room in the gap.
        let gap = px(GUTTER_GAP) + self.lines.label_width().unwrap_or(px(0.));
        let gutter = GutterStyle::default()
            .with_gap(gap)
            .with_line_number_color(p.text_subtle.hsla())
            .with_active_line_number_color(p.text_muted.hsla());
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, e: &gpui_kit::MouseMoveEvent, _, cx| {
                this.hover_at(e.position.y, cx);
                this.track_pointer(e.position, cx);
            }))
            .on_mouse_exit(cx.listener(|this, _: &gpui_kit::MouseExitEvent, _, cx| {
                this.hover_at(px(-1.), cx);
                this.pointer_left(cx);
            }))
            .capture_action(cx.listener(|this, _: &Undo, window, cx| {
                this.on_history(HistoryAction::Undo, window, cx)
            }))
            .capture_action(cx.listener(|this, _: &Redo, window, cx| {
                this.on_history(HistoryAction::Redo, window, cx)
            }))
            .child(
                Editor::new(&self.state)
                    .h_full()
                    .readonly(self.read_only)
                    .context_menu({
                        let (state, extra, read_only) =
                            (self.state.clone(), self.menu_items.clone(), self.read_only);
                        move |mut menu, _, cx| {
                            let selection = state
                                .read(cx)
                                .selected_ranges()
                                .iter()
                                .any(|r| !r.is_empty());
                            for entry in menu_entries(read_only, selection, &extra) {
                                menu = match entry {
                                    Some((label, enabled, action)) => {
                                        menu.menu_with_disabled(label, !enabled, action)
                                    }
                                    None => menu.separator(),
                                };
                            }
                            menu
                        }
                    })
                    .bordered(false)
                    .gutter_style(gutter)
                    .text_size(px(CODE_TEXT_SIZE))
                    .line_height(px(CODE_LINE_HEIGHT)),
            )
            .children(overlays)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fold_tests;

#[cfg(test)]
mod word_tests;

#[cfg(test)]
mod viewport_tests;

#[cfg(test)]
mod diagnostics_tests;

#[cfg(test)]
mod overscroll_tests;
