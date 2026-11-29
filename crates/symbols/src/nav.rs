// SPDX-License-Identifier: Apache-2.0

//! Approximate navigation with no language server: the definition and the
//! references of the identifier at a position, from the syntax tree and the
//! index alone.
//!
//! **Definition** ([`definition_at`]), in this order:
//!
//! 1. The identifier *is* a definition's name: that definition
//!    ([`Confidence::Declaration`]).
//! 2. A local declaration that is visible from the position: a parameter, a
//!    `let`/`val`/`var`/`:=` binding, a loop or `catch` variable in an
//!    enclosing scope, the innermost one ([`Confidence::Local`]). An
//!    identifier after `.`, `->` or `::` is a member, never a local.
//! 3. Otherwise every definition with exactly that name, in this file and
//!    in the index, in the same language family (Java and Kotlin together;
//!    TypeScript, TSX and JavaScript together), ranked: this file first,
//!    then a definition the file imports (an import line names its type or
//!    its file), then one in the same package folder (Java and Kotlin
//!    folders compare from below `java/` or `kotlin/`), then the rest.
//!    Within that, a qualifier that names the container (`Cart.place`,
//!    `this.place` in `Cart`), a call that finds a function and a type
//!    position that finds a type rank higher.
//!
//! **References** ([`references_at`]): for a local, every identifier of
//! that name in its scope ([`RefConfidence::Scoped`]). Otherwise every
//! identifier of that name in the files of the same language family whose
//! text holds the name as a whole word ([`RefConfidence::Name`]):
//! comments and strings never count, since only identifier nodes do, but
//! two different things with the same name do. Each reference says
//! whether it is a definition.
//!
//! Neither knows types: `cart.place()` finds every `place` it can rank, not
//! the one `cart`'s type has.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use coqo_syntax::tree_sitter::Node;
use coqo_syntax::{Document, Language, SymbolKind};

use crate::file::{FileSymbols, LineStarts, Pos, family, indexed_language};
use crate::index::FileKey;
use crate::search::exact;

/// How a definition was found, most certain first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Confidence {
    /// The position is on the definition's own name.
    Declaration,
    /// A local declaration visible from the position.
    Local,
    /// A definition of that name in the same file.
    SameFile,
    /// A definition the file imports.
    Imported,
    /// A definition in the same package folder.
    SamePackage,
    /// Only the name matches.
    NameMatch,
}

/// The identifier at a position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identifier {
    /// Its text.
    pub name: String,
    /// Its bytes in the text.
    pub range: Range<usize>,
    /// Where it starts and ends.
    pub start: Pos,
    pub end: Pos,
    /// The identifier before a `.`, `->` or `::` right before it.
    pub qualifier: Option<String>,
    /// A `(` follows it.
    pub call: bool,
    /// It is in a type position (a type identifier, or after `new`).
    pub type_position: bool,
}

/// A definition found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    /// Its file.
    pub file: FileKey,
    /// Its name.
    pub name: String,
    /// What it is; `None` for a local.
    pub kind: Option<SymbolKind>,
    /// Its container path, outermost first.
    pub container: Vec<String>,
    /// Where its name starts and ends.
    pub start: Pos,
    pub end: Pos,
    /// The file's language id.
    pub language: &'static str,
    /// How it was found.
    pub confidence: Confidence,
}

/// What [`definition_at`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefinitionOutcome {
    /// The identifier at the position, if there is one.
    pub identifier: Option<Identifier>,
    /// The candidates, best first.
    pub definitions: Vec<Definition>,
}

/// How a reference was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefConfidence {
    /// An identifier in the scope of the local it refers to.
    Scoped,
    /// An identifier with the same name, in a file of the same language
    /// family.
    Name,
}

/// A reference found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// Its file.
    pub file: FileKey,
    /// Where it starts and ends.
    pub start: Pos,
    pub end: Pos,
    /// Its line's text, trimmed (at most [`PREVIEW_CHARS`] characters).
    pub preview: String,
    /// It is the name of a definition.
    pub definition: bool,
    /// How it was found.
    pub confidence: RefConfidence,
}

/// The longest preview line kept.
pub const PREVIEW_CHARS: usize = 200;

/// What [`references_at`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferencesOutcome {
    /// The identifier at the position, if there is one.
    pub identifier: Option<Identifier>,
    /// The references, by file then position.
    pub references: Vec<Reference>,
    /// The references are of a local, in its scope only.
    pub local: bool,
    /// Files whose text was searched.
    pub files_searched: usize,
    /// A limit cut the search short: there may be more.
    pub truncated: bool,
}

