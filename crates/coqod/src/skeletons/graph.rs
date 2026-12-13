// SPDX-License-Identifier: Apache-2.0

//! The skeleton's checks against the workspace and the symbol index (ADR
//! 0064 §1 and §4), and the graph Coqo computes for it.
//!
//! - Every path is inside the workspace.
//! - The index is built: Coqo waits up to [`INDEX_WAIT`] for it, then
//!   refuses with "call again".
//! - A **touched** symbol exists in its file, once (or `line` says which);
//!   an unknown one is refused with the nearest names in that file. A file
//!   in a language the index does not map is accepted, its box `unchecked`.
//!   A signature equal to today's is refused.
//! - A **new** box is not already in its container (file, class or module);
//!   a name defined elsewhere is a warning.
//! - The **graph**: the touched symbols' callers and callees, from the map
//!   of named symbols (`symbols/namedMap`, #1258: the index, and a ready
//!   language server merged in, #1264), plus every existing symbol a link
//!   ends at. A step's `{ symbol }` call must be a computed callee of its
//!   box; a removed link records how the graph knows the call today.
//! - Warnings: a new name defined elsewhere, a touched box with a note only,
//!   a planned link that duplicates a computed one, an unchecked box.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use coqo_protocol::ErrorObject;
use coqo_protocol::methods::skeletons::{
    Body, BoxChange, BoxDraft, BoxOrigin, CallRefDraft, ComputedGraph, EndDraft, Failure,
    GraphEdge, GraphEnd, GraphNode, GraphRole, GraphSymbol, LinkKind, MapBox, Part, PlannedLink,
    SkeletonDraft, Step, StepCall, StepDraft, SymbolRefDraft, TouchChange,
};
use coqo_protocol::methods::symbols::{ChangeRole, NamedMapParams, SymbolName};
use coqo_protocol::methods::workspace::{RootId, WorkspaceInfo};
use coqo_storage::Timestamp;
use coqo_symbols::FileKey;

use super::validate::{Broken, box_name, steps_of};
use crate::change_map::{ChangeMaps, Definition, FileDefinitions, Lookup};
use crate::syntax::wire_kind;
use crate::walkthroughs::validate::{Problems, index, key};
use crate::walkthroughs::{locate, root_name};

/// How long a proposal waits for the symbol index to be built.
pub(crate) const INDEX_WAIT: Duration = Duration::from_secs(10);

/// The refusal while the index is still being built.
pub(crate) const INDEXING: &str =
    "The symbol index is still being built; call propose_skeleton again in a few seconds.";

/// What the checks made of a draft that passed them.
#[derive(Debug)]
pub(crate) struct Built {
    pub boxes: Vec<MapBox>,
    pub links: Vec<PlannedLink>,
    pub graph: ComputedGraph,
    pub warnings: Vec<String>,
}

/// Where a draft's path is, checked to be inside the workspace even when it
/// does not exist yet.
pub(crate) fn inside(
    ws: &WorkspaceInfo,
    path: &str,
    root: Option<RootId>,
    default: RootId,
) -> Result<(RootId, String), String> {
    let (root, rel) = locate(ws, path, root, default).map_err(|(_, m)| m)?;
    let outside = || {
        format!(
            "{path} is outside the workspace; use a path inside {}",
            root_name(ws, root)
        )
    };
    if rel.is_empty()
        || Path::new(&rel)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(outside());
    }
    let Some(base) = ws.roots.iter().find(|r| r.id == root) else {
        return Err(outside());
    };
    let base = PathBuf::from(&base.path);
    let canonical_base = std::fs::canonicalize(&base).unwrap_or_else(|_| base.clone());
    // The nearest part of it that exists must resolve inside the root: a
    // symlinked folder must not lead out.
    let mut existing = base.join(&rel);
    while !existing.exists() {
        match existing.parent() {
            Some(parent) => existing = parent.to_path_buf(),
            None => break,
        }
    }
    match std::fs::canonicalize(&existing) {
        Ok(real) if real.starts_with(&canonical_base) => Ok((root, rel)),
        _ => Err(outside()),
    }
}

