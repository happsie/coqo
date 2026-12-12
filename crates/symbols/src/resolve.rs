// SPDX-License-Identifier: Apache-2.0

//! The scoped resolver (#574): which definition a name refers to, from the
//! syntax tree, the file's package and imports, and the declared types the
//! index stores. No language server, no type inference.
//!
//! A name is looked up in this order, and the first step that finds it
//! wins:
//!
//! 1. a local or parameter in scope (in [`crate::nav`]);
//! 2. a member of the enclosing types, innermost first, and of their
//!    declared supertypes;
//! 3. the same file;
//! 4. an explicit import (or its alias);
//! 5. the same package;
//! 6. a wildcard import;
//! 7. a name the language brings in itself (`String`, `List`,
//!    `println`): outside the workspace, so nothing to go to.
//!
//! `receiver.name` resolves the receiver's type first, from what is
//! written down: a local's or a field's declared type, a method's return
//! type, `new T()`, a cast, `this`, `super`, a type name. Then `name` is a
//! member of that type or of its supertypes. Where a type isn't written
//! (`var x = list.get(0)`, a lambda's `it`), the resolver says it doesn't
//! know, and [`crate::nav`] falls back to ranking by name.
//!
//! Lookups go through a [`World`]: the index's files of one language
//! family, with the file being resolved laid over its indexed copy (it may
//! hold unsaved edits).

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use coqo_syntax::tree_sitter::Node;
use coqo_syntax::{Document, SymbolKind};

use crate::file::{FileSymbols, SEP, SymbolRef, char_mask, family};
use crate::index::FileKey;
use crate::lang::{Adapter, Expr, Site, Typed, text_of};
use crate::nav::{Confidence, local_declaration, occurrences};

/// A file of a [`View`]: an index into the world's files, or [`CUR`].
pub(crate) type FileId = u32;
/// The file being resolved.
pub(crate) const CUR: FileId = u32::MAX;

/// A symbol of a [`View`]: its file and its index there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Sym {
    pub file: FileId,
    pub i: u32,
}

/// The index's files of one language family, for lookups.
pub(crate) struct World<'a> {
    files: Vec<(&'a FileKey, &'a Arc<FileSymbols>)>,
    position: HashMap<&'a FileKey, FileId>,
    by_package: HashMap<&'a str, Vec<FileId>>,
    /// Every symbol by name, built for a search that resolves many names
    /// ([`World::with_names`]); without it a lookup scans the files.
    by_name: Option<HashMap<&'a str, Vec<(FileId, u32)>>>,
}

impl<'a> World<'a> {
    /// The files of `snapshot` with `overlay` (open buffers) laid over
    /// them, in language family `fam`.
    pub(crate) fn new(
        snapshot: &'a [(FileKey, Arc<FileSymbols>)],
        overlay: &'a [(FileKey, Arc<FileSymbols>)],
        fam: &str,
    ) -> Self {
        let shadowed: HashSet<&FileKey> = overlay.iter().map(|(k, _)| k).collect();
        let files: Vec<(&FileKey, &Arc<FileSymbols>)> = overlay
            .iter()
            .chain(snapshot.iter().filter(|(k, _)| !shadowed.contains(k)))
            .filter(|(_, s)| family(s.language()) == fam)
            .map(|(k, s)| (k, s))
            .collect();
        let mut by_package: HashMap<&str, Vec<FileId>> = HashMap::new();
        let mut position = HashMap::with_capacity(files.len());
        for (i, (k, s)) in files.iter().enumerate() {
            by_package.entry(s.package()).or_default().push(i as FileId);
            position.insert(*k, i as FileId);
        }
        Self {
            files,
            position,
            by_package,
            by_name: None,
        }
    }

    /// Also index every symbol by name: for a search that resolves many
    /// names (references).
    pub(crate) fn with_names(mut self) -> Self {
        let mut by_name: HashMap<&str, Vec<(FileId, u32)>> = HashMap::new();
        for (f, (_, s)) in self.files.iter().enumerate() {
            for (i, sym) in s.iter().enumerate() {
                if sym.kind() != SymbolKind::Impl {
                    by_name
                        .entry(sym.name())
                        .or_default()
                        .push((f as FileId, i as u32));
                }
            }
        }
        self.by_name = Some(by_name);
        self
    }
}

/// A [`World`] seen from one file, whose symbols (`cur`) are read from its
/// current text.
pub(crate) struct View<'w, 'a> {
    world: &'w World<'a>,
    cur_key: &'w FileKey,
    cur: &'w FileSymbols,
    /// The world's copy of the current file, which `cur` replaces.
    shadowed: Option<FileId>,
}

