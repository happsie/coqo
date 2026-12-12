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
//!
//! Rust adds its scoping rules to step 3 and to references
//! ([`crate::lang::rust`], #1260): what a path, a receiver, a macro's `!`,
//! an inline module or a function body lets a name be.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use coqo_syntax::tree_sitter::Node;
use coqo_syntax::{Document, Language, SymbolKind};

use crate::file::{FileSymbols, LineStarts, Pos, family, indexed_language};
use crate::index::FileKey;
use crate::lang::rust;
use crate::resolve::{Found, Resolver, Sym, View, World};
use crate::search::exact;

/// How a definition was found, most certain first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Confidence {
    /// The position is on the definition's own name.
    Declaration,
    /// A local declaration visible from the position.
    Local,
    /// A member of the receiver's declared type, of an enclosing type, or
    /// of their supertypes (#574).
    Member,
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
    /// The scope, the imports and the declared types narrowed it to the
    /// one definition: not a guess (#574).
    pub resolved: bool,
    /// The name is defined outside the workspace (a library, the JDK), as
    /// far as the file's imports and declared types tell: nothing to go to.
    pub external: bool,
}

/// How a reference was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefConfidence {
    /// An identifier in the scope of the local it refers to.
    Scoped,
    /// An identifier the resolver resolves to the same definition (#574).
    Resolved,
    /// An identifier with the same name, in a file of the same language
    /// family: a possible reference.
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

/// `n`, or the identifier it is the keyword of: Kotlin parses a name that
/// is also a soft keyword (`get`, `set`, `value`) as a `simple_identifier`
/// around that keyword.
fn as_identifier(n: Node<'_>) -> Option<Node<'_>> {
    if is_identifier(n) {
        return Some(n);
    }
    n.parent().filter(|p| {
        p.kind() == "simple_identifier" && p.byte_range() == n.byte_range() && p.child_count() == 1
    })
}

/// The identifier node covering `offset`, or ending right at it.
pub(crate) fn identifier_node<'t>(doc: &'t Document, offset: usize) -> Option<Node<'t>> {
    let root = doc.tree().root_node();
    let at = |o: usize| {
        root.descendant_for_byte_range(o, o)
            .and_then(as_identifier)
            .filter(|n| n.start_byte() <= o && o <= n.end_byte())
    };
    at(offset).or_else(|| offset.checked_sub(1).and_then(at))
}

pub(crate) fn describe(doc: &Document, lines: &LineStarts, node: Node<'_>) -> Identifier {
    let text = doc.text();
    let range = node.byte_range();
    let before = text[..range.start].trim_end();
    // Rust's `->` comes before a return type, not a member.
    let rust = doc.language().id() == rust::ID;
    // TypeScript and JavaScript read the receiver from the tree, so a
    // comment ending with `.` is not one (#1262).
    let web = family(doc.language().id()) == "web";
    let qualifier = if web {
        crate::web::qualifier(node, text)
    } else {
        text_qualifier(before, rust)
    };
    let after = text[range.end..].trim_start();
    let parent_kind = node.parent().map(|p| p.kind()).unwrap_or_default();
    Identifier {
        name: text[range.clone()].to_owned(),
        start: lines.pos(text, range.start),
        end: lines.pos(text, range.end),
        range,
        qualifier,
        // A JSX element renders its component: a call of it.
        call: after.starts_with('(')
            || after.starts_with("::<")
            || (web && crate::web::is_jsx_tag(node)),
        type_position: node.kind() == "type_identifier"
            || before.ends_with("new")
            || parent_kind.contains("type"),
    }
}

/// The identifier before a `.`, `->` or `::` that ends `before`.
fn text_qualifier(before: &str, rust: bool) -> Option<String> {
    ["?.", ".", "->", "::"]
        .iter()
        .filter(|sep| !(rust && **sep == "->"))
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
        })
}

/// The identifier at byte `offset` of `doc`.
pub fn identifier_at(doc: &Document, offset: usize) -> Option<Identifier> {
    let lines = LineStarts::new(doc.text());
    identifier_node(doc, offset).map(|n| describe(doc, &lines, n))
}