/// A signature compared as the index's are: whitespace collapsed, without
/// a body's opening brace or a final `;`.
pub(crate) fn normalize_signature(s: &str) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.trim_end_matches(['{', ';']).trim_end().to_owned()
}

/// Edit distance, for "did you mean".
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let cur = row[j];
            row[j] = (row[j] + 1)
                .min(row[j - 1] + 1)
                .min(prev + usize::from(a[i - 1] != b[j - 1]));
            prev = cur;
        }
    }
    row[b.len()]
}

fn qualified(d: &Definition) -> String {
    if d.container.is_empty() {
        d.name.clone()
    } else {
        format!("{}.{}", d.container.join("."), d.name)
    }
}

/// Up to three definitions of `f` named most like `name`, as "`x` (line
/// n)".
fn nearest(f: &FileDefinitions, name: &str) -> Vec<String> {
    let own = name.rsplit('.').next().unwrap_or(name);
    let mut scored: Vec<(usize, &Definition)> = f
        .definitions
        .iter()
        .map(|d| (distance(own, &d.name).min(distance(name, &qualified(d))), d))
        .filter(|(n, d)| *n <= (own.chars().count() / 3).max(2) && d.name != own || *n == 0)
        .collect();
    scored.sort_by_key(|(n, d)| (*n, d.start_line));
    scored.dedup_by_key(|(_, d)| (d.name.clone(), d.start_line));
    scored
        .into_iter()
        .take(3)
        .map(|(_, d)| format!("`{}` (line {})", qualified(d), d.start_line + 1))
        .collect()
}

/// The definition of `f` that `name` (dotted, with its containers) and
/// `line` (1-based) name, or why there is none.
fn resolve<'a>(
    f: &'a FileDefinitions,
    name: &str,
    line: Option<u32>,
    path: &str,
) -> Result<&'a Definition, String> {
    let mut parts: Vec<&str> = name.split(['.', ':']).filter(|p| !p.is_empty()).collect();
    let own = parts.pop().unwrap_or(name);
    let mut hits: Vec<&Definition> = f
        .definitions
        .iter()
        .filter(|d| {
            d.name == own
                && d.container.len() >= parts.len()
                && d.container[d.container.len() - parts.len()..]
                    .iter()
                    .zip(&parts)
                    .all(|(a, b)| a == b)
        })
        .collect();
    if let Some(l) = line {
        let l = l.saturating_sub(1);
        hits.retain(|d| d.start_line <= l && l <= d.end_line);
        if let Some(min) = hits.iter().map(|d| d.end_line - d.start_line).min() {
            hits.retain(|d| d.end_line - d.start_line == min);
        }
    }
    match hits.as_slice() {
        [one] => Ok(one),
        [] => {
            let near = nearest(f, name);
            let hint = if near.is_empty() {
                String::new()
            } else {
                format!(" Did you mean {}?", near.join(", "))
            };
            let at = match line {
                Some(l) => format!(" at line {l}"),
                None => String::new(),
            };
            Err(format!(
                "`{name}` is not a symbol in {path}{at}.{hint} Use the graph tool (`map_symbols`) to find the symbol."
            ))
        }
        many => {
            let lines: Vec<String> = many
                .iter()
                .map(|d| (d.start_line + 1).to_string())
                .collect();
            Err(format!(
                "`{name}` has {} definitions in {path} (lines {}): add `line` to say which.",
                many.len(),
                lines.join(", ")
            ))
        }
    }
}

pub(crate) fn symbol_of(file: &FileKey, f: &FileDefinitions, d: &Definition) -> GraphSymbol {
    GraphSymbol {
        root: RootId(file.root),
        path: file.path.to_string(),
        name: d.name.clone(),
        container: d.container.clone(),
        kind: Some(wire_kind(d.kind)),
        language: f.language_id.unwrap_or_default().to_owned(),
        start_line: d.start_line,
        end_line: d.end_line,
        signature: d.signature.clone(),
    }
}