impl<'w, 'a> View<'w, 'a> {
    pub(crate) fn new(world: &'w World<'a>, cur_key: &'w FileKey, cur: &'w FileSymbols) -> Self {
        Self {
            world,
            cur_key,
            cur,
            shadowed: world.position.get(cur_key).copied(),
        }
    }

    pub(crate) fn key(&self, f: FileId) -> &FileKey {
        if f == CUR {
            self.cur_key
        } else {
            self.world.files[f as usize].0
        }
    }

    pub(crate) fn symbols(&self, f: FileId) -> &FileSymbols {
        if f == CUR {
            self.cur
        } else {
            self.world.files[f as usize].1
        }
    }

    pub(crate) fn sym(&self, s: Sym) -> SymbolRef<'_> {
        self.symbols(s.file)
            .get(s.i as usize)
            .expect("a valid symbol")
    }

    /// Every symbol named `name`.
    pub(crate) fn named(&self, name: &str) -> Vec<Sym> {
        let mut out: Vec<Sym> = self
            .cur
            .iter()
            .enumerate()
            .filter(|(_, s)| s.name() == name && s.kind() != SymbolKind::Impl)
            .map(|(i, _)| Sym {
                file: CUR,
                i: i as u32,
            })
            .collect();
        if let Some(map) = &self.world.by_name {
            out.extend(
                map.get(name)
                    .into_iter()
                    .flatten()
                    .filter(|(f, _)| Some(*f) != self.shadowed)
                    .map(|&(file, i)| Sym { file, i }),
            );
            return out;
        }
        let mask = char_mask(name.as_bytes());
        for (f, (_, s)) in self.world.files.iter().enumerate() {
            if Some(f as FileId) == self.shadowed {
                continue;
            }
            for (i, sym) in s.iter().enumerate() {
                if sym.mask() == mask && sym.name() == name && sym.kind() != SymbolKind::Impl {
                    out.push(Sym {
                        file: f as FileId,
                        i: i as u32,
                    });
                }
            }
        }
        out
    }

    /// The files of package `pkg`.
    fn in_package(&self, pkg: &str) -> Vec<FileId> {
        let mut out: Vec<FileId> = self
            .world
            .by_package
            .get(pkg)
            .into_iter()
            .flatten()
            .copied()
            .filter(|f| Some(*f) != self.shadowed)
            .collect();
        if self.cur.package() == pkg {
            out.push(CUR);
        }
        out
    }

    fn package_exists(&self, pkg: &str) -> bool {
        self.cur.package() == pkg || self.world.by_package.contains_key(pkg)
    }

    /// `s`'s container path and name: the container path of its members.
    pub(crate) fn path_of(&self, s: Sym) -> Vec<&str> {
        let r = self.sym(s);
        let mut p: Vec<&str> = r.container().collect();
        p.push(r.name());
        p
    }

    /// The symbols of file `f` named `name` directly in `container`.
    pub(crate) fn in_container(&self, f: FileId, container: &[&str], name: &str) -> Vec<Sym> {
        self.symbols(f)
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.name() == name
                    && s.kind() != SymbolKind::Impl
                    && s.container().eq(container.iter().copied())
            })
            .map(|(i, _)| Sym {
                file: f,
                i: i as u32,
            })
            .collect()
    }
}

impl View<'_, '_> {
    /// The file at `key`, if the view has it: the current file, or one of
    /// the world's.
    pub(crate) fn file_id(&self, key: &FileKey) -> Option<FileId> {
        if key == self.cur_key {
            return Some(CUR);
        }
        self.world
            .position
            .get(key)
            .copied()
            .filter(|f| Some(*f) != self.shadowed)
    }

    /// The world's file keys (the current file's own copy included), for a
    /// lookup that scans paths.
    pub(crate) fn keys(&self) -> impl Iterator<Item = &FileKey> {
        self.world.files.iter().map(|(k, _)| *k)
    }

    /// The world's files and their symbols (the current file's indexed
    /// copy included).
    pub(crate) fn files(&self) -> impl Iterator<Item = (&FileKey, &FileSymbols)> {
        self.world.files.iter().map(|(k, s)| (*k, &***s))
    }
}

/// What a lookup found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// In the workspace: the candidates, best first; how; and whether every
    /// step was certain (no step fell back to a bare name match).
    Some(Vec<Sym>, Confidence, bool),
    /// Outside the workspace (a library, the JDK): nothing to go to.
    External,
    /// Not known.
    Unknown,
}