/// Every identifier node named `name` in `doc`, in order.
pub(crate) fn occurrences<'t>(doc: &'t Document, name: &str) -> Vec<Node<'t>> {
    let text = doc.text();
    let root = doc.tree().root_node();
    let mut out = Vec::new();
    for at in memchr::memmem::find_iter(text.as_bytes(), name.as_bytes()) {
        let end = at + name.len();
        if !whole_word(text, at, end) {
            continue;
        }
        if let Some(n) = root
            .descendant_for_byte_range(at, end)
            .and_then(as_identifier)
            && n.start_byte() == at
            && n.end_byte() == end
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
    // A Java assignment (the grammar names its `operator`) never declares:
    // `sb = new StrBuilder()` assigns the `sb` declared before it.
    if kind == "assignment_expression" && decl.child_by_field_name("operator").is_some() {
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
pub(crate) fn local_declaration<'t>(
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

/// A file ready for navigation: its syntax tree, its symbols, and what the
/// resolver reads of it (its package, imports and declared types), worked
/// out once per version of its text. A caller that keeps it (the daemon,
/// per buffer revision) answers the next request in the same file without
/// parsing again.
pub struct Analyzed {
    doc: Document,
    symbols: Vec<coqo_syntax::Symbol>,
    file: Arc<FileSymbols>,
}

impl std::fmt::Debug for Analyzed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Analyzed")
            .field("doc", &self.doc)
            .field("symbols", &self.symbols.len())
            .finish()
    }
}

impl Analyzed {
    /// Analyze a parsed document.
    pub fn new(doc: Document) -> Self {
        let symbols = doc.symbols();
        let file = Arc::new(FileSymbols::from_symbols(&doc, &symbols));
        Self { doc, symbols, file }
    }

    /// The parsed document.
    pub fn doc(&self) -> &Document {
        &self.doc
    }

    /// Its definitions, as the index stores them.
    pub fn file(&self) -> &Arc<FileSymbols> {
        &self.file
    }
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
    let own = doc.symbols();
    definition_with(doc, &own, None, key, offset, snapshot, overlay, limit)
}

/// [`definition_at`] in a file already [`Analyzed`].
pub fn definition_in(
    file: &Analyzed,
    key: &FileKey,
    offset: usize,
    snapshot: &[(FileKey, Arc<FileSymbols>)],
    overlay: &[(FileKey, Arc<FileSymbols>)],
    limit: usize,
) -> DefinitionOutcome {
    definition_with(
        &file.doc,
        &file.symbols,
        Some(&file.file),
        key,
        offset,
        snapshot,
        overlay,
        limit,
    )
}

