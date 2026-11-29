// SPDX-License-Identifier: Apache-2.0

//! Document text and position conversion.
//!
//! Coqo speaks UTF-8 byte offsets (buffers) and `line` + UTF-8 byte column
//! ([`Pos`], the `lsp/*` routes). Servers speak `line` + `character` in the
//! position encoding negotiated at `initialize`: UTF-8, UTF-16 (the default,
//! and all many servers know) or UTF-32. [`Text`] is a rope of a document
//! with the conversions between the three, and [`Text::apply`] turns a
//! buffer change (byte edits against the text before it) into the
//! incremental `contentChanges` of a `textDocument/didChange`.
//!
//! The two disagree on lines too: Coqo breaks lines at `\n` (so `\r\n` as
//! well), LSP at `\n`, `\r\n` *and a lone `\r`*. Server positions are
//! therefore counted in LSP lines ([`LineType::LF_CR`]), and a change that
//! splits a `\r\n` is widened to cover the pair, so no position Coqo sends
//! falls inside a line break.

use std::borrow::Cow;

use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::lsp::{Pos, TextRange};
use lsp_types::{Position, Range, TextDocumentContentChangeEvent};
use ropey::{LineType, Rope};

/// Coqo's lines.
const LF: LineType = LineType::LF;
/// LSP's lines.
const LSP: LineType = LineType::LF_CR;

/// A position encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// UTF-8 code units (bytes).
    Utf8,
    /// UTF-16 code units: LSP's default.
    #[default]
    Utf16,
    /// Unicode code points.
    Utf32,
}

impl Encoding {
    /// The encoding a server chose in its `positionEncoding` (UTF-16 when it
    /// chose none, or one Coqo did not offer).
    pub fn from_lsp(kind: Option<&str>) -> Self {
        match kind {
            Some("utf-8") => Self::Utf8,
            Some("utf-32") => Self::Utf32,
            _ => Self::Utf16,
        }
    }

    /// Code units of `c`.
    fn units(self, c: char) -> u32 {
        match self {
            Self::Utf8 => c.len_utf8() as u32,
            Self::Utf16 => c.len_utf16() as u32,
            Self::Utf32 => 1,
        }
    }
}

/// The units of `enc` in the first `col` bytes of `line` (`col` clamped to
/// the line and moved back to a character boundary).
pub fn col_to_units(line: &str, col: u32, enc: Encoding) -> u32 {
    let mut col = (col as usize).min(line.len());
    while !line.is_char_boundary(col) {
        col -= 1;
    }
    match enc {
        Encoding::Utf8 => col as u32,
        _ => line[..col].chars().map(|c| enc.units(c)).sum(),
    }
}

/// The byte column of `units` units of `enc` into `line` (clamped to the
/// line; a unit inside a character rounds down to its start).
pub fn units_to_col(line: &str, units: u32, enc: Encoding) -> u32 {
    if enc == Encoding::Utf8 {
        let mut col = (units as usize).min(line.len());
        while !line.is_char_boundary(col) {
            col -= 1;
        }
        return col as u32;
    }
    let mut seen = 0;
    for (i, c) in line.char_indices() {
        let next = seen + enc.units(c);
        if next > units {
            return i as u32;
        }
        seen = next;
    }
    line.len() as u32
}

/// A line without its line break.
fn strip_break(s: &str) -> &str {
    let s = s.strip_suffix('\n').unwrap_or(s);
    s.strip_suffix('\r').unwrap_or(s)
}

/// The units of `enc` in `s`.
fn units_of(s: &str, enc: Encoding) -> u32 {
    match enc {
        Encoding::Utf8 => s.len() as u32,
        _ => s.chars().map(|c| enc.units(c)).sum(),
    }
}

/// A document's text.
#[derive(Clone, Debug, Default)]
pub struct Text {
    rope: Rope,
}

impl Text {
    /// The text `s`.
    pub fn new(s: &str) -> Self {
        Self {
            rope: Rope::from_str(s),
        }
    }

    /// Its length in bytes.
    pub fn len(&self) -> usize {
        self.rope.len()
    }

    /// Whether it is empty.
    pub fn is_empty(&self) -> bool {
        self.rope.len() == 0
    }

    /// Lines (a trailing line break starts an empty last line).
    pub fn lines(&self) -> usize {
        self.rope.len_lines(LF)
    }