/// Limits of a references search.
#[derive(Clone, Copy, Debug)]
pub struct RefLimits {
    /// At most this many references.
    pub max_results: usize,
    /// Stop when this passes.
    pub deadline: Option<Instant>,
}

impl Default for RefLimits {
    fn default() -> Self {
        Self {
            max_results: 1000,
            deadline: None,
        }
    }
}

/// A file a references search may read: its key and language id.
pub type FileListing = [(FileKey, &'static str)];

/// Reads a file's current text (an open buffer's, else the disk's).
pub type ReadText<'a> = &'a (dyn Fn(&FileKey) -> Option<String> + Sync);

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Whether a node is an identifier: a named leaf such as `identifier`,
/// `type_identifier`, Kotlin's `simple_identifier` or PHP's `name`.
pub fn is_identifier(node: Node<'_>) -> bool {
    if node.child_count() != 0 || !node.is_named() {
        return false;
    }
    let k = node.kind();
    k.ends_with("identifier") || k == "name" || k == "constant"
}

/// The identifier node covering `offset`, or ending right at it.
fn identifier_node<'t>(doc: &'t Document, offset: usize) -> Option<Node<'t>> {
    let root = doc.tree().root_node();
    let at = |o: usize| {
        root.descendant_for_byte_range(o, o)
            .filter(|n| is_identifier(*n) && n.start_byte() <= o && o <= n.end_byte())
    };
    at(offset).or_else(|| offset.checked_sub(1).and_then(at))
}

fn describe(doc: &Document, lines: &LineStarts, node: Node<'_>) -> Identifier {
    let text = doc.text();
    let range = node.byte_range();
    let before = text[..range.start].trim_end();
    let qualifier = ["?.", ".", "->", "::"]
        .iter()
        .find_map(|sep| before.strip_suffix(sep))
        .map(|rest| {
            let rest = rest.trim_end();
            let start = rest
                .char_indices()
                .rev()
                .take_while(|(_, c)| is_ident_char(*c))
                .last()
                .map_or(rest.len(), |(i, _)| i);
            rest[start..].to_owned()
        });
    let after = text[range.end..].trim_start();
    let parent_kind = node.parent().map(|p| p.kind()).unwrap_or_default();
    Identifier {
        name: text[range.clone()].to_owned(),
        start: lines.pos(text, range.start),
        end: lines.pos(text, range.end),
        range,
        qualifier,
        call: after.starts_with('(') || after.starts_with("::<"),
        type_position: node.kind() == "type_identifier"
            || before.ends_with("new")
            || parent_kind.contains("type"),
    }
}

/// The identifier at byte `offset` of `doc`.
pub fn identifier_at(doc: &Document, offset: usize) -> Option<Identifier> {
    let lines = LineStarts::new(doc.text());
    identifier_node(doc, offset).map(|n| describe(doc, &lines, n))
}

/// Every identifier node named `name` in `doc`, in order.
fn occurrences<'t>(doc: &'t Document, name: &str) -> Vec<Node<'t>> {
    let text = doc.text();
    let root = doc.tree().root_node();
    let mut out = Vec::new();
    for at in memchr::memmem::find_iter(text.as_bytes(), name.as_bytes()) {
        let end = at + name.len();
        if !whole_word(text, at, end) {
            continue;
        }
        if let Some(n) = root.descendant_for_byte_range(at, end)
            && n.start_byte() == at
            && n.end_byte() == end
            && is_identifier(n)
        {
            out.push(n);
        }
    }
    out
}

/// Whether `start..end` of `text` is not part of a longer word. `$` does
/// not count: PHP's `$name` holds the identifier `name`, and where `$` is
/// part of an identifier (JavaScript) the syntax tree tells them apart.
fn whole_word(text: &str, start: usize, end: usize) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    !before.is_some_and(word) && !after.is_some_and(word)
}

/// Wrappers between a declared identifier and its declaration (Go's `a, b
/// := …`, PHP's `$name`).
const WRAPPERS: &[&str] = &[
    "expression_list",
    "variable_name",
    "pattern_list",
    "identifier_list",
    "tuple_pattern",
];

/// Declarations whose name is a local binding.
const DECLARATIONS: &[&str] = &[
    "variable_declarator",
    "let_declaration",
    "short_var_declaration",
    "var_spec",
    "const_spec",
    "variable_declaration",
    "property_declaration",
    "enhanced_for_statement",
    "for_statement",
    "for_in_statement",
    "for_expression",
    "range_clause",
    "catch_clause",
    "catch_formal_parameter",
    "assignment_expression",
    "lambda_expression",
    "let_condition",
    "resource",
];

