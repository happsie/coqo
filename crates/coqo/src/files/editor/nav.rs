// SPDX-License-Identifier: Apache-2.0

//! A file tab's part in code navigation (#451, [`crate::codenav`]): where
//! its cursor is, in the language servers' terms (line and UTF-8 column),
//! asking the window's navigator from there, revealing a target, and
//! telling the navigator where the user last typed.

use coqo_buffers::Rope;
use coqo_protocol::methods::lsp::{Pos, TextRange};
use coqo_ui::gpui::{App, Context, Window};
use ropey::LineType;

use super::FileEditor;
use crate::codenav::{
    self, NavKind, Navigator, Origin,
    history::{Doc, Place},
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
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let text = session.replica.text();
        let at = pos_of(text, offset);
        let line = text.line(at.line as usize, LINES).to_string();
        let word = coqo_ui::editor::word_at(&line, at.col as usize).map(|r| line[r].to_owned());
        let origin = Origin {
            workspace: self.workspace.clone(),
            root: self.root,
            path: self.path.clone(),
            at,
            rev: Some(session.replica.rev()),
            word,
        };
        codenav::go(kind, origin, window, cx);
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

#[cfg(test)]
mod unit {
    use super::*;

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