impl Found {
    pub(crate) fn some(syms: Vec<Sym>, how: Confidence) -> Self {
        if syms.is_empty() {
            Found::Unknown
        } else {
            Found::Some(syms, how, true)
        }
    }
}

/// What a name is wanted as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Want {
    /// A value or a type (not called).
    Value,
    /// Called, with this many arguments if known.
    Call(Option<usize>),
    /// Anything (a method reference).
    Any,
}

pub(crate) fn is_type_kind(k: SymbolKind) -> bool {
    use SymbolKind as K;
    matches!(
        k,
        K::Class | K::Interface | K::Trait | K::Struct | K::Enum | K::TypeAlias
    )
}

pub(crate) fn is_callable(k: SymbolKind) -> bool {
    use SymbolKind as K;
    matches!(k, K::Function | K::Method | K::Constructor | K::Macro)
}

/// Members every JVM object or enum has, from the library.
const JVM_OBJECT_MEMBERS: &[&str] = &[
    "clone",
    "compareTo",
    "copy",
    "entries",
    "equals",
    "finalize",
    "getClass",
    "hashCode",
    "name",
    "notify",
    "notifyAll",
    "ordinal",
    "toString",
    "valueOf",
    "values",
    "wait",
];

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn decapitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_lowercase().chain(c).collect())
        .unwrap_or_default()
}

/// The names a JVM member `name` may be declared as, and what is wanted of
/// each: itself; then a Kotlin property for a Java getter or setter
/// (`getTotal()` is `val total`), or a Java getter for a Kotlin property
/// access (`total` is `getTotal()`). The derived names count only for a
/// property and a method respectively.
fn jvm_names(name: &str, want: Want) -> Vec<(String, Want, bool)> {
    let mut out = vec![(name.to_owned(), want, false)];
    let upper_after = |p: &str| {
        name.strip_prefix(p)
            .filter(|r| r.starts_with(|c: char| c.is_uppercase()))
    };
    if matches!(want, Want::Call(_) | Want::Any)
        && let Some(rest) = upper_after("get").or_else(|| upper_after("set"))
    {
        out.push((decapitalize(rest), Want::Value, true));
    }
    if want == Want::Value && !name.starts_with(|c: char| c.is_uppercase()) {
        out.push((
            format!("get{}", capitalize(name)),
            Want::Call(Some(0)),
            true,
        ));
        out.push((format!("is{}", capitalize(name)), Want::Call(Some(0)), true));
    }
    out
}

/// Resolves names in one document. See the module docs.
pub(crate) struct Resolver<'r, 'w, 'a> {
    pub view: &'r View<'w, 'a>,
    adapter: &'static dyn Adapter,
    doc: &'r Document,
    /// The document's symbols, in the order of `view`'s current file.
    own: &'r [coqo_syntax::Symbol],
    depth: Cell<u32>,
}

/// How deep receivers and supertypes are followed.
const MAX_DEPTH: u32 = 24;

impl<'r, 'w, 'a> Resolver<'r, 'w, 'a> {
    pub(crate) fn new(
        view: &'r View<'w, 'a>,
        adapter: &'static dyn Adapter,
        doc: &'r Document,
        own: &'r [coqo_syntax::Symbol],
    ) -> Self {
        Self {
            view,
            adapter,
            doc,
            own,
            depth: Cell::new(0),
        }
    }

