// SPDX-License-Identifier: Apache-2.0

//! A file tab's part in code navigation (#451, [`crate::codenav`]): where
//! its cursor is, in the language servers' terms (line and UTF-8 column),
//! asking the window's navigator from there, revealing a target, and
//! telling the navigator where the user last typed.

use std::time::Duration;

use coqo_buffers::Rope;
use coqo_protocol::methods::lsp::{self as lspm, DocParams, Pos, TextRange};
use coqo_ui::{
    editor::{OutlineItem, Symbol, SymbolKind},
    gpui::{App, Context, Task, Window},
};
use ropey::LineType;

use super::FileEditor;
use crate::{
    codenav::{
        self, NavKind, Navigator, Origin,
        history::{Doc, Place},
    },
    daemon::Daemon,
};

const LINES: LineType = LineType::LF;

/// The line and UTF-8 column of `offset` in `text`.
pub fn pos_of(text: &Rope, offset: usize) -> Pos {
    let offset = offset.min(text.len());
    let line = text.byte_to_line_idx(offset, LINES);
    let start = text.line_to_byte_idx(line, LINES);
    Pos::new(line as u32, (offset - start) as u32)
}

/// The byte offset of `pos` in `text`, clamped to its line.
pub fn offset_of(text: &Rope, pos: Pos) -> usize {
    let lines = text.len_lines(LINES);
    let line = pos.line as usize;
    if line >= lines {
        return text.len();
    }
    let start = text.line_to_byte_idx(line, LINES);
    let end = if line + 1 < lines {
        text.line_to_byte_idx(line + 1, LINES)
    } else {
        text.len()
    };
    let line_text = text.slice(start..end).to_string();
    let body = line_text.trim_end_matches(['\n', '\r']);
    let mut col = (pos.col as usize).min(body.len());
    while !body.is_char_boundary(col) {
        col -= 1;
    }
    start + col
}

impl FileEditor {
    /// The primary cursor, as a line and UTF-8 column.
    pub fn cursor_pos(&self, cx: &App) -> Option<Pos> {
        let (text, editor) = self.text_and_editor()?;
        let offset = editor.read(cx).selections(cx).first()?.start;
        Some(pos_of(text, offset))
    }

    /// Select `range` (lines and UTF-8 columns) and scroll it into view, once
    /// the file is open.
    pub fn reveal_text_range(
        &mut self,
        range: TextRange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((text, editor)) = self.text_and_editor() else {
            self.pending_nav = Some(range);
            return;
        };
        let (a, b) = (offset_of(text, range.start), offset_of(text, range.end));
        let editor = editor.clone();
        editor.update(cx, |editor, cx| editor.reveal(a..b.max(a), window, cx));
        cx.notify();
    }

    /// A reveal asked for before the file opened.
    pub(super) fn reveal_pending_nav(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(range) = self.pending_nav.take() {
            self.reveal_text_range(range, window, cx);
        }
    }

    /// Ask where `kind` of the symbol at the cursor is.
    pub fn navigate(&mut self, kind: NavKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(offset) = self
            .text_and_editor()
            .and_then(|(_, e)| e.read(cx).selections(cx).first().map(|r| r.start))
        else {
            return;
        };
        self.navigate_at(offset, kind, window, cx);
    }

    /// Ask where `kind` of the symbol at `offset` is (a Ctrl/Cmd+click).
    pub fn navigate_at(
        &mut self,
        offset: usize,
        kind: NavKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(origin) = self.origin_at(offset) {
            codenav::go(kind, origin, window, cx);
        }
    }

