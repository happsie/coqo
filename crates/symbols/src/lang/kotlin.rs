// SPDX-License-Identifier: Apache-2.0

//! Kotlin's adapter (tree-sitter-kotlin-sg). The grammar has few field
//! names, so nodes are found by kind and position.

use coqo_syntax::SymbolKind;
use coqo_syntax::tree_sitter::Node;

use super::{
    Adapter, Expr, Facts, ImportFact, Site, Typed, ancestor, children, named_children, text_of,
};
use crate::file::{Arity, SEP};

pub(crate) struct Kotlin;

/// What every Kotlin file sees without an import (`kotlin.*`,
/// `kotlin.collections.*`, `kotlin.io.*`, …): the common types and
/// top-level functions.
const DEFAULT_IMPORTS: &[&str] = &[
    "Annotation",
    "Any",
    "Array",
    "ArrayList",
    "Boolean",
    "Byte",
    "Char",
    "CharSequence",
    "Collection",
    "Comparable",
    "Comparator",
    "Deprecated",
    "Double",
    "Enum",
    "Error",
    "Exception",
    "Float",
    "HashMap",
    "HashSet",
    "IllegalArgumentException",
    "IllegalStateException",
    "IndexOutOfBoundsException",
    "Int",
    "IntArray",
    "Iterable",
    "Iterator",
    "JvmField",
    "JvmName",
    "JvmOverloads",
    "JvmStatic",
    "Lazy",
    "LinkedHashMap",
    "LinkedHashSet",
    "List",
    "Long",
    "Map",
    "MutableCollection",
    "MutableList",
    "MutableMap",
    "MutableSet",
    "NoSuchElementException",
    "Nothing",
    "NullPointerException",
    "Number",
    "Pair",
    "Regex",
    "Result",
    "RuntimeException",
    "Sequence",
    "Set",
    "Short",
    "String",
    "StringBuilder",
    "Suppress",
    "TODO",
    "Throwable",
    "Triple",
    "UnsupportedOperationException",
    "Unit",
    "also",
    "apply",
    "arrayListOf",
    "arrayOf",
    "buildList",
    "buildMap",
    "buildSet",
    "buildString",
    "check",
    "checkNotNull",
    "emptyList",
    "emptyMap",
    "emptySequence",
    "emptySet",
    "error",
    "hashMapOf",
    "hashSetOf",
    "intArrayOf",
    "lazy",
    "let",
    "linkedMapOf",
    "listOf",
    "listOfNotNull",
    "mapOf",
    "maxOf",
    "minOf",
    "mutableListOf",
    "mutableMapOf",
    "mutableSetOf",
    "print",
    "println",
    "repeat",
    "require",
    "requireNotNull",
    "run",
    "runCatching",
    "sequenceOf",
    "setOf",
    "synchronized",
    "takeIf",
    "takeUnless",
    "to",
    "with",
];

/// The type a type node names, as written, without type arguments or
/// nullability.
pub(super) fn type_text(n: Node<'_>, text: &str) -> Option<String> {
    match n.kind() {
        "user_type" => {
            let parts: Vec<String> = named_children(n)
                .into_iter()
                .filter_map(|c| match c.kind() {
                    "type_identifier" => Some(text_of(c, text).to_owned()),
                    "simple_user_type" => c
                        .named_child(0)
                        .filter(|t| {
                            t.kind() == "simple_identifier" || t.kind() == "type_identifier"
                        })
                        .map(|t| text_of(t, text).to_owned()),
                    _ => None,
                })
                .collect();
            (!parts.is_empty()).then(|| parts.join("."))
        }
        "nullable_type" | "parenthesized_type" | "non_nullable_type" => {
            type_text(n.named_child(0)?, text)
        }
        "type_identifier" => Some(text_of(n, text).to_owned()),
        _ => None,
    }
}

fn is_type(n: Node<'_>) -> bool {
    matches!(
        n.kind(),
        "user_type"
            | "nullable_type"
            | "parenthesized_type"
            | "non_nullable_type"
            | "function_type"
    )
}

