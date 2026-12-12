// SPDX-License-Identifier: Apache-2.0

//! `find_symbol` and `find_references_approx`: the workspace symbol index
//! (`symbols/*`, ADR 0043, issue #205); `map_symbols`: the change map of
//! named symbols, built on it (`symbols/namedMap`, ADR 0052, #1258).
//!
//! Core tools although ADR 0014 leaves code search to the harness: the
//! index is Coqo's own, kept warm in the daemon for the whole workspace
//! with unsaved buffers laid over it, so one call answers what would take
//! the agent a Grep and several Reads. Both work with the ⚡ bolt off.
//! References are by name and scope, without types, and say so.

use coqo_protocol::methods::editor::{Position, Range};
use coqo_protocol::methods::symbols::{
    self as sm, ChangeMapNode, MAX_REFERENCES_LIMIT, MAX_SEARCH_LIMIT, NameStatus, NamedMapParams,
    NamedMapResult, PositionParams, ReferenceConfidence, ReferencesParams, SearchParams,
    SymbolMatch, SymbolName,
};
use coqo_protocol::methods::syntax::SymbolKind;
use coqo_protocol::methods::workspace::{RootId, WorkspaceInfo};
use serde_json::{Map, Value, json};

use super::{absolute, opt_str, opt_u64, path_properties, place, target, workspace};
use crate::registry::{BoxFuture, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// The tools' names.
pub const FIND_SYMBOL: &str = "find_symbol";
pub const FIND_REFERENCES: &str = "find_references_approx";

const DEFAULT_LIMIT: u64 = 20;
const DEFAULT_REFERENCES: u64 = 100;

/// The kinds an agent may filter by, as the schema names them.
const KINDS: &[(&str, &[SymbolKind])] = &[
    ("class", &[SymbolKind::Class]),
    ("interface", &[SymbolKind::Interface]),
    ("trait", &[SymbolKind::Trait]),
    ("struct", &[SymbolKind::Struct]),
    ("enum", &[SymbolKind::Enum]),
    ("enum_member", &[SymbolKind::EnumMember]),
    ("type_alias", &[SymbolKind::TypeAlias]),
    (
        "type",
        &[
            SymbolKind::Class,
            SymbolKind::Interface,
            SymbolKind::Trait,
            SymbolKind::Struct,
            SymbolKind::Enum,
            SymbolKind::TypeAlias,
        ],
    ),
    ("function", &[SymbolKind::Function]),
    ("method", &[SymbolKind::Method, SymbolKind::Constructor]),
    ("constructor", &[SymbolKind::Constructor]),
    ("field", &[SymbolKind::Field]),
    ("constant", &[SymbolKind::Constant]),
    ("variable", &[SymbolKind::Variable]),
    ("module", &[SymbolKind::Module]),
    ("macro", &[SymbolKind::Macro]),
];

fn kind_name(k: SymbolKind) -> &'static str {
    match k {
        SymbolKind::Module => "module",
        SymbolKind::Class => "class",
        SymbolKind::Interface => "interface",
        SymbolKind::Trait => "trait",
        SymbolKind::Struct => "struct",
        SymbolKind::Enum => "enum",
        SymbolKind::EnumMember => "enum_member",
        SymbolKind::TypeAlias => "type_alias",
        SymbolKind::Impl => "impl",
        SymbolKind::Function => "function",
        SymbolKind::Method => "method",
        SymbolKind::Constructor => "constructor",
        SymbolKind::Field => "field",
        SymbolKind::Constant => "constant",
        SymbolKind::Variable => "variable",
        SymbolKind::Macro => "macro",
        SymbolKind::Heading => "heading",
        SymbolKind::Key => "key",
        SymbolKind::Table => "table",
        SymbolKind::Element => "element",
        SymbolKind::Rule => "rule",
    }
}

/// The separator a language writes containers with.
fn separator(language: &str) -> &'static str {
    match language {
        "rust" => "::",
        "php" => "\\",
        _ => ".",
    }
}

/// `shapes::Circle::area`, `CheckoutService.place`.
fn qualified(s: &SymbolMatch) -> String {
    let sep = separator(&s.language);
    let mut q = s.container.join(sep);
    if !q.is_empty() {
        q.push_str(sep);
    }
    q.push_str(&s.name);
    q
}

/// `{line, column}`, 1-based.
fn at(p: Position) -> Value {
    json!({ "line": p.line + 1, "column": p.character + 1 })
}

fn range_json(r: &Range) -> Value {
    json!({ "start": at(r.start), "end": at(r.end) })
}