    /// Line `line` without its break (empty past the end).
    pub fn line(&self, line: u32) -> Cow<'_, str> {
        let line = line as usize;
        if line >= self.lines() {
            return Cow::Borrowed("");
        }
        let slice = self.rope.line(line, LF);
        match slice.as_str() {
            Some(s) => Cow::Borrowed(strip_break(s)),
            None => Cow::Owned(strip_break(&slice.to_string()).to_owned()),
        }
    }

    /// The whole text.
    pub fn to_string_lossless(&self) -> String {
        self.rope.to_string()
    }

    /// The byte offset of `pos` (clamped to its line, and to the text).
    pub fn offset(&self, pos: Pos) -> usize {
        let line = pos.line as usize;
        if line >= self.lines() {
            return self.rope.len();
        }
        let start = self.rope.line_to_byte_idx(line, LF);
        start + col_to_units(&self.line(pos.line), pos.col, Encoding::Utf8) as usize
    }

    /// The position of byte offset `offset` (clamped to the text).
    pub fn pos(&self, offset: usize) -> Pos {
        let mut offset = offset.min(self.rope.len());
        while !self.rope.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.rope.byte_to_line_idx(offset, LF);
        let start = self.rope.line_to_byte_idx(line, LF);
        Pos::new(line as u32, (offset - start) as u32)
    }

    /// `pos` in a server's encoding.
    pub fn to_lsp(&self, pos: Pos, enc: Encoding) -> Position {
        self.offset_to_lsp(self.offset(pos), enc)
    }

    /// A server's position, as a [`Pos`].
    pub fn from_lsp(&self, p: Position, enc: Encoding) -> Pos {
        self.pos(self.lsp_to_offset(p, enc))
    }

    /// Whether `offset` falls between the `\r` and `\n` of a line break.
    fn inside_crlf(&self, offset: usize) -> bool {
        offset > 0
            && offset < self.rope.len()
            && self.rope.byte(offset - 1) == b'\r'
            && self.rope.byte(offset) == b'\n'
    }

    /// LSP line `line` without its break, and the offset it starts at.
    fn lsp_line(&self, line: usize) -> (usize, Cow<'_, str>) {
        let start = self.rope.line_to_byte_idx(line, LSP);
        let slice = self.rope.line(line, LSP);
        let text = match slice.as_str() {
            Some(s) => Cow::Borrowed(strip_break(s)),
            None => Cow::Owned(strip_break(&slice.to_string()).to_owned()),
        };
        (start, text)
    }

    /// A range in a server's encoding.
    pub fn range_to_lsp(&self, r: TextRange, enc: Encoding) -> Range {
        Range::new(self.to_lsp(r.start, enc), self.to_lsp(r.end, enc))
    }

    /// A server's range, as a [`TextRange`].
    pub fn range_from_lsp(&self, r: Range, enc: Encoding) -> TextRange {
        TextRange::new(self.from_lsp(r.start, enc), self.from_lsp(r.end, enc))
    }

    /// The server position of byte `offset` (clamped to the text; inside a
    /// `\r\n` it is the end of that line).
    pub fn offset_to_lsp(&self, offset: usize, enc: Encoding) -> Position {
        let mut offset = offset.min(self.rope.len());
        while !self.rope.is_char_boundary(offset) {
            offset -= 1;
        }
        if self.inside_crlf(offset) {
            offset -= 1;
        }
        let line = self.rope.byte_to_line_idx(offset, LSP);
        let start = self.rope.line_to_byte_idx(line, LSP);
        let units = match enc {
            Encoding::Utf8 => (offset - start) as u32,
            _ => self
                .rope
                .slice(start..offset)
                .chunks()
                .map(|c| units_of(c, enc))
                .sum(),
        };
        Position::new(line as u32, units)
    }

    /// The byte offset of a server position (clamped to its line, and to
    /// the text).
    pub fn lsp_to_offset(&self, p: Position, enc: Encoding) -> usize {
        let line = p.line as usize;
        if line >= self.rope.len_lines(LSP) {
            return self.rope.len();
        }
        let (start, text) = self.lsp_line(line);
        start + units_to_col(&text, p.character, enc) as usize
    }

    /// The whole document's range.
    pub fn full_range(&self) -> TextRange {
        TextRange::new(Pos::default(), self.pos(self.rope.len()))
    }

    /// Apply one buffer change: `edits` sorted, non-overlapping, in the
    /// coordinates of the text before them. Returns the LSP content changes
    /// for each of `encodings` (in that order): the edits from last to
    /// first, so each one's position is still valid once the ones before it
    /// in the list are applied. Fails (changing nothing) on an edit out of
    /// range or off a character boundary.
    pub fn apply(
        &mut self,
        edits: &[TextEdit],
        encodings: &[Encoding],
    ) -> Result<Vec<Vec<TextDocumentContentChangeEvent>>, TextError> {
        let mut prev_end = 0;
        for e in edits {
            if e.start > e.end
                || e.start < prev_end
                || e.end > self.rope.len()
                || !self.rope.is_char_boundary(e.start)
                || !self.rope.is_char_boundary(e.end)
            {
                return Err(TextError::BadEdit {
                    start: e.start,
                    end: e.end,
                    len: self.rope.len(),
                });
            }
            prev_end = e.end;
        }
        let mut out: Vec<Vec<TextDocumentContentChangeEvent>> = encodings
            .iter()
            .map(|_| Vec::with_capacity(edits.len()))
            .collect();
        for e in edits.iter().rev() {
            // A change inside a `\r\n` covers the whole pair for servers.
            let (mut start, mut end) = (e.start, e.end);
            let mut text = Cow::Borrowed(e.text.as_str());
            if self.inside_crlf(start) {
                start -= 1;
                text = Cow::Owned(format!("\r{text}"));
            }
            if self.inside_crlf(end) {
                end += 1;
                text.to_mut().push('\n');
            }
            for (i, enc) in encodings.iter().enumerate() {
                let range = Range::new(
                    self.offset_to_lsp(start, *enc),
                    self.offset_to_lsp(end, *enc),
                );
                out[i].push(TextDocumentContentChangeEvent {
                    range: Some(range),
                    range_length: None,
                    text: text.clone().into_owned(),
                });
            }
            if e.end > e.start {
                self.rope.remove(e.start..e.end);
            }
            if !e.text.is_empty() {
                self.rope.insert(e.start, &e.text);
            }
        }
        Ok(out)
    }

    /// Apply LSP content changes (in order, each against the text the ones
    /// before it left), as a server would. For tests and the mock server.
    pub fn apply_lsp(&mut self, changes: &[TextDocumentContentChangeEvent], enc: Encoding) {
        for c in changes {
            match c.range {
                None => self.rope = Rope::from_str(&c.text),
                Some(r) => {
                    let start = self.lsp_to_offset(r.start, enc);
                    let end = self.lsp_to_offset(r.end, enc).max(start);
                    if end > start {
                        self.rope.remove(start..end);
                    }
                    if !c.text.is_empty() {
                        self.rope.insert(start, &c.text);
                    }
                }
            }
        }
    }

    /// Turn server edits (all against this text, non-overlapping) into byte
    /// edits sorted by position.
    pub fn byte_edits(&self, edits: &[(Range, String)], enc: Encoding) -> Vec<TextEdit> {
        let mut out: Vec<TextEdit> = edits
            .iter()
            .map(|(r, text)| {
                let start = self.lsp_to_offset(r.start, enc);
                let end = self.lsp_to_offset(r.end, enc).max(start);
                TextEdit::new(start..end, text.clone())
            })
            .collect();
        out.sort_by_key(|e| (e.start, e.end));
        out
    }
}

