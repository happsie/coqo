// SPDX-License-Identifier: Apache-2.0

//! The change map (spike #798): the symbols a change touched, the calls
//! between them, and one hop out: the code that calls them (callers, the
//! change's blast radius) and the code they call (callees). Built from the
//! syntax tree and the index alone, for every indexed language, with no
//! language server.
//!
//! - **Changed symbols.** Each changed hunk maps to the innermost
//!   definitions its lines overlap (a method rather than its class). Lines
//!   outside every definition (imports, a file's top level) map to none
//!   and are counted in [`ChangeMap::unmapped_hunks`].
//! - **Callees.** Every call inside a changed callable is resolved with
//!   [`crate::nav::definition_in`]: the scoped resolver for Java and
//!   Kotlin, the import, package and name ranking for the rest. A call
//!   that only matches several definitions by name is left out and
//!   counted ([`ChangeMap::ambiguous_calls`]), not guessed.
//! - **Callers.** The references of each changed symbol
//!   ([`crate::nav::references_at`]), each checked back: the definition
//!   its site resolves or ranks first must be the changed symbol. The
//!   caller is the innermost definition around the site, or the file itself
//!   for code at its top level (a script, a template).
//! - **Vendored code** (`vendor/`) is never a callee.
//!
//! Every edge says how sure it is ([`EdgeConfidence`]), the way navigation
//! does.
//!
//! [`named_map`] builds the same map around symbols that are named rather
//! than found in a diff (a plan, before any code changes; #1258), and
//! [`neighbours`] one more layer around any one definition.
//!
//! **With a language server** (#1264): the daemon asks each ready server
//! about the symbols at the centre ([`change_centre`], [`named_centre`])
//! and [`merge_server`] merges its answers over the index's map. Every
//! edge says where it comes from ([`LinkSource`]).

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use coqo_syntax::tree_sitter::Node;
use coqo_syntax::{Document, Language, Symbol, SymbolKind};

use crate::file::{LineStarts, Pos};
use crate::index::FileKey;
use crate::nav::{
    self, Analyzed, Confidence, Definition, FileListing, IndexFiles, ReadText, RefConfidence,
    RefLimits,
};

/// A changed file: its current text and its changed hunks.
#[derive(Clone, Debug)]
pub struct ChangedFile {
    pub key: FileKey,
    pub text: String,
    pub hunks: Vec<Hunk>,
}

/// A changed hunk, in the new text's lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// The first and last changed line, 0-based, inclusive. Lines only
    /// removed: the lines around where they were.
    pub lines: (u32, u32),
    pub added: u32,
    pub removed: u32,
}

/// What a node is to the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// The change touched it.
    Changed,
    /// It calls or uses a changed symbol.
    Caller,
    /// A changed symbol calls or uses it.
    Callee,
}

/// A symbol on the map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapNode {
    pub file: FileKey,
    pub name: String,
    pub container: Vec<String>,
    pub kind: SymbolKind,
    pub language: &'static str,
    /// Where its name starts: its identity.
    pub start: Pos,
    /// Its first and last line, 0-based, inclusive.
    pub lines: (u32, u32),
    pub role: Role,
    /// Lines the change added and removed in it.
    pub added: u32,
    pub removed: u32,
    /// Callers left off the map by [`MapLimits::max_callers`].
    pub more_callers: u32,
    /// It is a test ([`is_test`]): its callees are not followed.
    pub test: bool,
}

/// Whether an edge is a fact or a likely match, most certain first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EdgeConfidence {
    /// A fact: the scoped resolver followed declared types and imports to
    /// exactly this definition (Java, Kotlin, PHP), or a plain call (no receiver,
    /// or `self`/`this`) of a definition in the same file.
    Certain,
    /// Likely, not proven: the best match by an import, the package, or the
    /// only definition of that name in the workspace.
    Likely,
}

/// Where a link comes from (#1264): the symbol index, a language server,
/// or both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LinkSource {
    /// Only the index found it.
    #[default]
    Index,
    /// Only a language server listed it.
    Server,
    /// The index found it and a language server listed it.
    Both,
}

/// A call or use from one node to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapEdge {
    pub from: usize,
    pub to: usize,
    pub confidence: EdgeConfidence,
    /// How many sites: calls or uses in `from`'s body.
    pub sites: u32,
    /// Where it comes from.
    pub source: LinkSource,
    /// The index says it is certain, and a language server that answered
    /// for the symbol didn't list it: a disagreement worth seeing.
    pub disputed: bool,
}

/// A caller the index found but left off the map by
/// [`MapLimits::max_callers`], kept so a language server's answer can be
/// merged with it ([`merge_server`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOutCaller {
    /// The symbol it calls: its file and where its name starts.
    pub of: (FileKey, Pos),
    pub node: MapNode,
    pub confidence: EdgeConfidence,
    pub sites: u32,
}

/// The map of a change.
#[derive(Clone, Debug, Default)]
pub struct ChangeMap {
    pub nodes: Vec<MapNode>,
    pub edges: Vec<MapEdge>,
    /// Hunks inside no definition (imports, top-level statements).
    pub unmapped_hunks: u32,
    /// Changed symbols left off by [`MapLimits::max_changed`].
    pub more_changed: u32,
    /// Calls and references that only matched by name, among several
    /// definitions: left out.
    pub ambiguous_calls: u32,
    /// The time budget ran out: callers may be missing.
    pub truncated: bool,
    /// Files whose text the callers search read.
    pub files_searched: usize,
    /// The callers counted in [`MapNode::more_callers`], for
    /// [`merge_server`].
    pub left_out_callers: Vec<LeftOutCaller>,
}

/// Limits of a map.
#[derive(Clone, Copy, Debug)]
pub struct MapLimits {
    /// Changed symbols kept, the most changed first.
    pub max_changed: usize,
    /// Callers kept per changed symbol, the surest and busiest first.
    pub max_callers: usize,
    /// References read per changed symbol.
    pub max_references: usize,
    /// Stop looking for callers when this passes.
    pub deadline: Option<Instant>,
}

impl Default for MapLimits {
    fn default() -> Self {
        Self {
            max_changed: 40,
            max_callers: 8,
            max_references: 400,
            deadline: None,
        }
    }
}

/// Whether a definition of `kind` is a node of the map.
fn on_map(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Interface
            | SymbolKind::Trait
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::TypeAlias
            | SymbolKind::Function
            | SymbolKind::Method
            | SymbolKind::Constructor
            | SymbolKind::Field
            | SymbolKind::Constant
            | SymbolKind::Variable
            | SymbolKind::Macro
    )
}

/// Whether a definition of `kind` has a body whose calls count.
fn callable(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor | SymbolKind::Macro
    )
}

