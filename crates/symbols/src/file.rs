// SPDX-License-Identifier: Apache-2.0

//! The definitions of one file, stored compactly for the index.
//!
//! A [`FileSymbols`] keeps every name and container path in one string and
//! a fixed-size record per symbol, so a million symbols are a few hundred
//! thousand allocations rather than millions, and a search walks memory in
//! order.

use std::fmt;

use coqo_syntax::{Document, Language, SymbolKind};

/// Container path elements are joined with this in the arena.
pub(crate) const SEP: char = '\u{1f}';

/// The languages whose definitions the index holds: code, not data or
/// markup (a `package-lock.json`'s keys would drown every search).
pub const INDEXED_LANGUAGES: &[&str] = &[
    "rust",
    "typescript",
    "tsx",
    "javascript",
    "java",
    "kotlin",
    "go",
    "php",
];

/// Whether the index holds `language`'s definitions.
pub fn is_indexed(language: &Language) -> bool {
    INDEXED_LANGUAGES.contains(&language.id())
}

/// The indexed language of a file at `path`, by name or extension.
pub fn indexed_language(path: &str) -> Option<&'static Language> {
    Language::for_path(path).filter(|l| is_indexed(l))
}

/// Languages whose code refers to each other's definitions: Java and Kotlin
/// on the JVM, TypeScript, TSX and JavaScript on the web. Every other
/// language is a family of its own.
pub fn family(language_id: &str) -> &str {
    match language_id {
        "java" | "kotlin" => "jvm",
        "typescript" | "tsx" | "javascript" => "web",
        other => other,
    }
}

/// Files larger than this are not indexed (generated or minified code).
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// At most this many symbols are kept per file.
pub const MAX_SYMBOLS_PER_FILE: usize = 20_000;

/// Whether a kind is worth finding by name across a workspace. `impl`
/// blocks repeat their type's name; the data and markup kinds belong to
/// languages the index skips.
pub fn is_searchable(kind: SymbolKind) -> bool {
    !matches!(
        kind,
        SymbolKind::Impl
            | SymbolKind::Heading
            | SymbolKind::Key
            | SymbolKind::Table
            | SymbolKind::Element
            | SymbolKind::Rule
    )
}

/// The bit of `kind` in a kind set (its place in [`SymbolKind::ALL`]).
pub fn kind_bit(kind: SymbolKind) -> u32 {
    let i = SymbolKind::ALL
        .iter()
        .position(|k| *k == kind)
        .expect("every kind is in ALL");
    1 << i
}

/// The kind at bit place `i` of a kind set.
pub(crate) fn kind_at(i: u8) -> Option<SymbolKind> {
    SymbolKind::ALL.get(usize::from(i)).copied()
}

pub(crate) fn kind_index(kind: SymbolKind) -> u8 {
    kind_bit(kind).trailing_zeros() as u8
}

/// A position: 0-based line and character (Unicode scalar values), as in
/// the editor protocol.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pos {
    /// 0-based line.
    pub line: u32,
    /// 0-based character in the line.
    pub character: u32,
}

impl Pos {
    /// `line`, `character`.
    pub fn new(line: u32, character: u32) -> Self {
        Self { line, character }
    }
}

/// One stored symbol. The strings are ranges of [`FileSymbols::arena`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub name: (u32, u32),
    pub container: (u32, u32),
    /// The letters, digits and `_` the name holds, case-folded
    /// ([`char_mask`]): a search skips a name missing any of the query's.
    pub mask: u32,
    pub kind: u8,
    /// The name's start and end.
    pub start: Pos,
    pub end: Pos,
    /// The definition's first and last line.
    pub def_lines: (u32, u32),
}

/// The bit set of the ASCII letters (case-folded), digits (one bit) and
/// `_` in `s`.
pub(crate) fn char_mask(s: &[u8]) -> u32 {
    let mut m = 0u32;
    for &b in s {
        m |= byte_bit(b);
    }
    m
}

pub(crate) fn byte_bit(b: u8) -> u32 {
    match b {
        b'a'..=b'z' => 1 << (b - b'a'),
        b'A'..=b'Z' => 1 << (b - b'A'),
        b'0'..=b'9' => 1 << 26,
        b'_' => 1 << 27,
        _ => 0,
    }
}

/// The definitions of one file.
#[derive(Clone, PartialEq, Eq)]
pub struct FileSymbols {
    language: &'static str,
    arena: String,
    records: Vec<Record>,
}

impl fmt::Debug for FileSymbols {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSymbols")
            .field("language", &self.language)
            .field("symbols", &self.records.len())
            .finish()
    }
}

/// A view of one symbol of a [`FileSymbols`].
#[derive(Clone, Copy)]
pub struct SymbolRef<'a> {
    file: &'a FileSymbols,
    record: &'a Record,
}

