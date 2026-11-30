// SPDX-License-Identifier: Apache-2.0

//! Java's adapter (tree-sitter-java).

use coqo_syntax::SymbolKind;
use coqo_syntax::tree_sitter::Node;

use super::{
    Adapter, Expr, Facts, ImportFact, Site, Typed, ancestor, children, compact, named_children,
    text_of,
};
use crate::file::{Arity, SEP};

pub(crate) struct Java;

/// `java.lang`'s common types: in scope in every file without an import.
const JAVA_LANG: &[&str] = &[
    "AbstractMethodError",
    "Appendable",
    "ArithmeticException",
    "ArrayIndexOutOfBoundsException",
    "AssertionError",
    "AutoCloseable",
    "Boolean",
    "Byte",
    "CharSequence",
    "Character",
    "Class",
    "ClassCastException",
    "ClassNotFoundException",
    "CloneNotSupportedException",
    "Cloneable",
    "Comparable",
    "Deprecated",
    "Double",
    "Enum",
    "Error",
    "Exception",
    "Float",
    "FunctionalInterface",
    "IllegalArgumentException",
    "IllegalStateException",
    "IndexOutOfBoundsException",
    "Integer",
    "InterruptedException",
    "Iterable",
    "Long",
    "Math",
    "NullPointerException",
    "Number",
    "NumberFormatException",
    "Object",
    "Override",
    "Process",
    "Record",
    "Runnable",
    "Runtime",
    "RuntimeException",
    "SafeVarargs",
    "SecurityException",
    "Short",
    "StackOverflowError",
    "StrictMath",
    "String",
    "StringBuffer",
    "StringBuilder",
    "SuppressWarnings",
    "System",
    "Thread",
    "ThreadLocal",
    "Throwable",
    "UnsupportedOperationException",
    "Void",
];

/// The type a type node names, as written, without type arguments or
/// array dimensions.
pub(super) fn type_text(n: Node<'_>, text: &str) -> Option<String> {
    match n.kind() {
        "type_identifier" | "identifier" => Some(text_of(n, text).to_owned()),
        "scoped_type_identifier" | "scoped_identifier" => {
            let parts: Option<Vec<String>> = named_children(n)
                .into_iter()
                .filter(|c| c.kind() != "annotation" && c.kind() != "marker_annotation")
                .map(|c| type_text(c, text))
                .collect();
            Some(parts?.join("."))
        }
        "generic_type" => type_text(n.named_child(0)?, text),
        "array_type" => type_text(n.child_by_field_name("element")?, text),
        "annotated_type" => type_text(*named_children(n).last()?, text),
        "integral_type" | "floating_point_type" | "boolean_type" | "void_type" => {
            Some(text_of(n, text).to_owned())
        }
        _ => None,
    }
}

/// The types of a `type_list` (or of the list inside `n`).
fn type_list(n: Node<'_>, text: &str, out: &mut Vec<String>) {
    for c in named_children(n) {
        if c.kind() == "type_list" {
            type_list(c, text, out);
        } else if let Some(t) = type_text(c, text) {
            out.push(t);
        }
    }
}

fn arity(params: Option<Node<'_>>) -> Option<Arity> {
    let params = params?;
    let mut a = Arity::exact(0);
    let mut n = 0usize;
    for c in named_children(params) {
        match c.kind() {
            "formal_parameter" => n += 1,
            "spread_parameter" => {
                n += 1;
                a.varargs = true;
            }
            _ => {}
        }
    }
    a.params = n.min(62) as u8;
    Some(a)
}

/// The arguments of an `argument_list`.
fn args(list: Option<Node<'_>>) -> Option<usize> {
    list.map(|l| {
        named_children(l)
            .into_iter()
            .filter(|c| !c.is_extra())
            .count()
    })
}