/// A symbol in a file the index does not map: what the agent named.
fn unmapped_symbol(
    file: &FileKey,
    f: &FileDefinitions,
    name: &str,
    line: Option<u32>,
) -> GraphSymbol {
    let mut parts: Vec<String> = name.split('.').map(str::to_owned).collect();
    let own = parts.pop().unwrap_or_default();
    let line = line.unwrap_or(1).saturating_sub(1);
    GraphSymbol {
        root: RootId(file.root),
        path: file.path.to_string(),
        name: own,
        container: parts,
        kind: None,
        language: f.language_id.unwrap_or_default().to_owned(),
        start_line: line,
        end_line: line,
        signature: None,
    }
}

/// A symbol named in the draft, found: where it is and what it is.
#[derive(Clone, Debug)]
struct Found {
    symbol: GraphSymbol,
    /// It is in a file the index maps.
    mapped: bool,
}

/// Find `r` (at `path` in the draft): `None`, with a problem, when it can't
/// be. `what` says what names it, for the message ("Link `l3` goes to").
fn find(
    ws: &WorkspaceInfo,
    default: RootId,
    lookup: &Lookup,
    r: &SymbolRefDraft,
    at: &str,
    unknown: impl Fn(String) -> String,
    pr: &mut Problems,
) -> Option<Found> {
    let (root, rel) = match inside(ws, &r.path, r.root, default) {
        Ok(f) => f,
        Err(m) => {
            pr.add(key(at, "path"), m);
            return None;
        }
    };
    let file = FileKey::new(root.0, rel.as_str());
    let f = lookup.files.get(&file)?;
    if !f.exists {
        pr.add(
            key(at, "path"),
            format!(
                "There is no file {rel} in {}: check the path, or use `new` for a symbol the change adds.",
                root_name(ws, root)
            ),
        );
        return None;
    }
    if !f.mapped {
        return Some(Found {
            symbol: unmapped_symbol(&file, f, &r.name, r.line),
            mapped: false,
        });
    }
    match resolve(f, &r.name, r.line, &rel) {
        Ok(d) => Some(Found {
            symbol: symbol_of(&file, f, d),
            mapped: true,
        }),
        Err(m) => {
            pr.add(key(at, "name"), unknown(m));
            None
        }
    }
}

/// The files and names a draft's checks look up.
fn wanted(
    ws: &WorkspaceInfo,
    default: RootId,
    draft: &SkeletonDraft,
) -> (Vec<FileKey>, Vec<String>) {
    let mut files = Vec::new();
    let mut add = |path: &str, root: Option<RootId>| {
        if let Ok((root, rel)) = inside(ws, path, root, default) {
            files.push(FileKey::new(root.0, rel.as_str()));
        }
    };
    let mut names = Vec::new();
    for (i, b) in draft.boxes.iter().enumerate() {
        if let Some(t) = &b.touches {
            add(&t.path, t.root);
        }
        if let Some(n) = &b.new {
            add(&n.path, n.root);
            names.push(n.name.clone());
        }
        for (s, ..) in steps_of(b, &index("boxes", i)) {
            if let Some(CallRefDraft::Symbol { symbol }) = &s.call {
                add(&symbol.path, symbol.root);
            }
        }
    }
    for l in &draft.links {
        for e in [&l.from, &l.to] {
            if let EndDraft::Symbol { symbol } = e {
                add(&symbol.path, symbol.root);
            }
        }
    }
    files.sort();
    files.dedup();
    names.sort();
    names.dedup();
    (files, names)
}

