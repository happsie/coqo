// SPDX-License-Identifier: Apache-2.0

//! The editor's view of its text as `coqo-syntax` sees it: symbols, the
//! outline and what encloses the cursor (breadcrumbs, #194).
//!
//! The editor keeps one [`coqo_syntax::Document`], parsed incrementally. It
//! catches up lazily, when something asks and the text changed since: the
//! change is found by comparing the editor's text with the document's (a
//! common prefix and suffix make one edit), so local typing, remote edits,
//! undo and a whole-text replacement all follow without a separate path.
//!
//! This is the seam for an LSP (`textDocument/documentSymbol`, #47): views
//! ask the editor for [`OutlineItem`]s and never for a tree.

use std::cell::RefCell;
use std::rc::Rc;

use coqo_syntax::{Document, Language, TextEdit};
use gpui_kit::component::input::FoldRange;
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::{App, Context, Window};

pub use coqo_syntax::{FoldKind, OutlineItem, Symbol, SymbolKind};

use super::CodeEditor;

/// The text revision the fold candidates are of, and the kind of each.
type FoldIndex = ((u64, usize), Vec<(usize, FoldKind)>);

/// The parsed text, and which text revision it is of.
#[derive(Default)]
pub(super) struct SyntaxDoc {
    language: Option<&'static Language>,
    parsed: Option<(Document, (u64, usize))>,
    /// The symbols of the parsed text.
    symbols: Option<Rc<Vec<Symbol>>>,
    /// The text revision the editor's fold candidates are of, and what each
    /// candidate holds (by its start line).
    folds: Option<FoldIndex>,
}

impl SyntaxDoc {
    pub(super) fn set_language(&mut self, language: Option<&str>) {
        self.language = language.and_then(Language::by_id);
        self.parsed = None;
        self.symbols = None;
        self.folds = None;
    }
}

impl CodeEditor {
    /// The symbol language of the text, if `coqo-syntax` bundles one.
    pub fn has_symbols(&self) -> bool {
        self.syntax.borrow().language.is_some()
    }

    /// Run `f` on the document, after catching it up with the text.
    fn with_document<R>(&self, cx: &App, f: impl FnOnce(&Document) -> R) -> Option<R> {
        let mut syntax = self.syntax.borrow_mut();
        let language = syntax.language?;
        let state = self.state.read(cx);
        let key = (state.document_revision(), state.text().len());
        match &mut syntax.parsed {
            Some((_, seen)) if *seen == key => {}
            Some((doc, seen)) => {
                catch_up(doc, &state.text().to_string());
                *seen = key;
                syntax.symbols = None;
            }
            None => {
                syntax.parsed = Some((Document::new(language, state.text().to_string()), key));
                syntax.symbols = None;
            }
        }
        syntax.parsed.as_ref().map(|(doc, _)| f(doc))
    }

    /// The symbols of the text as a tree, in document order. Empty for a
    /// language without symbols.
    pub fn outline(&self, cx: &App) -> Vec<OutlineItem> {
        self.with_document(cx, Document::outline)
            .unwrap_or_default()
    }

    /// Every symbol, in document order. Kept until the text changes, so
    /// asking on every cursor move is cheap.
    pub fn symbols(&self, cx: &App) -> Rc<Vec<Symbol>> {
        if self.with_document(cx, |_| ()).is_none() {
            return Rc::default();
        }
        let mut syntax = self.syntax.borrow_mut();
        if let Some(symbols) = &syntax.symbols {
            return symbols.clone();
        }
        let symbols = Rc::new(
            syntax
                .parsed
                .as_ref()
                .map(|(doc, _)| doc.symbols())
                .unwrap_or_default(),
        );
        syntax.symbols = Some(symbols.clone());
        symbols
    }

    /// The symbols that contain `offset`, outermost first.
    pub fn symbols_at(&self, offset: usize, cx: &App) -> Vec<Symbol> {
        self.symbols(cx)
            .iter()
            .filter(|s| s.range.start <= offset && offset < s.range.end.max(s.range.start + 1))
            .cloned()
            .collect()
    }

