// SPDX-License-Identifier: Apache-2.0

//! PHP's adapter (tree-sitter-php, #1261). What it reads:
//!
//! - the file's **namespace** as its package and its **`use` imports**, with
//!   `\` written as `.` (`Illuminate\Http\Request` is `Illuminate.Http.Request`),
//!   so a name resolves by namespace, not by matching the class name as text;
//! - a class's **supertypes**: its traits (`use Loggable;` in its body), then
//!   what it `extends`, then what it `implements`, in the order PHP looks a
//!   method up;
//! - where a name is: `$this->m()`, `parent::m()`, `self::m()`, `Foo::m()`, a
//!   call with no receiver (a function, never a method), a type, an import.
//!
//! It reads no declared types of properties, parameters or return values:
//! `$this->svc->m()` and `$x->m()` stay with the name ranking (typed
//! receivers are the language server's, #1264).

use coqo_syntax::SymbolKind;
use coqo_syntax::tree_sitter::Node;

use super::{Adapter, Expr, Facts, ImportFact, Site, Typed, ancestor, named_children, text_of};
use crate::file::{Arity, SEP};

pub(crate) struct Php;

/// A namespace or qualified name with `.` for `\`, without a leading `\`.
fn dotted(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .trim_start_matches('\\')
        .replace('\\', ".")
}

/// The file's namespace and its class imports (`(name it is used as, path)`),
/// as the top level declares them.
fn file_scope(root: Node<'_>, text: &str) -> (String, Vec<(String, String)>) {
    let mut ns = String::new();
    let mut imports = Vec::new();
    let mut add = |facts: Vec<ImportFact>| {
        for f in facts {
            let name = f
                .alias
                .clone()
                .or_else(|| f.path.rsplit('.').next().map(str::to_owned))
                .unwrap_or_default();
            imports.push((name, f.path));
        }
    };
    for n in named_children(root) {
        match n.kind() {
            "namespace_definition" => {
                if ns.is_empty()
                    && let Some(name) = n.child_by_field_name("name")
                {
                    ns = dotted(text_of(name, text));
                }
                if let Some(body) = n.child_by_field_name("body") {
                    for c in named_children(body) {
                        if c.kind() == "namespace_use_declaration" {
                            add(use_facts(c, text, false));
                        }
                    }
                }
            }
            "namespace_use_declaration" => add(use_facts(n, text, false)),
            _ => {}
        }
    }
    (ns, imports)
}

/// The imports of a `use` declaration. Function and constant imports are
/// kept too when `all` (the file's facts), else only class imports (to
/// resolve a qualified class name).
fn use_facts(decl: Node<'_>, text: &str, all: bool) -> Vec<ImportFact> {
    let typed = decl.child_by_field_name("type").is_some();
    if typed && !all {
        return Vec::new();
    }
    let mut prefix = String::new();
    let mut clauses = Vec::new();
    for c in named_children(decl) {
        match c.kind() {
            "namespace_name" => prefix = dotted(text_of(c, text)),
            "namespace_use_clause" => clauses.push(c),
            "namespace_use_group" => {
                clauses.extend(
                    named_children(c)
                        .into_iter()
                        .filter(|g| g.kind() == "namespace_use_clause"),
                );
            }
            _ => {}
        }
    }
    clauses
        .into_iter()
        .filter_map(|c| {
            let alias = c.child_by_field_name("alias");
            let path = named_children(c)
                .into_iter()
                .find(|n| Some(*n) != alias && matches!(n.kind(), "name" | "qualified_name"))?;
            let path = dotted(text_of(path, text));
            let path = if prefix.is_empty() {
                path
            } else {
                format!("{prefix}.{path}")
            };
            Some(ImportFact {
                path,
                alias: alias.map(|a| text_of(a, text).to_owned()),
                wildcard: false,
                is_static: c.child_by_field_name("type").is_some() || typed,
            })
        })
        .collect()
}

