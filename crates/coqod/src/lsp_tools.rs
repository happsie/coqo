// SPDX-License-Identifier: Apache-2.0

//! The `lsp_*` MCP tools (issue #451): code navigation for agents, through
//! the same language servers the editor uses.
//!
//! They are built-in daemon tools ([`DaemonTool`]) because the `lsp/*`
//! routes take the daemon token only. All six are read-only:
//! `lsp_definition`, `lsp_references`, `lsp_implementations`,
//! `lsp_type_hierarchy`, `lsp_call_hierarchy` and `lsp_workspace_symbols`.
//!
//! Each result line is `file:line  <the line, trimmed>`. Files of the
//! workspace show as absolute paths, like the other tools' paths; the text
//! of an open file is its buffer's. A class only a server can show (inside a
//! jar) shows as `name (from archive)`.
//!
//! **They never start a server.** Servers are started by the user's bolt
//! (#48). Without a running server the tools answer, as a normal result,
//! that intellisense is off, so the agent falls back to its own search.
//! [`AgentPolicy`] is where the bolt's agent policy plugs in.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use coqo_protocol::ErrorObject;
use coqo_protocol::methods::codes::{LSP_NO_SERVER, LSP_NOT_RUNNING};
use coqo_protocol::methods::lsp::{
    HierarchyItem, Location, NavResult, Pos, ServerProblem, Target, TextRange,
};
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceInfo, WorkspaceParams};
use serde_json::{Map, Value, json};

use crate::lsp::LspService;
use crate::mcp_tools::{DaemonTool, McpToolService, ToolFuture, ToolOutput};
use crate::workspace::WorkspaceService;

/// Results shown per list; the rest is counted.
const MAX_RESULTS: usize = 100;
/// Characters of a source line shown.
const PREVIEW_CHARS: usize = 120;

/// Whether agents may use a workspace's intellisense, asked before every
/// request. On refusal the message is the tools' (non-error) answer.
pub trait AgentPolicy: Send + Sync + std::fmt::Debug {
    /// `path` is the file asked about (absolute), none for a workspace-wide
    /// query.
    fn check<'a>(&'a self, workspace: &'a WorkspaceId, path: Option<&'a Path>) -> PolicyCheck<'a>;
}

/// What [`AgentPolicy::check`] returns.
pub type PolicyCheck<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>;

/// Agents may always ask (tests).
#[derive(Debug, Default)]
pub struct AllowAll;

impl AgentPolicy for AllowAll {
    fn check<'a>(&'a self, _: &'a WorkspaceId, _: Option<&'a Path>) -> PolicyCheck<'a> {
        Box::pin(async { Ok(()) })
    }
}

/// The ⚡ bolt's agent policy (#48): a file's language must be on, or the
/// settings let agents wake it (it sleeps again after the agents' idle
/// time). A workspace-wide query wakes nothing: the servers already running
/// answer it.
#[derive(Debug)]
pub struct BoltPolicy(pub Arc<crate::intellisense::IntellisenseService>);

impl AgentPolicy for BoltPolicy {
    fn check<'a>(&'a self, workspace: &'a WorkspaceId, path: Option<&'a Path>) -> PolicyCheck<'a> {
        Box::pin(async move {
            match path {
                Some(path) => self
                    .0
                    .agent_access(workspace, path)
                    .await
                    .map(|_| ())
                    .map_err(|refusal| refusal.message),
                None => Ok(()),
            }
        })
    }
}

/// Offer the six tools through `mcp`.
pub fn register(
    mcp: &McpToolService,
    lsp: Arc<LspService>,
    workspaces: Arc<WorkspaceService>,
    policy: Arc<dyn AgentPolicy>,
) {
    for tool in tools(lsp, workspaces, policy) {
        mcp.add_builtin(tool);
    }
}

/// The six tools.
pub fn tools(
    lsp: Arc<LspService>,
    workspaces: Arc<WorkspaceService>,
    policy: Arc<dyn AgentPolicy>,
) -> Vec<Arc<dyn DaemonTool>> {
    let shared = Arc::new(Shared {
        lsp,
        workspaces,
        policy,
    });
    Kind::ALL
        .into_iter()
        .map(|kind| {
            Arc::new(LspTool {
                kind,
                shared: Arc::clone(&shared),
            }) as Arc<dyn DaemonTool>
        })
        .collect()
}