/// Whether identifier `node` declares a local binding.
fn declares(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    let (child, decl) = if WRAPPERS.contains(&parent.kind()) {
        match parent.parent() {
            Some(gp) => (parent, gp),
            None => return false,
        }
    } else {
        (node, parent)
    };
    let kind = decl.kind();
    if kind.ends_with("parameters") {
        return true;
    }
    if !kind.contains("parameter") && !DECLARATIONS.contains(&kind) {
        return false;
    }
    let named = ["name", "pattern", "left"]
        .iter()
        .filter_map(|f| decl.child_by_field_name(f))
        .collect::<Vec<_>>();
    if named.is_empty() {
        decl.named_child(0) == Some(child)
    } else {
        named.contains(&child)
    }
}

/// Whether a node opens a scope its declarations are visible in.
fn is_scope(node: Node<'_>) -> bool {
    let k = node.kind();
    [
        "block",
        "body",
        "function",
        "method",
        "lambda",
        "closure",
        "constructor",
        "for",
        "catch",
        "arrow",
        "program",
        "source_file",
        "compound_statement",
        "statements",
    ]
    .iter()
    .any(|w| k.contains(w))
        && !k.contains("parameter")
}

fn scope_of(node: Node<'_>) -> Option<Node<'_>> {
    let mut n = node.parent();
    while let Some(p) = n {
        if is_scope(p) {
            return Some(p);
        }
        n = p.parent();
    }
    None
}

fn contains(outer: Node<'_>, inner: Node<'_>) -> bool {
    outer.start_byte() <= inner.start_byte() && inner.end_byte() <= outer.end_byte()
}

/// The local declaration `node` (a use, not a member) refers to, and its
/// scope.
fn local_declaration<'t>(
    node: Node<'t>,
    uses: &[Node<'t>],
    qualified: bool,
) -> Option<(Node<'t>, Node<'t>)> {
    if qualified {
        return None;
    }
    let mut best: Option<(Node<'t>, Node<'t>)> = None;
    for &d in uses {
        if !declares(d) {
            continue;
        }
        let Some(scope) = scope_of(d) else { continue };
        if !contains(scope, node) {
            continue;
        }
        // Parameters are visible in the whole function; other bindings
        // from where they are written.
        let param = d.parent().is_some_and(|p| p.kind().contains("parameter"))
            || d.parent()
                .and_then(|p| p.parent())
                .is_some_and(|p| p.kind().contains("parameter"));
        if !param && d.start_byte() > node.start_byte() {
            continue;
        }
        let better = match best {
            None => true,
            Some((b, bs)) => {
                let (w, bw) = (
                    scope.end_byte() - scope.start_byte(),
                    bs.end_byte() - bs.start_byte(),
                );
                w < bw || (w == bw && d.start_byte() > b.start_byte())
            }
        };
        if better {
            best = Some((d, scope));
        }
    }
    best
}

fn is_type_kind(k: SymbolKind) -> bool {
    use SymbolKind as K;
    matches!(
        k,
        K::Class | K::Interface | K::Trait | K::Struct | K::Enum | K::TypeAlias
    )
}

fn is_callable(k: SymbolKind) -> bool {
    use SymbolKind as K;
    matches!(k, K::Function | K::Method | K::Constructor | K::Macro)
}

/// The folder of `path` as a package: for JVM sources, the part below the
/// last `java/` or `kotlin/` folder, so `src/main/java/shop/A.java` and
/// `src/main/kotlin/shop/B.kt` are in the same package.
fn package_dir(path: &str) -> &str {
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    for root in ["java/", "kotlin/"] {
        if let Some(at) = dir.rfind(root)
            && (at == 0 || dir.as_bytes()[at - 1] == b'/')
        {
            return &dir[at + root.len()..];
        }
        let bare = &root[..root.len() - 1];
        if dir == bare || dir.ends_with(&format!("/{bare}")) {
            return "";
        }
    }
    dir
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.split('.').next().unwrap_or(name)
}

/// The import lines of `text`.
fn import_lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim_start)
        .filter(|l| {
            ["import ", "use ", "from ", "require", "using ", "#include"]
                .iter()
                .any(|p| l.starts_with(p))
                || l.contains("require(")
        })
        .collect()
}