/// The graph around the touched, mapped boxes `centre` (box id, its symbol
/// as it is now): their callers and callees, from the map of named symbols.
async fn centre_graph(
    maps: &ChangeMaps,
    ws: &WorkspaceInfo,
    centre: &[(String, GraphSymbol)],
) -> Result<ComputedGraph, ErrorObject> {
    let mut graph = ComputedGraph {
        computed_at: Timestamp::now().0,
        ..ComputedGraph::default()
    };
    if centre.is_empty() {
        return Ok(graph);
    }
    let named = maps
        .named_map(NamedMapParams {
            workspace: ws.id.clone(),
            symbols: centre
                .iter()
                .map(|(_, s)| SymbolName {
                    root: s.root,
                    path: s.path.clone(),
                    name: s.name.clone(),
                    container: s.container.clone(),
                    kinds: s.kind.into_iter().collect(),
                    line: Some(s.start_line),
                })
                .collect(),
        })
        .await?;
    // Node index -> end.
    let mut ends: Vec<GraphEnd> = Vec::with_capacity(named.map.nodes.len());
    let mut boxes_at: HashMap<u32, &str> = HashMap::new();
    for ((b, _), n) in centre.iter().zip(&named.names) {
        if let Some(ix) = n.node {
            boxes_at.insert(ix, b);
        }
    }
    for (ix, n) in named.map.nodes.iter().enumerate() {
        let ix = ix as u32;
        if let Some(b) = boxes_at.get(&ix) {
            ends.push(GraphEnd::Box((*b).to_owned()));
            if n.more_callers > 0 {
                graph
                    .box_more_callers
                    .insert((*b).to_owned(), n.more_callers);
            }
            continue;
        }
        let symbol = GraphSymbol {
            root: n.root,
            path: n.path.clone(),
            name: n.name.clone(),
            container: n.container.clone(),
            kind: Some(n.kind),
            language: n.language.clone(),
            start_line: n.start_line,
            end_line: n.end_line,
            signature: None,
        };
        let k = symbol.key();
        ends.push(GraphEnd::Node(k.clone()));
        graph.nodes.push(GraphNode {
            key: k,
            symbol,
            role: match n.role {
                ChangeRole::Caller => GraphRole::Caller,
                _ => GraphRole::Callee,
            },
            test: n.test,
            more_callers: n.more_callers,
        });
    }
    graph.edges = named
        .map
        .edges
        .iter()
        .filter_map(|e| {
            Some(GraphEdge {
                from: ends.get(e.from as usize)?.clone(),
                to: ends.get(e.to as usize)?.clone(),
                confidence: e.confidence,
                sites: e.sites,
                source: e.source,
                disputed: e.disputed,
            })
        })
        .collect();
    graph.ambiguous_calls = named.map.ambiguous_calls;
    graph.truncated = named.map.truncated;
    graph.elapsed_ms = named.map.elapsed_ms;
    graph.sources = named.map.sources;
    Ok(graph)
}

/// The definition in `f` that is `s` now: the same container and name,
/// the one nearest its line when there are several.
fn same_symbol<'a>(f: &'a FileDefinitions, s: &GraphSymbol) -> Option<&'a Definition> {
    f.definitions
        .iter()
        .filter(|d| d.name == s.name && d.container == s.container)
        .min_by_key(|d| d.start_line.abs_diff(s.start_line))
}

