// SPDX-License-Identifier: Apache-2.0

//! Rust's scoping rules for the name ranking of [`crate::nav`] (#1260).
//! Rust has no resolver adapter: these rules only drop the definitions a
//! name *can't* be by Rust's rules, and say which one a path names.
//!
//! - **Associated items** (a method, an associated function, type or
//!   constant: anything inside an `impl` or a `trait`) are reached through
//!   a path (`Type::new`, `Self::Future`) or a receiver (`x.call()`), never
//!   by a bare name.
//! - **A path's qualifier** names a type (`Route::new`: an item of an `impl
//!   Route<E>`, generics and lifetimes aside), `Self` (the enclosing `impl`;
//!   an associated type only from that very block), a module
//!   (`directory::module`: the file `directory.rs`, a folder `directory/`
//!   or an inline `mod directory`) or a generic parameter in scope (`T::X`:
//!   only a language server knows).
//! - **Scopes:** an item inside an inline `mod` (`mod tests`) or a function
//!   body (a fn-local `macro_rules!`) is not visible outside it. Each file
//!   is a module of its own, so "the same folder" is no package.
//! - **Namespaces:** `name!` is a macro and `name(` never is; a name right
//!   before `::` is a type or a module, never a function.
//! - **The prelude** (`Ok`, `Err`, `Some`, `None`, `Vec`, …) is the
//!   standard library's unless the file defines or imports that name.

use std::ops::Range;

use coqo_syntax::tree_sitter::Node;
use coqo_syntax::{Symbol, SymbolKind};

use crate::file::{FileSymbols, SymbolRef};

/// The language id the rules apply to.
pub(crate) const ID: &str = "rust";

/// The type an `impl` block's name stands for: `Route<E>` is `Route`,
/// `&'a mut dyn Foo<T> + Send` is `Foo`, `crate::a::Ctx<'a>` is `Ctx`.
pub(crate) fn base_type(name: &str) -> &str {
    let mut s = name.trim();
    loop {
        let before = s;
        s = s.trim_start_matches('&').trim_start();
        if let Some(rest) = s.strip_prefix('\'') {
            // A lifetime: `'a mut Foo`.
            s = rest
                .trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')
                .trim_start();
        }
        for kw in ["mut ", "dyn ", "impl "] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim_start();
            }
        }
        if s == before {
            break;
        }
    }
    let end = s.find(['<', ' ', '+', '(']).unwrap_or(s.len());
    let s = &s[..end];
    s.rsplit("::").next().unwrap_or(s)
}

/// Names the prelude brings into every module (Rust 2021), and the
/// standard macros' names are not here: a macro is matched by `!`.
const PRELUDE: &[&str] = &[
    "Ok",
    "Err",
    "Some",
    "None",
    "Option",
    "Result",
    "Box",
    "Vec",
    "String",
    "ToString",
    "ToOwned",
    "Clone",
    "Copy",
    "Send",
    "Sync",
    "Sized",
    "Unpin",
    "Drop",
    "Fn",
    "FnMut",
    "FnOnce",
    "Default",
    "Iterator",
    "IntoIterator",
    "DoubleEndedIterator",
    "ExactSizeIterator",
    "Extend",
    "From",
    "Into",
    "TryFrom",
    "TryInto",
    "AsRef",
    "AsMut",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "FromIterator",
];

/// Variants of the prelude's enums: no glob import of the workspace's
/// shadows them in practice.
const PRELUDE_VARIANTS: &[&str] = &["Ok", "Err", "Some", "None"];

/// Whether `word` is a whole word of `line`.
fn mentions(line: &str, word: &str) -> bool {
    !word.is_empty()
        && line.match_indices(word).any(|(at, _)| {
            let ok = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            ok(line[..at].chars().next_back()) && ok(line[at + word.len()..].chars().next())
        })
}

/// Where a name is used, as the rules read it.
pub(crate) struct Site<'a> {
    /// The text before `::` or `.` right before the name.
    pub qualifier: Option<&'a str>,
    /// The qualifier is a path (`a::name`), not a receiver (`a.name`).
    pub path: bool,
    /// `name(…)`: a call.
    pub call: bool,
    /// `name!`: a macro.
    pub bang: bool,
    /// `name::…`: a path segment.
    pub segment: bool,
    /// A field's name in a struct expression or pattern (`Foo { name: … }`).
    pub field: bool,
    /// The innermost `impl` or `trait` around the use: its type and range.
    pub own_impl: Option<(&'a str, Range<usize>)>,
    /// Where the use is.
    pub offset: usize,
    /// The file's `use` lines.
    pub imports: &'a [&'a str],
}