impl Adapter for Java {
    fn facts(&self, root: Node<'_>, text: &str) -> Facts {
        let mut facts = Facts::default();
        for n in named_children(root) {
            match n.kind() {
                "package_declaration" => {
                    if let Some(p) = named_children(n)
                        .into_iter()
                        .find(|c| matches!(c.kind(), "scoped_identifier" | "identifier"))
                    {
                        facts.package = compact(p, text);
                    }
                }
                "import_declaration" => {
                    let kids = children(n);
                    let Some(path) = kids
                        .iter()
                        .find(|c| matches!(c.kind(), "scoped_identifier" | "identifier"))
                    else {
                        continue;
                    };
                    facts.imports.push(ImportFact {
                        path: compact(*path, text),
                        alias: None,
                        wildcard: kids.iter().any(|c| c.kind() == "asterisk"),
                        is_static: kids.iter().any(|c| c.kind() == "static"),
                    });
                }
                _ => {}
            }
        }
        facts
    }

    fn detail(&self, def: Node<'_>, kind: SymbolKind, text: &str) -> (String, Option<Arity>) {
        let mut supers = Vec::new();
        match def.kind() {
            "class_declaration" | "enum_declaration" | "record_declaration" => {
                if let Some(s) = def.child_by_field_name("superclass") {
                    type_list(s, text, &mut supers);
                }
                if let Some(i) = def.child_by_field_name("interfaces") {
                    type_list(i, text, &mut supers);
                }
                (supers.join(&SEP.to_string()), None)
            }
            "interface_declaration" => {
                if let Some(e) = named_children(def)
                    .into_iter()
                    .find(|c| c.kind() == "extends_interfaces")
                {
                    type_list(e, text, &mut supers);
                }
                (supers.join(&SEP.to_string()), None)
            }
            "field_declaration" | "constant_declaration" => (
                def.child_by_field_name("type")
                    .and_then(|t| type_text(t, text))
                    .unwrap_or_default(),
                None,
            ),
            "method_declaration" | "annotation_type_element_declaration" => (
                def.child_by_field_name("type")
                    .and_then(|t| type_text(t, text))
                    .unwrap_or_default(),
                arity(def.child_by_field_name("parameters")),
            ),
            "constructor_declaration" => {
                (String::new(), arity(def.child_by_field_name("parameters")))
            }
            // A record component: its type.
            "formal_parameter" if kind == SymbolKind::Field => (
                def.child_by_field_name("type")
                    .and_then(|t| type_text(t, text))
                    .unwrap_or_default(),
                None,
            ),
            _ => (String::new(), None),
        }
    }