fn is_type(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Interface
            | SymbolKind::Trait
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::TypeAlias
    )
}

/// A node's identity: its file and where its name starts.
type Id = (FileKey, Pos);

/// The innermost on-map symbols of `symbols` whose lines overlap `lines`.
fn innermost(symbols: &[Symbol], (a, b): (u32, u32)) -> Vec<usize> {
    let overlaps =
        |s: &Symbol| s.start_line <= b as usize && a as usize <= s.end_line && on_map(s.kind);
    let inside = |inner: &Symbol, outer: &Symbol| {
        outer.range.start <= inner.range.start
            && inner.range.end <= outer.range.end
            && inner.range != outer.range
    };
    (0..symbols.len())
        .filter(|&i| {
            let s = &symbols[i];
            overlaps(s)
                && !symbols
                    .iter()
                    .any(|t| overlaps(t) && inside(t, s) && overlaps_lines(t, (a, b)))
        })
        .collect()
}

fn overlaps_lines(s: &Symbol, (a, b): (u32, u32)) -> bool {
    s.start_line <= b as usize && a as usize <= s.end_line
}

/// The innermost on-map symbol whose definition holds byte `offset`.
fn enclosing(symbols: &[Symbol], offset: usize) -> Option<&Symbol> {
    symbols
        .iter()
        .filter(|s| on_map(s.kind) && s.range.start <= offset && offset < s.range.end)
        .min_by_key(|s| s.range.len())
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The nodes and edges being built.
#[derive(Default)]
struct Builder {
    nodes: Vec<MapNode>,
    ids: HashMap<Id, usize>,
    edges: HashMap<(usize, usize), MapEdge>,
}

impl Builder {
    fn node(&mut self, id: Id, make: impl FnOnce() -> MapNode) -> usize {
        if let Some(&ix) = self.ids.get(&id) {
            return ix;
        }
        let ix = self.nodes.len();
        self.nodes.push(make());
        self.ids.insert(id, ix);
        ix
    }

    fn edge(&mut self, from: usize, to: usize, confidence: EdgeConfidence) {
        if from == to {
            return;
        }
        let e = self.edges.entry((from, to)).or_insert(MapEdge {
            from,
            to,
            confidence,
            sites: 0,
            source: LinkSource::Index,
            disputed: false,
        });
        e.sites += 1;
        e.confidence = e.confidence.min(confidence);
    }
}

fn node_of(key: &FileKey, s: &Symbol, lines: &LineStarts, text: &str, role: Role) -> MapNode {
    MapNode {
        file: key.clone(),
        name: s.name.clone(),
        container: s.container.clone(),
        kind: s.kind,
        language: "",
        start: lines.pos(text, s.name_range.start),
        lines: (to_u32(s.start_line), to_u32(s.end_line)),
        role,
        added: 0,
        removed: 0,
        more_callers: 0,
        test: is_test(&key.path, &s.name) || in_test_module(&key.path, &s.container),
    }
}

/// How sure a definition found at a call site through `qualifier` is, or
/// `None` when it is only one of several by name.
fn sureness(
    resolved: bool,
    defs: &[Definition],
    qualifier: Option<&str>,
) -> Option<EdgeConfidence> {
    let first = defs.first()?;
    // A definition inside the body (a shorthand method `fix(fixer) {…}`)
    // is not a call of itself.
    if first.confidence == Confidence::Declaration {
        return None;
    }
    if resolved {
        return Some(EdgeConfidence::Certain);
    }
    let own = qualifier.is_none_or(|q| {
        matches!(
            q.trim_start_matches('$'),
            "self" | "this" | "Self" | "super"
        )
    });
    match first.confidence {
        Confidence::Declaration | Confidence::Local => None,
        // TypeScript and JavaScript: the resolver says when a same-file
        // name is that definition (block scope); a ranked one is likely.
        Confidence::SameFile if own && !is_web(first.language) => Some(EdgeConfidence::Certain),
        Confidence::Member
        | Confidence::SameFile
        | Confidence::Imported
        | Confidence::SamePackage => Some(EdgeConfidence::Likely),
        Confidence::NameMatch if defs.len() == 1 => Some(EdgeConfidence::Likely),
        Confidence::NameMatch => None,
    }
}

/// Whether a call through `qualifier` may go to `d`, found with
/// `confidence`. A receiver whose type is unknown (`items.map(…)`) may be
/// a library's: only the resolver's answer counts (or the enclosing type
/// for `self`/`this`). A type path (`Placement::Below`, `Cart.of(…)`) must
/// name the definition's container.
fn qualifier_fits(qualifier: Option<&str>, d: &Definition, resolved: bool) -> bool {
    if is_web(d.language) {
        return web_fits(qualifier, d, resolved);
    }
    let Some(q) = qualifier else {
        return true;
    };
    if resolved || d.confidence == Confidence::Member {
        return true;
    }
    // PHP's `$this->sum()`.
    match q.trim_start_matches('$') {
        "self" | "this" | "Self" | "super" => d.confidence <= Confidence::SameFile,
        _ if q.starts_with(char::is_uppercase) => {
            // Rust's `impl Route<E>` is `Route` (#1260).
            d.container
                .last()
                .is_some_and(|c| c == q || crate::lang::rust::base_type(c) == q)
                || d.name == q
        }
        // A module path (`nav::references_at`) names the file or folder,
        // or an inline module.
        _ if d.container.is_empty() && d.confidence <= Confidence::Imported => true,
        _ if d.container.iter().any(|c| c == q) => true,
        _ => d.file.path.split('/').any(|part| {
            part.strip_suffix(".rs")
                .or_else(|| part.split('.').next())
                .is_some_and(|stem| stem == q)
        }),
    }
}

/// Whether a file is vendored, third-party code (`vendor/`): never the
/// target of a link.
pub fn is_vendored(path: &str) -> bool {
    path.split('/').rev().skip(1).any(|p| p == "vendor")
}

/// The node of a whole file, the caller of the code at its top level: a
/// [`SymbolKind::Module`] named after the file, at its start.
fn file_node(key: &FileKey, text: &str, lines: &LineStarts, language: &'static str) -> MapNode {
    let name = key.path.rsplit('/').next().unwrap_or(&key.path).to_owned();
    MapNode {
        file: key.clone(),
        name: name.clone(),
        container: Vec::new(),
        kind: SymbolKind::Module,
        language,
        start: Pos::default(),
        lines: (0, to_u32(lines.line(text.len()))),
        role: Role::Caller,
        added: 0,
        removed: 0,
        more_callers: 0,
        test: is_test(&key.path, &name),
    }
}

fn is_web(language: &str) -> bool {
    crate::file::family(language) == "web"
}

/// A class's or an object's member, never what a name on its own means
/// in TypeScript or JavaScript.
fn is_member(d: &Definition) -> bool {
    matches!(
        d.kind,
        Some(
            SymbolKind::Method
                | SymbolKind::Field
                | SymbolKind::Constructor
                | SymbolKind::EnumMember
        )
    )
}

/// [`qualifier_fits`] for TypeScript and JavaScript (#1262), whose
/// resolver follows imports, namespaces, `this` and `extends`: what it
/// didn't resolve is
/// - a plain call: never a class member (there is no implicit `this`);
/// - `this.m()`, `ns.f()`: not that definition (the resolver knows them);
/// - `Cart.of()`: a member of a type named so;
/// - any other receiver (`x.push()`, `cache.clear()`): of unknown type,
///   never a top-level function.
fn web_fits(qualifier: Option<&str>, d: &Definition, resolved: bool) -> bool {
    if resolved {
        return true;
    }
    match qualifier {
        None => !is_member(d),
        Some("this" | "super") => false,
        Some(q) if q.starts_with(char::is_uppercase) => {
            d.container.last().is_some_and(|c| c == q) || d.name == q
        }
        // A namespace's member the resolver could only guess (an aliased
        // module); `container.getModules()`: a member of a class in
        // `container.ts`. Both likely.
        Some(q) => {
            d.confidence == Confidence::Member || (is_member(d) && named_after(q, &d.file.path))
        }
    }
}

/// Whether a file or one of its folders is named `q` (`container` for
/// `injector/container.ts`).
fn named_after(q: &str, path: &str) -> bool {
    path.split('/').any(|part| {
        part.strip_suffix(".rs")
            .or_else(|| part.split('.').next())
            .is_some_and(|stem| stem == q)
    })
}

/// Whether a call through `qualifier` that only matches `d` by its name,
/// the only one in the workspace, may count as a caller. TypeScript and
/// JavaScript: a plain call of a top-level function, or a member call of
/// a member, never across.
fn unique_name_fits(qualifier: Option<&str>, d: &Definition) -> bool {
    if !is_web(d.language) {
        return true;
    }
    match qualifier {
        None => !is_member(d),
        Some("this" | "super") => false,
        Some(_) => is_member(d),
    }
}

/// Whether a node is a test: in a tests folder or test file, or named
/// like one.
pub fn is_test(path: &str, name: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|p| p == "tests" || p == "test" || p == "__tests__")
        || file.ends_with("_tests.rs")
        || file == "tests.rs"
        || file.ends_with("_test.go")
        || file.contains(".test.")
        || file.contains(".spec.")
        || file.ends_with("Test.java")
        || file.ends_with("Test.kt")
        || file.ends_with("Tests.java")
        || file.ends_with("Tests.kt")
        || name.starts_with("test_")
}

