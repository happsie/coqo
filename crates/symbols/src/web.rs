// SPDX-License-Identifier: Apache-2.0

//! The web family's rules (TypeScript, TSX, JavaScript; #1262): what a
//! file imports, requires and exports, and which definition a name refers
//! to through them. No language server, no type inference.
//!
//! - **Facts** ([`facts`]), at index time: every `import` (default, named,
//!   renamed, namespace, `import x = require(…)`), every top-level
//!   `require` binding (`const x = require('./x')`, `const { a } =
//!   require(…)`), and every export (`export { a as b }`, `export { a } from
//!   …`, `export * from …`, `export default x`, `module.exports = …`). They
//!   are stored as the file's import records, each with its module
//!   specifier, so a lookup in another file reads no text.
//! - **Specifiers**: a relative one (`./cart`, `../util/index.js`) is a
//!   path, tried with the family's extensions and `index` files. A bare one
//!   (`react`, `@nestjs/common`) is a package: outside the workspace,
//!   unless a folder of that name with an `index` file is in it (a
//!   monorepo's package), which is a likely match, never a certain one.
//! - **Names** ([`Web::definition`]): a name on its own is the innermost
//!   visible definition of the file (a block-scoped class stays in its
//!   block), else what its import binding names, else a global. It is
//!   never a class member: JavaScript has no implicit `this`. In a module,
//!   a name defined nowhere and imported from nowhere is a global, so it
//!   links to nothing.
//! - **Members**: `ns.f` through a namespace import or a `require`d module
//!   is that module's export `f`; `Cart.of` and `config.load` are members
//!   of the class or object literal the name resolves to; `this.m` is a
//!   member of the enclosing class or of the classes it extends. Any other
//!   receiver's type is unknown.
//!
//! What it can't see: a receiver's type (`app.actionManager.run()`),
//! interface dispatch, calls by string (`obj[name]()`) and visitor tables.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use coqo_syntax::tree_sitter::Node;
use coqo_syntax::{Document, Symbol, SymbolKind};

use crate::file::{FileSymbols, FileSymbolsBuilder, IMPORT_WILDCARD, SEP};
use crate::index::FileKey;
use crate::lang::{definition_node, named_children, text_of};
use crate::nav::{Confidence, local_declaration, occurrences};
use crate::resolve::{CUR, FileId, Found, Sym, View, is_callable};

/// An import record is an export (`export { a as b }`).
const EXPORT: u8 = 4;
/// A `require(…)` binding: the whole module's value is its default.
const REQUIRE: u8 = 8;
/// Marks a file as a module (it imports or exports), with no binding.
const MODULE: u8 = 16;

/// A binding of a file: an import, a `require` or an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding<'a> {
    /// The module specifier (`./cart`, `react`); empty for an export of
    /// the file's own name.
    pub spec: &'a str,
    /// The name in the source module (`default`, `*` for the whole module,
    /// or a name); for an export of the file's own name, that name.
    pub from: &'a str,
    /// The name it has here: the local name of an import, the exported
    /// name of an export.
    pub name: &'a str,
    pub export: bool,
    pub require: bool,
    /// `export * from …`.
    pub wildcard: bool,
}

/// The bindings of a web file.
pub(crate) fn bindings(f: &FileSymbols) -> Vec<Binding<'_>> {
    let parts = f.parts();
    let arena = parts.arena;
    let slice = |(s, l): (u32, u32)| &arena[s as usize..s as usize + l as usize];
    parts
        .imports
        .iter()
        .filter(|r| r.flags & MODULE == 0)
        .map(|r| {
            let path = slice(r.path);
            let (spec, from) = path.split_once(SEP).unwrap_or((path, ""));
            Binding {
                spec,
                from,
                name: slice(r.alias),
                export: r.flags & EXPORT != 0,
                require: r.flags & REQUIRE != 0,
                wildcard: r.flags & IMPORT_WILDCARD != 0,
            }
        })
        .collect()
}

/// Whether a web file is a module: it imports, requires or exports.
pub(crate) fn is_module(f: &FileSymbols) -> bool {
    !f.parts().imports.is_empty()
}

// ---- Facts -----------------------------------------------------------------

struct Facts<'b> {
    out: &'b mut FileSymbolsBuilder,
    module: bool,
}

impl Facts<'_> {
    fn bind(&mut self, spec: &str, from: &str, name: &str, flags: u8) {
        self.module = true;
        self.out
            .import_flags(&format!("{spec}{SEP}{from}"), name, flags);
    }
}

/// The text of a string literal, without its quotes.
fn string_value(n: Node<'_>, text: &str) -> Option<String> {
    if !matches!(n.kind(), "string" | "template_string") {
        return None;
    }
    let raw = text_of(n, text);
    Some(
        raw.trim_matches(|c| c == '"' || c == '\'' || c == '`')
            .to_owned(),
    )
}

/// The module of `require('x')`, if `n` is that call.
fn require_spec(n: Node<'_>, text: &str) -> Option<String> {
    if n.kind() != "call_expression" {
        return None;
    }
    let f = n.child_by_field_name("function")?;
    if f.kind() != "identifier" || text_of(f, text) != "require" {
        return None;
    }
    let args = n.child_by_field_name("arguments")?;
    string_value(args.named_child(0)?, text)
}