fn kinds_arg(args: &Map<String, Value>) -> Result<Option<Vec<SymbolKind>>, ToolError> {
    let Some(list) = args.get("kinds").and_then(Value::as_array) else {
        return Ok(None);
    };
    let mut kinds = Vec::new();
    for k in list {
        let name = k.as_str().unwrap_or_default();
        let (_, of) = KINDS
            .iter()
            .find(|(n, _)| *n == name)
            .ok_or_else(|| ToolError::InvalidArguments(format!("unknown kind `{name}`")))?;
        kinds.extend_from_slice(of);
    }
    kinds.sort_by_key(|k| kind_name(*k));
    kinds.dedup();
    Ok(Some(kinds))
}

/// `find_symbol`.
#[derive(Debug)]
pub struct FindSymbolTool;

impl Tool for FindSymbolTool {
    fn definition(&self) -> ToolDefinition {
        let kinds: Vec<&str> = KINDS.iter().map(|(n, _)| *n).collect();
        ToolDefinition::new(
            FIND_SYMBOL,
            "Find where classes, functions, methods, fields and other definitions are in the \
             whole workspace, by name, from Coqo's always-on index (unsaved edits included, no \
             language server needed). Use it before grepping for a definition. `query` is fuzzy \
             (`plcord` finds `placeOrder`); `Type.member` (or `Type::member`) narrows by \
             container. Returns each match's absolute path, 1-based line and container.",
        )
        .with_title("Find a symbol's definition")
        .with_schema(json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 200,
                    "description": "A name or part of one: `CheckoutService`, `placeOrder`, `Cart.total`.",
                },
                "kinds": {
                    "type": "array",
                    "items": { "type": "string", "enum": kinds },
                    "description": "Only these kinds (`type` is any class, interface, trait, struct, enum or alias).",
                },
                "path": {
                    "type": "string",
                    "maxLength": 500,
                    "description": "Only files whose root-relative path matches: a glob (`src/**/*.kt`, `*.java`) or a folder or file name (`checkout`).",
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_SEARCH_LIMIT,
                    "description": format!("Most results to return (default {DEFAULT_LIMIT})."),
                },
            },
            "required": ["query"],
            "additionalProperties": false,
        }))
        .read_only()
        .closed_world()
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let query = opt_str(&args, "query")
                .ok_or_else(|| ToolError::InvalidArguments("`query` is required".into()))?
                .to_owned();
            let limit = opt_u64(&args, "limit").unwrap_or(DEFAULT_LIMIT);
            let params = SearchParams {
                workspace: cx.workspace().clone(),
                query: query.clone(),
                kinds: kinds_arg(&args)?,
                path: opt_str(&args, "path").map(str::to_owned),
                limit: Some(u32::try_from(limit).unwrap_or(MAX_SEARCH_LIMIT)),
            };
            let ws = workspace(cx).await?;
            let found = cx.daemon().request::<sm::Search>(params).await?;
            let symbols: Vec<Value> = found.symbols.iter().map(|s| symbol_json(&ws, s)).collect();
            let mut lines = Vec::new();
            if found.indexing {
                lines.push(
                    "The index is still being built: results may be missing; try again shortly."
                        .to_owned(),
                );
            }
            if found.symbols.is_empty() {
                lines.push(format!("No definition matches `{query}`."));
            }
            for s in &found.symbols {
                lines.push(format!(
                    "{}:{}  {} {}{}",
                    absolute(&ws, s.root, &s.path),
                    s.range.start.line + 1,
                    kind_name(s.kind),
                    qualified(s),
                    if s.source == sm::SymbolSource::Buffer {
                        " (unsaved)"
                    } else {
                        ""
                    }
                ));
            }
            if found.truncated {
                lines.push(format!(
                    "{} more matches not shown: narrow the query, `kinds` or `path`, or raise `limit`.",
                    found.total.saturating_sub(found.symbols.len() as u64)
                ));
            }
            Ok(ToolOutput {
                text: lines.join("\n"),
                structured: Some(json!({
                    "symbols": symbols,
                    "total": found.total,
                    "truncated": found.truncated,
                    "indexing": found.indexing,
                })),
            })
        })
    }
}

fn symbol_json(ws: &WorkspaceInfo, s: &SymbolMatch) -> Value {
    let mut v = json!({
        "name": s.name,
        "qualifiedName": qualified(s),
        "kind": kind_name(s.kind),
        "container": s.container,
        "path": absolute(ws, s.root, &s.path),
        "line": s.range.start.line + 1,
        "column": s.range.start.character + 1,
        "endLine": s.end_line + 1,
        "language": s.language,
    });
    if s.source == sm::SymbolSource::Buffer {
        v["unsaved"] = json!(true);
    }
    v
}