#[derive(Debug)]
struct Shared {
    lsp: Arc<LspService>,
    workspaces: Arc<WorkspaceService>,
    policy: Arc<dyn AgentPolicy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Definition,
    References,
    Implementations,
    TypeHierarchy,
    CallHierarchy,
    WorkspaceSymbols,
}

impl Kind {
    const ALL: [Kind; 6] = [
        Kind::Definition,
        Kind::References,
        Kind::Implementations,
        Kind::TypeHierarchy,
        Kind::CallHierarchy,
        Kind::WorkspaceSymbols,
    ];

    fn name(self) -> &'static str {
        match self {
            Kind::Definition => "lsp_definition",
            Kind::References => "lsp_references",
            Kind::Implementations => "lsp_implementations",
            Kind::TypeHierarchy => "lsp_type_hierarchy",
            Kind::CallHierarchy => "lsp_call_hierarchy",
            Kind::WorkspaceSymbols => "lsp_workspace_symbols",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Kind::Definition => {
                "Where the symbol at a position is defined, as the language server of the \
                 user's editor knows it (works across languages of one project). Each result \
                 is `file:line` and the line. Needs intellisense on in Coqo."
            }
            Kind::References => {
                "Every use of the symbol at a position, as the language server knows it. \
                 Each result is `file:line` and the line. Needs intellisense on in Coqo."
            }
            Kind::Implementations => {
                "The implementations of the interface, abstract class or method at a \
                 position. Each result is `file:line` and the line. Needs intellisense on \
                 in Coqo."
            }
            Kind::TypeHierarchy => {
                "The direct supertypes and subtypes of the type at a position. Each result \
                 is `file:line` and the line. Needs intellisense on in Coqo."
            }
            Kind::CallHierarchy => {
                "The direct callers (incoming) or callees (outgoing) of the function at a \
                 position. Each result is `file:line` and the line. Needs intellisense on \
                 in Coqo."
            }
            Kind::WorkspaceSymbols => {
                "Find symbols (classes, functions, ...) by name across the workspace and its \
                 dependencies. Each result is `file:line` and the line. Needs intellisense \
                 on in Coqo."
            }
        }
    }

    fn schema(self) -> Map<String, Value> {
        let schema = if self == Kind::WorkspaceSymbols {
            json!({
                "type": "object",
                "required": ["query"],
                "additionalProperties": false,
                "properties": {
                    "query": {"type": "string", "description": "Part of the symbol's name (servers match fuzzily)."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "description": "At most this many symbols (default 100)."}
                }
            })
        } else {
            let mut props = json!({
                "path": {"type": "string", "minLength": 1, "description": "The file: relative to its root, or an absolute path inside the workspace."},
                "root": {"type": "integer", "minimum": 0, "description": "The workspace folder root id `path` is relative to (default: the first)."},
                "line": {"type": "integer", "minimum": 1, "description": "Line (1-based) of the symbol."},
                "column": {"type": "integer", "minimum": 1, "description": "Column (1-based) within the line, in UTF-8 bytes; anywhere inside the symbol's name."}
            });
            match self {
                Kind::TypeHierarchy => {
                    props["direction"] = json!({"type": "string", "enum": ["supertypes", "subtypes"], "description": "Only one direction (default: both)."});
                }
                Kind::CallHierarchy => {
                    props["direction"] = json!({"type": "string", "enum": ["incoming", "outgoing"], "description": "Callers (incoming, the default) or callees (outgoing)."});
                }
                _ => {}
            }
            json!({
                "type": "object",
                "required": ["path", "line", "column"],
                "additionalProperties": false,
                "properties": props
            })
        };
        match schema {
            Value::Object(o) => o,
            _ => Map::new(),
        }
    }
}

#[derive(Debug)]
struct LspTool {
    kind: Kind,
    shared: Arc<Shared>,
}