/// Read the file's bindings into `out` (see the module docs).
pub(crate) fn facts(root: Node<'_>, text: &str, out: &mut FileSymbolsBuilder) {
    let mut f = Facts { out, module: false };
    for top in named_children(root) {
        match top.kind() {
            "import_statement" => {
                f.module = true;
                import_statement(&mut f, top, text);
            }
            "export_statement" => {
                f.module = true;
                export_statement(&mut f, top, text);
            }
            "lexical_declaration" | "variable_declaration" => declarations(&mut f, top, text),
            "expression_statement" => commonjs(&mut f, top, text),
            _ => {}
        }
    }
    if f.module {
        f.out.import_flags("", "", MODULE);
    }
}

fn import_statement(f: &mut Facts<'_>, n: Node<'_>, text: &str) {
    let spec = n
        .child_by_field_name("source")
        .and_then(|s| string_value(s, text));
    for c in named_children(n) {
        match c.kind() {
            "import_clause" => {
                let Some(spec) = &spec else { continue };
                for part in named_children(c) {
                    match part.kind() {
                        "identifier" => f.bind(spec, "default", text_of(part, text), 0),
                        "namespace_import" => {
                            if let Some(id) = named_children(part)
                                .into_iter()
                                .find(|x| x.kind() == "identifier")
                            {
                                f.bind(spec, "*", text_of(id, text), 0);
                            }
                        }
                        "named_imports" => {
                            for s in named_children(part) {
                                if s.kind() != "import_specifier" {
                                    continue;
                                }
                                let Some(name) = s.child_by_field_name("name") else {
                                    continue;
                                };
                                let from = string_value(name, text)
                                    .unwrap_or_else(|| text_of(name, text).to_owned());
                                let local = s
                                    .child_by_field_name("alias")
                                    .map_or(from.as_str(), |a| text_of(a, text));
                                f.bind(spec, &from, local, 0);
                            }
                        }
                        _ => {}
                    }
                }
            }
            // TypeScript's `import x = require('./x')`.
            "import_require_clause" => {
                let spec = c
                    .child_by_field_name("source")
                    .and_then(|s| string_value(s, text));
                let id = named_children(c)
                    .into_iter()
                    .find(|x| x.kind() == "identifier");
                if let (Some(spec), Some(id)) = (spec, id) {
                    f.bind(&spec, "*", text_of(id, text), REQUIRE);
                }
            }
            _ => {}
        }
    }
}

fn export_statement(f: &mut Facts<'_>, n: Node<'_>, text: &str) {
    let spec = n
        .child_by_field_name("source")
        .and_then(|s| string_value(s, text));
    let default = crate::lang::children(n)
        .iter()
        .any(|c| c.kind() == "default");
    let spec_or_own = spec.clone().unwrap_or_default();
    if let Some(decl) = n.child_by_field_name("declaration") {
        if matches!(decl.kind(), "lexical_declaration" | "variable_declaration") {
            declarations(f, decl, text);
        }
        if default && let Some(name) = decl.child_by_field_name("name") {
            f.bind("", text_of(name, text), "default", EXPORT);
        }
    }
    if let Some(v) = n.child_by_field_name("value") {
        let name = if v.kind() == "identifier" {
            Some(v)
        } else {
            v.child_by_field_name("name")
        };
        if let Some(name) = name {
            f.bind("", text_of(name, text), "default", EXPORT);
        }
    }
    let mut clause = false;
    for c in named_children(n) {
        match c.kind() {
            "export_clause" => {
                clause = true;
                for s in named_children(c) {
                    if s.kind() != "export_specifier" {
                        continue;
                    }
                    let Some(name) = s.child_by_field_name("name") else {
                        continue;
                    };
                    let from =
                        string_value(name, text).unwrap_or_else(|| text_of(name, text).to_owned());
                    let alias = s.child_by_field_name("alias").map_or(from.clone(), |a| {
                        string_value(a, text).unwrap_or_else(|| text_of(a, text).to_owned())
                    });
                    f.bind(&spec_or_own, &from, &alias, EXPORT);
                }
            }
            "namespace_export" => {
                clause = true;
                if let (Some(spec), Some(id)) = (&spec, c.named_child(0)) {
                    f.bind(spec, "*", text_of(id, text), EXPORT);
                }
            }
            _ => {}
        }
    }
    if !clause && let Some(spec) = &spec {
        f.bind(spec, "*", "", EXPORT | IMPORT_WILDCARD);
    }
}