/// `find_references_approx`.
#[derive(Debug)]
pub struct FindReferencesTool;

impl Tool for FindReferencesTool {
    fn definition(&self) -> ToolDefinition {
        let mut props = path_properties("The file the identifier is in");
        props.insert(
            "line".into(),
            json!({ "type": "integer", "minimum": 1, "description": "1-based line of the identifier." }),
        );
        props.insert(
            "column".into(),
            json!({ "type": "integer", "minimum": 1, "description": "1-based column on or in the identifier (default: its first occurrence on the line, with `symbol`)." }),
        );
        props.insert(
            "symbol".into(),
            json!({ "type": "string", "minLength": 1, "maxLength": 200, "description": "The identifier's name. Alone (no `path`), the best `find_symbol` match is used." }),
        );
        props.insert(
            "limit".into(),
            json!({ "type": "integer", "minimum": 1, "maximum": MAX_REFERENCES_LIMIT, "description": format!("Most references to return (default {DEFAULT_REFERENCES}).") }),
        );
        ToolDefinition::new(
            FIND_REFERENCES,
            "Use it to find where an identifier is used across the workspace, approximately, \
             from Coqo's syntax index: identifiers with that name in files of the same language family (Java \
             and Kotlin together, TS and JS together), comments and strings excluded; a local \
             variable's are exact within its scope. In Java and Kotlin each is checked against \
             imports and declared types: `(resolved)` ones are certain, uses that resolve to \
             something else are left out, and unmarked ones (e.g. on a lambda parameter) are \
             possible. Elsewhere, no types: a common method name also matches other classes' \
             methods, so check each before relying on it. Name the place with `path` and `line` \
             (and `column` or `symbol`), or just `symbol`.",
        )
        .with_title("Find references (approximate)")
        .with_schema(json!({
            "type": "object",
            "properties": props,
            "anyOf": [
                { "required": ["path", "line"] },
                { "required": ["symbol"] },
            ],
            "additionalProperties": false,
        }))
        .read_only()
        .closed_world()
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let symbol = opt_str(&args, "symbol");
            let limit = opt_u64(&args, "limit").unwrap_or(DEFAULT_REFERENCES);
            let (ws, at) = match (opt_str(&args, "path"), opt_u64(&args, "line")) {
                (Some(_), Some(line)) => {
                    let t = target(cx, &args, None).await?;
                    let column = match (opt_u64(&args, "column"), symbol) {
                        (Some(c), _) => c,
                        (None, Some(name)) => column_of(cx, &t, line, name).await?,
                        (None, None) => {
                            return Err(ToolError::InvalidArguments(
                                "give `column` or `symbol` with `line`".into(),
                            ));
                        }
                    };
                    let at = PositionParams {
                        workspace: cx.workspace().clone(),
                        root: t.root,
                        path: t.path.clone(),
                        position: Position::new(to_u32(line) - 1, to_u32(column.max(1)) - 1),
                    };
                    (t.ws, at)
                }
                (None, None) => {
                    let name = symbol.ok_or_else(|| {
                        ToolError::InvalidArguments("give `path` and `line`, or `symbol`".into())
                    })?;
                    let found = cx
                        .daemon()
                        .request::<sm::Search>(SearchParams {
                            workspace: cx.workspace().clone(),
                            query: name.to_owned(),
                            kinds: None,
                            path: None,
                            limit: Some(1),
                        })
                        .await?;
                    let s = found.symbols.first().ok_or_else(|| {
                        ToolError::Failed(format!("no definition matches `{name}`"))
                    })?;
                    let at = PositionParams {
                        workspace: cx.workspace().clone(),
                        root: s.root,
                        path: s.path.clone(),
                        position: s.range.start,
                    };
                    (workspace(cx).await?, at)
                }
                _ => {
                    return Err(ToolError::InvalidArguments(
                        "`path` and `line` go together".into(),
                    ));
                }
            };
            let r = cx
                .daemon()
                .request::<sm::ReferencesAt>(ReferencesParams {
                    at,
                    limit: Some(u32::try_from(limit).unwrap_or(MAX_REFERENCES_LIMIT)),
                })
                .await?;
            let Some(id) = &r.identifier else {
                return Err(ToolError::Failed("no identifier at that position".into()));
            };
            let resolved = r
                .references
                .iter()
                .filter(|f| f.confidence == ReferenceConfidence::Resolved)
                .count();
            let mut lines = vec![format!(
                "{} references to `{}` ({}{}):",
                r.references.len(),
                id.name,
                if r.local {
                    "a local, resolved in its scope".to_owned()
                } else if resolved > 0 {
                    format!(
                        "{resolved} resolved through imports and declared types, {} possible",
                        r.references.len() - resolved
                    )
                } else {
                    "approximate: every identifier with that name in the language family, \
                     without types"
                        .to_owned()
                },
                if r.indexing {
                    "; the index is still being built"
                } else {
                    ""
                }
            )];
            for f in &r.references {
                lines.push(format!(
                    "{}:{}:{}{}{}  {}",
                    absolute(&ws, f.root, &f.path),
                    f.range.start.line + 1,
                    f.range.start.character + 1,
                    if f.definition { " (definition)" } else { "" },
                    if f.confidence == ReferenceConfidence::Resolved && !f.definition {
                        " (resolved)"
                    } else {
                        ""
                    },
                    f.preview.trim()
                ));
            }
            if r.truncated {
                lines.push(
                    "More were not searched or shown: raise `limit`, or search more narrowly."
                        .into(),
                );
            }
            let refs: Vec<Value> = r
                .references
                .iter()
                .map(|f| {
                    json!({
                        "path": absolute(&ws, f.root, &f.path),
                        "line": f.range.start.line + 1,
                        "column": f.range.start.character + 1,
                        "range": range_json(&f.range),
                        "definition": f.definition,
                        "confidence": match f.confidence {
                            ReferenceConfidence::Scoped => "scoped",
                            ReferenceConfidence::Resolved => "resolved",
                            ReferenceConfidence::Name => "name",
                        },
                        "preview": f.preview,
                    })
                })
                .collect();
            Ok(ToolOutput {
                text: lines.join("\n"),
                structured: Some(json!({
                    "identifier": id.name,
                    "approximate": true,
                    "local": r.local,
                    "references": refs,
                    "filesSearched": r.files_searched,
                    "truncated": r.truncated,
                    "indexing": r.indexing,
                })),
            })
        })
    }
}