impl DaemonTool for LspTool {
    fn info(&self) -> ToolInfo {
        ToolInfo {
            name: self.kind.name().to_owned(),
            title: None,
            description: self.kind.description().to_owned(),
            input_schema: self.kind.schema(),
            read_only: true,
            provider: "coqod".to_owned(),
        }
    }

    fn call(
        &self,
        workspace: String,
        _session: String,
        args: Map<String, Value>,
    ) -> ToolFuture<'_> {
        Box::pin(async move { self.run(WorkspaceId(workspace), &args).await })
    }
}

/// "Intellisense is off ...", the normal answer without a running server.
fn off_text(what: &str, servers: Option<&[String]>) -> (String, Option<Value>) {
    let what = match servers {
        Some(s) if !s.is_empty() => s.join(" or "),
        _ => what.to_owned(),
    };
    (
        format!(
            "Intellisense is off for {what} in Coqo; the user turns it on with the ⚡ bolt in \
             the top bar. Use your own search tools meanwhile."
        ),
        Some(json!({"intellisense": "off"})),
    )
}

/// An LSP error that means "no server is on for this", as the tools' answer.
fn off_error(e: &ErrorObject, what: &str) -> Option<(String, Option<Value>)> {
    if e.code != LSP_NOT_RUNNING && e.code != LSP_NO_SERVER {
        return None;
    }
    let servers: Vec<String> = e
        .data
        .as_ref()
        .and_then(|d| d.get("servers"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Some(off_text(what, Some(&servers)))
}

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn opt_u64(args: &Map<String, Value>, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

/// One place an answer points at.
struct Item {
    /// The line of output.
    line: String,
    /// The structured twin.
    json: Value,
}

/// Lines of source files, read once per call.
struct Source<'a> {
    shared: &'a Shared,
    workspace: &'a str,
    cache: HashMap<PathBuf, Option<Vec<String>>>,
}

impl Source<'_> {
    /// The 0-based `line` of `path`: the open buffer's when the language
    /// server mirrors one, else the file's.
    async fn line(&mut self, path: &Path, line: u32) -> Option<String> {
        if !self.cache.contains_key(path) {
            let text = match self.shared.lsp.manager().doc_text(self.workspace, path) {
                Some(t) => Some(t),
                None => tokio::fs::read_to_string(path).await.ok(),
            };
            let lines = text.map(|t| t.lines().map(str::to_owned).collect());
            self.cache.insert(path.to_path_buf(), lines);
        }
        self.cache
            .get(path)?
            .as_ref()?
            .get(line as usize)
            .map(|l| preview(l))
    }

    /// The output for `target` at `range`.
    async fn item(
        &mut self,
        ws: &WorkspaceInfo,
        target: &Target,
        range: TextRange,
        extra: Value,
    ) -> Item {
        let (path, shown) = match target {
            Target::Workspace { root, path } => {
                let base = ws
                    .roots
                    .iter()
                    .find(|r| r.id == *root)
                    .map(|r| PathBuf::from(&r.path));
                match base {
                    Some(b) => {
                        let abs = path
                            .split('/')
                            .filter(|c| !c.is_empty())
                            .fold(b, |p, c| p.join(c));
                        (Some(abs.clone()), abs.to_string_lossy().into_owned())
                    }
                    None => (None, path.clone()),
                }
            }
            Target::External { path } => (Some(PathBuf::from(path)), path.clone()),
            Target::Virtual {
                scheme,
                name,
                binary_name,
                archive,
                ..
            } => {
                let origin = archive.clone().unwrap_or_else(|| scheme.clone());
                let mut line = format!("{name} (from {origin})");
                if let Some(b) = binary_name {
                    line.push_str("  ");
                    line.push_str(b);
                }
                let mut json = json!({
                    "name": name,
                    "virtual": true,
                    "from": origin,
                    "binaryName": binary_name,
                });
                merge(&mut json, extra);
                return Item { line, json };
            }
        };
        let line = range.start.line;
        let text = match &path {
            Some(p) => self.line(p, line).await.unwrap_or_default(),
            None => String::new(),
        };
        let mut json = json!({
            "path": shown,
            "line": line + 1,
            "column": range.start.col + 1,
            "preview": text,
        });
        merge(&mut json, extra);
        Item {
            line: format!("{shown}:{}  {text}", line + 1)
                .trim_end()
                .to_owned(),
            json,
        }
    }
}

fn merge(into: &mut Value, extra: Value) {
    if let (Value::Object(a), Value::Object(b)) = (into, extra) {
        a.extend(b);
    }
}

/// `line` trimmed and cut to [`PREVIEW_CHARS`].
fn preview(line: &str) -> String {
    let line = line.trim();
    if line.chars().count() <= PREVIEW_CHARS {
        return line.to_owned();
    }
    let cut: String = line.chars().take(PREVIEW_CHARS).collect();
    format!("{cut}…")
}

/// The part of a location to point at: the name when the server gave one.
fn at_of(l: &Location) -> TextRange {
    l.selection.unwrap_or(l.range)
}

/// A section of the answer: a heading and its items.
struct Section {
    title: Option<&'static str>,
    items: Vec<Item>,
    total: usize,
}

fn render(
    sections: Vec<Section>,
    problems: &[ServerProblem],
    empty: &str,
) -> (String, Option<Value>) {
    let mut text = String::new();
    let mut structured = Map::new();
    let mut any = false;
    for s in sections {
        if let Some(t) = s.title {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(t);
            text.push(':');
            text.push('\n');
        }
        if s.items.is_empty() {
            if s.title.is_some() {
                text.push_str("  (none)\n");
            }
        } else {
            any = true;
        }
        for i in &s.items {
            text.push_str(&i.line);
            text.push('\n');
        }
        if s.total > s.items.len() {
            text.push_str(&format!("({} more not shown)\n", s.total - s.items.len()));
        }
        let key = s.title.unwrap_or("items");
        structured.insert(
            key.to_owned(),
            Value::Array(s.items.into_iter().map(|i| i.json).collect()),
        );
        structured.insert(format!("{key}Total"), json!(s.total));
    }
    if !any && text.is_empty() {
        text.push_str(empty);
        text.push('\n');
    }
    for p in problems {
        text.push_str(&format!("(server {} failed: {})\n", p.server, p.message));
    }
    (text.trim_end().to_owned(), Some(Value::Object(structured)))
}

/// A section from `locations`.
async fn locations_section(
    src: &mut Source<'_>,
    ws: &WorkspaceInfo,
    title: Option<&'static str>,
    locations: &[Location],
) -> Section {
    let mut items = Vec::new();
    for l in locations.iter().take(MAX_RESULTS) {
        items.push(src.item(ws, &l.target, at_of(l), json!({})).await);
    }
    Section {
        title,
        items,
        total: locations.len(),
    }
}

async fn hierarchy_section(
    src: &mut Source<'_>,
    ws: &WorkspaceInfo,
    title: &'static str,
    list: &[HierarchyItem],
) -> Section {
    let mut items = Vec::new();
    for h in list.iter().take(MAX_RESULTS) {
        let kind = serde_json::to_value(h.kind).unwrap_or(Value::Null);
        let mut i = src
            .item(
                ws,
                &h.target,
                h.selection,
                json!({"name": h.name, "kind": kind}),
            )
            .await;
        if !i.line.contains(&h.name) {
            i.line = format!("{}  [{}]", i.line, h.name);
        }
        items.push(i);
    }
    Section {
        title: Some(title),
        items,
        total: list.len(),
    }
}

impl LspTool {
    async fn run(&self, workspace: WorkspaceId, args: &Map<String, Value>) -> ToolOutput {
        let shared = &*self.shared;
        let ws = shared
            .workspaces
            .get(WorkspaceParams {
                id: workspace.clone(),
            })
            .await
            .map_err(|e| e.message)?;
        let mut src = Source {
            shared,
            workspace: &workspace.0,
            cache: HashMap::new(),
        };
        let lsp = &shared.lsp;
        if self.kind == Kind::WorkspaceSymbols {
            if let Err(message) = shared.policy.check(&workspace, None).await {
                return Ok((message, Some(json!({"intellisense": "off"}))));
            }
            return self.symbols(&workspace, &ws, &mut src, args).await;
        }
        let path = opt_str(args, "path").ok_or("`path` (a string) is required")?;
        let line = opt_u64(args, "line")
            .filter(|l| *l >= 1)
            .ok_or("`line` must be at least 1")?;
        let column = opt_u64(args, "column")
            .filter(|c| *c >= 1)
            .ok_or("`column` must be at least 1")?;
        let at = Pos::new(
            u32::try_from(line - 1).map_err(|_| "`line` is too large")?,
            u32::try_from(column - 1).map_err(|_| "`column` is too large")?,
        );
        let root = opt_u64(args, "root")
            .map(|r| {
                u32::try_from(r)
                    .map(RootId)
                    .map_err(|_| "`root` must be a root id")
            })
            .transpose()?;
        let (root, rel) = locate(&ws, path, root)?;
        let abs = ws.roots.iter().find(|r| r.id == root).map(|r| {
            rel.split('/')
                .fold(PathBuf::from(&r.path), |p, c| p.join(c))
        });
        if let Err(message) = shared.policy.check(&workspace, abs.as_deref()).await {
            return Ok((message, Some(json!({"intellisense": "off"}))));
        }
        let off = |e: ErrorObject| match off_error(&e, path) {
            Some(answer) => Ok(answer),
            None => Err(e.message),
        };
        let doc = match lsp.doc(&workspace, root, &rel, None).await {
            Ok(d) => d,
            Err(e) => return off(e),
        };
        let manager = lsp.manager();
        match self.kind {
            Kind::Definition | Kind::References | Kind::Implementations => {
                let nav: Result<NavResult, ErrorObject> = match self.kind {
                    Kind::Definition => manager.definition(None, &doc, at).await,
                    Kind::References => manager.references(None, &doc, at, false).await,
                    _ => manager.implementation(None, &doc, at).await,
                };
                let nav = match nav {
                    Ok(n) => n,
                    Err(e) => return off(e),
                };
                let s = locations_section(&mut src, &ws, None, &nav.locations).await;
                Ok(render(vec![s], &nav.problems, "No results."))
            }
            Kind::TypeHierarchy => {
                let both = opt_str(args, "direction").is_none();
                let want = |d: &str| both || opt_str(args, "direction") == Some(d);
                let prep = match manager.prepare_type_hierarchy(&doc, at).await {
                    Ok(p) => p,
                    Err(e) => return off(e),
                };
                let mut sup = Vec::new();
                let mut sub = Vec::new();
                for item in &prep.items {
                    if want("supertypes") {
                        sup.extend(
                            manager
                                .supertypes(&workspace.0, &item.handle)
                                .await
                                .map_err(|e| e.message)?
                                .items,
                        );
                    }
                    if want("subtypes") {
                        sub.extend(
                            manager
                                .subtypes(&workspace.0, &item.handle)
                                .await
                                .map_err(|e| e.message)?
                                .items,
                        );
                    }
                }
                let mut sections = Vec::new();
                if want("supertypes") {
                    sections.push(hierarchy_section(&mut src, &ws, "supertypes", &sup).await);
                }
                if want("subtypes") {
                    sections.push(hierarchy_section(&mut src, &ws, "subtypes", &sub).await);
                }
                let empty = "No type at that position.";
                Ok(render(
                    sections,
                    &prep.problems,
                    if prep.items.is_empty() {
                        empty
                    } else {
                        "No results."
                    },
                ))
            }
            Kind::CallHierarchy => {
                let outgoing = opt_str(args, "direction") == Some("outgoing");
                let prep = match manager.prepare_call_hierarchy(&doc, at).await {
                    Ok(p) => p,
                    Err(e) => return off(e),
                };
                let mut calls = Vec::new();
                for item in &prep.items {
                    let result = if outgoing {
                        manager.outgoing_calls(&workspace.0, &item.handle).await
                    } else {
                        manager.incoming_calls(&workspace.0, &item.handle).await
                    };
                    calls.extend(result.map_err(|e| e.message)?.calls);
                }
                let title = if outgoing { "callees" } else { "callers" };
                let items: Vec<HierarchyItem> = calls.iter().map(|c| c.item.clone()).collect();
                let section = hierarchy_section(&mut src, &ws, title, &items).await;
                let empty = if prep.items.is_empty() {
                    "No function at that position."
                } else {
                    "No results."
                };
                Ok(render(vec![section], &prep.problems, empty))
            }
            Kind::WorkspaceSymbols => unreachable!("handled above"),
        }
    }

    async fn symbols(
        &self,
        workspace: &WorkspaceId,
        ws: &WorkspaceInfo,
        src: &mut Source<'_>,
        args: &Map<String, Value>,
    ) -> ToolOutput {
        let query = opt_str(args, "query").ok_or("`query` (a string) is required")?;
        let limit = opt_u64(args, "limit").map_or(MAX_RESULTS, |l| (l as usize).clamp(1, 1000));
        let lsp = &self.shared.lsp;
        if let Err(e) = lsp.ensure_workspace(workspace).await {
            return Err(e.message);
        }
        let found = match lsp
            .manager()
            .workspace_symbols(None, &workspace.0, query, limit + 1)
            .await
        {
            Ok(f) => f,
            Err(e) => {
                return match off_error(&e, "this workspace") {
                    Some(answer) => Ok(answer),
                    None => Err(e.message),
                };
            }
        };
        let mut items = Vec::new();
        for s in found.symbols.iter().take(limit) {
            let range = s.range.unwrap_or_default();
            let kind = serde_json::to_value(s.kind).unwrap_or(Value::Null);
            let mut i = src
                .item(
                    ws,
                    &s.target,
                    range,
                    json!({"name": s.name, "kind": kind, "container": s.container}),
                )
                .await;
            if !i.line.contains(&s.name) {
                i.line = format!("{}  [{}]", i.line, s.name);
            }
            items.push(i);
        }
        let section = Section {
            title: None,
            items,
            total: found.symbols.len(),
        };
        Ok(render(vec![section], &found.problems, "No symbols found."))
    }
}

/// The root and root-relative path of `path` (absolute, or relative to
/// `root`, the first root by default).
fn locate(
    ws: &WorkspaceInfo,
    path: &str,
    root: Option<RootId>,
) -> Result<(RootId, String), String> {
    let p = Path::new(path);
    if !p.is_absolute() {
        let root = match root {
            Some(r) => r,
            None => {
                ws.roots
                    .first()
                    .ok_or("the workspace has no folder roots")?
                    .id
            }
        };
        let rel = path.trim_start_matches("./").trim_end_matches('/');
        return Ok((root, rel.to_owned()));
    }
    let roots = || ws.roots.iter().filter(|r| root.is_none_or(|id| r.id == id));
    let relative = |p: &Path, root: &Path| -> Option<String> {
        let rel = p.strip_prefix(root).ok()?;
        let parts: Vec<_> = rel.iter().map(|c| c.to_string_lossy()).collect();
        Some(parts.join("/"))
    };
    for r in roots() {
        if let Some(rel) = relative(p, Path::new(&r.path)) {
            return Ok((r.id, rel));
        }
    }
    // Through symlinks (a macOS temp folder, a linked project).
    if let Ok(resolved) = std::fs::canonicalize(p) {
        for r in roots() {
            let Ok(root_path) = std::fs::canonicalize(&r.path) else {
                continue;
            };
            if let Some(rel) = relative(&resolved, &root_path) {
                return Ok((r.id, rel));
            }
        }
    }
    Err(format!("{path} is outside the workspace's roots"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_are_trimmed_and_cut() {
        assert_eq!(preview("   fn a() {  "), "fn a() {");
        let long = "x".repeat(300);
        let p = preview(&long);
        assert_eq!(p.chars().count(), PREVIEW_CHARS + 1);
        assert!(p.ends_with('…'));
    }

    #[test]
    fn every_tool_has_a_valid_schema_and_a_unique_name() {
        let mut names = std::collections::HashSet::new();
        for k in Kind::ALL {
            assert!(names.insert(k.name()));
            assert_eq!(k.schema()["type"], "object");
            assert!(k.name().len() <= 64);
        }
    }

    #[test]
    fn off_answers_name_the_bolt() {
        let (text, _) = off_text("x", Some(&["kotlin".into(), "java".into()]));
        assert!(text.starts_with("Intellisense is off for kotlin or java in Coqo"));
        assert!(text.contains("⚡ bolt"));
    }
}