    fn text(&self) -> &'r str {
        self.doc.text()
    }

    /// Run `f` one level deeper; `Unknown` past [`MAX_DEPTH`].
    fn deeper(&self, f: impl FnOnce() -> Found) -> Found {
        let d = self.depth.get();
        if d >= MAX_DEPTH {
            return Found::Unknown;
        }
        self.depth.set(d + 1);
        let out = f();
        self.depth.set(d);
        out
    }

    /// The types around byte `at` of the current file, innermost first.
    fn enclosing_types(&self, at: usize) -> Vec<Sym> {
        let mut out: Vec<(usize, Sym)> = self
            .own
            .iter()
            .enumerate()
            .filter(|(_, s)| is_type_kind(s.kind) && s.range.start <= at && at < s.range.end)
            .map(|(i, s)| {
                (
                    s.range.start,
                    Sym {
                        file: CUR,
                        i: i as u32,
                    },
                )
            })
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.0));
        out.into_iter().map(|(_, s)| s).collect()
    }

    /// The container path a name at byte `at` is seen from: the innermost
    /// enclosing type's path.
    fn scope_at(&self, at: usize) -> Vec<String> {
        self.enclosing_types(at)
            .first()
            .map(|t| {
                self.view
                    .path_of(*t)
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    // ---- Names visible at the top of a file ---------------------------

    /// The symbol named by a qualified path (`shop.model.Item`,
    /// `shop.util.Money.format`), the longest package first. `last` filters
    /// the final part.
    fn qualified(&self, path: &str, last: &dyn Fn(SymbolRef<'_>) -> bool) -> Found {
        let parts: Vec<&str> = path.split('.').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return Found::Unknown;
        }
        // A name in no package (PHP's `use Foo;`, `\Foo`): the global scope.
        if parts.len() == 1 && self.adapter.global_package_spans_folders() {
            let mut level: Vec<Sym> = Vec::new();
            for f in self.view.in_package("") {
                level.extend(self.view.in_container(f, &[], parts[0]));
            }
            level.retain(|s| last(self.view.sym(*s)));
            return match level.is_empty() {
                true => Found::External,
                false => Found::some(level, Confidence::Imported),
            };
        }
        for k in (1..parts.len()).rev() {
            let pkg = parts[..k].join(".");
            if !self.view.package_exists(&pkg) {
                continue;
            }
            let rest = &parts[k..];
            let mut level: Vec<Sym> = Vec::new();
            for f in self.view.in_package(&pkg) {
                level.extend(self.view.in_container(f, &[], rest[0]));
            }
            let found = self.walk_nested(level, &rest[1..], last);
            if !found.is_empty() {
                return Found::some(found, Confidence::Imported);
            }
        }
        Found::External
    }

    /// From `level` (top-level symbols of the first part), down the nested
    /// `rest`, filtering the final symbols with `last`.
    fn walk_nested(
        &self,
        mut level: Vec<Sym>,
        rest: &[&str],
        last: &dyn Fn(SymbolRef<'_>) -> bool,
    ) -> Vec<Sym> {
        for part in rest {
            let mut next = Vec::new();
            for t in level
                .iter()
                .filter(|t| is_type_kind(self.view.sym(**t).kind()))
            {
                let path = self.view.path_of(*t);
                next.extend(self.view.in_container(t.file, &path, part));
            }
            level = next;
        }
        level.retain(|s| last(self.view.sym(*s)));
        level
    }

    /// A name visible at the top of file `f` from container path `scope`:
    /// the same file (visible nesting first), an explicit import, the same
    /// package, a wildcard import; `External` for a name the language
    /// brings in itself.
    fn top(
        &self,
        f: FileId,
        scope: &[String],
        name: &str,
        keep: &dyn Fn(SymbolRef<'_>) -> bool,
    ) -> Found {
        let file = self.view.symbols(f);
        // The same file: a symbol whose container encloses the scope, the
        // deepest first.
        let mut same: Vec<(usize, Sym)> = file
            .iter()
            .enumerate()
            .filter(|(_, s)| s.name() == name && s.kind() != SymbolKind::Impl && keep(*s))
            .filter_map(|(i, s)| {
                let c: Vec<&str> = s.container().collect();
                let visible = c.len() <= scope.len() && c.iter().zip(scope).all(|(a, b)| *a == b);
                visible.then_some((
                    c.len(),
                    Sym {
                        file: f,
                        i: i as u32,
                    },
                ))
            })
            .collect();
        if !same.is_empty() {
            same.sort_by_key(|a| std::cmp::Reverse(a.0));
            let deepest = same[0].0;
            let syms = same
                .into_iter()
                .take_while(|(d, _)| *d == deepest)
                .map(|(_, s)| s)
                .collect();
            return Found::some(syms, Confidence::SameFile);
        }
        // An explicit import.
        let mut external = false;
        for imp in file.imports().filter(|i| i.name() == Some(name)) {
            match self.qualified(imp.path, keep) {
                Found::Some(s, _, c) => return Found::Some(s, Confidence::Imported, c),
                Found::External => external = true,
                Found::Unknown => {}
            }
        }
        if external {
            return Found::External;
        }
        // The same package.
        let pkg = file.package();
        let mut level = Vec::new();
        for g in self.view.in_package(pkg) {
            if g == f
                || (pkg.is_empty()
                    && !self.adapter.global_package_spans_folders()
                    && !self.same_folder(f, g))
            {
                continue;
            }
            level.extend(
                self.view
                    .in_container(g, &[], name)
                    .into_iter()
                    .filter(|s| keep(self.view.sym(*s))),
            );
        }
        if !level.is_empty() {
            return Found::some(level, Confidence::SamePackage);
        }
        // Wildcard imports: a package's top level, or a type's members.
        let mut wild = Vec::new();
        for imp in file.imports().filter(|i| i.wildcard) {
            for g in self.view.in_package(imp.path) {
                wild.extend(
                    self.view
                        .in_container(g, &[], name)
                        .into_iter()
                        .filter(|s| keep(self.view.sym(*s))),
                );
            }
            if wild.is_empty()
                && let Found::Some(types, _, _) =
                    self.qualified(imp.path, &|s| is_type_kind(s.kind()))
            {
                wild.extend(self.walk_nested(types, &[name], keep));
            }
        }
        if !wild.is_empty() {
            return Found::some(wild, Confidence::Imported);
        }
        if self.adapter.implicit(name) {
            return Found::External;
        }
        Found::Unknown
    }

    fn same_folder(&self, a: FileId, b: FileId) -> bool {
        let dir = |f: FileId| {
            let k = self.view.key(f);
            (
                k.root,
                k.path.rsplit_once('/').map_or("", |(d, _)| d).to_owned(),
            )
        };
        dir(a) == dir(b)
    }

    /// The type named `name` (simple or dotted) as file `f` sees it from
    /// container path `scope`. A name found nowhere in scope but defined
    /// once in the workspace is that one, uncertainly.
    pub(crate) fn resolve_type(&self, f: FileId, scope: &[String], name: &str) -> Found {
        let name = name.trim();
        if name.is_empty() {
            return Found::Unknown;
        }
        let types = |s: SymbolRef<'_>| is_type_kind(s.kind());
        if let Some((first, rest)) = name.split_once('.') {
            // A package-qualified name, or `Outer.Inner`.
            if first.starts_with(|c: char| c.is_lowercase()) || !self.adapter.nested_types() {
                return self.qualified(name, &types);
            }
            return match self.resolve_type(f, scope, first) {
                Found::Some(outer, how, certain) => {
                    let parts: Vec<&str> = rest.split('.').collect();
                    let found = self.walk_nested(outer, &parts, &types);
                    if found.is_empty() {
                        Found::Unknown
                    } else {
                        Found::Some(found, how, certain)
                    }
                }
                other => other,
            };
        }
        match self.top(f, scope, name, &types) {
            Found::Unknown => {}
            other => return other,
        }
        // By name in the workspace, uncertain.
        let all: Vec<Sym> = self
            .view
            .named(name)
            .into_iter()
            .filter(|s| is_type_kind(self.view.sym(*s).kind()))
            .collect();
        if all.is_empty() {
            Found::Unknown
        } else {
            Found::Some(all, Confidence::NameMatch, false)
        }
    }

    // ---- Members --------------------------------------------------------

    /// Member `name` of type `ty` or of its supertypes, nearest first.
    pub(crate) fn members(&self, ty: Sym, name: &str, want: Want) -> Found {
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([(ty, true)]);
        let mut incomplete = false;
        let names = if family(self.doc.language().id()) == "jvm" {
            jvm_names(name, want)
        } else {
            vec![(name.to_owned(), want, false)]
        };
        // Kotlin reads a Java property through its getter: `order.status`
        // is `getStatus()` (the field behind it is private, as a rule).
        let getters_first: Vec<(String, Want, bool)> = names[1..]
            .iter()
            .cloned()
            .chain(names.first().cloned())
            .collect();
        let from_kotlin = self.doc.language().id() == "kotlin" && want == Want::Value;
        while let Some((t, certain)) = queue.pop_front() {
            if !seen.insert(t) || seen.len() > 64 {
                continue;
            }
            let ts = self.view.sym(t);
            let names = if from_kotlin && ts.language() == "java" {
                &getters_first
            } else {
                &names
            };
            let path = self.view.path_of(t);
            let scope: Vec<String> = ts.container().map(str::to_owned).collect();
            if ts.kind() == SymbolKind::TypeAlias {
                match self.resolve_type(t.file, &scope, ts.detail()) {
                    Found::Some(v, _, c) => {
                        queue.extend(v.into_iter().take(1).map(|s| (s, certain && c)))
                    }
                    _ => incomplete = true,
                }
                continue;
            }
            for (n, w, derived) in names {
                let mut found = self.view.in_container(t.file, &path, n);
                if *derived {
                    // A getter for a property access, a property for a
                    // getter call: only that kind.
                    let call = matches!(w, Want::Call(_));
                    found.retain(|s| is_callable(self.view.sym(*s).kind()) == call);
                }
                if !found.is_empty() {
                    let picked = self.pick(found, *w);
                    return Found::Some(picked, Confidence::Member, certain);
                }
            }
            for st in ts.supertypes() {
                match self.resolve_type(t.file, &scope, st) {
                    Found::Some(v, _, c) => {
                        queue.extend(v.into_iter().take(1).map(|s| (s, certain && c)))
                    }
                    _ => incomplete = true,
                }
            }
        }
        if incomplete || JVM_OBJECT_MEMBERS.binary_search(&name).is_ok() {
            Found::External
        } else {
            Found::Unknown
        }
    }

    /// The candidates that fit `want`, best first.
    fn pick(&self, cands: Vec<Sym>, want: Want) -> Vec<Sym> {
        let kind = |s: &Sym| self.view.sym(*s).kind();
        match want {
            Want::Call(args) => {
                let calls: Vec<Sym> = cands
                    .iter()
                    .copied()
                    .filter(|s| is_callable(kind(s)))
                    .collect();
                if calls.is_empty() {
                    return cands;
                }
                if let Some(n) = args {
                    let fit: Vec<Sym> = calls
                        .iter()
                        .copied()
                        .filter(|s| self.view.sym(*s).arity().is_none_or(|a| a.accepts(n)))
                        .collect();
                    if !fit.is_empty() {
                        return fit;
                    }
                }
                calls
            }
            Want::Value => {
                let values: Vec<Sym> = cands
                    .iter()
                    .copied()
                    .filter(|s| !is_callable(kind(s)))
                    .collect();
                if values.is_empty() { cands } else { values }
            }
            Want::Any => cands,
        }
    }

    // ---- Types of expressions ----------------------------------------

    /// The type a symbol's declaration gives it: a type is itself (a
    /// static access), a constructor its class, a field or variable its
    /// declared type, a function its return type.
    fn declared_type(&self, s: Sym, certain: bool) -> Found {
        let r = self.view.sym(s);
        if is_type_kind(r.kind()) {
            return Found::Some(vec![s], Confidence::Member, certain);
        }
        let scope: Vec<String> = r.container().map(str::to_owned).collect();
        if r.kind() == SymbolKind::Constructor {
            let (outer, name) = match scope.split_last() {
                Some((n, o)) => (o.iter().map(String::as_str).collect::<Vec<_>>(), n.clone()),
                None => return Found::Unknown,
            };
            let t = self.view.in_container(s.file, &outer, &name);
            return match t.is_empty() {
                true => Found::Unknown,
                false => Found::Some(t, Confidence::Member, certain),
            };
        }
        // A function's detail is its return type, then an extension's
        // receiver.
        let d = r.detail().split(SEP).next().unwrap_or_default();
        if d.is_empty() {
            return Found::Unknown;
        }
        let d = d.strip_suffix("()").unwrap_or(d);
        match self.deeper(|| self.resolve_type(s.file, &scope, d)) {
            Found::Some(v, how, c) => Found::Some(v, how, c && certain),
            other => other,
        }
    }

    /// The type of expression `node` of the current file.
    pub(crate) fn type_of(&self, node: Node<'_>) -> Found {
        self.deeper(|| self.type_of_inner(node))
    }

    fn type_of_inner(&self, node: Node<'_>) -> Found {
        let text = self.text();
        let at = node.start_byte();
        match self.adapter.expr(node, text) {
            Expr::Name(n) => self.type_of_name(n),
            Expr::Member { receiver, name } => {
                let name = text_of(name, text);
                match self.member_of(receiver, name, Want::Value, at) {
                    Found::Some(m, _, c) => self.declared_type(m[0], c),
                    other => other,
                }
            }
            Expr::Call {
                receiver: Some(r),
                name,
                args,
            } => {
                let name = text_of(name, text);
                match self.member_of(r, name, Want::Call(args), at) {
                    Found::Some(m, _, c) => self.declared_type(m[0], c),
                    other => other,
                }
            }
            Expr::Call {
                receiver: None,
                name,
                args,
            } => match self.bare(name, Want::Call(args)) {
                Found::Some(m, _, c) => self.declared_type(m[0], c),
                other => other,
            },
            Expr::New(t) | Expr::Cast(t) => self.resolve_type(CUR, &self.scope_at(at), &t),
            Expr::Inner(n) => self.type_of(n),
            Expr::This => match self.enclosing_types(at).first() {
                Some(t) => Found::Some(vec![*t], Confidence::SameFile, true),
                None => Found::Unknown,
            },
            Expr::Super => self.super_type(at),
            Expr::External => Found::External,
            Expr::Unknown => Found::Unknown,
        }
    }

    /// The enclosing type's first supertype in the workspace.
    fn super_type(&self, at: usize) -> Found {
        let Some(t) = self.enclosing_types(at).first().copied() else {
            return Found::Unknown;
        };
        let ts = self.view.sym(t);
        let scope: Vec<String> = ts.container().map(str::to_owned).collect();
        let mut external = false;
        for st in ts.supertypes() {
            match self.resolve_type(t.file, &scope, st) {
                Found::Some(v, how, c) => return Found::Some(v, how, c),
                Found::External => external = true,
                Found::Unknown => {}
            }
        }
        if external || ts.supertypes().next().is_none() {
            Found::External
        } else {
            Found::Unknown
        }
    }

    /// The type of a name used as a value: a local's declared type, a
    /// field's, or a type itself (a static access).
    fn type_of_name(&self, n: Node<'_>) -> Found {
        let text = self.text();
        let name = text_of(n, text);
        let uses = occurrences(self.doc, name);
        if let Some((decl, _)) = local_declaration(n, &uses, false) {
            return match self.adapter.binding_type(decl, text) {
                Some(Typed::Name(t)) => self.resolve_type(CUR, &self.scope_at(n.start_byte()), &t),
                Some(Typed::Init(e)) => self.type_of(e),
                None => Found::Unknown,
            };
        }
        match self.bare(n, Want::Value) {
            Found::Some(m, _, c) => self.declared_type(m[0], c),
            other => other,
        }
    }

    // ---- Names on their own --------------------------------------------

    /// A name on its own (no receiver), not a local: a member of the
    /// enclosing types (and their supertypes), then what the file sees at
    /// its top. A call of a type is its constructor that fits.
    pub(crate) fn bare(&self, n: Node<'_>, want: Want) -> Found {
        let text = self.text();
        let name = text_of(n, text);
        let at = n.start_byte();
        if let Want::Call(_) = want
            && !self.adapter.calls_see_members()
        {
            return self.free_function(name, at);
        }
        let mut external = false;
        for t in self.enclosing_types(at) {
            match self.members(t, name, want) {
                Found::Some(m, _, c) => return Found::Some(m, Confidence::Member, c),
                Found::External => external = true,
                Found::Unknown => {}
            }
        }
        let scope = self.scope_at(at);
        let keep = |s: SymbolRef<'_>| match want {
            // A call is a function, or a type (a constructor call).
            Want::Call(_) => is_callable(s.kind()) || is_type_kind(s.kind()),
            _ => true,
        };
        match self.top(CUR, &scope, name, &keep) {
            Found::Some(v, how, c) => match want {
                Want::Call(args) if v.iter().all(|s| is_type_kind(self.view.sym(*s).kind())) => {
                    self.constructor(v[0], args, how, c)
                }
                _ => Found::Some(self.pick(v, want), how, c),
            },
            Found::External => Found::External,
            Found::Unknown if external => Found::External,
            Found::Unknown => Found::Unknown,
        }
    }

    /// A call with no receiver in a language where it is only ever a
    /// function (PHP): a function of the file, an imported one, one of the
    /// file's namespace, then one of the global namespace. A name the
    /// workspace defines no function for is the language's or a library's.
    /// Several definitions of one name (declared conditionally) are not
    /// certain.
    fn free_function(&self, name: &str, at: usize) -> Found {
        let keep = |s: SymbolRef<'_>| s.kind() == SymbolKind::Function;
        let found = match self.top(CUR, &self.scope_at(at), name, &keep) {
            Found::Unknown if !self.view.cur.package().is_empty() => {
                let mut global = Vec::new();
                for f in self.view.in_package("") {
                    global.extend(
                        self.view
                            .in_container(f, &[], name)
                            .into_iter()
                            .filter(|s| keep(self.view.sym(*s))),
                    );
                }
                Found::some(global, Confidence::SamePackage)
            }
            other => other,
        };
        match found {
            Found::Some(v, how, c) => {
                let certain = c && v.len() == 1;
                Found::Some(v, how, certain)
            }
            Found::External | Found::Unknown => Found::External,
        }
    }

    /// What a call of type `t` with `args` arguments goes to: the
    /// constructor that fits, else the type itself (Kotlin's primary
    /// constructor is the class).
    fn constructor(&self, t: Sym, args: Option<usize>, how: Confidence, certain: bool) -> Found {
        let ts = self.view.sym(t);
        let path = self.view.path_of(t);
        let ctors: Vec<Sym> = self
            .view
            .in_container(t.file, &path, ts.name())
            .into_iter()
            .chain(self.view.in_container(t.file, &path, "constructor"))
            .filter(|s| self.view.sym(*s).kind() == SymbolKind::Constructor)
            .collect();
        let fit: Vec<Sym> = ctors
            .iter()
            .copied()
            .filter(|s| args.is_none_or(|n| self.view.sym(*s).arity().is_none_or(|a| a.accepts(n))))
            .collect();
        if !fit.is_empty() {
            return Found::Some(fit, how, certain);
        }
        if ctors.is_empty() || ts.language() == "kotlin" {
            return Found::Some(vec![t], how, certain);
        }
        Found::Some(ctors, how, certain)
    }

    /// A Kotlin extension function `name` in scope at byte `at`: what
    /// `x.name()` is when `x`'s type doesn't declare it. Never certain: the
    /// receiver type it extends is not checked.
    fn extension(&self, at: usize, name: &str) -> Found {
        let keep = |s: SymbolRef<'_>| {
            is_callable(s.kind()) && s.container().next().is_none() && s.detail().contains(SEP)
        };
        match self.top(CUR, &self.scope_at(at), name, &keep) {
            Found::Some(v, how, _) => Found::Some(v, how, false),
            _ => Found::Unknown,
        }
    }

    /// Member `name` of `receiver`'s type, or an extension function of
    /// that name in scope.
    fn member_of(&self, receiver: Node<'_>, name: &str, want: Want, at: usize) -> Found {
        match self.type_of(receiver) {
            Found::Some(t, _, c) => match self.members(t[0], name, want) {
                Found::Some(m, how, mc) => Found::Some(m, how, c && mc),
                Found::Unknown => match self.extension(at, name) {
                    Found::Unknown => {
                        // A top-level function the index has (an extension
                        // it can't tell is one): a guess.
                        let keep = |s: SymbolRef<'_>| {
                            is_callable(s.kind()) && s.container().next().is_none()
                        };
                        match self.top(CUR, &self.scope_at(at), name, &keep) {
                            Found::Some(v, how, _) => Found::Some(v, how, false),
                            _ => Found::Unknown,
                        }
                    }
                    found => found,
                },
                // A member a workspace class may get by magic (PHP's
                // facades and `__callStatic`) is not known, not external.
                Found::External if self.adapter.magic_members(receiver) => Found::Unknown,
                Found::External => match self.extension(at, name) {
                    Found::Unknown => Found::External,
                    found => found,
                },
            },
            Found::External => match self.extension(at, name) {
                Found::Unknown => Found::External,
                found => found,
            },
            Found::Unknown => Found::Unknown,
        }
    }

    /// The definition of the identifier `node` (not a declaration, not a
    /// local).
    pub(crate) fn definition(&self, node: Node<'_>) -> Found {
        let text = self.text();
        let name = text_of(node, text);
        match self.adapter.site(node, text) {
            Site::Path {
                path,
                import,
                member,
            } => {
                if !import {
                    return Found::External;
                }
                if member {
                    return self.qualified(&path, &|_| true);
                }
                self.qualified(&path, &|_| true)
            }
            Site::Type { qualifier, ctor } => {
                let full = match &qualifier {
                    Some(q) => format!("{q}.{name}"),
                    None => name.to_owned(),
                };
                match (
                    ctor,
                    self.resolve_type(CUR, &self.scope_at(node.start_byte()), &full),
                ) {
                    // `new T(…)`, `: T(…)`: the constructor that fits.
                    (Some(args), Found::Some(types, how, certain)) => {
                        self.constructor(types[0], Some(args), how, certain)
                    }
                    (_, found) => found,
                }
            }
            Site::Member { receiver, args } => {
                let reference = receiver
                    .parent()
                    .is_some_and(|p| p.kind().contains("reference"));
                let want = match args {
                    Some(n) => Want::Call(Some(n)),
                    None if reference => Want::Any,
                    None => Want::Value,
                };
                self.member_of(receiver, name, want, node.start_byte())
            }
            Site::Variable => Found::External,
            Site::Bare { args } => {
                let want = match args {
                    Some(n) => Want::Call(Some(n)),
                    None => Want::Value,
                };
                self.bare(node, want)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_members_are_sorted() {
        assert!(JVM_OBJECT_MEMBERS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn jvm_property_names() {
        let names = |n: &str, w: Want| -> Vec<String> {
            jvm_names(n, w).into_iter().map(|(n, _, _)| n).collect()
        };
        assert_eq!(
            names("getTotal", Want::Call(Some(0))),
            ["getTotal", "total"]
        );
        assert_eq!(
            names("total", Want::Value),
            ["total", "getTotal", "isTotal"]
        );
        assert_eq!(names("get", Want::Call(Some(1))), ["get"]);
    }
}