/// A buffer change that does not apply to the mirror.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TextError {
    /// Out of range, overlapping, unsorted or off a character boundary.
    #[error("edit {start}..{end} does not apply to a text of {len} bytes")]
    BadEdit {
        /// Start.
        start: usize,
        /// End.
        end: usize,
        /// The text's length.
        len: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_convert_between_encodings() {
        let line = "a€𝄞b"; // 1 + 3 + 4 + 1 bytes; 1 + 1 + 2 + 1 UTF-16 units.
        assert_eq!(col_to_units(line, 4, Encoding::Utf16), 2);
        assert_eq!(col_to_units(line, 8, Encoding::Utf16), 4);
        assert_eq!(col_to_units(line, 8, Encoding::Utf32), 3);
        assert_eq!(col_to_units(line, 99, Encoding::Utf8), 9);
        assert_eq!(units_to_col(line, 4, Encoding::Utf16), 8);
        assert_eq!(units_to_col(line, 3, Encoding::Utf16), 4); // inside 𝄞
        assert_eq!(units_to_col(line, 3, Encoding::Utf32), 8);
        assert_eq!(units_to_col(line, 99, Encoding::Utf16), 9);
        assert_eq!(units_to_col(line, 5, Encoding::Utf8), 4); // inside €
    }

    #[test]
    fn positions_and_offsets_round_trip() {
        let t = Text::new("fn a() {}\r\nlet é = 1;\n");
        assert_eq!(t.lines(), 3);
        assert_eq!(t.line(1), "let é = 1;");
        assert_eq!(t.pos(11), Pos::new(1, 0));
        assert_eq!(t.offset(Pos::new(1, 6)), 17);
        assert_eq!(t.offset(Pos::new(1, 99)), 22);
        assert_eq!(t.offset(Pos::new(9, 0)), t.len());
        let p = t.to_lsp(Pos::new(1, 7), Encoding::Utf16);
        assert_eq!(p, Position::new(1, 6));
        assert_eq!(t.from_lsp(p, Encoding::Utf16), Pos::new(1, 7));
    }

    #[test]
    fn a_change_becomes_reverse_ordered_content_changes() {
        let before = "héllo wörld\nsecond line\n";
        let mut t = Text::new(before);
        let edits = vec![
            TextEdit::new(0..1, "H"),
            TextEdit::insert(7, "big "),
            TextEdit::new(14..20, "2nd"),
        ];
        let changes = t.apply(&edits, &[Encoding::Utf16, Encoding::Utf8]).unwrap();
        assert_eq!(t.to_string_lossless(), "Héllo big wörld\n2nd line\n");
        for (i, enc) in [Encoding::Utf16, Encoding::Utf8].into_iter().enumerate() {
            let mut server = Text::new(before);
            server.apply_lsp(&changes[i], enc);
            assert_eq!(
                server.to_string_lossless(),
                t.to_string_lossless(),
                "{enc:?}"
            );
        }
    }

    #[test]
    fn server_lines_break_at_a_lone_cr_too() {
        let t = Text::new("a\rbé\r\nc\n");
        // Coqo: two lines and an empty one; LSP: four.
        assert_eq!(t.lines(), 3);
        assert_eq!(t.offset_to_lsp(2, Encoding::Utf16), Position::new(1, 0));
        assert_eq!(
            t.to_lsp(Pos::new(0, 5), Encoding::Utf16),
            Position::new(1, 2)
        );
        assert_eq!(
            t.from_lsp(Position::new(1, 2), Encoding::Utf16),
            Pos::new(0, 5)
        );
        assert_eq!(
            t.from_lsp(Position::new(2, 1), Encoding::Utf8),
            Pos::new(1, 1)
        );
        // Past a line's end: its end, before the break.
        assert_eq!(t.lsp_to_offset(Position::new(1, 9), Encoding::Utf16), 5);
        // Inside `\r\n`: the end of the line.
        assert_eq!(t.offset_to_lsp(6, Encoding::Utf16), Position::new(1, 2));
    }

    #[test]
    fn a_change_splitting_a_crlf_covers_the_pair() {
        let before = "ab\r\ncd\r\nef";
        for edits in [
            vec![TextEdit::insert(3, "X")],
            vec![TextEdit::new(3..7, "")],
            vec![TextEdit::new(1..3, "Y"), TextEdit::new(7..8, "\n\r")],
        ] {
            let mut t = Text::new(before);
            let changes = t.apply(&edits, &[Encoding::Utf16]).unwrap();
            let mut server = Text::new(before);
            server.apply_lsp(&changes[0], Encoding::Utf16);
            assert_eq!(
                server.to_string_lossless(),
                t.to_string_lossless(),
                "{edits:?}"
            );
        }
    }

    #[test]
    fn bad_edits_change_nothing() {
        let mut t = Text::new("é");
        assert!(
            t.apply(&[TextEdit::insert(1, "x")], &[Encoding::Utf16])
                .is_err()
        );
        assert!(
            t.apply(&[TextEdit::insert(9, "x")], &[Encoding::Utf16])
                .is_err()
        );
        assert_eq!(t.to_string_lossless(), "é");
    }
}