fn mentions(line: &str, word: &str) -> bool {
    !word.is_empty()
        && memchr::memmem::find_iter(line.as_bytes(), word.as_bytes())
            .any(|at| whole_word(line, at, at + word.len()))
}

/// The definition of the identifier at byte `offset` of `doc`, the text of
/// `key`. `snapshot` and `overlay` are the index's files (see
/// [`crate::search::search`]). At most `limit` candidates.
pub fn definition_at(
    doc: &Document,
    key: &FileKey,
    offset: usize,
    snapshot: &[(FileKey, Arc<FileSymbols>)],
    overlay: &[(FileKey, Arc<FileSymbols>)],
    limit: usize,
) -> DefinitionOutcome {
    let text = doc.text();
    let lines = LineStarts::new(text);
    let Some(node) = identifier_node(doc, offset) else {
        return DefinitionOutcome::default();
    };
    let ident = describe(doc, &lines, node);
    let language = doc.language().id();
    let own = doc.symbols();
    let def = |s: &coqo_syntax::Symbol, confidence| Definition {
        file: key.clone(),
        name: s.name.clone(),
        kind: Some(s.kind),
        container: s.container.clone(),
        start: lines.pos(text, s.name_range.start),
        end: lines.pos(text, s.name_range.end),
        language,
        confidence,
    };
    // 1. On a definition's name.
    if let Some(s) = own.iter().find(|s| s.name_range == ident.range) {
        return DefinitionOutcome {
            definitions: vec![def(s, Confidence::Declaration)],
            identifier: Some(ident),
        };
    }
    // 2. A local.
    let uses = occurrences(doc, &ident.name);
    if let Some((d, _)) = local_declaration(node, &uses, ident.qualifier.is_some()) {
        let local = Definition {
            file: key.clone(),
            name: ident.name.clone(),
            kind: None,
            container: Vec::new(),
            start: lines.pos(text, d.start_byte()),
            end: lines.pos(text, d.end_byte()),
            language,
            confidence: if d == node {
                Confidence::Declaration
            } else {
                Confidence::Local
            },
        };
        return DefinitionOutcome {
            definitions: vec![local],
            identifier: Some(ident),
        };
    }
    // 3. By name: this file, then the index.
    let enclosing_type = own
        .iter()
        .rfind(|s| is_type_kind(s.kind) && s.range.start <= offset && offset < s.range.end)
        .map(|s| s.name.clone());
    let qualifier = match ident.qualifier.as_deref() {
        Some("this" | "self" | "Self" | "$this" | "super") => enclosing_type.clone(),
        q => q.map(str::to_owned),
    };
    let imports = import_lines(text);
    let fam = family(language);
    let mut candidates: Vec<(i32, Definition)> = Vec::new();
    // Candidates whose file an import names along with the name.
    let mut imported_file: Vec<usize> = Vec::new();
    let rank = |d: &Definition| -> i32 {
        let base = match d.confidence {
            Confidence::SameFile => 100,
            Confidence::Imported => 60,
            Confidence::SamePackage => 40,
            _ => 0,
        };
        let kind = d.kind.unwrap_or(SymbolKind::Variable);
        let mut score = base;
        if let Some(q) = &qualifier {
            match d.container.last() {
                Some(c) if c == q => score += 50,
                Some(_) if q.starts_with(char::is_uppercase) => score -= 20,
                None => score -= 10,
                _ => {}
            }
        }
        if ident.call && is_callable(kind) {
            score += 10;
        }
        if ident.type_position && is_type_kind(kind) {
            score += 10;
        }
        if !ident.call && !ident.type_position && kind == SymbolKind::Constructor {
            score -= 5;
        }
        if d.language == language {
            score += 5;
        }
        score
    };
    for s in own
        .iter()
        .filter(|s| s.name == ident.name && s.kind != SymbolKind::Impl)
    {
        let d = def(s, Confidence::SameFile);
        candidates.push((rank(&d), d));
    }
    for (file, symbols, i) in exact(snapshot, overlay, &ident.name, 2000) {
        if file == *key || family(symbols.language()) != fam {
            continue;
        }
        let s = symbols.get(i).expect("valid");
        let container: Vec<String> = s.container().map(str::to_owned).collect();
        let owner = container.first().map_or(s.name(), String::as_str);
        let file_stem = stem(&file.path);
        let confidence = if imports
            .iter()
            .any(|l| mentions(l, owner) || mentions(l, file_stem))
        {
            // An import of the name from that very file counts most.
            if imports
                .iter()
                .any(|l| mentions(l, owner) && mentions(l, file_stem))
            {
                imported_file.push(candidates.len());
            }
            Confidence::Imported
        } else if package_dir(&file.path) == package_dir(&key.path) {
            Confidence::SamePackage
        } else {
            Confidence::NameMatch
        };
        let d = Definition {
            name: s.name().to_owned(),
            kind: Some(s.kind()),
            container,
            start: s.start(),
            end: s.end(),
            language: symbols.language(),
            confidence,
            file,
        };
        candidates.push((rank(&d), d));
    }
    for i in imported_file {
        candidates[i].0 += 15;
    }
    // A class and its constructors share a name: the class stands for them.
    let types: Vec<(FileKey, String)> = candidates
        .iter()
        .filter(|(_, d)| d.kind.is_some_and(is_type_kind))
        .map(|(_, d)| (d.file.clone(), d.name.clone()))
        .collect();
    candidates.retain(|(_, d)| {
        d.kind != Some(SymbolKind::Constructor)
            || !types
                .iter()
                .any(|(f, n)| *f == d.file && d.container.last() == Some(n))
    });
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.file.cmp(&b.1.file))
            .then_with(|| a.1.start.cmp(&b.1.start))
    });
    candidates.truncate(limit);
    DefinitionOutcome {
        identifier: Some(ident),
        definitions: candidates.into_iter().map(|(_, d)| d).collect(),
    }
}