/// The supertypes of a class, object or companion.
fn delegations(def: Node<'_>, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for d in named_children(def) {
        if d.kind() != "delegation_specifier" {
            continue;
        }
        for c in named_children(d) {
            let t = match c.kind() {
                "user_type" => type_text(c, text),
                "constructor_invocation" | "explicit_delegation" => named_children(c)
                    .into_iter()
                    .find(|x| x.kind() == "user_type")
                    .and_then(|u| type_text(u, text)),
                _ => None,
            };
            out.extend(t);
        }
    }
    out
}

fn arity(params: Option<Node<'_>>) -> Option<Arity> {
    let params = params?;
    let mut a = Arity::exact(0);
    let mut n = 0usize;
    for c in children(params) {
        match c.kind() {
            "parameter" => n += 1,
            "=" => a.defaults = true,
            "parameter_modifiers" if text_of_has(c, "vararg") => a.varargs = true,
            _ => {}
        }
    }
    a.params = n.min(62) as u8;
    Some(a)
}

fn text_of_has(n: Node<'_>, word: &str) -> bool {
    let mut c = n.walk();
    n.children(&mut c)
        .any(|k| k.kind() == word || (k.child_count() > 0 && text_of_has(k, word)))
}

/// The arguments of a `call_suffix`: its value arguments and a trailing
/// lambda.
fn call_args(suffix: Node<'_>) -> usize {
    let mut n = 0;
    for c in named_children(suffix) {
        match c.kind() {
            "value_arguments" => {
                n += named_children(c)
                    .into_iter()
                    .filter(|a| a.kind() == "value_argument")
                    .count();
            }
            "annotated_lambda" | "lambda_literal" => n += 1,
            _ => {}
        }
    }
    n
}

