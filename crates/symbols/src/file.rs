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
    "python",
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
    /// What the language adapter read from the declaration
    /// ([`SymbolRef::detail`]): a type's supertypes, a field's or a
    /// function's declared type.
    pub detail: (u32, u32),
    /// A callable's parameters ([`Arity::encode`]); [`Arity::NONE`] for
    /// the rest.
    pub arity: u8,
}

/// How many arguments a callable takes, as its declaration says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Arity {
    /// Its parameters (at most 62 are counted).
    pub params: u8,
    /// The last one is variadic (`String...`, `vararg`).
    pub varargs: bool,
    /// Some have default values (Kotlin), so fewer arguments are fine.
    pub defaults: bool,
}

impl Arity {
    /// Not a callable, or nothing is known.
    pub const NONE: u8 = 0xff;

    /// `params` parameters, none variadic or defaulted.
    pub fn exact(params: usize) -> Self {
        Self {
            params: params.min(62) as u8,
            varargs: false,
            defaults: false,
        }
    }

    /// Whether a call with `args` arguments fits.
    pub fn accepts(self, args: usize) -> bool {
        let n = usize::from(self.params);
        args == n || (self.varargs && args + 1 >= n) || (self.defaults && args <= n)
    }

    pub(crate) fn encode(arity: Option<Self>) -> u8 {
        match arity {
            None => Self::NONE,
            Some(a) => {
                a.params.min(62)
                    | if a.varargs { 0x40 } else { 0 }
                    | if a.defaults { 0x80 } else { 0 }
            }
        }
    }

    pub(crate) fn decode(b: u8) -> Option<Self> {
        (b != Self::NONE).then_some(Self {
            params: b & 0x3f,
            varargs: b & 0x40 != 0,
            defaults: b & 0x80 != 0,
        })
    }
}

/// An import of a file, as its language writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImportRecord {
    /// The imported path, `.`-separated (`shop.model.Item`, `shop.model`
    /// for a wildcard).
    pub path: (u32, u32),
    /// The name it is imported as (`import a.B as C`); empty when none.
    pub alias: (u32, u32),
    /// [`IMPORT_WILDCARD`], [`IMPORT_STATIC`].
    pub flags: u8,
}

pub(crate) const IMPORT_WILDCARD: u8 = 1;
pub(crate) const IMPORT_STATIC: u8 = 2;

/// One import of a file ([`FileSymbols::imports`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Import<'a> {
    /// The imported path, `.`-separated: `shop.model.Item`, or the
    /// package of a wildcard (`shop.model` for `shop.model.*`).
    pub path: &'a str,
    /// The name it is imported as (`import a.B as C`).
    pub alias: Option<&'a str>,
    /// `import a.b.*`.
    pub wildcard: bool,
    /// Java's `import static`.
    pub is_static: bool,
}

impl<'a> Import<'a> {
    /// The name the file uses for it: the alias, else the last part of the
    /// path. `None` for a wildcard.
    pub fn name(&self) -> Option<&'a str> {
        if self.wildcard {
            return None;
        }
        self.alias
            .or_else(|| self.path.rsplit('.').next())
            .filter(|s| !s.is_empty())
    }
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

/// The definitions of one file, and what a resolver needs to know of the
/// file itself: its package and its imports.
#[derive(Clone, PartialEq, Eq)]
pub struct FileSymbols {
    language: &'static str,
    arena: String,
    records: Vec<Record>,
    /// The package or namespace the file declares (`shop.cart`); empty
    /// when none.
    package: (u32, u32),
    imports: Vec<ImportRecord>,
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

    /// What the language adapter read from the declaration: for a type,
    /// its supertypes (see [`supertypes`](Self::supertypes)); for a type
    /// alias, the aliased type; for a field, constant or variable, its
    /// declared type; for a function or method, its return type. Types are
    /// written as in the source, qualified or not, without type arguments.
    /// A trailing `()` means "the result of calling that" (`val cart =
    /// Cart()`). Empty when nothing is written.
    pub fn detail(&self) -> &'a str {
        self.file.slice(self.record.detail)
    }

    /// A type's declared supertypes (`extends`, `implements`, `:`).
    pub fn supertypes(&self) -> impl Iterator<Item = &'a str> + 'a {
        self.detail().split(SEP).filter(|s| !s.is_empty())
    }

    /// A callable's parameters, as declared.
    pub fn arity(&self) -> Option<Arity> {
        Arity::decode(self.record.arity)
    }

    /// The file it is in.
    pub fn file(&self) -> &'a FileSymbols {
        self.file
    }
}

impl FileSymbols {
    /// No symbols, in `language` (a language id).
    pub fn empty(language: &'static str) -> Self {
        Self {
            language,
            arena: String::new(),
            records: Vec::new(),
            package: (0, 0),
            imports: Vec::new(),
        }
    }

    /// The definitions in `text`, parsed as `language`.
    pub fn extract(language: &'static Language, text: &str) -> Self {
        let doc = Document::new(language, text);
        Self::from_document(&doc)
    }

    /// The definitions of a parsed document.
    pub fn from_document(doc: &Document) -> Self {
        Self::from_symbols(doc, &doc.symbols())
    }