/// Whether a Rust definition is in an inline test module (`#[cfg(test)]
/// mod tests`).
fn in_test_module(path: &str, container: &[String]) -> bool {
    path.ends_with(".rs") && container.iter().any(|c| c == "tests" || c == "test")
}

/// Whether `n` is inside a Rust `macro_rules!` body: its tokens are a
/// pattern, not calls or definitions (#1260).
fn in_macro_rules(n: Node<'_>) -> bool {
    crate::lang::ancestor(n, "macro_definition").is_some()
}

/// Whether `n` is inside a Rust `use` declaration: an import, not a use.
fn in_rust_use(n: Node<'_>) -> bool {
    crate::lang::ancestor(n, "use_declaration").is_some()
}

/// Whether definition `d` is the node at `id` named `name`: the same
/// place, or a constructor of that class.
fn is_node(d: &Definition, id: &Id, name: &str) -> bool {
    if d.file != id.0 {
        return false;
    }
    d.start == id.1
        || (d.kind == Some(SymbolKind::Constructor)
            && d.container.last().is_some_and(|c| c == name))
}

/// Every call or type identifier inside `range` of `doc`, in order.
fn calls_in(
    doc: &Document,
    range: Range<usize>,
    name_range: &Range<usize>,
) -> Vec<nav::Identifier> {
    let mut out = Vec::new();
    let root = doc.tree().root_node();
    let Some(top) = root.descendant_for_byte_range(range.start, range.end.saturating_sub(1)) else {
        return out;
    };
    let lines = LineStarts::new(doc.text());
    let mut stack: Vec<Node<'_>> = vec![top];
    while let Some(n) = stack.pop() {
        if n.end_byte() <= range.start || range.end <= n.start_byte() {
            continue;
        }
        // A Rust `macro_rules!` body is a pattern, not calls (#1260).
        if n.kind() == "macro_definition" {
            continue;
        }
        if nav::is_identifier(n) {
            if n.byte_range() == *name_range || in_macro_rules(n) {
                continue;
            }
            let ident = nav::describe(doc, &lines, n);
            if ident.call || ident.type_position {
                out.push(ident);
            }
            continue;
        }
        let mut cursor = n.walk();
        let children: Vec<Node<'_>> = n.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    out
}

/// A file parsed for the map, once.
struct Parsed {
    analyzed: Arc<Analyzed>,
    symbols: Vec<Symbol>,
    lines: LineStarts,
}

fn parse(key: &FileKey, text: String) -> Option<Parsed> {
    let lang: &'static Language = Language::detect(&key.path, &text)?;
    let doc = Document::new(lang, text);
    let symbols = doc.symbols();
    let lines = LineStarts::new(doc.text());
    Some(Parsed {
        analyzed: Arc::new(Analyzed::new(doc)),
        symbols,
        lines,
    })
}

/// The map of `changed`. `files` are the files a callers search may read
/// and `read` reads one; `index` is the index's snapshot and overlay.
pub fn change_map(
    changed: &[ChangedFile],
    files: &FileListing,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
    limits: MapLimits,
) -> ChangeMap {
    let Start {
        mut b,
        mut map,
        mut parsed,
        centre,
    } = change_start(changed, limits);
    one_hop(
        &mut b,
        &mut map,
        &mut parsed,
        &centre,
        files,
        read,
        index,
        limits,
    );
    finish(b, map)
}

/// The symbols at the centre of [`change_map`]'s map, before any caller or
/// callee is looked for: what a language server is asked about (#1264).
pub fn change_centre(changed: &[ChangedFile], limits: MapLimits) -> Vec<CentreSymbol> {
    let s = change_start(changed, limits);
    centre_of(&s)
}

/// A map's centre, found; the hops still to do.
struct Start {
    b: Builder,
    map: ChangeMap,
    parsed: HashMap<FileKey, Option<Parsed>>,
    centre: Vec<usize>,
}

/// A symbol at the centre of a map ([`change_centre`], [`named_centre`]),
/// as a language server is asked about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CentreSymbol {
    pub file: FileKey,
    /// Where its name starts: its identity on the map.
    pub start: Pos,
    /// The same column in UTF-8 bytes, as the language-server client takes it.
    pub utf8_col: u32,
    pub kind: SymbolKind,
    pub language: &'static str,
    /// A test: its callees are not followed.
    pub test: bool,
}