#[allow(clippy::too_many_arguments)]
fn definition_with(
    doc: &Document,
    own: &[coqo_syntax::Symbol],
    analyzed: Option<&FileSymbols>,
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
            resolved: true,
            external: false,
        };
    }
    // 2. A local.
    let uses = occurrences(doc, &ident.name);
    let web = family(language) == "web";
    if let Some((d, _)) = local_declaration(node, &uses, ident.qualifier.is_some())
        // A TypeScript or JavaScript definition the index holds (`const f =
        // () => …`, `const x = require(…)`) is the resolver's (#1262).
        && !(web && own.iter().any(|s| s.name_range == d.byte_range()))
    {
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
            resolved: true,
            external: false,
        };
    }
    // 3. The scoped resolver, for a language with an adapter (#574) and
    // for TypeScript and JavaScript (#1262).
    let built;
    let cur = match analyzed {
        Some(f) => f,
        None => {
            built = FileSymbols::from_symbols(doc, own);
            &built
        }
    };
    let world = World::new(snapshot, overlay, family(language));
    let view = View::new(&world, key, cur);
    if let Some(resolver) = AnyResolver::new(&view, doc, own) {
        match resolver.definition(node) {
            // Several found by name alone: the ranking below orders them.
            Found::Some(syms, _, false) if syms.len() > 1 => {}
            Found::Some(syms, how, certain) => {
                let definitions: Vec<Definition> = syms
                    .iter()
                    .take(limit)
                    .map(|s| found_definition(&view, *s, how))
                    .collect();
                return DefinitionOutcome {
                    resolved: certain && definitions.len() == 1,
                    external: false,
                    definitions,
                    identifier: Some(ident),
                };
            }
            Found::External => {
                return DefinitionOutcome {
                    identifier: Some(ident),
                    definitions: Vec::new(),
                    resolved: false,
                    external: true,
                };
            }
            Found::Unknown => {}
        }
    }
    // 4. By name: this file, then the index.
    // Rust's scoping rules narrow the names (#1260); its `use`s may span
    // lines.
    let imports = if language == rust::ID {
        rust::use_lines(doc.tree().root_node(), text)
    } else if web {
        Vec::new()
    } else {
        import_lines(text)
    };
    let rust = (language == rust::ID)
        .then(|| rust::Site::new(node, text, own, ident.qualifier.as_deref(), &imports));
    if let Some(site) = &rust {
        let generic = site.path
            && site
                .qualifier
                .is_some_and(|q| q != "Self" && rust::generic_qualifier(node, text, q));
        let std = site.qualifier.is_none() && rust::from_std(&ident.name, &imports);
        if generic || std || rust::prelude(&ident.name, site, own) {
            return DefinitionOutcome {
                identifier: Some(ident),
                definitions: Vec::new(),
                resolved: false,
                external: true,
            };
        }
    }
    let enclosing_type = own
        .iter()
        .rfind(|s| is_type_kind(s.kind) && s.range.start <= offset && offset < s.range.end)
        .map(|s| s.name.clone());
    let qualifier = match ident.qualifier.as_deref() {
        // Rust's qualifiers are weighed by its rules.
        _ if rust.is_some() => None,
        Some("this" | "self" | "Self" | "$this" | "super") => enclosing_type.clone(),
        q => q.map(str::to_owned),
    };
    let web_bindings = if web {
        crate::web::bindings(cur)
    } else {
        Vec::new()
    };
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
        let mut bonus = 0;
        if let Some(site) = &rust {
            let scopes = rust::own_scopes(own, s);
            let cand = rust::Cand {
                kind: s.kind,
                scopes: &scopes,
                range: Some(s.range.clone()),
                path: &key.path,
            };
            let Some(b) = rust::judge(site, &cand) else {
                continue;
            };
            bonus = b;
        }
        let d = def(s, Confidence::SameFile);
        candidates.push((rank(&d) + bonus, d));
    }
    for (file, symbols, i) in exact(snapshot, overlay, &ident.name, 2000) {
        if file == *key || family(symbols.language()) != fam {
            continue;
        }
        let s = symbols.get(i).expect("valid");
        let mut bonus = 0;
        if let Some(site) = &rust {
            let scopes = rust::index_scopes(&symbols, s);
            let cand = rust::Cand {
                kind: s.kind(),
                scopes: &scopes,
                range: None,
                path: &file.path,
            };
            let Some(b) = rust::judge(site, &cand) else {
                continue;
            };
            bonus = b;
        }
        let container: Vec<String> = s.container().map(str::to_owned).collect();
        let owner = container.first().map_or(s.name(), String::as_str);
        let owner = if rust.is_some() {
            rust::base_type(owner)
        } else {
            owner
        };
        let file_stem = match stem(&file.path) {
            // A Rust module in a folder is named after the folder.
            "mod" if rust.is_some() => stem(file.path.rsplit_once('/').map_or("", |(d, _)| d)),
            s => s,
        };
        // TypeScript and JavaScript: an import whose specifier names the
        // file, by its path or a whole path segment (#1262).
        let web_import = web_bindings
            .iter()
            .filter(|b| !b.spec.is_empty() && crate::web::names_path(b.spec, &key.path, &file.path))
            .map(|b| b.from == owner || b.name == owner)
            .reduce(|a, b| a || b);
        if web_import == Some(true) {
            imported_file.push(candidates.len());
        }
        let confidence = if web_import.is_some() {
            Confidence::Imported
        } else if web {
            if package_dir(&file.path) == package_dir(&key.path) {
                Confidence::SamePackage
            } else {
                Confidence::NameMatch
            }
        } else if imports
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
        } else if rust.is_none() && package_dir(&file.path) == package_dir(&key.path) {
            // Each Rust file is a module of its own: no package.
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
        candidates.push((rank(&d) + bonus, d));
    }
    for i in imported_file {
        candidates[i].0 += 15;
    }
    // A call with no receiver is only ever a function where the language
    // says so (PHP): never a method of the same name.
    if ident.qualifier.is_none()
        && ident.call
        && !ident.type_position
        && crate::lang::adapter(language).is_some_and(|a| !a.calls_see_members())
    {
        candidates.retain(|(_, d)| d.kind == Some(SymbolKind::Function));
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
        resolved: false,
        external: false,
    }
}