impl fmt::Debug for SymbolRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Symbol")
            .field("name", &self.name())
            .field("kind", &self.kind())
            .field("container", &self.container().collect::<Vec<_>>())
            .field("start", &self.start())
            .finish()
    }
}

impl<'a> SymbolRef<'a> {
    /// The name.
    pub fn name(&self) -> &'a str {
        self.file.slice(self.record.name)
    }

    /// What it is.
    pub fn kind(&self) -> SymbolKind {
        kind_at(self.record.kind).unwrap_or(SymbolKind::Variable)
    }

    /// The names of the symbols that contain it, outermost first.
    pub fn container(&self) -> impl Iterator<Item = &'a str> + 'a {
        let c = self.file.slice(self.record.container);
        c.split(SEP).filter(|s| !s.is_empty())
    }

    /// The innermost container, if any ("in `CheckoutService`").
    pub fn parent(&self) -> Option<&'a str> {
        self.container().last()
    }

    /// The container path joined with `separator`.
    pub fn container_path(&self, separator: &str) -> String {
        self.container().collect::<Vec<_>>().join(separator)
    }

    /// Where the name starts.
    pub fn start(&self) -> Pos {
        self.record.start
    }

    /// Where the name ends.
    pub fn end(&self) -> Pos {
        self.record.end
    }

    /// The definition's first and last line (0-based, inclusive).
    pub fn lines(&self) -> (u32, u32) {
        self.record.def_lines
    }

    /// The file's language id.
    pub fn language(&self) -> &'static str {
        self.file.language
    }

    pub(crate) fn mask(&self) -> u32 {
        self.record.mask
    }
}

impl FileSymbols {
    /// No symbols, in `language` (a language id).
    pub fn empty(language: &'static str) -> Self {
        Self {
            language,
            arena: String::new(),
            records: Vec::new(),
        }
    }

    /// The definitions in `text`, parsed as `language`.
    pub fn extract(language: &'static Language, text: &str) -> Self {
        let doc = Document::new(language, text);
        Self::from_document(&doc)
    }

    /// The definitions of a parsed document.
    pub fn from_document(doc: &Document) -> Self {
        let text = doc.text();
        let lines = LineStarts::new(text);
        let mut out = FileSymbolsBuilder::new(doc.language().id());
        for s in doc.symbols().into_iter().take(MAX_SYMBOLS_PER_FILE) {
            let start = lines.pos(text, s.name_range.start);
            let end = lines.pos(text, s.name_range.end);
            out.push(
                &s.name,
                s.kind,
                s.container.iter().map(String::as_str),
                start,
                end,
                (to_u32(s.start_line), to_u32(s.end_line)),
            );
        }
        out.finish()
    }

    /// The language id.
    pub fn language(&self) -> &'static str {
        self.language
    }

    /// How many symbols it holds.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Its symbols, in document order.
    pub fn iter(&self) -> impl Iterator<Item = SymbolRef<'_>> {
        self.records
            .iter()
            .map(|record| SymbolRef { file: self, record })
    }

    /// The symbol at index `i`.
    pub fn get(&self, i: usize) -> Option<SymbolRef<'_>> {
        self.records
            .get(i)
            .map(|record| SymbolRef { file: self, record })
    }

    fn slice(&self, (start, len): (u32, u32)) -> &str {
        let start = start as usize;
        &self.arena[start..start + len as usize]
    }

    pub(crate) fn parts(&self) -> (&str, &[Record]) {
        (&self.arena, &self.records)
    }

    pub(crate) fn from_parts(
        language: &'static str,
        arena: String,
        records: Vec<Record>,
    ) -> Option<Self> {
        let ok = records.iter().all(|r| {
            [r.name, r.container].iter().all(|&(s, l)| {
                let (s, e) = (s as usize, s as usize + l as usize);
                e <= arena.len() && arena.is_char_boundary(s) && arena.is_char_boundary(e)
            }) && kind_at(r.kind).is_some()
        });
        ok.then_some(Self {
            language,
            arena,
            records,
        })
    }
}

/// Builds a [`FileSymbols`] one symbol at a time: for tests, benchmarks and
/// symbols from elsewhere (a language server).
#[derive(Debug)]
pub struct FileSymbolsBuilder {
    language: &'static str,
    arena: String,
    records: Vec<Record>,
    /// The last container path pushed, to share it.
    last_container: (u32, u32),
}

impl FileSymbolsBuilder {
    /// An empty file in `language` (a language id).
    pub fn new(language: &'static str) -> Self {
        Self {
            language,
            arena: String::new(),
            records: Vec::new(),
            last_container: (0, 0),
        }
    }