impl CentreSymbol {
    /// Whether it has a body whose calls count (a function or method).
    pub fn callable(&self) -> bool {
        callable(self.kind)
    }
}

fn centre_of(s: &Start) -> Vec<CentreSymbol> {
    s.centre
        .iter()
        .map(|&ix| {
            let n = &s.b.nodes[ix];
            let utf8_col = match s.parsed.get(&n.file) {
                Some(Some(p)) => {
                    let text = p.analyzed.doc().text();
                    let at = p.lines.offset(text, n.start);
                    let line = p.lines.line_start(n.start.line as usize).unwrap_or(at);
                    to_u32(at.saturating_sub(line))
                }
                _ => n.start.character,
            };
            CentreSymbol {
                file: n.file.clone(),
                start: n.start,
                utf8_col,
                kind: n.kind,
                language: n.language,
                test: n.test,
            }
        })
        .collect()
}

fn change_start(changed: &[ChangedFile], limits: MapLimits) -> Start {
    let mut b = Builder::default();
    let mut map = ChangeMap::default();
    let mut parsed: HashMap<FileKey, Option<Parsed>> = HashMap::new();

    // 1. The changed symbols.
    let mut changed_ids: Vec<(usize, Range<usize>, Range<usize>)> = Vec::new();
    for f in changed {
        let Some(p) = parse(&f.key, f.text.clone()) else {
            continue;
        };
        let text = p.analyzed.doc().text();
        let language = p.analyzed.doc().language().id();
        for h in &f.hunks {
            let hit = innermost(&p.symbols, h.lines);
            if hit.is_empty() {
                map.unmapped_hunks += 1;
            }
            let mut first = true;
            for i in hit {
                let s = &p.symbols[i];
                let id = (f.key.clone(), p.lines.pos(text, s.name_range.start));
                let ix = b.node(id, || {
                    let mut n = node_of(&f.key, s, &p.lines, text, Role::Changed);
                    n.language = language;
                    n
                });
                // Only the hunk's lines inside the symbol; lines only
                // removed go to the first symbol they touch.
                let (a, z) = h.lines;
                let inside =
                    (z.min(to_u32(s.end_line)) + 1).saturating_sub(a.max(to_u32(s.start_line)));
                b.nodes[ix].added += h.added.min(inside);
                if first {
                    b.nodes[ix].removed += h.removed;
                    first = false;
                }
                if !changed_ids.iter().any(|(c, _, _)| *c == ix) {
                    changed_ids.push((ix, s.range.clone(), s.name_range.clone()));
                }
            }
        }
        parsed.insert(f.key.clone(), Some(p));
    }
    // The most changed first, within the limit.
    changed_ids.sort_by_key(|(ix, _, _)| {
        let n = &b.nodes[*ix];
        std::cmp::Reverse(n.added + n.removed)
    });
    if changed_ids.len() > limits.max_changed {
        map.more_changed = to_u32(changed_ids.len() - limits.max_changed);
        let dropped: Vec<usize> = changed_ids
            .drain(limits.max_changed..)
            .map(|(ix, _, _)| ix)
            .collect();
        // Keep the node list dense: rebuild without the dropped ones.
        let keep: Vec<bool> = (0..b.nodes.len()).map(|i| !dropped.contains(&i)).collect();
        let mut remap = vec![usize::MAX; b.nodes.len()];
        let mut nodes = Vec::new();
        for (i, n) in b.nodes.drain(..).enumerate() {
            if keep[i] {
                remap[i] = nodes.len();
                nodes.push(n);
            }
        }
        b.nodes = nodes;
        b.ids = b
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| ((n.file.clone(), n.start), i))
            .collect();
        for c in &mut changed_ids {
            c.0 = remap[c.0];
        }
    }

    let centre: Vec<usize> = changed_ids.into_iter().map(|(ix, _, _)| ix).collect();
    Start {
        b,
        map,
        parsed,
        centre,
    }
}

/// Steps 2 and 3 of a map, for the symbols at the centre (`centre`, by
/// node index): what they call, and what calls them, checked back.
#[allow(clippy::too_many_arguments)]
fn one_hop(
    b: &mut Builder,
    map: &mut ChangeMap,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    centre: &[usize],
    files: &FileListing,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
    limits: MapLimits,
) {
    // 2. Callees: the calls inside each changed callable.
    for &ix in centre {
        // A test's helpers say nothing about the change.
        if !b.nodes[ix].test {
            add_callees(b, map, parsed, ix, read, index);
        }
    }

    // 3. Callers: the references of each changed symbol, checked back.
    for &ix in centre {
        if limits.deadline.is_some_and(|d| Instant::now() >= d) {
            map.truncated = true;
            break;
        }
        add_callers(b, map, parsed, ix, files, read, index, limits);
    }
}

/// A symbol named for a map ([`named_map`]): the file it is defined in and
/// its name, narrowed when that is not enough by the end of its container
/// path, its kind, or a line of its definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolName {
    /// The file it is defined in: an indexed file (or an open buffer's).
    pub file: FileKey,
    /// Its own name, as the index has it (`total`, not `Cart.total`).
    pub name: String,
    /// The innermost containers, outermost first: `["Cart"]` matches a
    /// method of `shop::Cart`, `["shop", "Cart"]` too. Empty: any.
    pub container: Vec<String>,
    /// Only these kinds. Empty: any.
    pub kinds: Vec<SymbolKind>,
    /// A line (0-based) of its definition, from its first to its last.
    pub line: Option<u32>,
}

/// A definition a name could mean, to name it better.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub name: String,
    pub container: Vec<String>,
    pub kind: SymbolKind,
    /// Its file's language id.
    pub language: &'static str,
    /// Where its name starts.
    pub start: Pos,
    /// Its first and last line, 0-based, inclusive.
    pub lines: (u32, u32),
}

/// What became of a [`SymbolName`]. A name is never guessed: one that
/// matches no definition, or several, is reported and left off the map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Named {
    /// It is node `.0` of the map (role [`Role::Changed`]).
    Mapped(usize),
    /// Found, but past [`MapLimits::max_changed`]: counted in
    /// [`ChangeMap::more_changed`].
    LeftOut,
    /// The file is not one the index has.
    NoFile,
    /// No definition in the file matches. The candidates are the file's
    /// definitions with that name that the container, kind or line ruled
    /// out (often none).
    Unknown(Vec<Candidate>),
    /// Several definitions match: name one with its container, kind or a
    /// line.
    Ambiguous(Vec<Candidate>),
}