/// A definition the resolver found.
fn found_definition(view: &View<'_, '_>, s: Sym, how: Confidence) -> Definition {
    let r = view.sym(s);
    Definition {
        file: view.key(s.file).clone(),
        name: r.name().to_owned(),
        kind: Some(r.kind()),
        container: r.container().map(str::to_owned).collect(),
        start: r.start(),
        end: r.end(),
        language: r.language(),
        confidence: how,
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

/// The index's files, for references the resolver checks (#574): see
/// [`crate::search::search`].
#[derive(Clone, Copy, Debug)]
pub struct IndexFiles<'a> {
    pub snapshot: &'a [(FileKey, Arc<FileSymbols>)],
    pub overlay: &'a [(FileKey, Arc<FileSymbols>)],
}

/// Where a definition is, as references compare them: its file and the
/// start of its name. A constructor stands for its class (the references
/// of a class include `new Order(…)`, and the other way around).
type Target = (FileKey, Pos);

/// The class a constructor of `symbols` belongs to: the type named as its
/// last container, in the same file.
fn class_of(symbols: &FileSymbols, ctor: crate::file::SymbolRef<'_>) -> Option<Pos> {
    let path: Vec<&str> = ctor.container().collect();
    let (name, outer) = path.split_last()?;
    symbols
        .iter()
        .find(|t| {
            is_type_kind(t.kind()) && t.name() == *name && t.container().eq(outer.iter().copied())
        })
        .map(|t| t.start())
}

fn target_of(view: &View<'_, '_>, s: Sym) -> Target {
    let r = view.sym(s);
    let symbols = view.symbols(s.file);
    let at = if r.kind() == SymbolKind::Constructor {
        class_of(symbols, r).unwrap_or(r.start())
    } else {
        r.start()
    };
    (view.key(s.file).clone(), at)
}

/// The target of the definition whose name is at `range` in `cur` (a
/// file's own symbols), if one is.
fn declared_target(
    key: &FileKey,
    cur: &FileSymbols,
    lines: &LineStarts,
    text: &str,
    range: &Range<usize>,
) -> Option<Target> {
    let start = lines.pos(text, range.start);
    let r = cur.iter().find(|r| r.start() == start)?;
    let at = if r.kind() == SymbolKind::Constructor {
        class_of(cur, r).unwrap_or(start)
    } else {
        start
    };
    Some((key.clone(), at))
}

/// The resolver of a language that has one: the scoped JVM resolver
/// (#574), or the web family's (#1262).
pub(crate) enum AnyResolver<'r, 'w, 'a> {
    Jvm(Resolver<'r, 'w, 'a>),
    Web(crate::web::Web<'r, 'w, 'a>),
}

impl<'r, 'w, 'a> AnyResolver<'r, 'w, 'a> {
    /// The resolver for `doc`'s language, if it has one.
    pub(crate) fn new(
        view: &'r View<'w, 'a>,
        doc: &'r Document,
        own: &'r [coqo_syntax::Symbol],
    ) -> Option<Self> {
        let language = doc.language().id();
        if family(language) == "web" {
            return Some(Self::Web(crate::web::Web::new(view, doc, own)));
        }
        crate::lang::adapter(language).map(|a| Self::Jvm(Resolver::new(view, a, doc, own)))
    }

    /// The definition of identifier `node` (not a declaration, not a local).
    pub(crate) fn definition(&self, node: Node<'_>) -> Found {
        match self {
            Self::Jvm(r) => r.definition(node),
            Self::Web(r) => r.definition(node),
        }
    }
}

/// Whether `language` has a resolver ([`AnyResolver`]).
fn resolvable(language: &str) -> bool {
    family(language) == "web" || crate::lang::adapter(language).is_some()
}

/// What the references of a definition the resolver knows compare each
/// name with: the definitions it may be, and the resolver (#574, #1262).
struct Judge<'w, 'a> {
    world: &'w World<'a>,
    targets: HashSet<Target>,
    /// TypeScript and JavaScript: the targets are all top-level
    /// definitions (`Some(true)`, reached only by a name on its own or
    /// through a namespace) or all members (`Some(false)`, only after a
    /// receiver). A site of the other shape the resolver can't place is
    /// not one of them (#1262).
    web_top_level: Option<bool>,
}

impl Judge<'_, '_> {
    /// The identifiers named `name` in `doc` (the text of `key`) that may
    /// be the targets: those the resolver resolves to them are certain;
    /// those it can't tell are possible; those it resolves elsewhere (a
    /// local, another definition, a library) are left out.
    fn refs_in(&self, doc: &Document, key: &FileKey, name: &str) -> Vec<Reference> {
        // Each file in its own language's terms (Java and Kotlin together).
        if !resolvable(doc.language().id()) {
            return refs_in(doc, key, name, None, RefConfidence::Name);
        }
        let web = family(doc.language().id()) == "web";
        let text = doc.text();
        let lines = LineStarts::new(text);
        let own = doc.symbols();
        let cur = FileSymbols::from_symbols(doc, &own);
        let view = View::new(self.world, key, &cur);
        let Some(resolver) = AnyResolver::new(&view, doc, &own) else {
            return refs_in(doc, key, name, None, RefConfidence::Name);
        };
        let uses = occurrences(doc, name);
        let mut out = Vec::new();
        for &n in &uses {
            let declared = own.iter().any(|s| s.name_range == n.byte_range());
            let confidence = if declared {
                match declared_target(key, &cur, &lines, text, &n.byte_range()) {
                    Some(t) if self.targets.contains(&t) => RefConfidence::Resolved,
                    Some(_) => continue,
                    None => RefConfidence::Name,
                }
            } else if declares(n)
                || local_declaration(n, &uses, describe(doc, &lines, n).qualifier.is_some())
                    .is_some_and(|(d, _)| !own.iter().any(|s| s.name_range == d.byte_range()))
            {
                continue;
            } else if web && crate::web::is_declaration_name(n) {
                // An overload signature, an object literal's key: a
                // declaration, not a use.
                let start = lines.pos(text, n.start_byte());
                out.push(Reference {
                    file: key.clone(),
                    end: lines.pos(text, n.end_byte()),
                    preview: preview(text, &lines, start.line as usize),
                    definition: true,
                    confidence: RefConfidence::Name,
                    start,
                });
                continue;
            } else {
                match resolver.definition(n) {
                    Found::Some(syms, _, certain) => {
                        let hit = syms
                            .iter()
                            .any(|s| self.targets.contains(&target_of(&view, *s)));
                        match (hit, certain) {
                            (true, true) => RefConfidence::Resolved,
                            (false, true) => continue,
                            _ => RefConfidence::Name,
                        }
                    }
                    Found::External => continue,
                    // A member call can't be a top-level function, nor a
                    // plain call a member (TypeScript, JavaScript).
                    Found::Unknown
                        if web
                            && self.web_top_level
                                == Some(crate::web::qualifier(n, text).is_some()) =>
                    {
                        continue;
                    }
                    Found::Unknown => RefConfidence::Name,
                }
            };
            let start = lines.pos(text, n.start_byte());
            out.push(Reference {
                file: key.clone(),
                end: lines.pos(text, n.end_byte()),
                preview: preview(text, &lines, start.line as usize),
                definition: declared || declares(n),
                confidence,
                start,
            });
        }
        out
    }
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
/// With the `index`, the references of a definition the resolver knows
/// (Java, Kotlin: #574) are checked one by one: those that resolve to it
/// are [`RefConfidence::Resolved`], those it can't tell
/// [`RefConfidence::Name`], and those that resolve elsewhere are left out.
pub fn references_at(
    doc: &Document,
    key: &FileKey,
    offset: usize,
    files: &FileListing,
    read: ReadText<'_>,
    index: Option<IndexFiles<'_>>,
    limits: RefLimits,
) -> ReferencesOutcome {
    let Some(node) = identifier_node(doc, offset) else {
        return ReferencesOutcome::default();
    };
    let lines = LineStarts::new(doc.text());
    let ident = describe(doc, &lines, node);
    let uses = occurrences(doc, &ident.name);
    // A definition the index has (a field, a method) is not a local.
    let own = doc.symbols();
    let indexed = |d: Node<'_>| own.iter().any(|s| s.name_range == d.byte_range());
    let local = if indexed(node) {
        None
    } else if declares(node) && ident.qualifier.is_none() {
        scope_of(node).map(|s| (node, s))
    } else {
        local_declaration(node, &uses, ident.qualifier.is_some()).filter(|(d, _)| !indexed(*d))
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
    let language = doc.language().id();
    let fam = family(language);
    let world = match index {
        Some(ix) if resolvable(language) => {
            Some(World::new(ix.snapshot, ix.overlay, fam).with_names())
        }
        _ => None,
    };
    // Other names a TypeScript or JavaScript definition is exported as
    // (`export { let_builder as let }`): its uses go by those too.
    let mut aliases: Vec<String> = Vec::new();
    let judge = world.as_ref().and_then(|world| {
        let own = doc.symbols();
        let cur = FileSymbols::from_symbols(doc, &own);
        let view = View::new(world, key, &cur);
        let targets: HashSet<Target> = if own.iter().any(|s| s.name_range == ident.range) {
            declared_target(key, &cur, &lines, doc.text(), &ident.range)
                .into_iter()
                .collect()
        } else {
            match AnyResolver::new(&view, doc, &own).map(|r| r.definition(node)) {
                Some(Found::Some(syms, _, true)) => {
                    syms.iter().map(|s| target_of(&view, *s)).collect()
                }
                _ => HashSet::new(),
            }
        };
        if fam == "web" {
            for (file, at) in &targets {
                for a in crate::web::aliases(&view, file, *at) {
                    if a != ident.name && !aliases.contains(&a) {
                        aliases.push(a);
                    }
                }
            }
        }
        let web_top_level = if fam == "web" {
            let tops: Vec<bool> = targets
                .iter()
                .filter_map(|(file, at)| {
                    let f = view.file_id(file)?;
                    let s = view.symbols(f).iter().find(|r| r.start() == *at)?;
                    Some(s.container().next().is_none())
                })
                .collect();
            let first = tops.first().copied();
            first.filter(|t| tops.iter().all(|x| x == t))
        } else {
            None
        };
        (!targets.is_empty()).then_some(Judge {
            world,
            targets,
            web_top_level,
        })
    });
    let also = if language == rust::ID {
        own.iter()
            .find(|s| s.name_range == ident.range)
            .and_then(|s| rust::path_only_owner(doc, &own, s))
    } else {
        None
    };
    let mut out = search_named(
        &ident.name,
        Some(fam),
        files,
        Some((key, doc)),
        read,
        judge.as_ref(),
        also.as_deref(),
        limits,
    );
    for alias in &aliases {
        let more = search_named(
            alias,
            Some(fam),
            files,
            Some((key, doc)),
            read,
            judge.as_ref(),
            None,
            limits,
        );
        out.files_searched += more.files_searched;
        out.truncated |= more.truncated;
        out.references.extend(more.references);
    }
    if !aliases.is_empty() {
        out.references
            .sort_by(|a, b| a.file.cmp(&b.file).then_with(|| a.start.cmp(&b.start)));
        out.references
            .dedup_by(|a, b| a.file == b.file && a.start == b.start);
    }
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
    search_named(
        name,
        family_filter,
        files,
        current,
        read,
        None,
        None,
        limits,
    )
}

/// [`references_named`], checked by `judge` if given. With `also` (a Rust
/// type whose item only a path reaches, #1260), only files whose text
/// holds that word too, and in them only `also::name` and `Self::name`.
#[allow(clippy::too_many_arguments)]
fn search_named(
    name: &str,
    family_filter: Option<&str>,
    files: &FileListing,
    current: Option<(&FileKey, &Document)>,
    read: ReadText<'_>,
    judge: Option<&Judge<'_, '_>>,
    also: Option<&str>,
    limits: RefLimits,
) -> ReferencesOutcome {
    // A JavaScript `#private` name keeps its `#`.
    let bare = name.strip_prefix('#').unwrap_or(name);
    if bare.is_empty() || !bare.chars().all(is_ident_char) {
        return ReferencesOutcome::default();
    }
    let candidates: Vec<&(FileKey, &'static str)> = files
        .iter()
        .filter(|(k, lang)| {
            family_filter.is_none_or(|f| family(lang) == f) && current.is_none_or(|(ck, _)| ck != k)
        })
        .collect();
    let mut found: Vec<Reference> = Vec::new();
    let refs_in = |doc: &Document, key: &FileKey| {
        let mut refs = match judge {
            Some(j) => j.refs_in(doc, key, name),
            None => refs_in(doc, key, name, None, RefConfidence::Name),
        };
        // Only `Type::name` and `Self::name` (and the definition) reach it.
        if let Some(owner) = also {
            let text = doc.text();
            let lines = LineStarts::new(text);
            refs.retain(|r| {
                r.definition || rust::path_names(text, lines.offset(text, r.start), owner)
            });
        }
        refs
    };
    if let Some((ck, doc)) = current {
        found.extend(refs_in(doc, ck));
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
            let also_hit = also.is_none_or(|w| {
                memchr::memmem::find_iter(text.as_bytes(), w.as_bytes())
                    .any(|at| whole_word(&text, at, at + w.len()))
            });
            if !hit || !also_hit {
                continue;
            }
            let Some(lang) =
                indexed_language(&key.path).or_else(|| Language::detect(&key.path, &text))
            else {
                continue;
            };
            let doc = Document::new(lang, text);
            let refs = refs_in(&doc, key);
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