impl<'a> Site<'a> {
    /// The site of identifier `node` in `text`, with the file's own symbols
    /// and `use` lines.
    pub fn new(
        node: Node<'_>,
        text: &'a str,
        own: &'a [Symbol],
        qualifier: Option<&'a str>,
        imports: &'a [&'a str],
    ) -> Self {
        let range = node.byte_range();
        let before = text[..range.start].trim_end();
        let after = text[range.end..].trim_start();
        let offset = range.start;
        let own_impl = own
            .iter()
            .filter(|s| {
                matches!(s.kind, SymbolKind::Impl | SymbolKind::Trait)
                    && s.range.start <= offset
                    && offset < s.range.end
            })
            .min_by_key(|s| s.range.len())
            .map(|s| (base_type(&s.name), s.range.clone()));
        Self {
            qualifier,
            path: qualifier.is_some() && before.ends_with("::"),
            call: after.starts_with('(') || after.starts_with("::<"),
            bang: after.starts_with('!') && !after.starts_with("!="),
            segment: after.starts_with("::") && !after.starts_with("::<"),
            field: qualifier.is_none() && node.kind() == "field_identifier",
            own_impl,
            offset,
            imports,
        }
    }

    fn imported(&self, word: &str) -> bool {
        self.imports.iter().any(|l| mentions(l, word))
    }
}

/// The text of each `use` declaration of `doc`, at any depth: what the
/// rules read as the file's imports (a `use` may span lines).
pub(crate) fn use_lines<'t>(root: Node<'_>, text: &'t str) -> Vec<&'t str> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "use_declaration" {
            out.push(&text[n.byte_range()]);
            continue;
        }
        // Items hold `use`s; expressions rarely do.
        if matches!(
            n.kind(),
            "source_file" | "mod_item" | "declaration_list" | "function_item" | "block"
        ) {
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
    }
    out
}

/// The crates whose items are never the workspace's.
const STD: &[&str] = &["std", "core", "alloc"];

/// Whether the file imports `name` from the standard library (`use
/// std::future::ready`, `use std::{future::ready, …}`) and from nowhere
/// else.
pub(crate) fn from_std(name: &str, imports: &[&str]) -> bool {
    let is_std = |l: &str| {
        let path = l
            .split_once("use ")
            .map_or(l, |(_, p)| p)
            .trim_start()
            .trim_start_matches("::");
        STD.iter().any(|k| {
            path.strip_prefix(k)
                .is_some_and(|rest| rest.starts_with("::"))
        })
    };
    let (std, other): (Vec<&str>, Vec<&str>) = imports
        .iter()
        .filter(|l| mentions(l, name))
        .partition(|l| is_std(l));
    !std.is_empty() && other.is_empty()
}

/// Whether `name` used at `node` is the prelude's: not defined in the file
/// (`own`) and not imported by name (nor by a glob, for a non-variant).
pub(crate) fn prelude(name: &str, site: &Site<'_>, own: &[Symbol]) -> bool {
    if site.qualifier.is_some() || site.bang || !PRELUDE.contains(&name) {
        return false;
    }
    if own
        .iter()
        .any(|s| s.name == name && s.kind != SymbolKind::Impl)
    {
        return false;
    }
    let glob = site.imports.iter().any(|l| l.contains("::*"));
    !site.imported(name) && (PRELUDE_VARIANTS.contains(&name) || !glob)
}

/// Whether the qualifier of `node` is a generic parameter in scope there
/// (`T::Rejection` in `impl<T> … { … }`): a trait's associated item, which
/// only a language server can follow.
pub(crate) fn generic_qualifier(node: Node<'_>, text: &str, q: &str) -> bool {
    let mut n = node.parent();
    while let Some(p) = n {
        if let Some(params) = p.child_by_field_name("type_parameters") {
            let mut c = params.walk();
            for param in params.named_children(&mut c) {
                let name = param
                    .child_by_field_name("name")
                    .or_else(|| (param.kind() == "type_identifier").then_some(param));
                if name.is_some_and(|n| &text[n.byte_range()] == q) {
                    return true;
                }
            }
        }
        n = p.parent();
    }
    false
}

/// A scope a definition is inside, outermost first: its kind and, in the
/// file of the use, its range.
#[derive(Clone, Debug)]
pub(crate) struct Scope {
    pub name: String,
    pub kind: Option<SymbolKind>,
    pub range: Option<Range<usize>>,
}