/// The map of named symbols: [`ChangeMap`], plus what became of each name,
/// in the order given.
#[derive(Clone, Debug, Default)]
pub struct NamedMap {
    pub map: ChangeMap,
    pub names: Vec<Named>,
}

/// The map of symbols that exist, named rather than found in a diff (the
/// skeleton's plan, #1258): the named symbols at the centre (role
/// [`Role::Changed`], with nothing added or removed), their callers and
/// their callees, by the same rules, confidence and limits as
/// [`change_map`]. For the same symbols the links are the same. The
/// first [`MapLimits::max_changed`] found are mapped, in the order given.
pub fn named_map(
    names: &[SymbolName],
    files: &FileListing,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
    limits: MapLimits,
) -> NamedMap {
    let (start, outcomes, mapped_ids) = named_start(names, files, read, index, limits);
    let Start {
        mut b,
        mut map,
        mut parsed,
        centre,
    } = start;
    one_hop(
        &mut b,
        &mut map,
        &mut parsed,
        &centre,
        files,
        read,
        index,
        limits,
    );
    let map = finish(b, map);
    // The nodes' indices after `finish` (the named ones are all kept).
    let names = outcomes
        .into_iter()
        .zip(mapped_ids)
        .map(|(o, id)| match (o, id) {
            (Named::Mapped(_), Some((file, start))) => map
                .nodes
                .iter()
                .position(|n| n.file == file && n.start == start)
                .map_or(Named::LeftOut, Named::Mapped),
            (o, _) => o,
        })
        .collect();
    NamedMap { map, names }
}

/// The symbols at the centre of [`named_map`]'s map (#1264).
pub fn named_centre(
    names: &[SymbolName],
    files: &FileListing,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
    limits: MapLimits,
) -> Vec<CentreSymbol> {
    centre_of(&named_start(names, files, read, index, limits).0)
}

#[allow(clippy::type_complexity)]
fn named_start(
    names: &[SymbolName],
    files: &FileListing,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
    limits: MapLimits,
) -> (Start, Vec<Named>, Vec<Option<Id>>) {
    let mut b = Builder::default();
    let mut map = ChangeMap::default();
    let mut parsed: HashMap<FileKey, Option<Parsed>> = HashMap::new();
    let mut outcomes: Vec<Named> = Vec::with_capacity(names.len());
    let mut centre: Vec<usize> = Vec::new();
    let mut mapped_ids: Vec<Option<Id>> = Vec::with_capacity(names.len());
    for n in names {
        // Only a file the index has: never a path the caller made up.
        let known = files.iter().any(|(k, _)| *k == n.file)
            || index.overlay.iter().any(|(k, _)| *k == n.file);
        let entry = parsed.entry(n.file.clone()).or_insert_with(|| {
            if !known {
                return None;
            }
            read(&n.file).and_then(|t| parse(&n.file, t))
        });
        let Some(p) = entry.as_ref() else {
            outcomes.push(Named::NoFile);
            mapped_ids.push(None);
            continue;
        };
        let text = p.analyzed.doc().text();
        let language = p.analyzed.doc().language().id();
        let candidate = |s: &Symbol| Candidate {
            name: s.name.clone(),
            container: s.container.clone(),
            kind: s.kind,
            language,
            start: p.lines.pos(text, s.name_range.start),
            lines: (to_u32(s.start_line), to_u32(s.end_line)),
        };
        let same_name: Vec<&Symbol> = p
            .symbols
            .iter()
            .filter(|s| on_map(s.kind) && s.name == n.name)
            .collect();
        let mut hits: Vec<&Symbol> = same_name
            .iter()
            .copied()
            .filter(|s| s.container.ends_with(&n.container))
            .filter(|s| n.kinds.is_empty() || n.kinds.contains(&s.kind))
            .filter(|s| n.line.is_none_or(|l| overlaps_lines(s, (l, l))))
            .collect();
        // A line inside a nested definition of the same name means the
        // innermost.
        if n.line.is_some()
            && let Some(min) = hits.iter().map(|s| s.range.len()).min()
        {
            hits.retain(|s| s.range.len() == min);
        }
        let s = match hits.as_slice() {
            [] => {
                outcomes.push(Named::Unknown(
                    same_name.iter().map(|s| candidate(s)).collect(),
                ));
                mapped_ids.push(None);
                continue;
            }
            [s] => *s,
            many => {
                outcomes.push(Named::Ambiguous(
                    many.iter().map(|s| candidate(s)).collect(),
                ));
                mapped_ids.push(None);
                continue;
            }
        };
        let id: Id = (n.file.clone(), p.lines.pos(text, s.name_range.start));
        let existing = b.ids.get(&id).copied();
        if existing.is_none() && centre.len() >= limits.max_changed {
            map.more_changed += 1;
            outcomes.push(Named::LeftOut);
            mapped_ids.push(None);
            continue;
        }
        let ix = b.node(id.clone(), || {
            let mut node = node_of(&n.file, s, &p.lines, text, Role::Changed);
            node.language = language;
            node
        });
        if existing.is_none() {
            centre.push(ix);
        }
        outcomes.push(Named::Mapped(ix));
        mapped_ids.push(Some(id));
    }
    (
        Start {
            b,
            map,
            parsed,
            centre,
        },
        outcomes,
        mapped_ids,
    )
}

/// Which way [`neighbours`] looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// The code that calls or uses the symbol.
    Callers,
    /// What the symbol calls or uses.
    Callees,
}

/// One more layer of the map (the tab's ◀ and ▶): the callers or the
/// callees of the definition whose name starts at `at` in `key` (its text
/// `text`), with the same rules as [`change_map`]. The definition is
/// `nodes[0]`, with role [`Role::Changed`]; the others are callers or
/// callees. Empty when no definition's name starts there.
#[allow(clippy::too_many_arguments)]
pub fn neighbours(
    key: &FileKey,
    text: String,
    at: Pos,
    direction: Direction,
    files: &FileListing,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
    limits: MapLimits,
) -> ChangeMap {
    let mut b = Builder::default();
    let mut map = ChangeMap::default();
    let mut parsed: HashMap<FileKey, Option<Parsed>> = HashMap::new();
    let Some(p) = parse(key, text) else {
        return map;
    };
    let ptext = p.analyzed.doc().text();
    let Some(s) = p
        .symbols
        .iter()
        .find(|s| on_map(s.kind) && p.lines.pos(ptext, s.name_range.start) == at)
    else {
        return map;
    };
    let language = p.analyzed.doc().language().id();
    let mut focus = node_of(key, s, &p.lines, ptext, Role::Changed);
    focus.language = language;
    b.node((key.clone(), at), || focus);
    parsed.insert(key.clone(), Some(p));
    match direction {
        Direction::Callees => add_callees(&mut b, &mut map, &mut parsed, 0, read, index),
        Direction::Callers => {
            add_callers(&mut b, &mut map, &mut parsed, 0, files, read, index, limits)
        }
    }
    finish(b, map)
}