fn preview(text: &str, lines: &LineStarts, line: usize) -> String {
    let start = lines.line_start(line).unwrap_or(text.len());
    let end = lines.line_start(line + 1).unwrap_or(text.len());
    text[start..end]
        .trim()
        .chars()
        .take(PREVIEW_CHARS)
        .collect()
}

/// The identifiers named `name` in `doc` (the text of `key`) as
/// references; within `scope` if given.
fn refs_in(
    doc: &Document,
    key: &FileKey,
    name: &str,
    scope: Option<Range<usize>>,
    confidence: RefConfidence,
) -> Vec<Reference> {
    let text = doc.text();
    let lines = LineStarts::new(text);
    let defs: Vec<Range<usize>> = doc.symbols().into_iter().map(|s| s.name_range).collect();
    occurrences(doc, name)
        .into_iter()
        .filter(|n| {
            scope
                .as_ref()
                .is_none_or(|s| s.start <= n.start_byte() && n.end_byte() <= s.end)
        })
        .map(|n| {
            let start = lines.pos(text, n.start_byte());
            Reference {
                file: key.clone(),
                end: lines.pos(text, n.end_byte()),
                preview: preview(text, &lines, start.line as usize),
                definition: defs.contains(&n.byte_range()) || declares(n),
                confidence,
                start,
            }
        })
        .collect()
}

/// The references of the identifier at byte `offset` of `doc` (the text of
/// `key`). `files` are the files the search may read, `read` reads one.
pub fn references_at(
    doc: &Document,
    key: &FileKey,
    offset: usize,
    files: &FileListing,
    read: ReadText<'_>,
    limits: RefLimits,
) -> ReferencesOutcome {
    let Some(node) = identifier_node(doc, offset) else {
        return ReferencesOutcome::default();
    };
    let lines = LineStarts::new(doc.text());
    let ident = describe(doc, &lines, node);
    let uses = occurrences(doc, &ident.name);
    let local = if declares(node) && ident.qualifier.is_none() {
        scope_of(node).map(|s| (node, s))
    } else {
        local_declaration(node, &uses, ident.qualifier.is_some())
    };
    if let Some((_, scope)) = local {
        let mut references = refs_in(
            doc,
            key,
            &ident.name,
            Some(scope.byte_range()),
            RefConfidence::Scoped,
        );
        // A member of the same name (`this.total`) is not the local.
        references.retain(|r| {
            let at = lines.offset(doc.text(), r.start);
            let before = doc.text()[..at].trim_end();
            !(before.ends_with('.') || before.ends_with("->") || before.ends_with("::"))
        });
        let truncated = references.len() > limits.max_results;
        references.truncate(limits.max_results);
        return ReferencesOutcome {
            identifier: Some(ident),
            references,
            local: true,
            files_searched: 1,
            truncated,
        };
    }
    let fam = family(doc.language().id());
    let mut out = references_named(
        &ident.name,
        Some(fam),
        files,
        Some((key, doc)),
        read,
        limits,
    );
    out.identifier = Some(ident);
    out
}