/// `const x = require('./x')`, `const { a, b: c } = require('./x')`,
/// `const a = require('./x').a`.
fn declarations(f: &mut Facts<'_>, decl: Node<'_>, text: &str) {
    for d in named_children(decl) {
        if d.kind() != "variable_declarator" {
            continue;
        }
        let (Some(name), Some(value)) = (
            d.child_by_field_name("name"),
            d.child_by_field_name("value"),
        ) else {
            continue;
        };
        if let Some(spec) = require_spec(value, text) {
            match name.kind() {
                "identifier" => f.bind(&spec, "*", text_of(name, text), REQUIRE),
                "object_pattern" => {
                    for p in named_children(name) {
                        match p.kind() {
                            "shorthand_property_identifier_pattern" => {
                                let n = text_of(p, text);
                                f.bind(&spec, n, n, REQUIRE);
                            }
                            "pair_pattern" => {
                                if let (Some(k), Some(v)) =
                                    (p.child_by_field_name("key"), p.child_by_field_name("value"))
                                    && v.kind() == "identifier"
                                {
                                    f.bind(&spec, text_of(k, text), text_of(v, text), REQUIRE);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        } else if value.kind() == "member_expression"
            && name.kind() == "identifier"
            && let (Some(obj), Some(prop)) = (
                value.child_by_field_name("object"),
                value.child_by_field_name("property"),
            )
            && let Some(spec) = require_spec(obj, text)
        {
            f.bind(&spec, text_of(prop, text), text_of(name, text), REQUIRE);
        }
    }
}

/// `module.exports = …`, `exports.a = …`, `module.exports.a = …`.
fn commonjs(f: &mut Facts<'_>, stmt: Node<'_>, text: &str) {
    let Some(a) = stmt
        .named_child(0)
        .filter(|a| a.kind() == "assignment_expression")
    else {
        return;
    };
    let (Some(left), Some(right)) = (
        a.child_by_field_name("left"),
        a.child_by_field_name("right"),
    ) else {
        return;
    };
    if left.kind() != "member_expression" {
        return;
    }
    let target = crate::lang::compact(left, text);
    if target == "module.exports" {
        if let Some(spec) = require_spec(right, text) {
            f.bind(&spec, "*", "", EXPORT | IMPORT_WILDCARD);
            return;
        }
        match right.kind() {
            "identifier" => f.bind("", text_of(right, text), "default", EXPORT),
            "object" => {
                f.module = true;
                for p in named_children(right) {
                    match p.kind() {
                        "shorthand_property_identifier" => {
                            let n = text_of(p, text);
                            f.bind("", n, n, EXPORT);
                        }
                        "pair" => {
                            if let (Some(k), Some(v)) =
                                (p.child_by_field_name("key"), p.child_by_field_name("value"))
                                && v.kind() == "identifier"
                            {
                                f.bind("", text_of(v, text), text_of(k, text), EXPORT);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {
                if let Some(name) = right.child_by_field_name("name") {
                    f.bind("", text_of(name, text), "default", EXPORT);
                } else {
                    f.module = true;
                }
            }
        }
    } else if let Some((obj, prop)) = target.rsplit_once('.')
        && (obj == "exports" || obj == "module.exports")
    {
        if right.kind() == "identifier" {
            f.bind("", text_of(right, text), prop, EXPORT);
        } else {
            f.module = true;
        }
    }
}

/// A class's `extends`, as written (`Base`, `React.Component`); empty when
/// none.
pub(crate) fn extends(def: Node<'_>, text: &str) -> String {
    let Some(heritage) = named_children(def)
        .into_iter()
        .find(|c| c.kind() == "class_heritage")
    else {
        return String::new();
    };
    let Some(mut e) = heritage.named_child(0) else {
        return String::new();
    };
    if e.kind() == "extends_clause" {
        match e.child_by_field_name("value").or_else(|| e.named_child(0)) {
            Some(v) => e = v,
            None => return String::new(),
        }
    }
    match e.kind() {
        "identifier" | "member_expression" => crate::lang::compact(e, text),
        _ => String::new(),
    }
}

/// The other names definition `at` of file `key` goes by: those it is
/// exported as (`export { let_builder as let }`), and the local names
/// other files import it as (`import { call as invoke }`, `const assert =
/// require('./assert')` for a module whose value it is). A references
/// search looks for those too; the resolver checks each.
pub(crate) fn aliases(view: &View<'_, '_>, key: &FileKey, at: crate::file::Pos) -> Vec<String> {
    let Some(f) = view.file_id(key) else {
        return Vec::new();
    };
    let symbols = view.symbols(f);
    let Some(def) = symbols.iter().find(|r| r.start() == at) else {
        return Vec::new();
    };
    let name = def.name();
    // The names it is exported as.
    let mut exported: Vec<&str> = vec![name];
    for b in bindings(symbols) {
        if b.export && b.spec.is_empty() && b.from == name && !exported.contains(&b.name) {
            exported.push(b.name);
        }
    }
    let mut out: Vec<String> = exported
        .iter()
        .filter(|n| **n != name && **n != "default")
        .map(|n| (*n).to_owned())
        .collect();
    let default = exported.contains(&"default");
    for (k, s) in view.files() {
        if k.root != key.root || k == key {
            continue;
        }
        for b in bindings(s) {
            if b.export || b.name == name || out.iter().any(|o| o == b.name) {
                continue;
            }
            let fits = exported.contains(&b.from) || (b.from == "*" && b.require && default);
            if fits && !b.spec.is_empty() && names_path(b.spec, &k.path, &key.path) {
                out.push(b.name.to_owned());
            }
        }
    }
    out
}

// ---- Sites ------------------------------------------------------------------

/// Whether identifier `n` is the name of a declaration rather than a use:
/// an overload signature, a method, field or property name, an object
/// literal's key, a JSX attribute, a label.
pub(crate) fn is_declaration_name(n: Node<'_>) -> bool {
    let Some(p) = n.parent() else { return false };
    let field = |f: &str| p.child_by_field_name(f) == Some(n);
    match p.kind() {
        "method_signature"
        | "abstract_method_signature"
        | "method_definition"
        | "property_signature"
        | "function_signature"
        | "public_field_definition"
        | "enum_assignment" => field("name"),
        "field_definition" => field("property"),
        "pair" | "pair_pattern" => field("key"),
        "jsx_attribute" | "labeled_statement" | "enum_body" => true,
        "shorthand_property_identifier_pattern" => true,
        _ => n.kind() == "shorthand_property_identifier_pattern",
    }
}

/// Whether identifier `n` names a JSX element where it is rendered: an
/// opening or self-closing tag (`<Foo>`, `<ns.Foo />`), not a closing one.
pub(crate) fn is_jsx_tag(n: Node<'_>) -> bool {
    let Some(p) = n.parent() else { return false };
    let tag = |e: Node<'_>| matches!(e.kind(), "jsx_opening_element" | "jsx_self_closing_element");
    if tag(p) {
        return p.child_by_field_name("name") == Some(n);
    }
    p.kind() == "member_expression"
        && p.child_by_field_name("property") == Some(n)
        && p.parent()
            .is_some_and(|e| tag(e) && e.child_by_field_name("name") == Some(p))
}

/// Whether identifier `n` is a site that calls or uses nothing: a closing
/// JSX tag (its opening tag is the use), or a name in an `import` or
/// `export … from` statement.
pub(crate) fn not_a_site(n: Node<'_>, text: &str) -> bool {
    let mut p = n.parent();
    // Only object literals between `n` and an export (`export default
    // foo`, `module.exports = { foo }`), not a call (`export default
    // make(foo)`).
    let mut plain = true;
    while let Some(x) = p {
        match x.kind() {
            "jsx_closing_element" | "import_statement" => return true,
            "export_statement" => {
                return x.child_by_field_name("declaration").is_none()
                    && x.child_by_field_name("value")
                        .is_none_or(|v| plain && v == n);
            }
            "assignment_expression" => {
                let exports = x.child_by_field_name("left").is_some_and(|l| {
                    let t = crate::lang::compact(l, text);
                    t == "module.exports"
                        || t.starts_with("exports.")
                        || t.starts_with("module.exports.")
                });
                return plain && exports;
            }
            "object" | "pair" => p = x.parent(),
            "program" | "statement_block" => return false,
            _ => {
                plain = false;
                p = x.parent();
            }
        }
    }
    false
}

/// The qualifier of identifier `n`, from the tree: the receiver of a
/// member access (`cart` in `cart.total`, `b` in `a.b.c`), empty for a
/// receiver that isn't a name (`f().x`). `None` when there is none, so a
/// comment ending with `.` before a call is not a receiver.
pub(crate) fn qualifier(n: Node<'_>, text: &str) -> Option<String> {
    let p = n.parent()?;
    let object = match p.kind() {
        "member_expression" if p.child_by_field_name("property") == Some(n) => {
            p.child_by_field_name("object")?
        }
        "nested_type_identifier" | "nested_identifier" if p.named_child(0) != Some(n) => {
            p.named_child(0)?
        }
        _ => return None,
    };
    Some(match object.kind() {
        "identifier" | "this" | "super" | "property_identifier" | "type_identifier" => {
            text_of(object, text).to_owned()
        }
        "member_expression" => object
            .child_by_field_name("property")
            .map(|x| text_of(x, text).to_owned())
            .unwrap_or_default(),
        "nested_identifier" | "nested_type_identifier" => object
            .named_child(object.named_child_count().saturating_sub(1) as u32)
            .map(|x| text_of(x, text).to_owned())
            .unwrap_or_default(),
        _ => String::new(),
    })
}

/// Whether `path` is a file the binding with specifier `spec`, in the file
/// at `from`, may name, by path alone: a relative specifier resolved
/// against `from`'s folder (with any extension, or its `index` file), a
/// bare one by a whole path segment (`@app/cart` names `…/cart.ts` and
/// `…/cart/index.ts`, not `cart-old.ts`).
pub(crate) fn names_path(spec: &str, from: &str, path: &str) -> bool {
    let (stem, dir) = path_stem(path);
    if spec.starts_with('.') {
        let base = from.rsplit_once('/').map_or("", |(d, _)| d);
        let Some(joined) = normalize(base, spec) else {
            return false;
        };
        let joined = strip_ext(&joined);
        let mine = match path.rsplit_once('.') {
            Some((p, _)) => strip_ext(p),
            None => path,
        };
        return mine == joined || (stem == "index" && dir == joined);
    }
    let last = spec.rsplit('/').next().unwrap_or(spec);
    let last = strip_ext(last);
    !last.is_empty() && (last == stem || (stem == "index" && dir.rsplit('/').next() == Some(last)))
}

/// A file's name without its extensions, and its folder.
fn path_stem(path: &str) -> (&str, &str) {
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let name = name.strip_suffix(".d.ts").unwrap_or(name);
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    (stem, dir)
}

const EXTS: &[&str] = &[
    ".ts", ".tsx", ".d.ts", ".js", ".jsx", ".mjs", ".cjs", ".mts", ".cts",
];

fn strip_ext(p: &str) -> &str {
    for e in EXTS {
        if let Some(s) = p.strip_suffix(e) {
            return s;
        }
    }
    p
}

/// `spec` joined to folder `dir`, with `.` and `..` worked out; `None`
/// when it leaves the root.
fn normalize(dir: &str, spec: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for seg in spec.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// A specifier's last part has an extension the index doesn't read
/// (`./App.svelte`, `./data.json`, `./style.css`).
fn foreign_file(spec: &str) -> bool {
    let last = spec.rsplit('/').next().unwrap_or(spec);
    match last.rsplit_once('.') {
        Some((_, ext)) => !EXTS.iter().any(|e| e.ends_with(&format!(".{ext}"))),
        None => false,
    }
}

/// Names every JavaScript environment brings in: never the workspace's.
const GLOBALS: &[&str] = &[
    "Array",
    "ArrayBuffer",
    "Boolean",
    "Buffer",
    "DataView",
    "Date",
    "Error",
    "EvalError",
    "Function",
    "Infinity",
    "Intl",
    "JSON",
    "Map",
    "Math",
    "NaN",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "RangeError",
    "ReferenceError",
    "Reflect",
    "RegExp",
    "Set",
    "String",
    "Symbol",
    "SyntaxError",
    "TypeError",
    "URIError",
    "URL",
    "WeakMap",
    "WeakRef",
    "WeakSet",
    "__dirname",
    "__filename",
    "afterAll",
    "afterEach",
    "alert",
    "beforeAll",
    "beforeEach",
    "cancelAnimationFrame",
    "clearInterval",
    "clearTimeout",
    "console",
    "decodeURIComponent",
    "describe",
    "document",
    "encodeURIComponent",
    "eval",
    "expect",
    "exports",
    "fetch",
    "globalThis",
    "isFinite",
    "isNaN",
    "it",
    "jest",
    "module",
    "navigator",
    "parseFloat",
    "parseInt",
    "process",
    "queueMicrotask",
    "requestAnimationFrame",
    "require",
    "setInterval",
    "setTimeout",
    "structuredClone",
    "test",
    "undefined",
    "vi",
    "window",
];

// ---- Resolution ---------------------------------------------------------------

/// What a module specifier names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spec {
    /// A file of the workspace; whether surely (a relative path) or by a
    /// package folder's name.
    File(FileId, bool),
    /// A package outside the workspace, or a file the index doesn't read.
    External,
    Unknown,
}

/// How deep re-exports and `extends` chains are followed.
const MAX_DEPTH: u32 = 16;

/// Kinds a name on its own can refer to: not members.
fn bare_visible(k: SymbolKind) -> bool {
    use SymbolKind as K;
    matches!(
        k,
        K::Module
            | K::Class
            | K::Interface
            | K::Enum
            | K::TypeAlias
            | K::Function
            | K::Variable
            | K::Constant
    )
}

/// Only `certain` if `c` too.
fn and(found: Found, c: bool) -> Found {
    match found {
        Found::Some(v, how, certain) => Found::Some(v, how, certain && c),
        other => other,
    }
}

/// Resolves names in one TypeScript or JavaScript document. See the module
/// docs.
pub(crate) struct Web<'r, 'w, 'a> {
    view: &'r View<'w, 'a>,
    doc: &'r Document,
    own: &'r [Symbol],
    depth: Cell<u32>,
    specs: RefCell<HashMap<(FileId, String), Spec>>,
}

impl<'r, 'w, 'a> Web<'r, 'w, 'a> {
    pub(crate) fn new(view: &'r View<'w, 'a>, doc: &'r Document, own: &'r [Symbol]) -> Self {
        Self {
            view,
            doc,
            own,
            depth: Cell::new(0),
            specs: RefCell::new(HashMap::new()),
        }
    }

    fn text(&self) -> &'r str {
        self.doc.text()
    }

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

    // ---- Files ------------------------------------------------------------

    /// The workspace file at `path` (under `root`), trying the family's
    /// extensions and `index` files.
    fn find(&self, root: u32, path: &str) -> Option<FileId> {
        let at = |p: &str| self.view.file_id(&FileKey::new(root, p));
        let base = path.trim_end_matches('/');
        if EXTS.iter().any(|e| base.ends_with(e))
            && let Some(f) = at(base)
        {
            return Some(f);
        }
        // `./cart.js` in TypeScript names `cart.ts`.
        for js in [".js", ".jsx", ".mjs", ".cjs"] {
            if let Some(stem) = base.strip_suffix(js) {
                for e in [".ts", ".tsx", ".mts", ".cts", ".d.ts"] {
                    if let Some(f) = at(&format!("{stem}{e}")) {
                        return Some(f);
                    }
                }
            }
        }
        for e in EXTS {
            if let Some(f) = at(&format!("{base}{e}")) {
                return Some(f);
            }
        }
        for e in EXTS {
            if let Some(f) = at(&format!("{base}/index{e}")) {
                return Some(f);
            }
        }
        None
    }

    /// What specifier `spec`, written in file `from`, names.
    fn spec(&self, from: FileId, spec: &str) -> Spec {
        let cache_key = (from, spec.to_owned());
        if let Some(s) = self.specs.borrow().get(&cache_key) {
            return *s;
        }
        let out = self.spec_uncached(from, spec);
        self.specs.borrow_mut().insert(cache_key, out);
        out
    }

    fn spec_uncached(&self, from: FileId, spec: &str) -> Spec {
        let key = self.view.key(from);
        let root = key.root;
        if spec.starts_with('.') {
            let dir = key.path.rsplit_once('/').map_or("", |(d, _)| d);
            let found = normalize(dir, spec).and_then(|p| self.find(root, &p));
            return match found {
                Some(f) => Spec::File(f, true),
                None if foreign_file(spec) => Spec::External,
                None => Spec::Unknown,
            };
        }
        if spec.starts_with('/') || spec.contains(':') || spec.is_empty() {
            return Spec::External;
        }
        // An alias (`#compiler/builders` from package.json's `imports`,
        // `~/x`): somewhere in the workspace, but not said where.
        if spec.starts_with('#') || spec.starts_with('~') {
            return Spec::Unknown;
        }
        // A package: `name/sub`, `@scope/name/sub`.
        let mut parts = spec.split('/');
        let first = parts.next().unwrap_or_default();
        let name = if first.starts_with('@') {
            parts.next().unwrap_or_default()
        } else {
            first
        };
        let sub: Vec<&str> = parts.collect();
        let sub = sub.join("/");
        // Folders of that name holding an `index` file (or `src/index`).
        let mut dirs: Vec<&str> = Vec::new();
        for k in self.view.keys().filter(|k| k.root == root) {
            let (stem, dir) = path_stem(&k.path);
            if stem != "index" {
                continue;
            }
            let pkg = dir
                .strip_suffix("/src")
                .or((dir == "src").then_some(""))
                .unwrap_or(dir);
            if pkg.rsplit('/').next() == Some(name) && !dirs.contains(&pkg) {
                dirs.push(pkg);
            }
        }
        let depth = |d: &str| d.matches('/').count();
        let Some(min) = dirs.iter().map(|d| depth(d)).min() else {
            return Spec::External;
        };
        let shallow: Vec<&str> = dirs.into_iter().filter(|d| depth(d) == min).collect();
        if shallow.len() != 1 {
            return Spec::Unknown;
        }
        let pkg = shallow[0];
        let tries = if sub.is_empty() {
            vec![format!("{pkg}/index"), format!("{pkg}/src/index")]
        } else {
            vec![format!("{pkg}/{sub}"), format!("{pkg}/src/{sub}")]
        };
        tries
            .iter()
            .find_map(|p| self.find(root, p))
            .map_or(Spec::Unknown, |f| Spec::File(f, false))
    }

    // ---- Names at a file's top ------------------------------------------

    /// File `f`'s import binding named `name` (not an export).
    fn binding(&self, f: FileId, name: &str) -> Option<(String, String, bool)> {
        bindings(self.view.symbols(f))
            .into_iter()
            .find(|b| !b.export && b.name == name)
            .map(|b| (b.spec.to_owned(), b.from.to_owned(), b.require))
    }

    /// The definitions of `f` named `name` at its top level.
    fn top_defs(&self, f: FileId, name: &str) -> Vec<Sym> {
        let syms: Vec<Sym> = self.view.in_container(f, &[], name);
        let syms: Vec<Sym> = syms
            .into_iter()
            .filter(|s| bare_visible(self.view.sym(*s).kind()))
            .collect();
        self.implementation(syms)
    }

    /// Overloads (`function f(a: string): void;` before `function f(a)
    /// {…}`): the last one, the implementation.
    fn implementation(&self, syms: Vec<Sym>) -> Vec<Sym> {
        if syms.len() > 1 {
            let first = self.view.sym(syms[0]);
            let same = syms.iter().all(|s| {
                let r = self.view.sym(*s);
                s.file == syms[0].file
                    && is_callable(r.kind())
                    && r.container().eq(first.container())
            });
            if same {
                return vec![*syms.last().expect("not empty")];
            }
        }
        syms
    }

    /// What `name` is at the top of file `f`: its definition there, or
    /// what its import binding names.
    fn value(&self, f: FileId, name: &str) -> Found {
        if let Some((spec, from, require)) = self.binding(f, name) {
            return self.follow(f, &spec, &from, require);
        }
        let how = if f == CUR {
            Confidence::SameFile
        } else {
            Confidence::Imported
        };
        Found::some(self.top_defs(f, name), how)
    }

    /// The definition an import binding of file `f` names.
    fn follow(&self, f: FileId, spec: &str, from: &str, require: bool) -> Found {
        match self.spec(f, spec) {
            Spec::File(g, c) => {
                let from = match from {
                    // A `require`d module's value is what it exports as a
                    // whole; a namespace import is no one definition.
                    "*" if require => "default",
                    "*" => return Found::Unknown,
                    n => n,
                };
                and(self.export_of(g, from), c)
            }
            Spec::External => Found::External,
            Spec::Unknown => Found::Unknown,
        }
    }

    /// `ns.name` through a namespace whose specifier names no file the
    /// resolver can find (an alias): the one top-level `name` in a file
    /// the specifier names by a whole path segment (`#compiler/builders`,
    /// `…/builders.js`), likely.
    fn guess(&self, ns: &str, name: &str) -> Found {
        let Some((spec, _, _)) = self.binding(CUR, ns) else {
            return Found::Unknown;
        };
        let cur = self.view.key(CUR).clone();
        let mut found: Vec<Sym> = Vec::new();
        for (k, _) in self.view.files() {
            if k.root != cur.root || !names_path(&spec, &cur.path, &k.path) {
                continue;
            }
            if let Some(f) = self.view.file_id(k) {
                found.extend(self.top_defs(f, name));
            }
        }
        if found.len() == 1 {
            // A member of the namespace, as the resolver found it.
            Found::Some(found, Confidence::Member, false)
        } else {
            Found::Unknown
        }
    }

    /// What file `g` exports as `name`.
    fn export_of(&self, g: FileId, name: &str) -> Found {
        self.deeper(|| {
            let bs = bindings(self.view.symbols(g));
            for b in bs
                .iter()
                .filter(|b| b.export && !b.wildcard && b.name == name)
            {
                let found = if b.spec.is_empty() {
                    self.value(g, b.from)
                } else {
                    match self.spec(g, b.spec) {
                        Spec::File(h, c) if b.from != "*" => and(self.export_of(h, b.from), c),
                        Spec::File(..) | Spec::Unknown => Found::Unknown,
                        Spec::External => Found::External,
                    }
                };
                if found != Found::Unknown {
                    return Self::imported(found);
                }
            }
            let top = self.top_defs(g, name);
            if !top.is_empty() {
                return Found::some(top, Confidence::Imported);
            }
            if name != "default"
                && let Some((spec, from, require)) = self.binding(g, name)
            {
                return Self::imported(self.follow(g, &spec, &from, require));
            }
            for b in bs.iter().filter(|b| b.export && b.wildcard) {
                if let Spec::File(h, c) = self.spec(g, b.spec)
                    && let found @ Found::Some(..) = and(self.export_of(h, name), c)
                {
                    return Self::imported(found);
                }
            }
            Found::Unknown
        })
    }

    fn imported(found: Found) -> Found {
        match found {
            Found::Some(v, _, c) => Found::Some(v, Confidence::Imported, c),
            other => other,
        }
    }

    /// The module object `name` is at the top of the current file
    /// (`import * as ns`, `const ns = require(…)`), if it is one.
    fn namespace(&self, name: &str) -> Option<Spec> {
        let (spec, from, _) = self.binding(CUR, name)?;
        (from == "*").then(|| self.spec(CUR, &spec))
    }

    // ---- Members ----------------------------------------------------------

    /// Member `name` of class, object or namespace `s`, or of the classes
    /// it extends.
    fn members(&self, s: Sym, name: &str) -> Found {
        let mut cur = s;
        let mut certain = true;
        for _ in 0..MAX_DEPTH {
            let path = self.view.path_of(cur);
            let found = self.view.in_container(cur.file, &path, name);
            if !found.is_empty() {
                return Found::Some(self.implementation(found), Confidence::Member, certain);
            }
            let r = self.view.sym(cur);
            if r.kind() != SymbolKind::Class {
                return Found::Unknown;
            }
            let sup = r.detail();
            if sup.is_empty() {
                // Nothing declares it: a property set at run time, or an
                // `Object` member.
                return Found::External;
            }
            let next = match sup.split_once('.') {
                Some((ns, rest)) if !rest.contains('.') => match self.binding(cur.file, ns) {
                    Some((spec, from, _)) if from == "*" => match self.spec(cur.file, &spec) {
                        Spec::File(g, c) => and(self.export_of(g, rest), c),
                        Spec::External => Found::External,
                        Spec::Unknown => Found::Unknown,
                    },
                    _ => Found::Unknown,
                },
                Some(_) => Found::Unknown,
                None => self.value(cur.file, sup),
            };
            match next {
                Found::Some(v, _, c) if self.view.sym(v[0]).kind() == SymbolKind::Class => {
                    certain &= c;
                    cur = v[0];
                }
                Found::External => return Found::External,
                _ => return Found::Unknown,
            }
        }
        Found::Unknown
    }

    /// The class around `n` that `this` means there: up to the first
    /// function that isn't an arrow (it has its own `this`).
    fn enclosing_class(&self, n: Node<'_>) -> Option<Sym> {
        let mut p = n.parent();
        while let Some(x) = p {
            match x.kind() {
                "class_declaration" | "class" | "abstract_class_declaration" => {
                    let name = x.child_by_field_name("name")?;
                    let i = self
                        .own
                        .iter()
                        .position(|s| s.name_range == name.byte_range())?;
                    return Some(Sym {
                        file: CUR,
                        i: i as u32,
                    });
                }
                "function_declaration"
                | "function_expression"
                | "function"
                | "generator_function"
                | "generator_function_declaration" => return None,
                _ => p = x.parent(),
            }
        }
        None
    }

    /// Whether identifier `n` is a local that the index doesn't hold (a
    /// parameter, a `let` in a function).
    fn plain_local(&self, n: Node<'_>) -> bool {
        let name = text_of(n, self.text());
        let uses = occurrences(self.doc, name);
        local_declaration(n, &uses, false)
            .is_some_and(|(d, _)| !self.own.iter().any(|s| s.name_range == d.byte_range()))
    }

    /// `object.name`.
    fn member(&self, object: Node<'_>, name: &str) -> Found {
        let text = self.text();
        match object.kind() {
            "this" => match self.enclosing_class(object) {
                Some(c) => self.members(c, name),
                None => Found::Unknown,
            },
            "super" => {
                let Some(c) = self.enclosing_class(object) else {
                    return Found::Unknown;
                };
                let sup = self.view.sym(c).detail().to_owned();
                if sup.is_empty() || sup.contains('.') {
                    return Found::Unknown;
                }
                match self.value(CUR, &sup) {
                    Found::Some(v, _, c) => and(self.members(v[0], name), c),
                    other => other,
                }
            }
            "identifier" | "type_identifier" => {
                if self.plain_local(object) {
                    return Found::Unknown;
                }
                let oname = text_of(object, text);
                if let Some(spec) = self.namespace(oname) {
                    return match spec {
                        Spec::File(g, c) => and(self.export_of(g, name), c),
                        Spec::External => Found::External,
                        Spec::Unknown => self.guess(oname, name),
                    };
                }
                match self.bare(object, oname) {
                    Found::Some(v, _, c) => {
                        use SymbolKind as K;
                        let s = v[0];
                        match self.view.sym(s).kind() {
                            K::Class | K::Variable | K::Constant | K::Module | K::Enum => {
                                and(self.members(s, name), c)
                            }
                            _ => Found::Unknown,
                        }
                    }
                    other => other,
                }
            }
            _ => Found::Unknown,
        }
    }

    // ---- Names on their own ----------------------------------------------

    /// A name on its own: the innermost visible definition of this file,
    /// what its import binding names, or a global.
    fn bare(&self, n: Node<'_>, name: &str) -> Found {
        let site = n.start_byte();
        let root = self.doc.tree().root_node();
        let mut best: Option<(usize, Vec<Sym>)> = None;
        for (i, s) in self.own.iter().enumerate() {
            if s.name != name || !bare_visible(s.kind) {
                continue;
            }
            let Some(def) = definition_node(root, s) else {
                continue;
            };
            let scope = scope_of(def);
            if !(scope.start_byte() <= site && site < scope.end_byte().max(scope.start_byte() + 1))
            {
                continue;
            }
            let width = scope.end_byte() - scope.start_byte();
            let sym = Sym {
                file: CUR,
                i: i as u32,
            };
            match &mut best {
                Some((w, v)) if *w == width => v.push(sym),
                Some((w, _)) if *w < width => {}
                _ => best = Some((width, vec![sym])),
            }
        }
        if let Some((_, syms)) = best {
            // `const x = require('./x')` is a definition too: the binding
            // says what it is.
            if let Some((spec, from, require)) = self.binding(CUR, name) {
                return self.follow(CUR, &spec, &from, require);
            }
            return Found::some(self.implementation(syms), Confidence::SameFile);
        }
        if let Some((spec, from, require)) = self.binding(CUR, name) {
            return self.follow(CUR, &spec, &from, require);
        }
        if GLOBALS.binary_search(&name).is_ok() || is_module(self.view.symbols(CUR)) {
            return Found::External;
        }
        Found::Unknown
    }

    /// The definition identifier `node` refers to (not a declaration's own
    /// name, not a local).
    pub(crate) fn definition(&self, node: Node<'_>) -> Found {
        let text = self.text();
        let name = text_of(node, text);
        let Some(p) = node.parent() else {
            return Found::Unknown;
        };
        let field = |f: &str| p.child_by_field_name(f) == Some(node);
        match p.kind() {
            "import_specifier" | "import_clause" | "namespace_import" => {
                let local = if p.kind() == "import_specifier" {
                    p.child_by_field_name("alias")
                        .map_or(name, |a| text_of(a, text))
                } else {
                    name
                };
                return match self.binding(CUR, local) {
                    Some((spec, from, require)) => self.follow(CUR, &spec, &from, require),
                    None => Found::Unknown,
                };
            }
            "export_specifier" => {
                let stmt = p.parent().and_then(|c| c.parent());
                let from = p
                    .child_by_field_name("name")
                    .map_or(name, |x| text_of(x, text));
                let spec = stmt
                    .and_then(|s| s.child_by_field_name("source"))
                    .and_then(|s| string_value(s, text));
                return match spec {
                    Some(spec) => match self.spec(CUR, &spec) {
                        Spec::File(g, c) => and(self.export_of(g, from), c),
                        Spec::External => Found::External,
                        Spec::Unknown => Found::Unknown,
                    },
                    None => self.value(CUR, from),
                };
            }
            "member_expression" if field("property") => {
                return match p.child_by_field_name("object") {
                    Some(o) => self.member(o, name),
                    None => Found::Unknown,
                };
            }
            "nested_type_identifier" | "nested_identifier" if p.named_child(0) != Some(node) => {
                return match p.named_child(0) {
                    Some(o) if matches!(o.kind(), "identifier" | "type_identifier") => {
                        self.member(o, name)
                    }
                    _ => Found::Unknown,
                };
            }
            _ => {}
        }
        if is_declaration_name(node)
            || !matches!(
                node.kind(),
                "identifier" | "type_identifier" | "shorthand_property_identifier"
            )
        {
            return Found::Unknown;
        }
        // `<div>` is an element, not a component.
        if is_jsx_tag(node) && name.starts_with(|c: char| c.is_lowercase()) {
            return Found::External;
        }
        self.bare(node, name)
    }
}

/// The block a declaration is visible in: the innermost block or program
/// around it.
fn scope_of(def: Node<'_>) -> Node<'_> {
    let mut p = def.parent();
    let mut last = def;
    while let Some(x) = p {
        if matches!(
            x.kind(),
            "statement_block" | "program" | "class_static_block" | "switch_body"
        ) {
            return x;
        }
        last = x;
        p = x.parent();
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globals_are_sorted() {
        assert!(GLOBALS.windows(2).all(|w| w[0] < w[1]), "{GLOBALS:?}");
    }

    #[test]
    fn specifiers_name_paths_by_whole_segments() {
        assert!(names_path("./cart", "src/a.ts", "src/cart.ts"));
        assert!(names_path("./cart.js", "src/a.ts", "src/cart.ts"));
        assert!(names_path("../cart", "src/x/a.ts", "src/cart/index.ts"));
        assert!(!names_path("./cart", "src/a.ts", "src/cart-old.ts"));
        assert!(!names_path("./cart", "src/a.ts", "lib/cart.ts"));
        assert!(names_path("@app/cart", "src/a.ts", "pkg/cart.ts"));
        assert!(!names_path(
            "eslint",
            "src/a.js",
            "tests/eslint.config-x.js"
        ));
        assert!(!names_path("./index.js", "lib/a.js", "lib/other/index.js"));
        assert_eq!(normalize("a/b", "../c/./d"), Some("a/c/d".to_owned()));
        assert_eq!(normalize("", "../x"), None);
    }
}
