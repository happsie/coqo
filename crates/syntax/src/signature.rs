// SPDX-License-Identifier: Apache-2.0

//! A definition's **signature**: its declaration text without its body,
//! normalised so that two spellings of the same declaration compare equal and
//! a changed parameter, type or modifier compares different (ADR 0064).
//!
//! The text is built from the definition's syntax tree, token by token, and
//! joined by one set of spacing rules, so it does not depend on the source's
//! whitespace, line breaks, trailing commas or comments. The rules, per
//! piece:
//!
//! - **In a signature:** visibility and other modifiers, the name, generics
//!   and type parameters, parameters with their types and default values,
//!   the return type, `where`/`throws` clauses, `extends`/`implements`
//!   clauses, a function-valued constant's parameters and return type, and
//!   (Rust, TypeScript, Go, Kotlin, PHP) the keyword that introduces it
//!   (`const`, `type`, `export`).
//! - **Not in it:** the body; doc and other comments; attributes,
//!   annotations and decorators (metadata, and their order means nothing);
//!   a type's members (each is a definition of its own: a struct, class,
//!   interface or enum is its header); the initialiser of a field, constant
//!   or variable (its type is the signature, its value is not); an enum
//!   member's arguments or value; a trailing `;` or `,`.
//! - **Sorted:** modifiers (`public static` equals `static public`) in
//!   Java, Kotlin and PHP, where their order carries no meaning.
//! - **Body-less declarations** (a trait or interface method, an abstract
//!   method, an overload signature) have no body to cut: the whole
//!   declaration is the signature.
//! - **Inferred types** are invisible to a syntax tree: `const X = 5` is
//!   `const X`, so a change of the value's type alone is not a change of
//!   signature.
//!
//! Python and the data languages have no signatures yet ([`signature`]
//! returns `None`).

use tree_sitter::Node;

use crate::document::Document;
use crate::symbols::{Symbol, SymbolKind};