    fn site<'t>(&self, ident: Node<'t>, text: &str) -> Site<'t> {
        let Some(parent) = ident.parent() else {
            return Site::Bare { args: None };
        };
        if ident.kind() == "type_identifier" {
            let mut qualifier = None;
            if parent.kind() == "scoped_type_identifier"
                && let Some(prefix) = parent.named_child(0)
                && prefix != ident
            {
                qualifier = type_text(prefix, text);
            }
            // `new T(…)`: the whole type node is the creation's `type`.
            let mut top = ident;
            while let Some(p) = top.parent()
                && (p.kind() == "generic_type"
                    || (p.kind() == "scoped_type_identifier"
                        && named_children(p).last() == Some(&top)))
            {
                top = p;
            }
            let ctor = top
                .parent()
                .filter(|p| {
                    p.kind() == "object_creation_expression"
                        && p.child_by_field_name("type") == Some(top)
                })
                .and_then(|p| args(p.child_by_field_name("arguments")));
            return Site::Type { qualifier, ctor };
        }
        match parent.kind() {
            "scoped_identifier" => {
                let import = ancestor(ident, "import_declaration");
                let path = if parent.child_by_field_name("name") == Some(ident) {
                    compact(parent, text)
                } else {
                    text_of(ident, text).to_owned()
                };
                let member = import.is_some_and(|i| {
                    children(i).iter().any(|c| c.kind() == "static")
                        && !children(i).iter().any(|c| c.kind() == "asterisk")
                        && parent.parent() == Some(i)
                        && parent.child_by_field_name("name") == Some(ident)
                });
                Site::Path {
                    path,
                    import: import.is_some(),
                    member,
                }
            }
            "method_invocation" if parent.child_by_field_name("name") == Some(ident) => {
                let args = args(parent.child_by_field_name("arguments"));
                match parent.child_by_field_name("object") {
                    Some(receiver) => Site::Member { receiver, args },
                    None => Site::Bare { args },
                }
            }
            "field_access" if parent.child_by_field_name("field") == Some(ident) => {
                match parent.child_by_field_name("object") {
                    Some(receiver) => Site::Member {
                        receiver,
                        args: None,
                    },
                    None => Site::Bare { args: None },
                }
            }
            "method_reference" if parent.named_child(0) != Some(ident) => Site::Member {
                receiver: parent.named_child(0).expect("a first child"),
                args: None,
            },
            "import_declaration" | "package_declaration" => Site::Path {
                path: text_of(ident, text).to_owned(),
                import: parent.kind() == "import_declaration",
                member: false,
            },
            _ => Site::Bare { args: None },
        }
    }

    fn expr<'t>(&self, node: Node<'t>, text: &str) -> Expr<'t> {
        match node.kind() {
            "identifier" | "type_identifier" => Expr::Name(node),
            "field_access" => match (
                node.child_by_field_name("object"),
                node.child_by_field_name("field"),
            ) {
                (Some(receiver), Some(name)) => Expr::Member { receiver, name },
                _ => Expr::Unknown,
            },
            "method_invocation" => match node.child_by_field_name("name") {
                Some(name) => Expr::Call {
                    receiver: node.child_by_field_name("object"),
                    name,
                    args: args(node.child_by_field_name("arguments")),
                },
                None => Expr::Unknown,
            },
            "object_creation_expression" => node
                .child_by_field_name("type")
                .and_then(|t| type_text(t, text))
                .map_or(Expr::Unknown, Expr::New),
            "cast_expression" => node
                .child_by_field_name("type")
                .and_then(|t| type_text(t, text))
                .map_or(Expr::Unknown, Expr::Cast),
            "parenthesized_expression" => node.named_child(0).map_or(Expr::Unknown, Expr::Inner),
            "this" => Expr::This,
            "super" => Expr::Super,
            "string_literal" | "text_block" | "class_literal" => Expr::External,
            _ => Expr::Unknown,
        }
    }

    fn binding_type<'t>(&self, decl: Node<'t>, text: &str) -> Option<Typed<'t>> {
        let p = decl.parent()?;
        let typed = |t: Node<'t>| -> Option<Typed<'t>> {
            if text_of(t, text) == "var" {
                None
            } else {
                type_text(t, text).map(Typed::Name)
            }
        };
        match p.kind() {
            "variable_declarator" => {
                let gp = p.parent()?;
                match gp.kind() {
                    "spread_parameter" => typed(gp.named_child(0)?),
                    _ => {
                        let t = gp.child_by_field_name("type")?;
                        if text_of(t, text) == "var" {
                            p.child_by_field_name("value").map(Typed::Init)
                        } else {
                            typed(t)
                        }
                    }
                }
            }
            "resource" => {
                let t = p.child_by_field_name("type")?;
                if text_of(t, text) == "var" {
                    p.child_by_field_name("value").map(Typed::Init)
                } else {
                    typed(t)
                }
            }
            "catch_formal_parameter" => {
                let ct = named_children(p)
                    .into_iter()
                    .find(|c| c.kind() == "catch_type")?;
                let types = named_children(ct);
                if types.len() == 1 {
                    typed(types[0])
                } else {
                    None
                }
            }
            "formal_parameter" | "enhanced_for_statement" => typed(p.child_by_field_name("type")?),
            "instanceof_expression" => typed(p.child_by_field_name("right")?),
            _ => None,
        }
    }

    fn implicit(&self, name: &str) -> bool {
        JAVA_LANG.contains(&name)
    }
}