/// Every identifier named `name` in `files` (of language family `family`,
/// if given). `current` is a file already parsed, used instead of reading
/// it.
pub fn references_named(
    name: &str,
    family_filter: Option<&str>,
    files: &FileListing,
    current: Option<(&FileKey, &Document)>,
    read: ReadText<'_>,
    limits: RefLimits,
) -> ReferencesOutcome {
    if name.is_empty() || !name.chars().all(is_ident_char) {
        return ReferencesOutcome::default();
    }
    let candidates: Vec<&(FileKey, &'static str)> = files
        .iter()
        .filter(|(k, lang)| {
            family_filter.is_none_or(|f| family(lang) == f) && current.is_none_or(|(ck, _)| ck != k)
        })
        .collect();
    let mut found: Vec<Reference> = Vec::new();
    if let Some((ck, doc)) = current {
        found.extend(refs_in(doc, ck, name, None, RefConfidence::Name));
    }
    let count = AtomicUsize::new(found.len());
    let stop = AtomicBool::new(false);
    let searched = AtomicUsize::new(usize::from(current.is_some()));
    let next = AtomicUsize::new(0);
    let finder = memchr::memmem::Finder::new(name.as_bytes());
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 8)
        .min(candidates.len().max(1));
    let work = || {
        let mut mine = Vec::new();
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if limits.deadline.is_some_and(|d| Instant::now() >= d) {
                stop.store(true, Ordering::Relaxed);
                break;
            }
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some((key, _)) = candidates.get(i) else {
                break;
            };
            let Some(text) = read(key) else { continue };
            searched.fetch_add(1, Ordering::Relaxed);
            let hit = finder
                .find_iter(text.as_bytes())
                .any(|at| whole_word(&text, at, at + name.len()));
            if !hit {
                continue;
            }
            let Some(lang) =
                indexed_language(&key.path).or_else(|| Language::detect(&key.path, &text))
            else {
                continue;
            };
            let doc = Document::new(lang, text);
            let refs = refs_in(&doc, key, name, None, RefConfidence::Name);
            if count.fetch_add(refs.len(), Ordering::Relaxed) + refs.len() > limits.max_results {
                stop.store(true, Ordering::Relaxed);
            }
            mine.extend(refs);
        }
        mine
    };
    let parts: Vec<Vec<Reference>> = if threads <= 1 {
        vec![work()]
    } else {
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("a references thread panicked"))
                .collect()
        })
    };
    for p in parts {
        found.extend(p);
    }
    found.sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.start.cmp(&b.start)));
    let truncated = stop.load(Ordering::Relaxed) || found.len() > limits.max_results;
    found.truncate(limits.max_results);
    ReferencesOutcome {
        identifier: None,
        references: found,
        local: false,
        files_searched: searched.load(Ordering::Relaxed),
        truncated,
    }
}

/// Group references by file, in order: for callers that show them so.
pub fn by_file(refs: &[Reference]) -> HashMap<&FileKey, Vec<&Reference>> {
    let mut out: HashMap<&FileKey, Vec<&Reference>> = HashMap::new();
    for r in refs {
        out.entry(&r.file).or_default().push(r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_folders_compare_from_below_the_source_roots() {
        assert_eq!(package_dir("src/main/java/shop/A.java"), "shop");
        assert_eq!(package_dir("src/main/kotlin/shop/B.kt"), "shop");
        assert_eq!(package_dir("app/src/main/java/A.java"), "");
        assert_eq!(package_dir("web/src/cart.ts"), "web/src");
        assert_eq!(package_dir("a.ts"), "");
        assert_eq!(stem("src/cart.service.ts"), "cart");
    }

    #[test]
    fn identifiers_and_their_context() {
        let ts = Language::by_id("typescript").unwrap();
        let text = "const cart = new Cart();\ncart.place(1);\nthis.total;\n";
        let doc = Document::new(ts, text);
        let at = |s: &str, d: usize| identifier_at(&doc, text.find(s).unwrap() + d).unwrap();
        let place = at("place", 2);
        assert_eq!(place.name, "place");
        assert_eq!(place.qualifier.as_deref(), Some("cart"));
        assert!(place.call);
        let cart = at("Cart", 0);
        assert!(cart.type_position && cart.call);
        // Right after the word still finds it.
        let total = identifier_at(&doc, text.find("total").unwrap() + 5).unwrap();
        assert_eq!(total.name, "total");
        assert_eq!(total.qualifier.as_deref(), Some("this"));
        assert!(identifier_at(&doc, text.find(';').unwrap() + 1).is_none());
    }
}