/// The signature of `symbol`, a definition found in `doc`; `None` when the
/// document's language has no signature rules or the definition's node
/// cannot be found.
pub(crate) fn signature(doc: &Document, symbol: &Symbol) -> Option<String> {
    let lang = Lang::of(doc.language().id())?;
    let text = doc.text();
    let root = doc.tree().root_node();
    let (start, end) = (symbol.range.start, symbol.range.end);
    let mut def = root.descendant_for_byte_range(start, end)?;
    // The outermost node with the definition's exact range (not the root).
    let same = |n: Node| n.start_byte() == start && trimmed_end(text, n) == end;
    if !same(def) {
        return None;
    }
    while let Some(parent) = def.parent() {
        if parent.parent().is_some() && same(parent) {
            def = parent;
        } else {
            break;
        }
    }
    let mut w = Walker {
        text,
        lang,
        kind: symbol.kind,
        def,
        name_start: symbol.name_range.start,
        tokens: Vec::new(),
        cut: false,
    };
    if symbol.kind == SymbolKind::EnumMember && lang != Lang::Rust {
        // `ONE(1)`, `A = 1`, `case H = 'h'`: the member is its name.
        return Some(collapse(&text[symbol.name_range.clone()]));
    }
    w.prefix();
    w.node(def, None);
    while matches!(w.tokens.last(), Some(Tok::Text(t)) if t == ";" || t == ",") {
        w.tokens.pop();
    }
    let out = render(&w.tokens);
    (!out.is_empty()).then_some(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    Ts,
    Js,
    Java,
    Kotlin,
    Go,
    Php,
}

impl Lang {
    fn of(id: &str) -> Option<Self> {
        Some(match id {
            "rust" => Self::Rust,
            "typescript" | "tsx" => Self::Ts,
            "javascript" => Self::Js,
            "java" => Self::Java,
            "kotlin" => Self::Kotlin,
            "go" => Self::Go,
            "php" => Self::Php,
            _ => return None,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Tok {
    Text(String),
    /// A space the spacing rules would not put.
    Space,
    /// No space before the next token, where the rules would put one.
    Glue,
}

struct Walker<'a> {
    text: &'a str,
    lang: Lang,
    kind: SymbolKind,
    def: Node<'a>,
    name_start: usize,
    tokens: Vec<Tok>,
    /// An initialiser was reached: nothing more is emitted.
    cut: bool,
}

impl<'a> Walker<'a> {
    fn push(&mut self, s: &str) {
        self.tokens.push(Tok::Text(s.to_string()));
    }

    /// The keyword or `export` that introduces the definition and sits
    /// outside its node.
    fn prefix(&mut self) {
        let def = self.def;
        match (self.lang, def.kind()) {
            (Lang::Ts | Lang::Js, "variable_declarator") => {
                self.export_prefix(def.parent().and_then(|p| p.parent()));
                if let Some(first) = def.parent().and_then(|p| p.child(0)) {
                    self.push(&self.text[first.byte_range()]);
                }
            }
            (Lang::Ts | Lang::Js, _) => self.export_prefix(def.parent()),
            (Lang::Go, "type_spec" | "type_alias" | "const_spec" | "var_spec") => {
                let mut up = def.parent();
                while let Some(n) = up {
                    if matches!(
                        n.kind(),
                        "type_declaration" | "const_declaration" | "var_declaration"
                    ) {
                        if let Some(first) = n.child(0) {
                            self.push(&self.text[first.byte_range()]);
                        }
                        break;
                    }
                    up = n.parent();
                }
            }
            _ => {}
        }
    }

    fn export_prefix(&mut self, node: Option<Node<'a>>) {
        if let Some(n) = node.filter(|n| n.kind() == "export_statement") {
            self.push("export");
            let mut c = n.walk();
            if n.children(&mut c).any(|ch| ch.kind() == "default") {
                self.push("default");
            }
        }
    }

    fn is_initialised(&self) -> bool {
        matches!(
            self.kind,
            SymbolKind::Field
                | SymbolKind::Constant
                | SymbolKind::Variable
                | SymbolKind::EnumMember
        )
    }

    /// Whether the child `n` (in field `field`) of `parent` is left out.
    fn skipped(&self, n: Node<'a>, field: Option<&str>, parent: Node<'a>) -> bool {
        let kind = n.kind();
        if kind.contains("comment")
            || matches!(
                kind,
                "annotation"
                    | "marker_annotation"
                    | "decorator"
                    | "attribute_list"
                    | "attribute_item"
                    | "inner_attribute_item"
                    | "file_annotation"
            )
        {
            return true;
        }
        if field == Some("body") && parent.kind() != "enum_variant" {
            return true;
        }
        let at_def = parent.id() == self.def.id();
        if at_def && matches!(kind, "{" | "}" | ";") {
            return true;
        }
        let by_lang = match self.lang {
            Lang::Rust => matches!(kind, "macro_rule"),
            Lang::Kotlin => {
                matches!(
                    kind,
                    "function_body"
                        | "class_body"
                        | "enum_class_body"
                        | "property_delegate"
                        | "getter"
                        | "setter"
                        | "constructor_delegation_call"
                ) || (at_def && parent.kind() == "secondary_constructor" && kind == ":")
            }
            Lang::Go => {
                matches!(self.kind, SymbolKind::Struct | SymbolKind::Interface)
                    && matches!(
                        kind,
                        "field_declaration_list" | "method_elem" | "type_elem" | "{" | "}"
                    )
            }
            Lang::Ts | Lang::Js => at_def && kind == "=>",
            _ => false,
        };
        by_lang
            || (kind == "=>" && parent.kind() == "arrow_function")
            || self.other_declarator(n, parent)
    }

    /// A sibling declarator of the symbol's own: `$y` of `public $x, $y;`.
    fn other_declarator(&self, n: Node<'a>, parent: Node<'a>) -> bool {
        match n.kind() {
            "property_element" | "const_element" | "variable_declarator" => {
                !(n.start_byte() <= self.name_start && self.name_start < n.end_byte())
                    && parent.id() == self.def.id()
            }
            "," => {
                parent.id() == self.def.id()
                    && matches!(
                        self.lang,
                        Lang::Php | Lang::Java | Lang::Ts | Lang::Js | Lang::Go
                    )
                    && {
                        let mut c = parent.walk();
                        parent
                            .children(&mut c)
                            .any(|s| s.kind() == "property_element" || s.kind() == "const_element")
                    }
            }
            _ => false,
        }
    }

    fn node(&mut self, n: Node<'a>, field: Option<&str>) {
        let _ = field;
        let kind = n.kind();
        if is_atomic(kind) {
            let t = collapse_atomic(&self.text[n.byte_range()]);
            self.push(&t);
            return;
        }
        if n.child_count() == 0 {
            let t = &self.text[n.byte_range()];
            if t.is_empty() {
                return;
            }
            let parent_kind = n.parent().map_or("", |p| p.kind());
            if self.is_initialised() && t == "=" && parent_kind != "type_binding" {
                self.cut = true;
                return;
            }
            if self.lang == Lang::Java && self.kind == SymbolKind::Method && t == "default" {
                self.cut = true;
                return;
            }
            self.push(t);
            return;
        }
        // Type parameters that come before the name or the return type.
        if kind == "type_parameters"
            && n.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "function_declaration" | "method_declaration" | "constructor_declaration"
                ) && matches!(self.lang, Lang::Kotlin | Lang::Java)
            })
        {
            self.tokens.push(Tok::Space);
        }
        if self.lang == Lang::Go && field == Some("receiver") {
            self.tokens.push(Tok::Space);
        }
        if self.lang != Lang::Go
            && kind == "object_type"
            && n.parent().is_some_and(|p| p.id() == self.def.id())
            && self.kind == SymbolKind::TypeAlias
        {
            self.push("{}");
            return;
        }
        let go_array = self.lang == Lang::Go && matches!(kind, "slice_type" | "array_type");
        let mut cursor = n.walk();
        let mut children: Vec<(Node<'a>, Option<&'static str>)> = Vec::new();
        if cursor.goto_first_child() {
            loop {
                children.push((cursor.node(), cursor.field_name()));
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
        let lang = self.lang;
        let sortable = move |c: Node<'a>| {
            matches!(lang, Lang::Java | Lang::Kotlin | Lang::Php)
                && (kind == "modifiers" || c.kind().ends_with("_modifier"))
        };
        let mut i = 0;
        while i < children.len() && !self.cut {
            let (c, f) = children[i];
            if sortable(c) {
                let mut units: Vec<String> = Vec::new();
                while i < children.len() && sortable(children[i].0) {
                    let (c, f) = children[i];
                    if !self.skipped(c, f, n) {
                        let saved = std::mem::take(&mut self.tokens);
                        self.node(c, f);
                        let unit = std::mem::replace(&mut self.tokens, saved);
                        let unit = render(&unit);
                        if !unit.is_empty() {
                            units.push(unit);
                        }
                    }
                    i += 1;
                }
                units.sort();
                for u in units {
                    self.push(&u);
                }
                continue;
            }
            i += 1;
            if self.skipped(c, f, n) {
                continue;
            }
            self.node(c, f);
            if go_array && c.kind() == "]" {
                self.tokens.push(Tok::Glue);
            }
        }
    }
}

fn trimmed_end(text: &str, n: Node<'_>) -> usize {
    n.start_byte() + text[n.byte_range()].trim_end().len()
}

/// Nodes whose source text is kept as written: the parts of a string, a
/// lifetime or a variable are not tokens to space apart.
fn is_atomic(kind: &str) -> bool {
    kind.contains("string")
        || kind.contains("char_literal")
        || kind.contains("character_literal")
        || matches!(kind, "lifetime" | "variable_name" | "heredoc")
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Atomic text keeps its inner whitespace except for the line breaks and
/// indentation of a multi-line literal, which is collapsed.
fn collapse_atomic(s: &str) -> String {
    if s.contains('\n') {
        collapse(s)
    } else {
        s.to_string()
    }
}

fn ident_end(t: &str) -> bool {
    t.chars()
        .last()
        .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

fn ident_start(t: &str) -> bool {
    t.chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == '\\' || c == '$')
}

/// Join tokens with one set of spacing rules: none around `.`, `::` and
/// inside brackets, none before `,` `;` `:` and closing brackets, a space
/// elsewhere; a trailing comma before a closing bracket is dropped.
fn render(tokens: &[Tok]) -> String {
    let mut out = String::new();
    let mut prev: Option<&str> = None;
    let mut force = false;
    let mut glued = false;
    let texts: Vec<&str> = tokens
        .iter()
        .filter_map(|t| match t {
            Tok::Text(s) => Some(s.as_str()),
            Tok::Space | Tok::Glue => None,
        })
        .collect();
    let mut idx = 0;
    for tok in tokens {
        let cur = match tok {
            Tok::Space => {
                force = true;
                continue;
            }
            Tok::Glue => {
                glued = true;
                continue;
            }
            Tok::Text(s) => s.as_str(),
        };
        let next = texts.get(idx + 1).copied();
        idx += 1;
        if cur == "," && matches!(next, Some(")" | "]" | ">" | "}") | None) {
            continue;
        }
        if let Some(p) = prev {
            let glue = glued
                || !force
                    && (matches!(cur, "," | ";" | ")" | "]" | ">" | "." | "::" | ":" | "\\")
                        || matches!(
                            p,
                            "(" | "["
                                | "<"
                                | "."
                                | "::"
                                | "&"
                                | "*"
                                | "@"
                                | "#["
                                | "#"
                                | "..."
                                | "\\"
                        )
                        || (cur == "("
                            && p != "async"
                            && (ident_end(p) || matches!(p, ">" | "]")))
                        || (cur == "[" && (ident_end(p) || matches!(p, ">" | "]")))
                        || (cur == "<" && ident_end(p))
                        || (cur == "?" && (ident_end(p) || matches!(p, ">" | ")" | "]")))
                        || (cur == "!" && ident_end(p) && p != "macro_rules")
                        || (p == "?" && ident_start(cur)));
            if !glue {
                out.push(' ');
            }
        }
        force = false;
        glued = false;
        out.push_str(cur);
        prev = Some(cur);
    }
    out
}