/// The definition of node `ix` in its file's parse: its whole range and
/// its name's.
fn ranges_of(p: &Parsed, node: &MapNode) -> Option<(Range<usize>, Range<usize>)> {
    let text = p.analyzed.doc().text();
    p.symbols
        .iter()
        .find(|s| p.lines.pos(text, s.name_range.start) == node.start)
        .map(|s| (s.range.clone(), s.name_range.clone()))
}

/// Link node `ix` to what it calls or uses.
fn add_callees(
    b: &mut Builder,
    map: &mut ChangeMap,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    ix: usize,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
) {
    let node = b.nodes[ix].clone();
    if !callable(node.kind) {
        return;
    }
    let Some(Some(p)) = parsed.get(&node.file) else {
        return;
    };
    let Some((range, name_range)) = ranges_of(p, &node) else {
        return;
    };
    let analyzed = Arc::clone(&p.analyzed);
    for site in calls_in(analyzed.doc(), range, &name_range) {
        let out = nav::definition_in(
            &analyzed,
            &node.file,
            site.range.start,
            index.snapshot,
            index.overlay,
            4,
        );
        if out.external {
            continue;
        }
        let Some(d) = out.definitions.first() else {
            continue;
        };
        // Vendored code is a library's, not the workspace's.
        if is_vendored(&d.file.path) {
            continue;
        }
        let Some(kind) = d.kind else { continue };
        if !(callable(kind) || is_type(kind)) {
            continue;
        }
        let Some(confidence) = sureness(out.resolved, &out.definitions, site.qualifier.as_deref())
        else {
            if out.definitions.len() > 1 {
                map.ambiguous_calls += 1;
            }
            continue;
        };
        if !qualifier_fits(site.qualifier.as_deref(), d, out.resolved) {
            map.ambiguous_calls += 1;
            continue;
        }
        let target = callee_node(b, parsed, d, read);
        b.edge(ix, target, confidence);
    }
}

/// Link node `ix` to the code that calls or uses it, each site checked
/// back; at most [`MapLimits::max_callers`] of them, the rest counted.
#[allow(clippy::too_many_arguments)]
fn add_callers(
    b: &mut Builder,
    map: &mut ChangeMap,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    ix: usize,
    files: &FileListing,
    read: ReadText<'_>,
    index: IndexFiles<'_>,
    limits: MapLimits,
) {
    let node = b.nodes[ix].clone();
    let id: Id = (node.file.clone(), node.start);
    let Some(Some(p)) = parsed.get(&node.file) else {
        return;
    };
    let Some((_, name_range)) = ranges_of(p, &node) else {
        return;
    };
    let analyzed = Arc::clone(&p.analyzed);
    let refs = nav::references_at(
        analyzed.doc(),
        &node.file,
        name_range.start,
        files,
        read,
        Some(index),
        RefLimits {
            max_results: limits.max_references,
            deadline: limits.deadline,
        },
    );
    map.files_searched += refs.files_searched;
    map.truncated |= refs.truncated && limits.deadline.is_some_and(|d| Instant::now() >= d);
    // (caller node, confidence) per site.
    let mut found: HashMap<usize, (EdgeConfidence, u32)> = HashMap::new();
    for r in refs.references {
        if r.definition || r.confidence == RefConfidence::Scoped {
            continue;
        }
        let entry = parsed
            .entry(r.file.clone())
            .or_insert_with(|| read(&r.file).and_then(|t| parse(&r.file, t)));
        let Some(cp) = entry.as_ref() else { continue };
        let ctext = cp.analyzed.doc().text();
        let offset = cp.lines.offset(ctext, r.start);
        if cp
            .analyzed
            .doc()
            .tree()
            .root_node()
            .descendant_for_byte_range(offset, offset)
            .is_some_and(|n| in_macro_rules(n) || in_rust_use(n))
        {
            continue;
        }
        // A closing JSX tag or an import is not a second site (#1262).
        if is_web(cp.analyzed.doc().language().id())
            && nav::identifier_node(cp.analyzed.doc(), offset)
                .is_some_and(|n| crate::web::not_a_site(n, ctext))
        {
            continue;
        }
        let confidence = if r.confidence == RefConfidence::Resolved {
            EdgeConfidence::Certain
        } else {
            let out = nav::definition_in(
                &cp.analyzed,
                &r.file,
                offset,
                index.snapshot,
                index.overlay,
                4,
            );
            let qualifier = out.identifier.as_ref().and_then(|i| i.qualifier.clone());
            match out.definitions.first() {
                    Some(d)
                        // A caller through an unknown receiver counts when
                        // the name is defined only once in the workspace:
                        // the callers searched for are calls of this name.
                        if is_node(d, &id, &node.name)
                            && (qualifier_fits(qualifier.as_deref(), d, out.resolved)
                                || (out.definitions.len() == 1
                                    && unique_name_fits(qualifier.as_deref(), d))) =>
                    {
                        match sureness(out.resolved, &out.definitions, qualifier.as_deref()) {
                            Some(c) => c,
                            None => {
                                map.ambiguous_calls += 1;
                                continue;
                            }
                        }
                    }
                    _ => continue,
                }
        };
        let language = cp.analyzed.doc().language().id();
        // Code outside every definition (a script's or a template's top
        // level) has the file as its caller.
        let cix = match enclosing(&cp.symbols, offset) {
            Some(caller) => {
                let cid = (r.file.clone(), cp.lines.pos(ctext, caller.name_range.start));
                if cid == id {
                    continue;
                }
                b.node(cid, || {
                    let mut n = node_of(&r.file, caller, &cp.lines, ctext, Role::Caller);
                    n.language = language;
                    n
                })
            }
            // Rust has no top-level code: an `impl` header or an attribute
            // names a type without calling it (#1260).
            None if language == crate::lang::rust::ID => continue,
            None => b.node((r.file.clone(), Pos::default()), || {
                file_node(&r.file, ctext, &cp.lines, language)
            }),
        };
        let e = found.entry(cix).or_insert((confidence, 0));
        e.0 = e.0.min(confidence);
        e.1 += 1;
    }
    // The surest and busiest callers; changed ones always stay.
    let mut callers: Vec<(usize, EdgeConfidence, u32)> = found
        .into_iter()
        .map(|(c, (conf, n))| (c, conf, n))
        .collect();
    callers.sort_by_key(|&(c, conf, n)| {
        (
            b.nodes[c].role != Role::Changed,
            conf,
            std::cmp::Reverse(n),
            c,
        )
    });
    let mut kept = 0;
    for (c, conf, n) in callers {
        if b.nodes[c].role != Role::Changed {
            if kept >= limits.max_callers {
                b.nodes[ix].more_callers += 1;
                map.left_out_callers.push(LeftOutCaller {
                    of: id.clone(),
                    node: b.nodes[c].clone(),
                    confidence: conf,
                    sites: n,
                });
                continue;
            }
            kept += 1;
        }
        for _ in 0..n {
            b.edge(c, ix, conf);
        }
    }
}