    /// The definitions of a parsed document whose symbols are already at
    /// hand ([`Document::symbols`]): the records are in the same order, so
    /// an index into `symbols` is one into the file. A language with a
    /// resolver adapter ([`crate::lang`]) also gets its package, imports,
    /// and each symbol's detail and arity.
    pub fn from_symbols(doc: &Document, symbols: &[coqo_syntax::Symbol]) -> Self {
        let text = doc.text();
        let lines = LineStarts::new(text);
        let mut out = FileSymbolsBuilder::new(doc.language().id());
        let adapter = crate::lang::adapter(doc.language().id());
        let root = doc.tree().root_node();
        if let Some(a) = adapter {
            let facts = a.facts(root, text);
            out.package(&facts.package);
            for i in &facts.imports {
                out.import(&i.path, i.alias.as_deref(), i.wildcard, i.is_static);
            }
        }
        // TypeScript and JavaScript: import, `require` and export bindings.
        let web = family(doc.language().id()) == "web";
        if web {
            crate::web::facts(root, text, &mut out);
        }
        for s in symbols.iter().take(MAX_SYMBOLS_PER_FILE) {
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
            if let Some(a) = adapter
                && let Some(def) = crate::lang::definition_node(root, s)
            {
                let (detail, arity) = a.detail(def, s.kind, text);
                out.detail(&detail, arity);
            }
            if web
                && s.kind == SymbolKind::Class
                && let Some(def) = crate::lang::definition_node(root, s)
            {
                out.detail(&crate::web::extends(def, text), None);
            }
        }
        out.finish()
    }

    /// The package or namespace the file declares; empty when none.
    pub fn package(&self) -> &str {
        self.slice(self.package)
    }

    /// Its imports, in order.
    pub fn imports(&self) -> impl Iterator<Item = Import<'_>> {
        self.imports.iter().map(|i| Import {
            path: self.slice(i.path),
            alias: Some(self.slice(i.alias)).filter(|a| !a.is_empty()),
            wildcard: i.flags & IMPORT_WILDCARD != 0,
            is_static: i.flags & IMPORT_STATIC != 0,
        })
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

    /// Whether it holds no symbols and no imports: nothing a search or a
    /// lookup reads. A barrel file (`export * from './cart'`) has no
    /// symbols, but a lookup goes through its exports.
    pub fn is_blank(&self) -> bool {
        self.records.is_empty() && self.imports.is_empty()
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

    pub(crate) fn parts(&self) -> FileParts<'_> {
        FileParts {
            arena: &self.arena,
            records: &self.records,
            package: self.package,
            imports: &self.imports,
        }
    }

    pub(crate) fn from_parts(
        language: &'static str,
        arena: String,
        records: Vec<Record>,
        package: (u32, u32),
        imports: Vec<ImportRecord>,
    ) -> Option<Self> {
        let fits = |(s, l): (u32, u32)| {
            let (s, e) = (s as usize, s as usize + l as usize);
            e <= arena.len() && arena.is_char_boundary(s) && arena.is_char_boundary(e)
        };
        let ok = records.iter().all(|r| {
            [r.name, r.container, r.detail].into_iter().all(fits) && kind_at(r.kind).is_some()
        }) && fits(package)
            && imports.iter().all(|i| fits(i.path) && fits(i.alias));
        ok.then_some(Self {
            language,
            arena,
            records,
            package,
            imports,
        })
    }
}

/// A [`FileSymbols`]'s storage, for [`crate::persist`].
pub(crate) struct FileParts<'a> {
    pub arena: &'a str,
    pub records: &'a [Record],
    pub package: (u32, u32),
    pub imports: &'a [ImportRecord],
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
    package: (u32, u32),
    imports: Vec<ImportRecord>,
}

impl FileSymbolsBuilder {
    /// An empty file in `language` (a language id).
    pub fn new(language: &'static str) -> Self {
        Self {
            language,
            arena: String::new(),
            records: Vec::new(),
            last_container: (0, 0),
            package: (0, 0),
            imports: Vec::new(),
        }
    }

    fn put(&mut self, s: &str) -> (u32, u32) {
        if s.is_empty() {
            return (0, 0);
        }
        let at = to_u32(self.arena.len());
        self.arena.push_str(s);
        (at, to_u32(s.len()))
    }

    /// Set the package or namespace the file declares.
    pub fn package(&mut self, package: &str) {
        self.package = self.put(package);
    }

    /// Add an import.
    pub fn import(&mut self, path: &str, alias: Option<&str>, wildcard: bool, is_static: bool) {
        let path = self.put(path);
        let alias = self.put(alias.unwrap_or_default());
        self.imports.push(ImportRecord {
            path,
            alias,
            flags: if wildcard { IMPORT_WILDCARD } else { 0 }
                | if is_static { IMPORT_STATIC } else { 0 },
        });
    }

    /// Add an import with raw flags (a language's own, such as the web
    /// family's export and `require` bindings: [`crate::web`]).
    pub(crate) fn import_flags(&mut self, path: &str, alias: &str, flags: u8) {
        let path = self.put(path);
        let alias = self.put(alias);
        self.imports.push(ImportRecord { path, alias, flags });
    }

    /// Set the last symbol's detail ([`SymbolRef::detail`]) and arity.
    pub fn detail(&mut self, detail: &str, arity: Option<Arity>) {
        let detail = self.put(detail);
        if let Some(r) = self.records.last_mut() {
            r.detail = detail;
            r.arity = Arity::encode(arity);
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
            detail: (0, 0),
            arity: Arity::NONE,
        });
    }

    /// The file.
    pub fn finish(mut self) -> FileSymbols {
        self.arena.shrink_to_fit();
        self.records.shrink_to_fit();
        self.imports.shrink_to_fit();
        FileSymbols {
            language: self.language,
            arena: self.arena,
            records: self.records,
            package: self.package,
            imports: self.imports,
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
        let FileParts { arena, records, .. } = f.parts();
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
