// SPDX-License-Identifier: Apache-2.0

//! Per-language adapters for the resolver ([`crate::resolve`], #574): what
//! the syntax tree of one language says about packages, imports, declared
//! types and the shape of an expression. The resolver itself is the same
//! for every language; an adapter only reads trees.
//!
//! - At **index time** ([`Adapter::facts`], [`Adapter::detail`]): the
//!   file's package and imports, a type's supertypes, a field's or a
//!   function's declared type and a callable's arity. They are stored with
//!   the file's symbols, so a lookup in another file reads no text.
//! - At **query time** ([`Adapter::site`], [`Adapter::expr`],
//!   [`Adapter::binding_type`]): where the identifier under the cursor is
//!   (a bare name, `receiver.name`, a type, an import path), the shape of a
//!   receiver expression, and the declared type of a local.
//!
//! Java, Kotlin and PHP have adapters; the other languages keep the name-based
//! heuristics of [`crate::nav`] until theirs land. Rust adds its scoping
//! rules to those heuristics ([`rust`], #1260).

mod java;
mod kotlin;
mod php;
pub(crate) mod rust;

use coqo_syntax::SymbolKind;
use coqo_syntax::tree_sitter::Node;

use crate::file::Arity;

/// Bumped whenever what an adapter stores changes, so saved indexes are
/// rebuilt ([`crate::persist::queries_hash`]).
pub(crate) const ADAPTERS_VERSION: u32 = 2;

/// A file's package and imports.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    pub package: String,
    pub imports: Vec<ImportFact>,
}

#[derive(Debug)]
pub(crate) struct ImportFact {
    pub path: String,
    pub alias: Option<String>,
    pub wildcard: bool,
    pub is_static: bool,
}

/// Where an identifier is.
#[derive(Debug)]
pub(crate) enum Site<'t> {
    /// A part of an import's or the package's path: `path` up to and
    /// including the identifier.
    Path {
        path: String,
        /// In an import (not the package declaration).
        import: bool,
        /// A static import's last part (a member, not a type).
        member: bool,
    },
    /// A type name, with what qualifies it (`shop.api` in
    /// `shop.api.Priced`, `Outer` in `Outer.Inner`). `ctor` holds the
    /// argument count when the type is instantiated (`new T(a, b)`).
    Type {
        qualifier: Option<String>,
        ctor: Option<usize>,
    },
    /// `receiver.name`; `args` when it is called.
    Member {
        receiver: Node<'t>,
        args: Option<usize>,
    },
    /// A name on its own: a local, a member of an enclosing type, an
    /// imported or package-level name, a type. `args` when it is called.
    Bare { args: Option<usize> },
    /// A variable (PHP's `$name`): never the name of a definition.
    Variable,
}

/// The shape of an expression, as far as its type goes.
#[derive(Debug)]
pub(crate) enum Expr<'t> {
    /// A name on its own.
    Name(Node<'t>),
    /// `receiver.name`, not called.
    Member {
        receiver: Node<'t>,
        name: Node<'t>,
    },
    /// `receiver.name(…)` or `name(…)`.
    Call {
        receiver: Option<Node<'t>>,
        name: Node<'t>,
        args: Option<usize>,
    },
    /// `new T(…)`: the type as written.
    New(String),
    /// `(T) x`, `x as T`.
    Cast(String),
    /// Parentheses, `x!!`: the type of the inner expression.
    Inner(Node<'t>),
    This,
    Super,
    /// A literal of a library type (a string).
    External,
    Unknown,
}

/// How a local's type is known.
#[derive(Debug)]
pub(crate) enum Typed<'t> {
    /// Written down.
    Name(String),
    /// The type of its initializer (`var x = new T()`, `val x = T()`).
    Init(Node<'t>),
}

/// A language's adapter. See the module docs.
pub(crate) trait Adapter: Sync {
    /// The file's package and imports.
    fn facts(&self, root: Node<'_>, text: &str) -> Facts;
    /// A definition's detail ([`crate::SymbolRef::detail`]) and arity.
    fn detail(&self, def: Node<'_>, kind: SymbolKind, text: &str) -> (String, Option<Arity>);
    /// Where identifier `ident` is.
    fn site<'t>(&self, ident: Node<'t>, text: &str) -> Site<'t>;
    /// The shape of expression `node`.
    fn expr<'t>(&self, node: Node<'t>, text: &str) -> Expr<'t>;
    /// The type of the local or parameter whose declaring identifier is
    /// `decl`.
    fn binding_type<'t>(&self, decl: Node<'t>, text: &str) -> Option<Typed<'t>>;
    /// Whether a name is one the language brings in without an import
    /// (`String`, `List`, `println`): never the workspace's, unless the
    /// file's scope says so first.
    fn implicit(&self, name: &str) -> bool;
    /// Whether a call with no receiver may be a member of the enclosing
    /// types (Java, Kotlin). In PHP it never is: `time()` inside a class
    /// with a method `time` calls the function, and a function the
    /// workspace doesn't define is the language's or a library's.
    fn calls_see_members(&self) -> bool {
        true
    }
    /// Whether the package-less (global) scope is one across every folder
    /// (PHP's global namespace), not one per folder (Java's default
    /// package).
    fn global_package_spans_folders(&self) -> bool {
        false
    }
    /// Whether a dotted type name may be `Outer.Inner` (Java, Kotlin). In
    /// PHP it is always a namespace path.
    fn nested_types(&self) -> bool {
        true
    }
    /// Whether a member that `receiver`'s workspace type and its known
    /// supertypes don't declare may still be there by magic, so it is
    /// unknown rather than a library's: PHP's `Foo::m()` (a facade,
    /// `__callStatic`).
    fn magic_members(&self, _receiver: Node<'_>) -> bool {
        false
    }
}

/// The adapter of language `id`, if it has one.
pub(crate) fn adapter(id: &str) -> Option<&'static dyn Adapter> {
    match id {
        "java" => Some(&java::Java),
        "kotlin" => Some(&kotlin::Kotlin),
        "php" => Some(&php::Php),
        _ => None,
    }
}

/// The node of symbol `s`'s whole definition: the innermost node around
/// its name that starts where the definition does.
pub(crate) fn definition_node<'t>(root: Node<'t>, s: &coqo_syntax::Symbol) -> Option<Node<'t>> {
    let mut n = root.descendant_for_byte_range(s.name_range.start, s.name_range.end)?;
    loop {
        if n.start_byte() == s.range.start && n.end_byte() >= s.range.end {
            return Some(n);
        }
        n = n.parent()?;
        if n.start_byte() < s.range.start {
            return None;
        }
    }
}

/// The text of `n`.
pub(crate) fn text_of<'a>(n: Node<'_>, text: &'a str) -> &'a str {
    &text[n.byte_range()]
}

/// The text of `n` without whitespace (`shop . model` is `shop.model`).
pub(crate) fn compact(n: Node<'_>, text: &str) -> String {
    text_of(n, text)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// The named children of `n`.
pub(crate) fn named_children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

/// The children of `n`, named or not.
pub(crate) fn children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

/// The nearest ancestor of `n` (itself excluded) of kind `kind`.
pub(crate) fn ancestor<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut p = n.parent();
    while let Some(x) = p {
        if x.kind() == kind {
            return Some(x);
        }
        p = x.parent();
    }
    None
}