    /// Peek at the definition of the symbol at the cursor, under its line.
    pub fn peek_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, editor)) = self.text_and_editor() else {
            return;
        };
        let editor = editor.read(cx);
        let Some(offset) = editor.selections(cx).first().map(|r| r.start) else {
            return;
        };
        let anchor = editor
            .bounds_of(offset..offset, cx)
            .map(|b| b.bottom_left())
            .unwrap_or_default();
        if let Some(origin) = self.origin_at(offset) {
            codenav::peek(origin, anchor, window, cx);
        }
    }

    /// Open `kind`'s hierarchy of the symbol at the cursor.
    pub fn show_hierarchy(
        &mut self,
        kind: codenav::hierarchy::HierarchyKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(offset) = self
            .text_and_editor()
            .and_then(|(_, e)| e.read(cx).selections(cx).first().map(|r| r.start))
        else {
            return;
        };
        if let Some(origin) = self.origin_at(offset) {
            codenav::show_hierarchy(kind, origin, window, cx);
        }
    }

    /// A request from `offset`, with the word there and the buffer revision.
    fn origin_at(&self, offset: usize) -> Option<Origin> {
        let session = self.session.as_ref()?;
        let text = session.replica.text();
        let at = pos_of(text, offset);
        let line = text.line(at.line as usize, LINES).to_string();
        let word = coqo_ui::editor::word_at(&line, at.col as usize).map(|r| line[r].to_owned());
        Some(Origin {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            at,
            rev: Some(session.replica.rev()),
            word,
            line: line.trim_end_matches(['\n', '\r']).to_owned(),
            outside: None,
        })
    }

    /// Ask the language server for the file's outline, when its server is
    /// on (the ⚡ bolt) and Ready (ADR 0049, #620): it replaces the parsed
    /// outline and breadcrumbs for the text it was made of. Until then, and
    /// when it fails, the parsed outline stays. Quiet after `delay`
    /// (typing), and dropped when the text moved on meanwhile.
    pub(super) fn ask_outline(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.outline_ready = self.server_ready(cx);
        if !self.outline_ready {
            self.outline_request = Task::ready(());
            return;
        }
        let Some(daemon) = Daemon::global(cx) else {
            return;
        };
        let params = DocParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            rev: None,
        };
        self.outline_request = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let Ok(Some((key, rev, text, editor))) = this.update(cx, |this, cx| {
                let session = this.session.as_ref()?;
                let key = session.editor.read(cx).text_key(cx);
                Some((
                    key,
                    session.replica.rev(),
                    session.replica.text().clone(),
                    session.editor.clone(),
                ))
            }) else {
                return;
            };
            let params = DocParams {
                rev: Some(rev),
                ..params
            };
            let answer = cx.update(|cx| daemon.read(cx).request::<lspm::DocumentSymbols>(params));
            let Ok(result) = answer.await else {
                return;
            };
            if result.symbols.is_empty() {
                return;
            }
            let items = outline_items(&text, &result.symbols, &[]);
            editor.update(cx, |editor, cx| editor.set_server_outline(key, items, cx));
        });
    }

    /// Whether the file's language has intellisense on (the tab's ⚡).
    pub(super) fn language_is_on(&self, cx: &App) -> bool {
        let file_name = self.path.rsplit('/').next().unwrap_or(&self.path);
        crate::intellisense::on_for_file(cx, &self.workspace, file_name)
    }

    /// Whether the file's language server is on and Ready.
    fn server_ready(&self, cx: &App) -> bool {
        let file_name = self.path.rsplit('/').next().unwrap_or(&self.path);
        crate::intellisense::language_for_file(cx, &self.workspace, file_name)
            .is_some_and(|l| crate::codenav::source::server_ready(&l))
    }

    /// The bolt changed: switch word completion, and ask for the outline when
    /// the language's server became Ready.
    pub(super) fn bolt_changed(&mut self, cx: &mut Context<Self>) {
        // Words from the syntax layer only while no server serves the file (#196).
        let words = !self.language_is_on(cx);
        if let Some(editor) = self.editor().cloned() {
            editor.update(cx, |editor, cx| {
                if editor.has_word_completion() != words {
                    editor.set_word_completion(words, cx);
                }
            });
        }
        if self.outline_ready != self.server_ready(cx) {
            self.ask_outline(Duration::ZERO, cx);
        }
    }

    /// The user typed: remember where, for "Go to last edit location".
    pub(super) fn note_local_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.cursor_pos(cx) else {
            return;
        };
        let place = Place {
            doc: Doc::File {
                workspace: self.workspace.clone(),
                root: self.root,
                path: self.path.clone(),
            },
            at,
        };
        if let Some(nav) = Navigator::for_window(window, cx) {
            nav.update(cx, |nav, _| nav.note_edit(place));
        }
    }
}