/// `map_symbols`.
pub const MAP_SYMBOLS: &str = "map_symbols";

/// Most symbols one `map_symbols` call names: the map's own limit.
const MAX_MAPPED: u64 = 40;

/// `A.b`, `A::b`, `A#b`, `A->b`, `A\b`: the containers and the name.
fn split_qualified(name: &str) -> (Vec<String>, String) {
    let mut parts: Vec<String> = name
        .split(['.', '#', '\\', ':'])
        .flat_map(|p| p.split("->"))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect();
    let last = parts.pop().unwrap_or_default();
    (parts, last)
}

/// `Cart::total` for a node, as its language writes it.
fn qualified_in(language: &str, container: &[String], name: &str) -> String {
    let sep = separator(language);
    let mut q = container.join(sep);
    if !q.is_empty() {
        q.push_str(sep);
    }
    q.push_str(name);
    q
}

fn confidence_name(c: sm::EdgeConfidence) -> &'static str {
    match c {
        sm::EdgeConfidence::Certain => "certain",
        sm::EdgeConfidence::Likely => "likely",
    }
}

/// `map_symbols`: the change map of the symbols an agent names.
#[derive(Debug)]
pub struct MapSymbolsTool;

impl Tool for MapSymbolsTool {
    fn definition(&self) -> ToolDefinition {
        let kinds: Vec<&str> = KINDS.iter().map(|(n, _)| *n).collect();
        let mut item = path_properties("The file the symbol is defined in");
        item.insert(
            "name".into(),
            json!({ "type": "string", "minLength": 1, "maxLength": 200, "description": "Its name, alone (`total`) or with its container (`Cart.total`, `Cart::total`) when the file has more than one." }),
        );
        item.insert(
            "kind".into(),
            json!({ "type": "string", "enum": kinds, "description": "Only a definition of this kind (`type` is any class, interface, trait, struct, enum or alias)." }),
        );
        item.insert(
            "line".into(),
            json!({ "type": "integer", "minimum": 1, "description": "A 1-based line of its definition, when the name and container are not enough." }),
        );
        ToolDefinition::new(
            MAP_SYMBOLS,
            "Use it when you plan a change to existing code, before propose_skeleton: name the \
             functions, methods and types you will change, and get what calls each one and what \
             each one calls across the workspace, in one call. It is the map the user sees of a \
             change, from Coqo's symbol index (unsaved edits included), with the calls a ready \
             language server knows merged in (it says per language whether one answered). Each \
             link is `certain` (proven through imports and declared types, a plain call in \
             the same file, or listed by the language server) or `likely` (the best match by an \
             import, the package, or a name defined once); calls that match several definitions \
             are left out and counted, never guessed. Name each symbol by its file and name; a \
             name the index does not know, or that matches several definitions, comes back as \
             such with the candidates.",
        )
        .with_title("Map symbols' callers and callees")
        .with_schema(json!({
            "type": "object",
            "properties": {
                "symbols": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_MAPPED,
                    "description": "The existing symbols at the centre of the map.",
                    "items": {
                        "type": "object",
                        "properties": item,
                        "required": ["path", "name"],
                        "additionalProperties": false,
                    },
                },
            },
            "required": ["symbols"],
            "additionalProperties": false,
        }))
        .read_only()
        .closed_world()
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let ws = workspace(cx).await?;
            let given = args
                .get("symbols")
                .and_then(Value::as_array)
                .ok_or_else(|| ToolError::InvalidArguments("`symbols` is required".into()))?;
            let mut names = Vec::with_capacity(given.len());
            // What the agent wrote, to answer in its own words.
            let mut asked = Vec::with_capacity(given.len());
            for s in given {
                let Some(s) = s.as_object() else {
                    return Err(ToolError::InvalidArguments(
                        "each symbol is an object".into(),
                    ));
                };
                let path = opt_str(s, "path")
                    .ok_or_else(|| ToolError::InvalidArguments("`path` is required".into()))?;
                let written = opt_str(s, "name")
                    .ok_or_else(|| ToolError::InvalidArguments("`name` is required".into()))?;
                let root = opt_u64(s, "root")
                    .and_then(|n| u32::try_from(n).ok())
                    .map(RootId);
                let (root, rel) = place(&ws, path, root)?;
                let (container, name) = split_qualified(written);
                let kinds = match opt_str(s, "kind") {
                    None => Vec::new(),
                    Some(k) => KINDS
                        .iter()
                        .find(|(n, _)| *n == k)
                        .map(|(_, of)| of.to_vec())
                        .ok_or_else(|| {
                            ToolError::InvalidArguments(format!("unknown kind `{k}`"))
                        })?,
                };
                let line = opt_u64(s, "line").map(|l| to_u32(l) - 1);
                asked.push((written.to_owned(), absolute(&ws, root, &rel)));
                names.push(SymbolName {
                    root,
                    path: rel,
                    name,
                    container,
                    kinds,
                    line,
                });
            }
            let r = cx
                .daemon()
                .request::<sm::NamedMap>(NamedMapParams {
                    workspace: cx.workspace().clone(),
                    symbols: names,
                })
                .await?;
            Ok(map_output(&ws, &asked, &r))
        })
    }
}