fn root_of(n: Node<'_>) -> Node<'_> {
    let mut r = n;
    while let Some(p) = r.parent() {
        r = p;
    }
    r
}

/// A class name as written (`Foo`, `Foo\Bar`, `\Foo\Bar`, `namespace\Foo`),
/// as the resolver reads it: a simple name stays simple (the resolver looks
/// it up through the file's imports and namespace); a qualified one becomes
/// its full namespace path.
fn class_name(n: Node<'_>, text: &str) -> Option<String> {
    match n.kind() {
        "name" => Some(text_of(n, text).to_owned()),
        "qualified_name" | "relative_name" => {
            let raw: String = text_of(n, text)
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            if raw.starts_with('\\') {
                return Some(dotted(&raw));
            }
            let (ns, imports) = file_scope(root_of(n), text);
            let rel = raw.strip_prefix("namespace\\");
            let raw = dotted(rel.unwrap_or(&raw));
            if rel.is_none() {
                let (first, rest) = raw.split_once('.').unwrap_or((&raw, ""));
                if let Some((_, path)) = imports.iter().find(|(a, _)| a == first) {
                    return Some(if rest.is_empty() {
                        path.clone()
                    } else {
                        format!("{path}.{rest}")
                    });
                }
            }
            Some(if ns.is_empty() {
                raw
            } else {
                format!("{ns}.{raw}")
            })
        }
        "named_type" | "optional_type" => class_name(n.named_child(0)?, text),
        _ => None,
    }
}

/// The class names of a clause (`extends`, `implements`, a trait `use`).
fn names_in(n: Node<'_>, text: &str, out: &mut Vec<String>) {
    for c in named_children(n) {
        if matches!(c.kind(), "name" | "qualified_name" | "relative_name")
            && let Some(t) = class_name(c, text)
        {
            out.push(t);
        }
    }
}

/// The arguments of a call node.
fn args(call: Node<'_>) -> Option<usize> {
    call.child_by_field_name("arguments")
        .map(|a| named_children(a).len())
}

const CALLS: &[&str] = &[
    "member_call_expression",
    "nullsafe_member_call_expression",
    "scoped_call_expression",
];

impl Adapter for Php {
    fn facts(&self, root: Node<'_>, text: &str) -> Facts {
        let (package, _) = file_scope(root, text);
        let mut facts = Facts {
            package,
            imports: Vec::new(),
        };
        let mut uses = Vec::new();
        for n in named_children(root) {
            match n.kind() {
                "namespace_use_declaration" => uses.push(n),
                "namespace_definition" => {
                    if let Some(body) = n.child_by_field_name("body") {
                        uses.extend(
                            named_children(body)
                                .into_iter()
                                .filter(|c| c.kind() == "namespace_use_declaration"),
                        );
                    }
                }
                _ => {}
            }
        }
        for u in uses {
            facts.imports.extend(use_facts(u, text, true));
        }
        facts
    }

    fn detail(&self, def: Node<'_>, _kind: SymbolKind, text: &str) -> (String, Option<Arity>) {
        let mut supers = Vec::new();
        match def.kind() {
            "class_declaration" | "interface_declaration" | "enum_declaration" => {
                // Traits first: a trait's method wins over the parent's.
                if let Some(body) = def.child_by_field_name("body") {
                    for c in named_children(body) {
                        if c.kind() == "use_declaration" {
                            names_in(c, text, &mut supers);
                        }
                    }
                }
                for c in named_children(def) {
                    if c.kind() == "base_clause" {
                        names_in(c, text, &mut supers);
                    }
                }
                for c in named_children(def) {
                    if c.kind() == "class_interface_clause" {
                        names_in(c, text, &mut supers);
                    }
                }
                (supers.join(&SEP.to_string()), None)
            }
            "trait_declaration" => {
                if let Some(body) = def.child_by_field_name("body") {
                    for c in named_children(body) {
                        if c.kind() == "use_declaration" {
                            names_in(c, text, &mut supers);
                        }
                    }
                }
                (supers.join(&SEP.to_string()), None)
            }
            _ => (String::new(), None),
        }
    }

    fn site<'t>(&self, ident: Node<'t>, text: &str) -> Site<'t> {
        let Some(parent) = ident.parent() else {
            return Site::Bare { args: None };
        };
        let is = |field: &str| parent.child_by_field_name(field) == Some(ident);
        match parent.kind() {
            // `$name`: a variable, never a function, method or class. Only a
            // static property (`self::$count`) is a member.
            "variable_name" => match parent.parent() {
                Some(gp)
                    if gp.kind() == "scoped_property_access_expression"
                        && gp.child_by_field_name("name") == Some(parent) =>
                {
                    match gp.child_by_field_name("scope") {
                        Some(receiver) => Site::Member {
                            receiver,
                            args: None,
                        },
                        None => Site::Variable,
                    }
                }
                _ => Site::Variable,
            },
            k if CALLS.contains(&k) && is("name") => {
                let receiver = parent
                    .child_by_field_name("object")
                    .or_else(|| parent.child_by_field_name("scope"));
                match receiver {
                    Some(receiver) => Site::Member {
                        receiver,
                        args: args(parent),
                    },
                    None => Site::Bare { args: args(parent) },
                }
            }
            "member_access_expression" | "nullsafe_member_access_expression" if is("name") => {
                match parent.child_by_field_name("object") {
                    Some(receiver) => Site::Member {
                        receiver,
                        args: None,
                    },
                    None => Site::Bare { args: None },
                }
            }
            // `Foo::BAR`, `Foo::class`: the second part is a member.
            "class_constant_access_expression" => {
                let kids = named_children(parent);
                if kids.len() == 2 && kids[1] == ident {
                    Site::Member {
                        receiver: kids[0],
                        args: None,
                    }
                } else {
                    Site::Type {
                        qualifier: None,
                        ctor: None,
                    }
                }
            }
            "function_call_expression" if is("function") => Site::Bare { args: args(parent) },
            // The last part of `A\B\c`: a namespaced function or a class.
            "qualified_name" | "relative_name" => {
                let full = class_name(parent, text).unwrap_or_default();
                match parent.parent() {
                    Some(gp)
                        if gp.kind() == "function_call_expression"
                            && gp.child_by_field_name("function") == Some(parent) =>
                    {
                        Site::Path {
                            path: full,
                            import: true,
                            member: true,
                        }
                    }
                    _ if ancestor(parent, "namespace_use_declaration").is_some() => Site::Path {
                        path: import_path(parent, text),
                        import: true,
                        member: false,
                    },
                    gp => Site::Type {
                        qualifier: full.rsplit_once('.').map(|(q, _)| q.to_owned()),
                        ctor: gp
                            .filter(|g| g.kind() == "object_creation_expression")
                            .map(|g| args(g).unwrap_or(0)),
                    },
                }
            }
            // A namespace's parts: in a `use`, a path to look up; elsewhere
            // (`namespace A\B;`, the prefix of `A\B\C`) nothing to go to.
            "namespace_name" => {
                let mut path = Vec::new();
                for c in named_children(parent) {
                    path.push(text_of(c, text));
                    if c == ident {
                        break;
                    }
                }
                let path = path.join(".");
                let in_use = ancestor(parent, "namespace_use_declaration");
                let prefix = in_use
                    .and_then(|u| {
                        named_children(u)
                            .into_iter()
                            .find(|c| c.kind() == "namespace_name")
                    })
                    .filter(|p| *p != parent && !contains(*p, parent))
                    .map(|p| dotted(text_of(p, text)));
                Site::Path {
                    path: match prefix {
                        Some(p) => format!("{p}.{path}"),
                        None => path,
                    },
                    import: in_use.is_some(),
                    member: false,
                }
            }
            "namespace_use_clause" => {
                let target = if is("alias") {
                    named_children(parent)
                        .into_iter()
                        .find(|n| *n != ident && matches!(n.kind(), "name" | "qualified_name"))
                } else {
                    Some(ident)
                };
                Site::Path {
                    path: target.map_or_else(String::new, |t| import_path(t, text)),
                    import: true,
                    member: parent.child_by_field_name("type").is_some()
                        || ancestor(parent, "namespace_use_declaration")
                            .is_some_and(|d| d.child_by_field_name("type").is_some()),
                }
            }
            "named_type"
            | "base_clause"
            | "class_interface_clause"
            | "use_declaration"
            | "type_list"
            | "binary_expression"
            | "catch_clause" => Site::Type {
                qualifier: None,
                ctor: None,
            },
            "object_creation_expression" => Site::Type {
                qualifier: None,
                ctor: Some(args(parent).unwrap_or(0)),
            },
            // `Foo::m()` and `Foo::$p` put the class name in the scope.
            "scoped_call_expression" | "scoped_property_access_expression" if is("scope") => {
                Site::Type {
                    qualifier: None,
                    ctor: None,
                }
            }
            _ => Site::Bare { args: None },
        }
    }

    fn expr<'t>(&self, node: Node<'t>, text: &str) -> Expr<'t> {
        match node.kind() {
            "variable_name" => match text_of(node, text) {
                "$this" => Expr::This,
                // A variable's type is not read (#1264).
                _ => Expr::Unknown,
            },
            "relative_scope" => match text_of(node, text) {
                "parent" => match parent_class(node, text) {
                    Some(t) => Expr::New(t),
                    None => Expr::Super,
                },
                _ => Expr::This,
            },
            // A class name as a receiver (`Foo::m()`): the class itself.
            "name" | "qualified_name" | "relative_name" => {
                class_name(node, text).map_or(Expr::Unknown, Expr::New)
            }
            // A property's or a call's result: its declared type is not read
            // (#1264), so its type is not known. Not "external" either: a
            // property promoted in a constructor is no symbol of the index.
            "member_access_expression"
            | "nullsafe_member_access_expression"
            | "function_call_expression" => Expr::Unknown,
            k if CALLS.contains(&k) => Expr::Unknown,
            "object_creation_expression" => named_children(node)
                .into_iter()
                .find(|c| matches!(c.kind(), "name" | "qualified_name" | "relative_name"))
                .and_then(|c| class_name(c, text))
                .map_or(Expr::Unknown, Expr::New),
            "parenthesized_expression" => node.named_child(0).map_or(Expr::Unknown, Expr::Inner),
            "string" | "encapsed_string" | "heredoc" | "nowdoc" => Expr::External,
            _ => Expr::Unknown,
        }
    }

    fn binding_type<'t>(&self, _decl: Node<'t>, _text: &str) -> Option<Typed<'t>> {
        None
    }

    fn implicit(&self, _name: &str) -> bool {
        false
    }

    fn calls_see_members(&self) -> bool {
        false
    }

    fn global_package_spans_folders(&self) -> bool {
        true
    }

    fn nested_types(&self) -> bool {
        false
    }

    fn magic_members(&self, receiver: Node<'_>) -> bool {
        matches!(receiver.kind(), "name" | "qualified_name" | "relative_name")
    }
}

fn contains(outer: Node<'_>, inner: Node<'_>) -> bool {
    outer.start_byte() <= inner.start_byte() && inner.end_byte() <= outer.end_byte()
}

/// The full path a `use` clause's name imports, with its group's prefix.
fn import_path(name: Node<'_>, text: &str) -> String {
    let path = dotted(text_of(name, text));
    let prefix = ancestor(name, "namespace_use_declaration")
        .and_then(|u| {
            named_children(u)
                .into_iter()
                .find(|c| c.kind() == "namespace_name")
        })
        .map(|p| dotted(text_of(p, text)));
    match prefix {
        Some(p) if !p.is_empty() => format!("{p}.{path}"),
        _ => path,
    }
}

/// The class the class around `n` extends, as [`class_name`] writes it.
fn parent_class(n: Node<'_>, text: &str) -> Option<String> {
    let class = ancestor(n, "class_declaration")?;
    let base = named_children(class)
        .into_iter()
        .find(|c| c.kind() == "base_clause")?;
    let first = named_children(base)
        .into_iter()
        .find(|c| matches!(c.kind(), "name" | "qualified_name" | "relative_name"))?;
    class_name(first, text)
}