/// A language server's symbols as the editor's outline items, in `text`
/// (the text they were made of).
pub fn outline_items(
    text: &Rope,
    symbols: &[lspm::DocumentSymbol],
    container: &[String],
) -> Vec<OutlineItem> {
    symbols
        .iter()
        .map(|s| {
            let range = offset_of(text, s.range.start)..offset_of(text, s.range.end);
            let name_range = offset_of(text, s.selection.start)..offset_of(text, s.selection.end);
            let mut inner = container.to_vec();
            inner.push(s.name.clone());
            OutlineItem {
                symbol: Symbol {
                    name: s.name.split_whitespace().collect::<Vec<_>>().join(" "),
                    kind: symbol_kind(s.kind),
                    range: range.start..range.end.max(range.start),
                    name_range: name_range.start..name_range.end.max(name_range.start),
                    start_line: s.range.start.line as usize,
                    end_line: s.range.end.line.max(s.range.start.line) as usize,
                    container: container.to_vec(),
                },
                children: outline_items(text, &s.children, &inner),
            }
        })
        .collect()
}

/// The outline's kind of an LSP symbol kind.
fn symbol_kind(kind: lspm::SymbolKind) -> SymbolKind {
    use lspm::SymbolKind as L;
    match kind {
        L::File | L::Module | L::Namespace | L::Package => SymbolKind::Module,
        L::Class | L::Object => SymbolKind::Class,
        L::Interface => SymbolKind::Interface,
        L::Struct => SymbolKind::Struct,
        L::Enum => SymbolKind::Enum,
        L::EnumMember => SymbolKind::EnumMember,
        L::TypeParameter => SymbolKind::TypeAlias,
        L::Function | L::Operator => SymbolKind::Function,
        L::Method | L::Event => SymbolKind::Method,
        L::Constructor => SymbolKind::Constructor,
        L::Property | L::Field => SymbolKind::Field,
        L::Constant => SymbolKind::Constant,
        L::Key => SymbolKind::Key,
        L::Variable | L::String | L::Number | L::Boolean | L::Array | L::Null | L::Other => {
            SymbolKind::Variable
        }
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn server_symbols_become_outline_items_in_bytes() {
        let text = Rope::from_str("class Größe {\n  fun total() = 1\n}\n");
        let r = |l1, c1, l2, c2| TextRange::new(Pos::new(l1, c1), Pos::new(l2, c2));
        let fun = lspm::DocumentSymbol {
            name: "total".into(),
            detail: None,
            kind: lspm::SymbolKind::Method,
            deprecated: false,
            range: r(1, 2, 1, 17),
            selection: r(1, 6, 1, 11),
            children: Vec::new(),
        };
        let class = lspm::DocumentSymbol {
            name: "Größe".into(),
            detail: None,
            kind: lspm::SymbolKind::Class,
            deprecated: false,
            range: r(0, 0, 2, 1),
            selection: r(0, 6, 0, 6 + "Größe".len() as u32),
            children: vec![fun],
        };
        let items = outline_items(&text, &[class], &[]);
        let s = text.to_string();
        assert_eq!(items[0].symbol.kind, SymbolKind::Class);
        assert_eq!(&s[items[0].symbol.name_range.clone()], "Größe");
        let total = &items[0].children[0].symbol;
        assert_eq!(&s[total.name_range.clone()], "total");
        assert_eq!(total.container, ["Größe"]);
        assert_eq!((total.start_line, total.end_line), (1, 1));
    }

    #[test]
    fn positions_are_utf8_columns() {
        let text = Rope::from_str("fun a()\nval größe = 1\r\nend");
        let off = "fun a()\nval grö".len();
        let pos = pos_of(&text, off);
        assert_eq!(pos, Pos::new(1, "val grö".len() as u32));
        assert_eq!(offset_of(&text, pos), off);
        // Past the end of a line: its end, before the line break.
        assert_eq!(
            offset_of(&text, Pos::new(1, 99)),
            "fun a()\nval größe = 1".len()
        );
        assert_eq!(offset_of(&text, Pos::new(7, 0)), text.len());
    }
}