/// The graph of stored revision `s` computed again against the index as it
/// is now (`skeletons/refreshGraph`, ADR 0064 §3). Nodes that are the same
/// symbol as in `shown` keep their keys, so the agent's links still end at
/// them. A touched box whose symbol is gone, or a link whose existing end
/// is gone, is listed in `gone`.
pub(crate) async fn refresh(
    maps: &ChangeMaps,
    ws: &WorkspaceInfo,
    boxes: &[MapBox],
    links: &[PlannedLink],
    shown: &ComputedGraph,
) -> Result<ComputedGraph, ErrorObject> {
    use coqo_protocol::methods::skeletons::Target;
    let file_of = |s: &GraphSymbol| FileKey::new(s.root.0, s.path.as_str());
    let mut files: Vec<FileKey> = Vec::new();
    for b in boxes {
        if let BoxOrigin::Existing { symbol } = &b.origin {
            files.push(file_of(symbol));
        }
    }
    for l in links {
        for end in [&l.from, &l.to] {
            if let GraphEnd::Node(k) = end
                && let Some(n) = shown.node(k)
            {
                files.push(file_of(&n.symbol));
            }
        }
    }
    files.sort();
    files.dedup();
    let lookup = maps.lookup(&ws.id, files, Vec::new()).await?;
    let now = |s: &GraphSymbol| -> Option<GraphSymbol> {
        let key = file_of(s);
        let f = lookup.files.get(&key)?;
        if !f.mapped {
            return f.exists.then(|| s.clone());
        }
        same_symbol(f, s).map(|d| symbol_of(&key, f, d))
    };
    let mut gone: Vec<Target> = Vec::new();
    let mut centre: Vec<(String, GraphSymbol)> = Vec::new();
    for b in boxes {
        let BoxOrigin::Existing { symbol } = &b.origin else {
            continue;
        };
        match now(symbol) {
            Some(s) if b.unchecked.is_none() => centre.push((b.id.clone(), s)),
            Some(_) => {}
            None => gone.push(Target::of_box(&b.id)),
        }
    }
    let mut graph = centre_graph(maps, ws, &centre).await?;
    // The same symbol keeps its key.
    let identity = |s: &GraphSymbol| (s.root, s.path.clone(), s.qualified());
    let old: HashMap<_, &str> = shown
        .nodes
        .iter()
        .map(|n| (identity(&n.symbol), n.key.as_str()))
        .collect();
    let mut renamed: HashMap<String, String> = HashMap::new();
    for n in &mut graph.nodes {
        if let Some(k) = old.get(&identity(&n.symbol))
            && *k != n.key
        {
            renamed.insert(n.key.clone(), (*k).to_owned());
            n.key = (*k).to_owned();
        }
    }
    let rename = |e: &mut GraphEnd| {
        if let GraphEnd::Node(k) = e
            && let Some(to) = renamed.get(k)
        {
            *k = to.clone();
        }
    };
    for e in &mut graph.edges {
        rename(&mut e.from);
        rename(&mut e.to);
    }
    // Every existing symbol a link ends at, if it still is in the code.
    for l in links {
        for end in [&l.from, &l.to] {
            let GraphEnd::Node(k) = end else { continue };
            if graph.node(k).is_some() {
                continue;
            }
            let found = shown.node(k).and_then(|n| now(&n.symbol).map(|s| (n, s)));
            match found {
                Some((n, symbol)) => graph.nodes.push(GraphNode {
                    key: k.clone(),
                    symbol,
                    role: GraphRole::Target,
                    test: n.test,
                    more_callers: 0,
                }),
                None => {
                    if !gone
                        .iter()
                        .any(|t| t.link.as_deref() == Some(l.id.as_str()))
                    {
                        gone.push(Target::of_link(&l.id));
                    }
                }
            }
        }
    }
    graph.gone = gone;
    Ok(graph)
}