    /// Add a symbol.
    pub fn push<'c>(
        &mut self,
        name: &str,
        kind: SymbolKind,
        container: impl IntoIterator<Item = &'c str>,
        start: Pos,
        end: Pos,
        def_lines: (u32, u32),
    ) {
        let joined: String = {
            let mut s = String::new();
            for (i, c) in container.into_iter().enumerate() {
                if i > 0 {
                    s.push(SEP);
                }
                s.push_str(c);
            }
            s
        };
        let container = if joined.is_empty() {
            (0, 0)
        } else {
            let (s, l) = self.last_container;
            let last = &self.arena[s as usize..(s + l) as usize];
            if l > 0 && last == joined {
                self.last_container
            } else {
                let at = to_u32(self.arena.len());
                self.arena.push_str(&joined);
                self.last_container = (at, to_u32(joined.len()));
                self.last_container
            }
        };
        let at = to_u32(self.arena.len());
        self.arena.push_str(name);
        self.records.push(Record {
            name: (at, to_u32(name.len())),
            container,
            mask: char_mask(name.as_bytes()),
            kind: kind_index(kind),
            start,
            end,
            def_lines,
        });
    }

    /// The file.
    pub fn finish(mut self) -> FileSymbols {
        self.arena.shrink_to_fit();
        self.records.shrink_to_fit();
        FileSymbols {
            language: self.language,
            arena: self.arena,
            records: self.records,
        }
    }
}

pub(crate) fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Line starts of a text, to turn byte offsets into [`Pos`]itions.
#[derive(Debug, Clone)]
pub struct LineStarts {
    starts: Vec<usize>,
}

impl LineStarts {
    /// The line starts of `text`.
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0];
        starts.extend(memchr::memchr_iter(b'\n', text.as_bytes()).map(|i| i + 1));
        Self { starts }
    }

    /// The 0-based line of byte `offset`.
    pub fn line(&self, offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= offset) - 1
    }

    /// The byte offset where `line` starts, if the text has it.
    pub fn line_start(&self, line: usize) -> Option<usize> {
        self.starts.get(line).copied()
    }

    /// The position of byte `offset` of `text`.
    pub fn pos(&self, text: &str, offset: usize) -> Pos {
        let line = self.line(offset);
        let start = self.starts[line];
        let character = text.get(start..offset).map_or(0, |s| s.chars().count());
        Pos::new(to_u32(line), to_u32(character))
    }

    /// The byte offset of `pos` in `text`, clamped to its line.
    pub fn offset(&self, text: &str, pos: Pos) -> usize {
        let Some(&start) = self.starts.get(pos.line as usize) else {
            return text.len();
        };
        let end = self
            .starts
            .get(pos.line as usize + 1)
            .map_or(text.len(), |&e| e);
        let line = &text[start..end];
        line.char_indices().nth(pos.character as usize).map_or(
            start + line.trim_end_matches(['\n', '\r']).len(),
            |(i, _)| start + i,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_round_trips_and_shares_containers() {
        let mut b = FileSymbolsBuilder::new("rust");
        b.push(
            "Circle",
            SymbolKind::Struct,
            ["shapes"],
            Pos::new(1, 4),
            Pos::new(1, 10),
            (1, 3),
        );
        b.push(
            "area",
            SymbolKind::Method,
            ["shapes", "Circle"],
            Pos::new(5, 7),
            Pos::new(5, 11),
            (5, 7),
        );
        b.push(
            "radius",
            SymbolKind::Method,
            ["shapes", "Circle"],
            Pos::new(8, 7),
            Pos::new(8, 13),
            (8, 9),
        );
        let f = b.finish();
        assert_eq!(f.len(), 3);
        let area = f.get(1).unwrap();
        assert_eq!(area.name(), "area");
        assert_eq!(area.kind(), SymbolKind::Method);
        assert_eq!(area.container_path("::"), "shapes::Circle");
        assert_eq!(area.parent(), Some("Circle"));
        assert_eq!(f.get(0).unwrap().container_path("."), "shapes");
        // The second method reused the container string.
        let (arena, records) = f.parts();
        assert_eq!(records[1].container, records[2].container);
        assert_eq!(arena.matches("Circle").count(), 2, "{arena:?}");
    }

    #[test]
    fn positions_count_characters() {
        let text = "fn a() {}\nlet é = \"ü\"; fn b() {}\n";
        let lines = LineStarts::new(text);
        let at = text.find("fn b").unwrap();
        assert_eq!(lines.pos(text, at), Pos::new(1, 13));
        assert_eq!(lines.offset(text, Pos::new(1, 13)), at);
        // Past the end of a line: its end.
        assert_eq!(lines.offset(text, Pos::new(0, 99)), 9);
        assert_eq!(lines.offset(text, Pos::new(9, 0)), text.len());
    }

    #[test]
    fn masks_fold_case() {
        assert_eq!(char_mask(b"Ab"), char_mask(b"aB"));
        assert_eq!(char_mask(b"a_1") & (1 << 27), 1 << 27);
        assert_eq!(char_mask("é".as_bytes()), 0);
    }
}