/// The map as text an agent reads, and as structured content.
fn map_output(ws: &WorkspaceInfo, asked: &[(String, String)], r: &NamedMapResult) -> ToolOutput {
    let m = &r.map;
    let node_at = |n: &ChangeMapNode| {
        format!(
            "{}:{}  {} {}",
            absolute(ws, n.root, &n.path),
            n.range.start.line + 1,
            kind_name(n.kind),
            qualified_in(&n.language, &n.container, &n.name),
        )
    };
    let node_json = |n: &ChangeMapNode| {
        json!({
            "name": n.name,
            "qualifiedName": qualified_in(&n.language, &n.container, &n.name),
            "kind": kind_name(n.kind),
            "path": absolute(ws, n.root, &n.path),
            "line": n.range.start.line + 1,
            "endLine": n.end_line + 1,
            "test": n.test,
        })
    };
    let link_json = |n: &ChangeMapNode, e: &sm::ChangeMapEdge| {
        let mut v = node_json(n);
        v["confidence"] = json!(confidence_name(e.confidence));
        v["sites"] = json!(e.sites);
        v["source"] = json!(source_name(e.source));
        v["disputed"] = json!(e.disputed);
        v
    };
    let candidate = |c: &sm::NameCandidate, path: &str| {
        format!(
            "{path}:{}  {} {}",
            c.range.start.line + 1,
            kind_name(c.kind),
            qualified_in(&c.language, &c.container, &c.name)
        )
    };
    let mapped = r
        .names
        .iter()
        .filter(|n| n.status == NameStatus::Mapped)
        .count();
    let mut lines = vec![format!(
        "Map of {mapped} of {} named symbols, {}. certain: proven; likely: the best match by an \
         import, the package or a name defined once.",
        r.names.len(),
        sources_text(&m.sources)
    )];
    let mut symbols = Vec::new();
    let mut not_mapped = Vec::new();
    let mut seen = Vec::new();
    for (n, (written, path)) in r.names.iter().zip(asked) {
        match (n.status, n.node.and_then(|i| m.nodes.get(i as usize))) {
            (NameStatus::Mapped, Some(node)) => {
                let ix = n.node.unwrap_or_default();
                let mut v = node_json(node);
                v["asked"] = json!(written);
                v["status"] = json!("mapped");
                if seen.contains(&ix) {
                    symbols.push(v);
                    continue;
                }
                seen.push(ix);
                lines.push(String::new());
                lines.push(node_at(node));
                if node.test {
                    lines.push("  (a test: what it calls is not followed)".into());
                }
                let callers: Vec<&sm::ChangeMapEdge> =
                    m.edges.iter().filter(|e| e.to == ix).collect();
                let callees: Vec<&sm::ChangeMapEdge> =
                    m.edges.iter().filter(|e| e.from == ix).collect();
                let link = |other: &ChangeMapNode, e: &sm::ChangeMapEdge| {
                    format!(
                        "    {}  {}{}{}",
                        node_at(other),
                        confidence_name(e.confidence),
                        if e.sites > 1 {
                            format!(", {} sites", e.sites)
                        } else {
                            String::new()
                        },
                        match (e.source, e.disputed) {
                            (_, true) => ", the language server didn't list it",
                            (sm::LinkSource::Server, _) => ", from the language server",
                            (sm::LinkSource::Both, _) => ", confirmed by the language server",
                            (sm::LinkSource::Index, _) => "",
                        }
                    )
                };
                if callers.is_empty() && node.more_callers == 0 {
                    lines.push("  called by: nothing found".into());
                } else {
                    lines.push("  called by:".into());
                    for e in &callers {
                        lines.push(link(&m.nodes[e.from as usize], e));
                    }
                    if node.more_callers > 0 {
                        lines.push(format!(
                            "    and {} more callers, not shown (the map keeps the surest and busiest)",
                            node.more_callers
                        ));
                    }
                }
                if callees.is_empty() {
                    if !node.test {
                        lines.push("  calls: nothing in the workspace".into());
                    }
                } else {
                    lines.push("  calls:".into());
                    for e in &callees {
                        lines.push(link(&m.nodes[e.to as usize], e));
                    }
                }
                v["callers"] = callers
                    .iter()
                    .map(|e| link_json(&m.nodes[e.from as usize], e))
                    .collect();
                v["callees"] = callees
                    .iter()
                    .map(|e| link_json(&m.nodes[e.to as usize], e))
                    .collect();
                v["moreCallers"] = json!(node.more_callers);
                symbols.push(v);
            }
            (status, _) => {
                let why = match status {
                    NameStatus::Ambiguous => format!(
                        "matches {} definitions; name one with its container (`{}`), `kind` or \
                         `line`:",
                        n.candidates.len(),
                        n.candidates.first().map_or(String::new(), |c| qualified_in(
                            &c.language,
                            &c.container,
                            &c.name
                        ))
                    ),
                    NameStatus::Unknown if n.candidates.is_empty() => {
                        "no such definition in that file; find it with find_symbol".into()
                    }
                    NameStatus::Unknown => {
                        "no definition matches the container, kind or line given; that file has:"
                            .into()
                    }
                    NameStatus::NoFile => {
                        "not a code file the index has (check the path with find_symbol)".into()
                    }
                    _ => format!(
                        "left out: the map keeps at most {MAX_MAPPED} symbols at its centre"
                    ),
                };
                not_mapped.push(format!("  `{written}` in {path}: {why}"));
                for c in &n.candidates {
                    not_mapped.push(format!("    {}", candidate(c, path)));
                }
                symbols.push(json!({
                    "asked": written,
                    "path": path,
                    "status": match status {
                        NameStatus::Ambiguous => "ambiguous",
                        NameStatus::Unknown => "unknown",
                        NameStatus::NoFile => "noFile",
                        _ => "leftOut",
                    },
                    "candidates": n.candidates.iter().map(|c| json!({
                        "qualifiedName": qualified_in(&c.language, &c.container, &c.name),
                        "kind": kind_name(c.kind),
                        "path": path,
                        "line": c.range.start.line + 1,
                        "endLine": c.end_line + 1,
                    })).collect::<Vec<_>>(),
                }));
            }
        }
    }
    if !not_mapped.is_empty() {
        lines.push(String::new());
        lines.push("Not mapped:".into());
        lines.extend(not_mapped);
    }
    let mut left_out = Vec::new();
    if m.ambiguous_calls > 0 {
        left_out.push(format!(
            "{} calls matched several definitions by name and are not shown",
            m.ambiguous_calls
        ));
    }
    if m.truncated {
        left_out.push("the time budget ran out, so callers may be missing".into());
    }
    if m.indexing {
        left_out.push(
            "the index is still being built, so links may be missing; try again shortly".into(),
        );
    }
    if !left_out.is_empty() {
        lines.push(String::new());
        lines.push(format!("Left out: {}.", left_out.join("; ")));
    }
    ToolOutput {
        text: lines.join("\n"),
        structured: Some(json!({
            "symbols": symbols,
            "ambiguousCalls": m.ambiguous_calls,
            "moreSymbols": m.more_changed,
            "truncated": m.truncated,
            "indexing": m.indexing,
            "sources": m.sources.iter().map(|s| json!({
                "language": s.language,
                "server": readiness_name(s.server),
                "used": match s.used {
                    sm::LinksFrom::Index => "index",
                    sm::LinksFrom::IndexAndServer => "indexAndServer",
                },
                "partial": s.partial,
            })).collect::<Vec<_>>(),
        })),
    }
}