/// The call suffix of call expression `call`.
fn suffix(call: Node<'_>) -> Option<Node<'_>> {
    named_children(call)
        .into_iter()
        .find(|c| c.kind() == "call_suffix")
}

/// The expression after `=` in a property declaration.
fn initializer(prop: Node<'_>) -> Option<Node<'_>> {
    let mut seen_eq = false;
    for c in children(prop) {
        if c.kind() == "=" {
            seen_eq = true;
        } else if seen_eq && c.is_named() {
            return Some(c);
        }
    }
    None
}

/// What a property's initializer says of its type: `Cart()` for a call of
/// `Cart`.
fn initializer_detail(init: Node<'_>, text: &str) -> Option<String> {
    if init.kind() == "call_expression" {
        let callee = init.named_child(0)?;
        if callee.kind() == "simple_identifier" {
            return Some(format!("{}()", text_of(callee, text)));
        }
    }
    None
}

impl Adapter for Kotlin {
    fn facts(&self, root: Node<'_>, text: &str) -> Facts {
        let mut facts = Facts::default();
        let path = |n: Node<'_>| -> String {
            named_children(n)
                .into_iter()
                .filter(|c| c.kind() == "simple_identifier")
                .map(|c| text_of(c, text))
                .collect::<Vec<_>>()
                .join(".")
        };
        let mut headers = Vec::new();
        for n in named_children(root) {
            match n.kind() {
                "package_header" => {
                    if let Some(id) = named_children(n)
                        .into_iter()
                        .find(|c| c.kind() == "identifier")
                    {
                        facts.package = path(id);
                    }
                }
                "import_list" => headers.extend(
                    named_children(n)
                        .into_iter()
                        .filter(|c| c.kind() == "import_header"),
                ),
                "import_header" => headers.push(n),
                _ => {}
            }
        }
        for h in headers {
            let kids = named_children(h);
            let Some(id) = kids.iter().find(|c| c.kind() == "identifier") else {
                continue;
            };
            facts.imports.push(ImportFact {
                path: path(*id),
                alias: kids
                    .iter()
                    .find(|c| c.kind() == "import_alias")
                    .and_then(|a| a.named_child(0))
                    .map(|a| text_of(a, text).to_owned()),
                wildcard: kids.iter().any(|c| c.kind() == "wildcard_import"),
                is_static: false,
            });
        }
        facts
    }

    fn detail(&self, def: Node<'_>, _kind: SymbolKind, text: &str) -> (String, Option<Arity>) {
        match def.kind() {
            "class_declaration" | "object_declaration" | "companion_object" => {
                (delegations(def, text).join(&SEP.to_string()), None)
            }
            "type_alias" => (
                named_children(def)
                    .into_iter()
                    .rev()
                    .find(|c| is_type(*c))
                    .and_then(|t| type_text(t, text))
                    .unwrap_or_default(),
                None,
            ),
            "property_declaration" => {
                let var = named_children(def)
                    .into_iter()
                    .find(|c| c.kind() == "variable_declaration");
                let declared = var.and_then(|v| {
                    named_children(v)
                        .into_iter()
                        .find(|c| is_type(*c))
                        .and_then(|t| type_text(t, text))
                });
                let detail = declared
                    .or_else(|| initializer(def).and_then(|i| initializer_detail(i, text)))
                    .unwrap_or_default();
                (detail, None)
            }
            "class_parameter" => (
                named_children(def)
                    .into_iter()
                    .find(|c| is_type(*c))
                    .and_then(|t| type_text(t, text))
                    .unwrap_or_default(),
                None,
            ),
            "function_declaration" => {
                let kids = named_children(def);
                let params = kids
                    .iter()
                    .position(|c| c.kind() == "function_value_parameters");
                let ret = params.and_then(|at| {
                    kids[at + 1..]
                        .iter()
                        .find(|c| is_type(**c))
                        .and_then(|t| type_text(*t, text))
                });
                let mut detail = ret.unwrap_or_default();
                // An extension's receiver type follows the return type.
                if let Some(recv) = def
                    .child_by_field_name("receiver")
                    .and_then(|r| r.named_child(0))
                    .and_then(|t| type_text(t, text))
                {
                    detail.push(SEP);
                    detail.push_str(&recv);
                }
                (detail, arity(params.map(|at| kids[at])))
            }
            "secondary_constructor" => (
                String::new(),
                arity(
                    named_children(def)
                        .into_iter()
                        .find(|c| c.kind() == "function_value_parameters"),
                ),
            ),
            _ => (String::new(), None),
        }
    }

    fn site<'t>(&self, ident: Node<'t>, text: &str) -> Site<'t> {
        let Some(parent) = ident.parent() else {
            return Site::Bare { args: None };
        };
        if ident.kind() == "type_identifier" {
            if let Some(h) = ancestor(ident, "import_header") {
                // `import a.B as C`: `C` is the import.
                let path = named_children(h)
                    .into_iter()
                    .find(|c| c.kind() == "identifier")
                    .map(|id| {
                        named_children(id)
                            .into_iter()
                            .map(|c| text_of(c, text))
                            .collect::<Vec<_>>()
                            .join(".")
                    })
                    .unwrap_or_default();
                return Site::Path {
                    path,
                    import: true,
                    member: false,
                };
            }
            let mut qualifier = None;
            if parent.kind() == "user_type" {
                let before: Vec<&str> = named_children(parent)
                    .into_iter()
                    .take_while(|c| *c != ident)
                    .filter(|c| c.kind() == "type_identifier")
                    .map(|c| text_of(c, text))
                    .collect();
                if !before.is_empty() {
                    qualifier = Some(before.join("."));
                }
            }
            // `: Base(…)`: the supertype's constructor is called.
            let ctor = parent
                .parent()
                .filter(|p| parent.kind() == "user_type" && p.kind() == "constructor_invocation")
                .map(|p| {
                    named_children(p)
                        .into_iter()
                        .find(|c| c.kind() == "value_arguments")
                        .map_or(0, |a| {
                            named_children(a)
                                .into_iter()
                                .filter(|v| v.kind() == "value_argument")
                                .count()
                        })
                });
            return Site::Type { qualifier, ctor };
        }
        match parent.kind() {
            "navigation_suffix" => {
                let Some(nav) = parent.parent() else {
                    return Site::Bare { args: None };
                };
                let args = nav
                    .parent()
                    .filter(|c| c.kind() == "call_expression" && c.named_child(0) == Some(nav))
                    .and_then(suffix)
                    .map(call_args);
                match nav.named_child(0) {
                    Some(receiver) if receiver != parent => Site::Member { receiver, args },
                    _ => Site::Bare { args },
                }
            }
            "call_expression" if parent.named_child(0) == Some(ident) => Site::Bare {
                args: suffix(parent).map(call_args),
            },
            "identifier" => {
                let import = ancestor(ident, "import_header").is_some();
                let path: Vec<&str> = named_children(parent)
                    .into_iter()
                    .take_while(|c| *c != ident)
                    .chain([ident])
                    .map(|c| text_of(c, text))
                    .collect();
                Site::Path {
                    path: path.join("."),
                    import,
                    member: false,
                }
            }
            "callable_reference" if parent.named_child(0) != Some(ident) => {
                match parent.named_child(0) {
                    Some(receiver) => Site::Member {
                        receiver,
                        args: None,
                    },
                    None => Site::Bare { args: None },
                }
            }
            _ => Site::Bare { args: None },
        }
    }

    fn expr<'t>(&self, node: Node<'t>, text: &str) -> Expr<'t> {
        match node.kind() {
            "simple_identifier" | "type_identifier" => Expr::Name(node),
            "navigation_expression" => {
                let name = named_children(node)
                    .into_iter()
                    .rfind(|c| c.kind() == "navigation_suffix")
                    .and_then(|s| {
                        named_children(s)
                            .into_iter()
                            .find(|c| c.kind() == "simple_identifier")
                    });
                match (node.named_child(0), name) {
                    (Some(receiver), Some(name)) => Expr::Member { receiver, name },
                    _ => Expr::Unknown,
                }
            }
            "call_expression" => {
                let args = suffix(node).map(call_args);
                let Some(callee) = node.named_child(0) else {
                    return Expr::Unknown;
                };
                match callee.kind() {
                    "simple_identifier" => Expr::Call {
                        receiver: None,
                        name: callee,
                        args,
                    },
                    "navigation_expression" => match self.expr(callee, text) {
                        Expr::Member { receiver, name } => Expr::Call {
                            receiver: Some(receiver),
                            name,
                            args,
                        },
                        _ => Expr::Unknown,
                    },
                    _ => Expr::Unknown,
                }
            }
            "this_expression" => Expr::This,
            "super_expression" => Expr::Super,
            "parenthesized_expression" | "postfix_expression" => {
                node.named_child(0).map_or(Expr::Unknown, Expr::Inner)
            }
            "as_expression" => named_children(node)
                .into_iter()
                .rev()
                .find(|c| is_type(*c))
                .and_then(|t| type_text(t, text))
                .map_or(Expr::Unknown, Expr::Cast),
            "string_literal" | "line_string_literal" | "multi_line_string_literal" => {
                Expr::External
            }
            _ => Expr::Unknown,
        }
    }

    fn binding_type<'t>(&self, decl: Node<'t>, text: &str) -> Option<Typed<'t>> {
        let p = decl.parent()?;
        match p.kind() {
            "variable_declaration" => {
                if let Some(t) = named_children(p).into_iter().find(|c| is_type(*c)) {
                    return type_text(t, text).map(Typed::Name);
                }
                let prop = p.parent().filter(|g| g.kind() == "property_declaration")?;
                initializer(prop).map(Typed::Init)
            }
            "parameter" | "class_parameter" => named_children(p)
                .into_iter()
                .find(|c| is_type(*c))
                .and_then(|t| type_text(t, text))
                .map(Typed::Name),
            _ => None,
        }
    }

    fn implicit(&self, name: &str) -> bool {
        DEFAULT_IMPORTS.contains(&name)
    }
}