    /// Give the editor `coqo-syntax`'s fold ranges for the current text, in
    /// place of gpui-component's generic ones. Does nothing when they are
    /// current, so it is cheap to call often. Open folds stay open when
    /// their start line is still a fold.
    pub(super) fn sync_folds(&mut self, cx: &mut Context<Self>) {
        if !self.has_symbols() {
            return;
        }
        let key = self.text_revision(cx);
        if self
            .syntax
            .borrow()
            .folds
            .as_ref()
            .is_some_and(|(seen, _)| *seen == key)
        {
            return;
        }
        let Some(ranges) = self.with_document(cx, Document::folding_ranges) else {
            return;
        };
        let last_line = {
            let text = self.state.read(cx).text();
            text.offset_to_point(text.len()).row
        };
        let mut kinds = Vec::with_capacity(ranges.len());
        let mut candidates = Vec::with_capacity(ranges.len());
        for range in ranges {
            // gpui-component hides the lines between a fold's first and last
            // line and keeps both visible, which suits a `{ … }` block. A run
            // of comments or imports hides whole: its last line is the one
            // after it.
            let end = match range.kind {
                FoldKind::Region => range.end_line,
                FoldKind::Comment | FoldKind::Imports => (range.end_line + 1).min(last_line),
            };
            if end >= range.start_line + 2 {
                candidates.push(FoldRange::new(range.start_line, end));
                kinds.push((range.start_line, range.kind));
            }
        }
        self.syntax.borrow_mut().folds = Some((key, kinds));
        self.state.update(cx, |state, cx| {
            state.set_external_fold_candidates(candidates, cx)
        });
    }

    /// The lines that can be folded, with what each fold holds, sorted.
    pub fn fold_lines(&self) -> Vec<(usize, FoldKind)> {
        self.syntax
            .borrow()
            .folds
            .as_ref()
            .map(|(_, kinds)| kinds.clone())
            .unwrap_or_default()
    }

    /// The first lines of the folds that are closed.
    pub fn folded_lines(&self, cx: &App) -> Vec<usize> {
        self.state.read(cx).folded_start_lines()
    }

    /// Fold the region that starts on `line`; `false` if none does.
    pub fn set_folded(&mut self, line: usize, folded: bool, cx: &mut Context<Self>) -> bool {
        self.state
            .update(cx, |state, cx| state.set_folded(line, folded, cx))
    }

    /// Fold every region.
    pub fn fold_all(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.fold_all(cx));
    }

    /// Open every fold.
    pub fn unfold_all(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| state.unfold_all(cx));
    }

    /// Fold the runs of imports (and open nothing).
    pub fn fold_imports(&mut self, cx: &mut Context<Self>) {
        for (line, kind) in self.fold_lines() {
            if kind == FoldKind::Imports {
                self.set_folded(line, true, cx);
            }
        }
    }

    /// Open the folds that hide `offset`, so the cursor can be shown there.
    pub(super) fn unfold_at(&mut self, offset: usize, cx: &mut Context<Self>) {
        let (line, folded, candidates) = {
            let state = self.state.read(cx);
            let text = state.text();
            (
                text.offset_to_point(offset.min(text.len())).row,
                state.folded_start_lines(),
                state.fold_candidates().to_vec(),
            )
        };
        for start in folded {
            let hides = candidates
                .iter()
                .any(|c| c.start_line == start && start < line && line < c.end_line);
            if hides {
                self.set_folded(start, false, cx);
            }
        }
    }

    /// Changes whenever the text does.
    pub fn text_revision(&self, cx: &App) -> (u64, usize) {
        let state = self.state.read(cx);
        (state.document_revision(), state.text().len())
    }

    /// The byte offset of the primary cursor (where it moves, for a
    /// selection).
    pub fn cursor_offset(&self, cx: &App) -> usize {
        self.state.read(cx).cursor()
    }

    /// Move the cursor to `offset` (a UTF-8 byte offset) and scroll it into
    /// view. For jumping to a symbol: `offset` is where its name starts.
    pub fn go_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.unfold_at(offset, cx);
        self.reveal(offset..offset, window, cx);
    }
}

/// Bring `doc` to `text` with one edit, the bytes that differ.
fn catch_up(doc: &mut Document, text: &str) {
    let old = doc.text();
    let mut start = old
        .bytes()
        .zip(text.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(start) || !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut suffix = old.as_bytes()[start..]
        .iter()
        .rev()
        .zip(text.as_bytes()[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !text.is_char_boundary(text.len() - suffix) {
        suffix -= 1;
    }
    let edit = TextEdit::new(start..old.len() - suffix, &text[start..text.len() - suffix]);
    if doc.edit(&[edit]).is_err() {
        doc.set_text(text);
    }
}

/// Cells the editor keeps for [`SyntaxDoc`].
pub(super) type Syntax = RefCell<SyntaxDoc>;