fn source_name(s: sm::LinkSource) -> &'static str {
    match s {
        sm::LinkSource::Index => "index",
        sm::LinkSource::Server => "server",
        sm::LinkSource::Both => "both",
    }
}

fn readiness_name(s: sm::ServerReadiness) -> &'static str {
    match s {
        sm::ServerReadiness::Ready => "ready",
        sm::ServerReadiness::Loading => "loading",
        sm::ServerReadiness::Off => "off",
        sm::ServerReadiness::NotInstalled => "notInstalled",
        sm::ServerReadiness::None => "none",
    }
}

/// Where a map's links came from, per language, for the agent: "from
/// Coqo's symbol index and the language server (rust); from the index only
/// (kotlin: language server not ready)".
fn sources_text(sources: &[sm::LanguageSource]) -> String {
    if sources.is_empty() {
        return "from Coqo's symbol index (no language server)".to_owned();
    }
    let parts: Vec<String> = sources
        .iter()
        .map(|s| {
            let why = match (s.used, s.server) {
                (sm::LinksFrom::IndexAndServer, _) if s.partial => {
                    "the index and its language server (not every answer came in time)"
                }
                (sm::LinksFrom::IndexAndServer, _) => "the index and its language server",
                (sm::LinksFrom::Index, sm::ServerReadiness::Ready) => {
                    "the index (its language server didn't answer in time)"
                }
                (sm::LinksFrom::Index, sm::ServerReadiness::Loading) => {
                    "the index (language server not ready)"
                }
                (sm::LinksFrom::Index, sm::ServerReadiness::Off) => {
                    "the index (language server off)"
                }
                (sm::LinksFrom::Index, sm::ServerReadiness::NotInstalled) => {
                    "the index (language server not installed)"
                }
                (sm::LinksFrom::Index, sm::ServerReadiness::None) => {
                    "the index (no language server)"
                }
            };
            format!("{}: {why}", s.language)
        })
        .collect();
    format!("links from {}", parts.join("; "))
}