/// The scopes around `s`, one of the file's own symbols.
pub(crate) fn own_scopes(own: &[Symbol], s: &Symbol) -> Vec<Scope> {
    let mut out: Vec<&Symbol> = own
        .iter()
        .filter(|t| {
            t.range.start <= s.range.start && s.range.end <= t.range.end && t.range != s.range
        })
        .collect();
    out.sort_by_key(|t| std::cmp::Reverse(t.range.len()));
    out.into_iter()
        .map(|t| Scope {
            name: t.name.clone(),
            kind: Some(t.kind),
            range: Some(t.range.clone()),
        })
        .collect()
}

/// The scopes around `r`, a symbol of `file` (another file): by its
/// container path, each matched to the symbol of that name whose lines
/// hold `r`'s.
pub(crate) fn index_scopes(file: &FileSymbols, r: SymbolRef<'_>) -> Vec<Scope> {
    let path: Vec<&str> = r.container().collect();
    let (a, b) = r.lines();
    (0..path.len())
        .map(|i| {
            let kind = file
                .iter()
                .filter(|t| {
                    let (ta, tb) = t.lines();
                    t.name() == path[i]
                        && ta <= a
                        && b <= tb
                        && t.container().eq(path[..i].iter().copied())
                })
                .min_by_key(|t| t.lines().1 - t.lines().0)
                .map(|t| t.kind());
            Scope {
                name: path[i].to_owned(),
                kind,
                range: None,
            }
        })
        .collect()
}

/// The type whose name every use of `s` (one of `own`, the symbols of
/// `doc`) has to name: an item of an `impl` or an enum that no receiver
/// reaches (an associated function without `self`, a constant, a type, a
/// variant) is used as `Type::name`, or as `Self::name` inside an `impl`
/// of that type. `None` for anything else.
pub(crate) fn path_only_owner(
    doc: &coqo_syntax::Document,
    own: &[Symbol],
    s: &Symbol,
) -> Option<String> {
    let scopes = own_scopes(own, s);
    let inner = scopes.last()?;
    if !matches!(inner.kind, Some(SymbolKind::Impl | SymbolKind::Enum)) {
        return None;
    }
    if matches!(s.kind, SymbolKind::Method | SymbolKind::Function) {
        let def = crate::lang::definition_node(doc.tree().root_node(), s)?;
        let params = def.child_by_field_name("parameters")?;
        let mut c = params.walk();
        if params.named_children(&mut c).any(|p| {
            // `&self`, or `self: Pin<&mut Self>`.
            p.kind() == "self_parameter"
                || p.child_by_field_name("pattern")
                    .is_some_and(|n| n.kind() == "self")
        }) {
            return None;
        }
    }
    let owner = base_type(&inner.name);
    owner
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_')
        .then(|| owner.to_owned())
}

/// Whether the name at byte `at` of `text` follows `owner::` or `Self::`
/// (`Route::new`, `Route::<E>::new`).
pub(crate) fn path_names(text: &str, at: usize, owner: &str) -> bool {
    let Some(before) = text[..at].trim_end().strip_suffix("::") else {
        return false;
    };
    let mut before = before.trim_end();
    // Turbofish: `Route::<E>::new`.
    if before.ends_with('>')
        && let Some(open) = before.rfind("::<")
    {
        before = before[..open].trim_end();
    }
    let word_start = before
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    let q = &before[word_start..];
    q == owner || q == "Self"
}

/// A candidate definition, as the rules read it.
pub(crate) struct Cand<'a> {
    pub kind: SymbolKind,
    /// Its scopes, outermost first ([`own_scopes`], [`index_scopes`]).
    pub scopes: &'a [Scope],
    /// Its whole range, when it is in the file of the use.
    pub range: Option<Range<usize>>,
    /// Its file's path.
    pub path: &'a str,
}

fn is_type(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::Trait
            | SymbolKind::TypeAlias
            | SymbolKind::Class
            | SymbolKind::Interface
    )
}

/// Whether a module path qualifier `q` names the module `c` is in: its file
/// (`q.rs`, `q/mod.rs`), a folder of its path, or an inline `mod q`.
fn in_module(c: &Cand<'_>, q: &str) -> bool {
    c.scopes
        .iter()
        .any(|s| s.kind == Some(SymbolKind::Module) && s.name == q)
        || c.path.split('/').any(|part| {
            part.strip_suffix(".rs")
                .is_some_and(|stem| stem == q && !matches!(stem, "mod" | "lib" | "main"))
                || part == q
        })
}