/// The map: nodes that are changed or linked, the edges between them.
fn finish(b: Builder, map: ChangeMap) -> ChangeMap {
    finish_with_remap(b, map).0
}

/// [`finish`], and where each node of `b` went (`usize::MAX`: dropped).
fn finish_with_remap(b: Builder, mut map: ChangeMap) -> (ChangeMap, Vec<usize>) {
    let linked: Vec<bool> = (0..b.nodes.len())
        .map(|i| b.nodes[i].role == Role::Changed || b.edges.keys().any(|&(f, t)| f == i || t == i))
        .collect();
    let mut remap = vec![usize::MAX; b.nodes.len()];
    for (i, n) in b.nodes.into_iter().enumerate() {
        if linked[i] {
            remap[i] = map.nodes.len();
            map.nodes.push(n);
        }
    }
    let mut edges: Vec<MapEdge> = b
        .edges
        .into_values()
        .filter(|e| remap[e.from] != usize::MAX && remap[e.to] != usize::MAX)
        .map(|e| MapEdge {
            from: remap[e.from],
            to: remap[e.to],
            ..e
        })
        .collect();
    edges.sort_by_key(|e| (e.from, e.to));
    map.edges = edges;
    (map, remap)
}

/// The node of definition `d`, a callee: a changed node if it is one.
fn callee_node(
    b: &mut Builder,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    d: &Definition,
    read: ReadText<'_>,
) -> usize {
    let id = (d.file.clone(), d.start);
    if let Some(&ix) = b.ids.get(&id) {
        return ix;
    }
    // Its lines and its whole name come from its file's own parse.
    let entry = parsed
        .entry(d.file.clone())
        .or_insert_with(|| read(&d.file).and_then(|t| parse(&d.file, t)));
    let lines = entry
        .as_ref()
        .and_then(|p| {
            let text = p.analyzed.doc().text();
            p.symbols
                .iter()
                .find(|s| p.lines.pos(text, s.name_range.start) == d.start)
                .map(|s| (to_u32(s.start_line), to_u32(s.end_line)))
        })
        .unwrap_or((d.start.line, d.start.line));
    b.node(id, || MapNode {
        file: d.file.clone(),
        name: d.name.clone(),
        container: d.container.clone(),
        kind: d.kind.unwrap_or(SymbolKind::Function),
        language: d.language,
        start: d.start,
        lines,
        role: Role::Callee,
        added: 0,
        removed: 0,
        more_callers: 0,
        test: is_test(&d.file.path, &d.name) || in_test_module(&d.file.path, &d.container),
    })
}

/// A place a language server named in a workspace file (#1264): a call
/// hierarchy item's name, or a reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSite {
    pub file: FileKey,
    /// 0-based line.
    pub line: u32,
    /// UTF-8 byte column, as the language-server client gives it.
    pub utf8_col: u32,
    /// What is there.
    pub what: SiteKind,
    /// How many call sites it stands for.
    pub sites: u32,
}

/// What a [`ServerSite`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteKind {
    /// A definition's name (a call hierarchy item).
    Definition,
    /// A whole file: its top-level code (a call hierarchy item of kind file
    /// or module).
    File,
    /// A use of the symbol (a reference): its caller is the definition
    /// around it.
    Use,
}

/// What a language server said about one symbol at a map's centre.
/// `None`: it didn't answer that side (no call hierarchy for callees, an
/// error, or time ran out); `Some`, even empty: it answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAnswer {
    /// The symbol: its file and where its name starts.
    pub file: FileKey,
    pub start: Pos,
    pub callers: Option<Vec<ServerSite>>,
    pub callees: Option<Vec<ServerSite>>,
}

/// Merge language servers' answers into a map built from the index (#1264).
/// The index stays the base:
/// - a link a server lists too is certain, from both;
/// - a link only a server lists is added, certain, from the server;
/// - a link only the index found stays as it was, unless a server answered
///   for that symbol's side and didn't list it: then it is dropped if it was
///   likely, and kept but [disputed](MapEdge::disputed) if it was certain. A
///   callee that can't be called (a type used in the body) is never
///   compared: a call hierarchy doesn't list type uses.
///
/// Callers are kept within [`MapLimits::max_callers`] again, the index's
/// left-out callers included. Returns the map and, per node of `map`, its
/// index in the result (`usize::MAX` when it went: a likely-only caller or
/// callee the server contradicted).
pub fn merge_server(
    map: ChangeMap,
    answers: &[ServerAnswer],
    read: ReadText<'_>,
    limits: MapLimits,
) -> (ChangeMap, Vec<usize>) {
    let mut map = map;
    let mut b = Builder::default();
    for n in std::mem::take(&mut map.nodes) {
        b.ids.insert((n.file.clone(), n.start), b.nodes.len());
        b.nodes.push(n);
    }
    let first = b.nodes.len();
    for e in std::mem::take(&mut map.edges) {
        b.edges.insert((e.from, e.to), e);
    }
    let mut parsed: HashMap<FileKey, Option<Parsed>> = HashMap::new();
    for a in answers {
        let id: Id = (a.file.clone(), a.start);
        let Some(&c) = b.ids.get(&id) else { continue };
        if let Some(callers) = &a.callers {
            merge_callers(&mut b, &mut map, &mut parsed, c, &id, callers, read, limits);
        }
        if let Some(callees) = &a.callees {
            merge_callees(&mut b, &mut parsed, c, callees, read);
        }
    }
    let (map, remap) = finish_with_remap(b, map);
    (map, remap.into_iter().take(first).collect())
}