/// Check `draft` against the workspace and the index, and compute its
/// graph. Problems go to `pr`; `None` when there are any (or were before).
pub(crate) async fn build(
    maps: &ChangeMaps,
    ws: &WorkspaceInfo,
    default: RootId,
    draft: &SkeletonDraft,
    broken: &Broken,
    wait: Duration,
    pr: &mut Problems,
) -> Result<Option<Built>, ErrorObject> {
    if !maps.index_ready(&ws.id, wait).await {
        pr.add("", INDEXING);
        return Ok(None);
    }
    let (files, names) = wanted(ws, default, draft);
    let lookup = maps.lookup(&ws.id, files, names).await?;
    let mut warnings = Vec::new();

    // Boxes: their symbols.
    let mut origins: Vec<Option<(BoxOrigin, bool)>> = Vec::with_capacity(draft.boxes.len());
    let mut taken: HashMap<String, &str> = HashMap::new();
    for (i, b) in draft.boxes.iter().enumerate() {
        let at = index("boxes", i);
        if broken.symbol.contains(&i) {
            origins.push(None);
            continue;
        }
        let origin = match (&b.touches, &b.new) {
            (Some(t), None) => {
                let found = find(ws, default, &lookup, t, &key(&at, "touches"), |m| m, pr);
                found.map(|f| {
                    if let (Some(sig), Some(now)) = (&b.signature, &f.symbol.signature)
                        && normalize_signature(sig) == normalize_signature(now)
                    {
                        pr.add(
                            key(&at, "signature"),
                            "This signature is the one it has now: leave `signature` out unless it changes.",
                        );
                    }
                    if !f.mapped {
                        let lang = lookup
                            .files
                            .get(&FileKey::new(f.symbol.root.0, f.symbol.path.as_str()))
                            .and_then(|f| f.language)
                            .unwrap_or("Its language");
                        warnings.push(format!(
                            "Box `{}`: {lang} is not mapped ({}): this box is not checked and has no computed links.",
                            b.id, f.symbol.path
                        ));
                    }
                    (BoxOrigin::Existing { symbol: f.symbol }, f.mapped)
                })
            }
            (None, Some(n)) => match inside(ws, &n.path, n.root, default) {
                Err(m) => {
                    pr.add(key(&key(&at, "new"), "path"), m);
                    None
                }
                Ok((root, rel)) => {
                    let file = FileKey::new(root.0, rel.as_str());
                    let f = lookup.files.get(&file).cloned().unwrap_or_default();
                    let container: Vec<String> = n
                        .container
                        .as_deref()
                        .map(|c| {
                            c.split(['.', ':'])
                                .filter(|p| !p.is_empty())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let clash = f.definitions.iter().find(|d| {
                        d.name == n.name
                            && if container.is_empty() {
                                d.container.is_empty()
                            } else {
                                d.container.ends_with(&container)
                            }
                    });
                    if let Some(d) = clash {
                        pr.add(
                            key(&key(&at, "new"), "name"),
                            format!(
                                "`{}` already exists at {rel}:{}. To change it, put it in `touches`; to add another, give it another name.",
                                box_name(b),
                                d.start_line + 1
                            ),
                        );
                    }
                    let elsewhere: Vec<String> = lookup
                        .defined_in
                        .get(&n.name)
                        .into_iter()
                        .flatten()
                        .filter(|k| **k != file)
                        .take(3)
                        .map(|k| k.path.to_string())
                        .collect();
                    if !elsewhere.is_empty() {
                        warnings.push(format!(
                            "`{}` is also defined in {}.",
                            n.name,
                            elsewhere.join(", ")
                        ));
                    }
                    Some((
                        BoxOrigin::New {
                            root,
                            path: rel,
                            container,
                            name: n.name.clone(),
                            kind: n.kind,
                            new_file: !f.exists,
                        },
                        false,
                    ))
                }
            },
            _ => None,
        };
        // The same symbol in two boxes, found under two names.
        if let Some((BoxOrigin::Existing { symbol }, _)) = &origin {
            let k = symbol.key();
            if let Some(first) = taken.get(&k) {
                pr.add(
                    key(&at, "touches"),
                    format!(
                        "`{}` is already box `{first}`: put everything about it in one box.",
                        symbol.qualified()
                    ),
                );
            } else {
                taken.insert(k, &b.id);
            }
        }
        origins.push(origin);
    }

    // The graph of the touched, mapped symbols.
    let centre: Vec<(usize, &GraphSymbol)> = origins
        .iter()
        .enumerate()
        .filter_map(|(i, o)| match o {
            Some((BoxOrigin::Existing { symbol }, true)) => Some((i, symbol)),
            _ => None,
        })
        .collect();
    let centre: Vec<(String, GraphSymbol)> = centre
        .into_iter()
        .map(|(i, s)| (draft.boxes[i].id.clone(), s.clone()))
        .collect();
    let mut graph = centre_graph(maps, ws, &centre).await?;

    // An existing symbol as an end: a box's, a node of the graph, or a new
    // node (`target`).
    let box_of_key: HashMap<String, &str> = origins
        .iter()
        .zip(&draft.boxes)
        .filter_map(|(o, b)| match o {
            Some((BoxOrigin::Existing { symbol }, _)) => Some((symbol.key(), b.id.as_str())),
            _ => None,
        })
        .collect();
    let end_of = |found: Found, graph: &mut ComputedGraph| -> GraphEnd {
        let k = found.symbol.key();
        if let Some(b) = box_of_key.get(&k) {
            return GraphEnd::Box((*b).to_owned());
        }
        if graph.node(&k).is_none() {
            graph.nodes.push(GraphNode {
                key: k.clone(),
                symbol: found.symbol,
                role: GraphRole::Target,
                test: false,
                more_callers: 0,
            });
        }
        GraphEnd::Node(k)
    };

    // Links.
    let mut links = Vec::with_capacity(draft.links.len());
    for (i, l) in draft.links.iter().enumerate() {
        let at = index("links", i);
        let end = |e: &EndDraft, field: &str, graph: &mut ComputedGraph, pr: &mut Problems| match e
        {
            EndDraft::Box { id } => Some(GraphEnd::Box(id.clone())),
            EndDraft::Symbol { symbol } => {
                let verb = if field == "from" {
                    "comes from"
                } else {
                    "goes to"
                };
                let found = find(
                    ws,
                    default,
                    &lookup,
                    symbol,
                    &key(&key(&at, field), "symbol"),
                    |m| {
                        format!(
                            "Link `{}` {verb} `{}`, which is neither a box nor a known symbol. {m}",
                            l.id, symbol.name
                        )
                    },
                    pr,
                )?;
                Some(end_of(found, graph))
            }
        };
        let from = end(&l.from, "from", &mut graph, pr);
        let to = end(&l.to, "to", &mut graph, pr);
        let (Some(from), Some(to)) = (from, to) else {
            continue;
        };
        let known = graph
            .edges
            .iter()
            .find(|e| e.from == from && e.to == to)
            .map(|e| e.confidence);
        if l.kind == LinkKind::Planned && known.is_some() {
            warnings.push(format!(
                "`{}` already calls `{}`: a step can name the computed call instead of link `{}`.",
                end_label(&from, draft, &graph),
                end_label(&to, draft, &graph),
                l.id
            ));
        }
        links.push(PlannedLink {
            id: l.id.clone(),
            kind: l.kind,
            from,
            to,
            on_graph: if l.kind == LinkKind::Removed {
                known
            } else {
                None
            },
        });
    }

    // Boxes, with their steps' calls.
    let mut boxes = Vec::with_capacity(draft.boxes.len());
    for (i, (b, origin)) in draft.boxes.iter().zip(origins).enumerate() {
        let at = index("boxes", i);
        let mut calls: HashMap<String, StepCall> = HashMap::new();
        for (s, _, path) in steps_of(b, &at) {
            match &s.call {
                Some(CallRefDraft::Link(l)) => {
                    calls.insert(s.id.clone(), StepCall::Link(l.clone()));
                }
                Some(CallRefDraft::Symbol { symbol }) => {
                    // Its box could not be found: said already.
                    let Some((_, mapped)) = &origin else {
                        continue;
                    };
                    if !mapped {
                        pr.add(
                            key(&path, "call"),
                            format!(
                                "Step `{}` names a call of `{}`, but box `{}` is not checked (its file's language is not mapped), so Coqo cannot see its calls: add a planned link and name that.",
                                s.id, symbol.name, b.id
                            ),
                        );
                        continue;
                    }
                    let Some(found) = find(
                        ws,
                        default,
                        &lookup,
                        symbol,
                        &key(&key(&path, "call"), "symbol"),
                        |m| format!("Step `{}` calls `{}`: {m}", s.id, symbol.name),
                        pr,
                    ) else {
                        continue;
                    };
                    let k = found.symbol.key();
                    let to = match box_of_key.get(&k) {
                        Some(b) => GraphEnd::Box((*b).to_owned()),
                        None => GraphEnd::Node(k.clone()),
                    };
                    let from = GraphEnd::Box(b.id.clone());
                    if graph.edges.iter().any(|e| e.from == from && e.to == to) {
                        calls.insert(s.id.clone(), StepCall::Computed(k));
                    } else {
                        pr.add(
                            key(&path, "call"),
                            format!(
                                "Step `{}` calls `{}`, which `{}` does not call today: add a planned link for it and name that.",
                                s.id,
                                found.symbol.qualified(),
                                box_name(b)
                            ),
                        );
                    }
                }
                None => {}
            }
        }
        let Some((origin, mapped)) = origin else {
            continue;
        };
        let touched = matches!(origin, BoxOrigin::Existing { .. });
        if touched && b.steps.is_empty() && b.parts.is_empty() && b.signature.is_none() {
            warnings.push(format!(
                "Box `{}` (`{}`) has a note only: no steps and no signature change. That is fine for a small change, but often means steps were left out.",
                b.id,
                box_name(b)
            ));
        }
        let unchecked = (touched && !mapped).then(|| {
            "Its file's language is not mapped: this box is not checked and has no computed links."
                .to_owned()
        });
        boxes.push(map_box(b, origin, &calls, unchecked));
    }
    Ok(pr.is_empty().then_some(Built {
        boxes,
        links,
        graph,
        warnings,
    }))
}

/// An end in words: a box's name, or a node's.
fn end_label(e: &GraphEnd, draft: &SkeletonDraft, graph: &ComputedGraph) -> String {
    match e {
        GraphEnd::Box(id) => draft
            .boxes
            .iter()
            .find(|b| &b.id == id)
            .map_or_else(|| id.clone(), box_name),
        GraphEnd::Node(k) => graph
            .node(k)
            .map_or_else(|| k.clone(), |n| n.symbol.qualified()),
    }
}

fn steps(steps: &[StepDraft], calls: &HashMap<String, StepCall>) -> Vec<Step> {
    steps
        .iter()
        .map(|s| Step {
            id: s.id.clone(),
            text: s.text.clone(),
            call: calls.get(&s.id).cloned(),
            steps: self::steps(&s.steps, calls),
        })
        .collect()
}

/// The stored box of `b`.
fn map_box(
    b: &BoxDraft,
    origin: BoxOrigin,
    calls: &HashMap<String, StepCall>,
    unchecked: Option<String>,
) -> MapBox {
    let change = match (&origin, b.change) {
        (BoxOrigin::New { .. }, _) => BoxChange::Add,
        (_, Some(TouchChange::Remove)) => BoxChange::Remove,
        _ => BoxChange::Modify,
    };
    let body = if b.parts.is_empty() {
        Body::Steps(steps(&b.steps, calls))
    } else {
        Body::Parts(
            b.parts
                .iter()
                .map(|p| Part {
                    id: p.id.clone(),
                    title: p.title.clone(),
                    summary: p.summary.clone(),
                    steps: steps(&p.steps, calls),
                })
                .collect(),
        )
    };
    MapBox {
        id: b.id.clone(),
        origin,
        change,
        note: b.note.clone(),
        signature: b.signature.clone(),
        members: b.members.clone(),
        body,
        failures: b
            .failures
            .iter()
            .map(|f| Failure {
                id: f.id.clone(),
                when: f.when.clone(),
                then: f.then.clone(),
                step: f.step.clone(),
            })
            .collect(),
        data: b.data.clone(),
        unchecked,
    }
}

/// Resolve a feedback edit's new link end: a box id of `boxes`, or
/// `path:Name` (an existing symbol). `Err` says why not.
pub(crate) async fn resolve_end(
    maps: &ChangeMaps,
    ws: &WorkspaceInfo,
    boxes: &[MapBox],
    text: &str,
) -> Result<(GraphEnd, Option<GraphSymbol>), String> {
    let text = text.trim();
    if let Some(b) = boxes.iter().find(|b| b.id == text) {
        return Ok((GraphEnd::Box(b.id.clone()), None));
    }
    let Some((path, name)) = text.rsplit_once(':') else {
        return Err(format!(
            "`{text}` is neither a box of the skeleton nor `path:Name` of an existing symbol"
        ));
    };
    let default = ws.roots.first().map_or(RootId(0), |r| r.id);
    let (root, rel) = inside(ws, path, None, default)?;
    let file = FileKey::new(root.0, rel.as_str());
    let lookup = maps
        .lookup(&ws.id, vec![file.clone()], Vec::new())
        .await
        .map_err(|e| e.message)?;
    let f = lookup.files.get(&file).cloned().unwrap_or_default();
    if !f.exists {
        return Err(format!("there is no file {rel} in {}", root_name(ws, root)));
    }
    if !f.mapped {
        return Ok({
            let s = unmapped_symbol(&file, &f, name, None);
            (GraphEnd::Node(s.key()), Some(s))
        });
    }
    let d = resolve(&f, name, None, &rel)?;
    let s = symbol_of(&file, &f, d);
    let k = s.key();
    if let Some(b) = boxes
        .iter()
        .find(|b| matches!(&b.origin, BoxOrigin::Existing { symbol } if symbol.key() == k))
    {
        return Ok((GraphEnd::Box(b.id.clone()), None));
    }
    Ok((GraphEnd::Node(k), Some(s)))
}