/// Whether the use at `site` may be candidate `c`, and how much it ranks
/// up: `None` when Rust's rules rule it out.
pub(crate) fn judge(site: &Site<'_>, c: &Cand<'_>) -> Option<i32> {
    let inner = c.scopes.last();
    let inner_kind = inner.and_then(|s| s.kind);
    // An associated item: in an `impl` or a `trait`.
    let assoc = matches!(inner_kind, Some(SymbolKind::Impl | SymbolKind::Trait));
    let owner = inner.map(|s| base_type(&s.name));
    // Macros live in their own namespace.
    if site.bang != (c.kind == SymbolKind::Macro) {
        return None;
    }
    // `name::…` is a type or a module.
    if site.segment && !(is_type(c.kind) || c.kind == SymbolKind::Module) {
        return None;
    }
    match (site.qualifier, site.path) {
        // `self.name`, `Self::name`: an item of the enclosing impl's type.
        (Some("self"), false) | (Some("Self"), true) => {
            let variant = c.kind == SymbolKind::EnumMember;
            let field = c.kind == SymbolKind::Field && !site.path;
            if !(assoc || variant || field) {
                return None;
            }
            let Some((own_type, own_range)) = &site.own_impl else {
                return Some(0);
            };
            // `Self::Future` is that very block's associated type (or its
            // trait's, which is not indexed).
            if c.kind == SymbolKind::TypeAlias {
                return c
                    .range
                    .as_ref()
                    .is_some_and(|r| own_range.start <= r.start && r.end <= own_range.end)
                    .then_some(50);
            }
            if owner == Some(own_type) {
                Some(50)
            } else if inner_kind == Some(SymbolKind::Trait) && !variant {
                Some(0)
            } else {
                None
            }
        }
        // A receiver (`x.name`) of a type unknown here: `x.name(…)` is a
        // method, `x.name` a field.
        (Some(_), false) => {
            let fits = if site.call {
                assoc && c.kind != SymbolKind::Field
            } else {
                c.kind == SymbolKind::Field
            };
            fits.then_some(0)
        }
        // `crate::name`, `super::name`, `self::name`: a module's item.
        (Some("crate" | "super" | "self"), true) => (!assoc).then_some(0),
        // `Type::name`: an item of that type (generics aside), or a variant.
        // A trait's method may be reached through a type that implements it
        // (`AwsConfig::try_load`), below the type's own items.
        (Some(q), true) if q.starts_with(char::is_uppercase) => {
            let of_type = assoc || inner_kind == Some(SymbolKind::Enum);
            if of_type && owner == Some(q) {
                Some(50)
            } else if inner_kind == Some(SymbolKind::Trait) && c.kind != SymbolKind::TypeAlias {
                Some(0)
            } else {
                None
            }
        }
        // `module::name`: an item of that module.
        (Some(q), true) => (!assoc && in_module(c, q)).then_some(50),
        // A bare name: never an associated item; an enum variant only once
        // imported; an item of a nested module or a function only inside it.
        (None, _) => {
            // A field only in `Foo { name: … }`, and nothing else there.
            if site.field != (c.kind == SymbolKind::Field) {
                return None;
            }
            if assoc {
                return None;
            }
            if c.kind == SymbolKind::EnumMember
                && !owner.is_some_and(|o| site.imported(o))
                && !site.imports.iter().any(|l| l.contains("::*"))
            {
                return None;
            }
            visible(site, c).then_some(0)
        }
    }
}

/// Whether an item (not associated) is visible at `site` by its bare name:
/// its innermost inline module or function holds the use, or the file
/// imports that module.
fn visible(site: &Site<'_>, c: &Cand<'_>) -> bool {
    let Some(scope) = c.scopes.iter().rev().find(|s| {
        matches!(
            s.kind,
            Some(SymbolKind::Module | SymbolKind::Function | SymbolKind::Method)
        )
    }) else {
        return true;
    };
    match &scope.range {
        // In this file: inside that scope.
        Some(r) => r.start <= site.offset && site.offset < r.end,
        // Another file's fn-local item is never visible; an inline module's
        // only through an import of it.
        None => scope.kind == Some(SymbolKind::Module) && site.imported(&scope.name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_types_drop_generics_lifetimes_and_paths() {
        assert_eq!(base_type("Route<E>"), "Route");
        assert_eq!(base_type("Context<'a>"), "Context");
        assert_eq!(base_type("&'a mut dyn Foo<T> + Send"), "Foo");
        assert_eq!(base_type("crate::a::Ctx<'a>"), "Ctx");
        assert_eq!(base_type("Next"), "Next");
    }
}