/// The node a server's site stands for (created with `role` if new): the
/// definition named there or around it, or the file for top-level code.
/// `None` for a file the map can't read, vendored code, or a site that is
/// no use (an import, a pattern inside `macro_rules!`).
fn site_node(
    b: &mut Builder,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    site: &ServerSite,
    role: Role,
    read: ReadText<'_>,
) -> Option<usize> {
    let file = &site.file;
    if is_vendored(&file.path) {
        return None;
    }
    let p = parsed
        .entry(file.clone())
        .or_insert_with(|| read(file).and_then(|t| parse(file, t)))
        .as_ref()?;
    let text = p.analyzed.doc().text();
    let language = p.analyzed.doc().language().id();
    let rust = language == crate::lang::rust::ID;
    let line = p.lines.line_start(site.line as usize)?;
    let line_end = p
        .lines
        .line_start(site.line as usize + 1)
        .unwrap_or(text.len());
    let mut offset = (line + site.utf8_col as usize).min(line_end);
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let file_node_ix = |b: &mut Builder| {
        b.node((file.clone(), Pos::default()), || {
            file_node(file, text, &p.lines, language)
        })
    };
    match site.what {
        SiteKind::File if rust => return None,
        SiteKind::File => return Some(file_node_ix(b)),
        SiteKind::Use => {
            let node = p
                .analyzed
                .doc()
                .tree()
                .root_node()
                .descendant_for_byte_range(offset, offset);
            if node.is_some_and(|n| in_macro_rules(n) || in_rust_use(n)) {
                return None;
            }
            if is_web(language)
                && nav::identifier_node(p.analyzed.doc(), offset)
                    .is_some_and(|n| crate::web::not_a_site(n, text))
            {
                return None;
            }
        }
        SiteKind::Definition => {}
    }
    match enclosing(&p.symbols, offset) {
        Some(s) => {
            let id = (file.clone(), p.lines.pos(text, s.name_range.start));
            Some(b.node(id, || {
                let mut n = node_of(file, s, &p.lines, text, role);
                n.language = language;
                n
            }))
        }
        None if rust => None,
        None => Some(file_node_ix(b)),
    }
}

/// The nodes a server's sites stand for, with their site counts; never `c`.
fn server_nodes(
    b: &mut Builder,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    c: usize,
    sites: &[ServerSite],
    role: Role,
    read: ReadText<'_>,
) -> HashMap<usize, u32> {
    let mut out: HashMap<usize, u32> = HashMap::new();
    for s in sites {
        if let Some(ix) = site_node(b, parsed, s, role, read)
            && ix != c
        {
            *out.entry(ix).or_default() += s.sites.max(1);
        }
    }
    out
}

/// What becomes of an index link of a side a server answered for: listed
/// too, it is certain from both; settled by another answer, it stays;
/// otherwise a likely one goes and a certain one is disputed.
fn verdict(e: MapEdge, listed: Option<u32>) -> Option<MapEdge> {
    match listed {
        Some(n) => Some(MapEdge {
            confidence: EdgeConfidence::Certain,
            sites: e.sites.max(n),
            // Listed by the other side's answer only: still the server's.
            source: match e.source {
                LinkSource::Server => LinkSource::Server,
                _ => LinkSource::Both,
            },
            disputed: false,
            ..e
        }),
        None if e.source != LinkSource::Index => Some(e),
        None if e.confidence == EdgeConfidence::Likely => None,
        None => Some(MapEdge {
            disputed: true,
            ..e
        }),
    }
}

/// [`merge_server`] for the callers of node `c` (identity `id`).
#[allow(clippy::too_many_arguments)]
fn merge_callers(
    b: &mut Builder,
    map: &mut ChangeMap,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    c: usize,
    id: &Id,
    sites: &[ServerSite],
    read: ReadText<'_>,
    limits: MapLimits,
) {
    let mut server = server_nodes(b, parsed, c, sites, Role::Caller, read);
    let mut merged: Vec<MapEdge> = Vec::new();
    let into: Vec<(usize, usize)> = b.edges.keys().filter(|k| k.1 == c).copied().collect();
    for k in into {
        if let Some(e) = b.edges.remove(&k)
            && let Some(e) = verdict(e, server.remove(&e.from))
        {
            merged.push(e);
        }
    }
    // The index's callers past the limit.
    let (mine, rest): (Vec<LeftOutCaller>, Vec<LeftOutCaller>) =
        std::mem::take(&mut map.left_out_callers)
            .into_iter()
            .partition(|l| l.of == *id);
    map.left_out_callers = rest;
    for l in mine {
        let lid: Id = (l.node.file.clone(), l.node.start);
        let from = b.node(lid, || l.node.clone());
        if from == c || merged.iter().any(|e| e.from == from) {
            continue;
        }
        let e = MapEdge {
            from,
            to: c,
            confidence: l.confidence,
            sites: l.sites,
            source: LinkSource::Index,
            disputed: false,
        };
        if let Some(e) = verdict(e, server.remove(&from)) {
            merged.push(e);
        }
    }
    for (from, n) in server {
        merged.push(MapEdge {
            from,
            to: c,
            confidence: EdgeConfidence::Certain,
            sites: n,
            source: LinkSource::Server,
            disputed: false,
        });
    }
    // The surest and busiest callers again; changed ones always stay.
    merged.sort_by_key(|e| {
        (
            b.nodes[e.from].role != Role::Changed,
            e.confidence,
            e.disputed,
            std::cmp::Reverse(e.sites),
            e.from,
        )
    });
    let mut kept = 0;
    let mut more = 0;
    for e in merged {
        if b.nodes[e.from].role != Role::Changed {
            if kept >= limits.max_callers {
                more += 1;
                map.left_out_callers.push(LeftOutCaller {
                    of: id.clone(),
                    node: b.nodes[e.from].clone(),
                    confidence: e.confidence,
                    sites: e.sites,
                });
                continue;
            }
            kept += 1;
        }
        b.edges.insert((e.from, c), e);
    }
    b.nodes[c].more_callers = more;
}

/// [`merge_server`] for what node `c` calls.
fn merge_callees(
    b: &mut Builder,
    parsed: &mut HashMap<FileKey, Option<Parsed>>,
    c: usize,
    sites: &[ServerSite],
    read: ReadText<'_>,
) {
    let mut server = server_nodes(b, parsed, c, sites, Role::Callee, read);
    let out: Vec<(usize, usize)> = b.edges.keys().filter(|k| k.0 == c).copied().collect();
    for k in out {
        let Some(e) = b.edges.remove(&k) else {
            continue;
        };
        let listed = server.remove(&e.to);
        // A type used in the body is no call: a call hierarchy doesn't list it.
        let kept = if listed.is_none() && !callable(b.nodes[e.to].kind) {
            Some(e)
        } else {
            verdict(e, listed)
        };
        if let Some(e) = kept {
            b.edges.insert(k, e);
        }
    }
    for (to, n) in server {
        b.edges.insert(
            (c, to),
            MapEdge {
                from: c,
                to,
                confidence: EdgeConfidence::Certain,
                sites: n,
                source: LinkSource::Server,
                disputed: false,
            },
        );
    }
}