fn to_u32(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX).max(1)
}

/// The 1-based column of `name`'s first whole-word occurrence on `line` of
/// the target file, read through `fs/read` (the daemon checks the path).
async fn column_of(
    cx: &ToolContext,
    t: &super::Target,
    line: u64,
    name: &str,
) -> Result<u64, ToolError> {
    use coqo_protocol::methods::fs::{self as fsm, ReadParams};
    let file = cx
        .daemon()
        .request::<fsm::ReadFile>(ReadParams {
            workspace: cx.workspace().clone(),
            root: t.root,
            path: t.path.clone(),
            max_bytes: None,
        })
        .await?;
    let text = file.text.unwrap_or_default();
    let Some(row) = text
        .lines()
        .nth(usize::try_from(line - 1).unwrap_or(usize::MAX))
    else {
        return Err(ToolError::InvalidArguments(format!(
            "{} has no line {line}",
            t.absolute()
        )));
    };
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(i) = row[from..].find(name).map(|i| i + from) {
        let before = row[..i].chars().next_back();
        let after = row[i + name.len()..].chars().next();
        if !before.is_some_and(word) && !after.is_some_and(word) {
            return Ok(row[..i].chars().count() as u64 + 1);
        }
        from = i + name.len();
    }
    Err(ToolError::InvalidArguments(format!(
        "`{name}` is not on line {line} of {}",
        t.absolute()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(o) => o,
            _ => unreachable!(),
        }
    }

    #[test]
    fn the_schemas_check_the_arguments() {
        let schema = FindSymbolTool.definition().input_schema;
        for bad in [
            json!({}),
            json!({ "query": "" }),
            json!({ "query": "x", "kinds": ["nope"] }),
            json!({ "query": "x", "limit": 0 }),
            json!({ "query": "x", "limit": MAX_SEARCH_LIMIT + 1 }),
            json!({ "query": "x", "extra": 1 }),
        ] {
            assert!(
                crate::schema::validate_arguments(&schema, &args(bad.clone())).is_err(),
                "{bad}"
            );
        }
        let ok = args(
            json!({ "query": "Cart.total", "kinds": ["method", "type"], "path": "*.kt", "limit": 5 }),
        );
        assert!(crate::schema::validate_arguments(&schema, &ok).is_ok());

        let schema = FindReferencesTool.definition().input_schema;
        for bad in [
            json!({}),
            json!({ "path": "a.java" }),
            json!({ "line": 3 }),
            json!({ "path": "a.java", "line": 0, "column": 1 }),
            json!({ "symbol": "" }),
        ] {
            assert!(
                crate::schema::validate_arguments(&schema, &args(bad.clone())).is_err(),
                "{bad}"
            );
        }
        for ok in [
            json!({ "symbol": "placeOrder" }),
            json!({ "path": "a.java", "line": 3, "column": 7 }),
            json!({ "path": "a.java", "line": 3, "symbol": "total", "limit": 10 }),
        ] {
            assert!(
                crate::schema::validate_arguments(&schema, &args(ok.clone())).is_ok(),
                "{ok}"
            );
        }
    }

    #[test]
    fn map_symbols_takes_a_file_and_a_name_each() {
        let schema = MapSymbolsTool.definition().input_schema;
        for bad in [
            json!({}),
            json!({ "symbols": [] }),
            json!({ "symbols": [{ "name": "total" }] }),
            json!({ "symbols": [{ "path": "a.rs" }] }),
            json!({ "symbols": [{ "path": "a.rs", "name": "" }] }),
            json!({ "symbols": [{ "path": "a.rs", "name": "x", "kind": "nope" }] }),
            json!({ "symbols": [{ "path": "a.rs", "name": "x", "line": 0 }] }),
            json!({ "symbols": [{ "path": "a.rs", "name": "x", "extra": 1 }] }),
            json!({ "symbols": vec![json!({ "path": "a.rs", "name": "x" }); 41] }),
        ] {
            assert!(
                crate::schema::validate_arguments(&schema, &args(bad.clone())).is_err(),
                "{bad}"
            );
        }
        let ok = args(json!({ "symbols": [
            { "path": "src/pay.rs", "name": "Card.refund", "kind": "method", "line": 5, "root": 0 },
            { "path": "/abs/x.kt", "name": "total" },
        ]}));
        assert!(crate::schema::validate_arguments(&schema, &ok).is_ok());
        // Every way a language writes a container.
        let split = |s: &str| split_qualified(s);
        assert_eq!(split("total"), (vec![], "total".to_owned()));
        for q in [
            "Cart.total",
            "Cart::total",
            "Cart#total",
            "Cart->total",
            "Cart\\total",
        ] {
            assert_eq!(
                split(q),
                (vec!["Cart".to_owned()], "total".to_owned()),
                "{q}"
            );
        }
        assert_eq!(
            split("shop::Cart::total"),
            (
                vec!["shop".to_owned(), "Cart".to_owned()],
                "total".to_owned()
            )
        );
    }

    #[test]
    fn map_symbols_says_per_language_where_links_came_from() {
        assert_eq!(
            sources_text(&[]),
            "from Coqo's symbol index (no language server)"
        );
        let source = |language: &str, server, used| sm::LanguageSource {
            language: language.into(),
            server,
            used,
            partial: false,
        };
        assert_eq!(
            sources_text(&[
                source(
                    "rust",
                    sm::ServerReadiness::Ready,
                    sm::LinksFrom::IndexAndServer
                ),
                source("kotlin", sm::ServerReadiness::Loading, sm::LinksFrom::Index),
            ]),
            "links from rust: the index and its language server; \
             kotlin: the index (language server not ready)"
        );
    }

    #[test]
    fn kinds_expand_and_names_are_qualified_per_language() {
        let k = kinds_arg(&args(json!({ "kinds": ["method", "class"] })))
            .unwrap()
            .unwrap();
        assert!(k.contains(&SymbolKind::Constructor) && k.contains(&SymbolKind::Class));
        assert!(kinds_arg(&args(json!({ "kinds": ["x"] }))).is_err());
        let s = |language: &str| SymbolMatch {
            name: "area".into(),
            kind: SymbolKind::Method,
            container: vec!["shapes".into(), "Circle".into()],
            root: coqo_protocol::methods::workspace::RootId(0),
            path: "src/a".into(),
            language: language.into(),
            range: Range::default(),
            start_line: 0,
            end_line: 0,
            score: 0,
            positions: vec![],
            source: sm::SymbolSource::Index,
        };
        assert_eq!(qualified(&s("rust")), "shapes::Circle::area");
        assert_eq!(qualified(&s("java")), "shapes.Circle.area");
        assert_eq!(qualified(&s("php")), "shapes\\Circle\\area");
    }
}
