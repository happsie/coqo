// SPDX-License-Identifier: Apache-2.0

//! The drift check (ADR 0064 §8): after the agent builds an approved
//! skeleton, Coqo compares the code with the approved record and says what
//! **differs** and what it **can't confirm**. A report, never a gate:
//! nothing is refused, blocked or rewritten.
//!
//! Deterministic, from the same engine as the map:
//!
//! - **Boxes.** Each box is looked for in its file as the file is now (an
//!   open buffer's text, else the disk's): a new box by its container and
//!   name, a touched one by its name with its containers. A new box that
//!   isn't there, or a touched one that is gone or was not changed (no
//!   hunk of the scope's diff in it), is `box_missing`; a box approved as
//!   `remove` that is still there is `box_not_removed`; a signature other
//!   than the approved one (or today's, for a touched box whose signature
//!   was not to change), whitespace normalised, is `signature_changed`. A
//!   language without signature rules compares names only.
//! - **Links.** The real boxes' callers and callees come from the map of
//!   named symbols (`symbols/namedMap`: the index, and every ready language
//!   server merged in, #1264). A planned link with no such call is
//!   `link_missing`; a removed link whose call is still there is
//!   `link_not_removed`; a call of a function or method that was neither a
//!   computed callee of the box nor planned is `link_unplanned`.
//! - **Changes outside.** Every changed line of the scope's diff that is in
//!   no box: inside another definition it is `box_extra` (that symbol, once,
//!   private helpers included); outside every definition, in a file with no
//!   box, `change_outside` (once per file). Imports and top-level lines of
//!   a box's file are not counted, and neither are tests.
//! - **Certainty.** An item is `cant_confirm`, with its reason, when it
//!   rests on a call the index matched by name only and no language server
//!   confirmed (or one disputes), on a missing call whose callee's name is
//!   in the box's code (the index may have missed it; a language server
//!   that answered settles it), on a search cut at its time budget, or on
//!   a file in a language Coqo does not map (only names are looked for).
//! - **Step coverage.** A step that is not a call can't be proven from the
//!   graph, so each approved step must be named in a walkthrough step's
//!   `skeleton_refs` (`b1` covers a box's steps, `b1/p1` a part's, `b1/s2`
//!   a step and its branches: part and step ids are unique within their box
//!   only) whose anchors lie inside the definition its box became.
//!   The rest are `uncovered`; a missing box's steps always are.
//! - **Explanations.** Item ids hash the kind and what the item is about,
//!   not line numbers, so the agent's `drift_notes` stick across checks.

use std::collections::{HashMap, HashSet};

use coqo_git::Side;
use coqo_protocol::methods::editor::LineRange;
use coqo_protocol::methods::skeletons::{
    ApprovedSkeleton, BoxChange, BoxOrigin, DriftCertainty, DriftItem, DriftKind, DriftNote,
    DriftReport, GraphEnd, GraphSymbol, LinkKind, MapBox, Part, SkeletonId, Step, Target,
};
use coqo_protocol::methods::symbols::{
    EdgeConfidence, LanguageSource, LinkSource, LinksFrom, NamedMapParams, ServerReadiness,
    SymbolName,
};
use coqo_protocol::methods::syntax::SymbolKind;
use coqo_protocol::methods::walkthroughs::{WalkthroughId, WalkthroughScope, WholeFile};
use coqo_protocol::methods::workspace::{RootId, WorkspaceInfo};
use coqo_storage::Timestamp;
use coqo_symbols::FileKey;

use super::graph::{INDEX_WAIT, normalize_signature, symbol_of};
use crate::change_map::{ChangeMaps, Definition, FileDefinitions};
use crate::walkthroughs::coverage::{AnchorLines, Changed};

/// What a walkthrough brings to the check.
#[derive(Debug, Clone)]
pub(crate) struct Walk {
    pub id: WalkthroughId,
    /// Per step: its `skeleton_refs` and its anchors' lines.
    pub steps: Vec<(Vec<String>, Vec<AnchorLines>)>,
    /// The agent's explanations, by item id.
    pub notes: Vec<DriftNote>,
}

/// What to check.
pub(crate) struct Check<'a> {
    pub skeleton: SkeletonId,
    pub approved: &'a ApprovedSkeleton,
    pub scope: WalkthroughScope,
    /// The scope's diff sides ([`crate::walkthroughs::scope_sides`]), or
    /// why there is no diff.
    pub sides: Result<(Side, Side, bool), String>,
    pub walk: Option<Walk>,
}

/// `d` and 8 hex digits of the FNV-1a hash of `kind` and `about`.
fn item_id(kind: DriftKind, about: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in kind.as_str().bytes().chain(*b"|").chain(about.bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("d{:08x}", ((h >> 32) ^ h) as u32)
}

/// A symbol's identity across edits: root, path and its name with its
/// containers, without the line.
fn ident(root: RootId, path: &str, qualified: &str) -> String {
    format!("{}:{path}:{qualified}", root.0)
}

/// A node key (`<root>:<path>:<Container.name>:<startLine>`) without its
/// line.
fn key_ident(key: &str) -> &str {
    key.rsplit_once(':').map_or(key, |(k, _)| k)
}

/// The last part of a dotted name.
fn own_name(qualified: &str) -> &str {
    qualified.rsplit('.').next().unwrap_or(qualified)
}

/// Whether `word` is in `text` as a whole identifier.
fn mentions(text: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(ident) && !after.is_some_and(ident)
    })
}

/// Lines `start..=end` (0-based) of `text`.
fn lines_of(text: &str, start: u32, end: u32) -> String {
    text.lines()
        .skip(start as usize)
        .take((end.saturating_sub(start) + 1) as usize)
        .collect::<Vec<_>>()
        .join("\n")
}

fn overlaps((a, b): (u32, u32), (c, d): (u32, u32)) -> bool {
    a <= d && c <= b
}

/// Whether a definition is a test (and so not the skeleton's business).
fn is_test(path: &str, d: &Definition) -> bool {
    coqo_symbols::changemap::is_test(path, &d.name)
        || (path.ends_with(".rs") && d.container.iter().any(|c| c == "tests" || c == "test"))
}

/// What can be called: the kinds `link_unplanned` looks at (a use of a
/// type, field or constant is not a call).
fn callable(kind: Option<SymbolKind>) -> bool {
    matches!(
        kind,
        Some(SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor)
    )
}

/// A box as the code has it now.
struct Real<'a> {
    b: &'a MapBox,
    file: FileKey,
    /// Its file's language is mapped by the index.
    mapped: bool,
    /// Its definition now, when found.
    def: Option<GraphSymbol>,
    /// It is `box_missing`: its steps are uncovered and its links not
    /// checked.
    missing: bool,
}

impl Real<'_> {
    fn label(&self) -> String {
        format!("box `{}` (`{}`)", self.b.id, self.b.qualified())
    }

    fn ident(&self) -> String {
        let (root, path) = self.b.file();
        ident(root, path, &self.b.qualified())
    }
}

/// A call in the code now, from a box.
#[derive(Clone)]
struct Call {
    symbol: GraphSymbol,
    confidence: EdgeConfidence,
    source: LinkSource,
    disputed: bool,
}

/// The definition of `file` named `container`.`name`: the one nearest
/// `near` when several are.
fn find_def<'a>(
    f: &'a FileDefinitions,
    container: &[String],
    name: &str,
    exact: bool,
    near: Option<u32>,
) -> Option<&'a Definition> {
    let mut hits: Vec<&Definition> = f
        .definitions
        .iter()
        .filter(|d| {
            d.name == name
                && if exact || container.is_empty() {
                    d.container == container
                } else {
                    d.container.ends_with(container)
                }
        })
        .collect();
    if let Some(n) = near {
        hits.sort_by_key(|d| d.start_line.abs_diff(n));
    }
    hits.first().copied()
}

/// The innermost definition of `f` holding line `l`.
fn innermost(f: &FileDefinitions, l: u32) -> Option<&Definition> {
    f.definitions
        .iter()
        .filter(|d| d.start_line <= l && l <= d.end_line)
        .min_by_key(|d| d.end_line - d.start_line)
}

/// Every step of `steps` and their branches, depth first.
fn flatten<'a>(steps: &'a [Step], out: &mut Vec<&'a str>) {
    for s in steps {
        out.push(&s.id);
        flatten(&s.steps, out);
    }
}

/// The report's items and uncovered steps, filled into `report`.
struct Items<'a> {
    items: Vec<DriftItem>,
    notes: HashMap<&'a str, &'a str>,
}

impl Items<'_> {
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        kind: DriftKind,
        about: &str,
        certainty: DriftCertainty,
        reason: Option<String>,
        target: Option<Target>,
        symbol: Option<GraphSymbol>,
        place: Option<(RootId, String, LineRange)>,
        expected: Option<String>,
        actual: Option<String>,
        text: String,
    ) {
        let id = item_id(kind, about);
        if self.items.iter().any(|i| i.id == id) {
            return;
        }
        let explanation = self.notes.get(id.as_str()).map(|t| (*t).to_owned());
        let (root, path, lines) = match place {
            Some((r, p, l)) => (Some(r), Some(p), Some(l)),
            None => (None, None, None),
        };
        self.items.push(DriftItem {
            id,
            kind,
            certainty,
            target,
            symbol,
            root,
            path,
            lines,
            expected,
            actual,
            text,
            reason: if certainty == DriftCertainty::CantConfirm {
                reason
            } else {
                None
            },
            explanation,
        });
    }
}

fn place_of(s: &GraphSymbol) -> (RootId, String, LineRange) {
    (
        s.root,
        s.path.clone(),
        LineRange {
            start: s.start_line,
            end: s.end_line,
        },
    )
}

/// How sure an item resting on `call` is: a fact when it is certain and
/// undisputed, or a language server listed it; else why not.
fn call_certainty(call: &Call) -> (DriftCertainty, Option<String>) {
    if call.disputed {
        return (
            DriftCertainty::CantConfirm,
            Some("the index says so, but the language server did not list the call".to_owned()),
        );
    }
    if call.confidence == EdgeConfidence::Certain || call.source != LinkSource::Index {
        return (DriftCertainty::Differs, None);
    }
    (
        DriftCertainty::CantConfirm,
        Some("the index matches it by name only and no language server confirmed it".to_owned()),
    )
}

/// Compare the code with `c.approved`.
pub(crate) async fn check(maps: &ChangeMaps, ws: &WorkspaceInfo, c: Check<'_>) -> DriftReport {
    let approved = c.approved;
    let mut report = DriftReport {
        skeleton: c.skeleton,
        revision: approved.revision,
        scope: c.scope.clone(),
        walkthrough: c.walk.as_ref().map(|w| w.id.clone()),
        computed_at: Timestamp::now().0,
        items: Vec::new(),
        uncovered: Vec::new(),
        sources: Vec::new(),
        unavailable: None,
    };
    let scope_root = c.scope.root;
    let (base, head, untracked) = match c.sides {
        Ok(sides) => sides,
        Err(why) => {
            report.unavailable = Some(why);
            return report;
        }
    };
    let hunks: Vec<Changed> = match maps.hunks(&ws.id, scope_root, base, head, untracked).await {
        Ok(h) => h,
        Err(why) => {
            report.unavailable = Some(why);
            return report;
        }
    };
    if !maps.index_ready(&ws.id, INDEX_WAIT).await {
        report.unavailable =
            Some("the symbol index is still being built; check again in a few seconds".into());
        return report;
    }

    // The files: every box's, and every changed one.
    let mut files: Vec<FileKey> = approved
        .boxes
        .iter()
        .map(|b| {
            let (root, path) = b.file();
            FileKey::new(root.0, path)
        })
        .collect();
    for h in &hunks {
        if !matches!(h.whole_file, Some(WholeFile::Deleted | WholeFile::Binary)) {
            files.push(FileKey::new(scope_root.0, h.path.as_str()));
        }
    }
    files.sort();
    files.dedup();
    let lookup = match maps.lookup_with(&ws.id, files, Vec::new(), true).await {
        Ok(l) => l,
        Err(e) => {
            report.unavailable = Some(format!("the files could not be read: {}", e.message));
            return report;
        }
    };
    let empty = FileDefinitions::default();
    let file_of = |k: &FileKey| lookup.files.get(k).unwrap_or(&empty);

    let notes: HashMap<&str, &str> = c
        .walk
        .as_ref()
        .map(|w| {
            w.notes
                .iter()
                .map(|n| (n.item.as_str(), n.text.as_str()))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Items {
        items: Vec::new(),
        notes,
    };

    // ---- boxes ------------------------------------------------------------------
    let changed_in = |root: RootId, path: &str, range: (u32, u32)| -> bool {
        root != scope_root
            || hunks
                .iter()
                .filter(|h| h.path == path)
                .filter_map(Changed::touch)
                .any(|t| overlaps(t, range))
    };
    let mut reals: Vec<Real<'_>> = Vec::with_capacity(approved.boxes.len());
    for b in &approved.boxes {
        let (root, path) = b.file();
        let file = FileKey::new(root.0, path);
        let f = file_of(&file);
        let (container, name, near, exact) = match &b.origin {
            BoxOrigin::Existing { symbol } => (
                symbol.container.clone(),
                symbol.name.clone(),
                Some(symbol.start_line),
                true,
            ),
            BoxOrigin::New {
                container, name, ..
            } => (container.clone(), name.clone(), None, false),
        };
        let mut real = Real {
            b,
            file: file.clone(),
            mapped: f.mapped,
            def: None,
            missing: false,
        };
        let about = b.id.as_str();
        let target = Some(Target::of_box(&b.id));
        let at = Some((
            root,
            path.to_owned(),
            LineRange {
                start: near.unwrap_or(0),
                end: near.unwrap_or(0),
            },
        ));
        if !f.mapped {
            // A language the index doesn't map: only its name is looked
            // for.
            let named = f.text.as_deref().is_some_and(|t| mentions(t, &name));
            let unmapped = format!(
                "{} is not mapped: only the name was looked for",
                f.language.unwrap_or("its file's language")
            );
            match b.change {
                BoxChange::Remove if named => out.push(
                    DriftKind::BoxNotRemoved,
                    about,
                    DriftCertainty::CantConfirm,
                    Some(unmapped),
                    target,
                    None,
                    at,
                    None,
                    None,
                    format!(
                        "The skeleton removes {}, and {path} still names it.",
                        real.label()
                    ),
                ),
                BoxChange::Remove => {}
                _ if !named => {
                    real.missing = true;
                    out.push(
                        DriftKind::BoxMissing,
                        about,
                        DriftCertainty::Differs,
                        None,
                        target,
                        None,
                        at,
                        None,
                        None,
                        format!("{} is not in {path}.", capital(&real.label())),
                    );
                }
                _ => {}
            }
            reals.push(real);
            continue;
        }
        let def = find_def(f, &container, &name, exact, near);
        real.def = def.map(|d| symbol_of(&file, f, d));
        match (b.change, &real.def) {
            (BoxChange::Remove, Some(s)) => out.push(
                DriftKind::BoxNotRemoved,
                about,
                DriftCertainty::Differs,
                None,
                target,
                Some(s.clone()),
                Some(place_of(s)),
                None,
                None,
                format!(
                    "The skeleton removes {}, and it is still in {path}.",
                    real.label()
                ),
            ),
            (BoxChange::Remove, None) => {}
            (change, None) => {
                real.missing = true;
                out.push(
                    DriftKind::BoxMissing,
                    about,
                    DriftCertainty::Differs,
                    None,
                    target,
                    None,
                    at,
                    None,
                    None,
                    if change == BoxChange::Add {
                        format!(
                            "New {} is not in {path}: no definition with that container and name.",
                            real.label()
                        )
                    } else {
                        format!("{} is no longer in {path}.", capital(&real.label()))
                    },
                );
            }
            (change, Some(s)) => {
                if change == BoxChange::Modify
                    && !changed_in(root, path, (s.start_line, s.end_line))
                {
                    real.missing = true;
                    out.push(
                        DriftKind::BoxMissing,
                        about,
                        DriftCertainty::Differs,
                        None,
                        target.clone(),
                        Some(s.clone()),
                        Some(place_of(s)),
                        None,
                        None,
                        format!("{} was not changed.", capital(&real.label())),
                    );
                }
                let expected = b.signature.clone().or_else(|| match &b.origin {
                    BoxOrigin::Existing { symbol } => symbol.signature.clone(),
                    BoxOrigin::New { .. } => None,
                });
                if let (Some(want), Some(have)) = (&expected, &s.signature)
                    && normalize_signature(want) != normalize_signature(have)
                {
                    out.push(
                        DriftKind::SignatureChanged,
                        about,
                        DriftCertainty::Differs,
                        None,
                        Some(Target {
                            field: Some(coqo_protocol::methods::skeletons::BoxField::Signature),
                            ..Target::of_box(&b.id)
                        }),
                        Some(s.clone()),
                        Some(place_of(s)),
                        Some(normalize_signature(want)),
                        Some(normalize_signature(have)),
                        format!(
                            "{} has another signature than {}.",
                            capital(&real.label()),
                            if b.signature.is_some() {
                                "the approved one"
                            } else {
                                "it had, and the skeleton kept it"
                            }
                        ),
                    );
                }
            }
        }
        reals.push(real);
    }
    let real_of = |id: &str| reals.iter().find(|r| r.b.id == id);
    let box_of_ident: HashMap<String, &str> =
        reals.iter().map(|r| (r.ident(), r.b.id.as_str())).collect();

    // ---- the code's calls ---------------------------------------------------------
    let centre: Vec<(usize, &GraphSymbol)> = reals
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.def.as_ref().filter(|_| r.mapped).map(|s| (i, s)))
        .collect();
    let mut calls: HashMap<usize, Vec<Call>> = HashMap::new();
    let mut graph_failed: Option<String> = None;
    let mut truncated = false;
    if !centre.is_empty() {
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
            .await;
        match named {
            Ok(named) => {
                truncated = named.map.truncated;
                let mut box_at: HashMap<u32, usize> = HashMap::new();
                for ((i, _), n) in centre.iter().zip(&named.names) {
                    if let Some(ix) = n.node {
                        box_at.insert(ix, *i);
                    }
                }
                for e in &named.map.edges {
                    let (Some(from), Some(to)) =
                        (box_at.get(&e.from), named.map.nodes.get(e.to as usize))
                    else {
                        continue;
                    };
                    calls.entry(*from).or_default().push(Call {
                        symbol: GraphSymbol {
                            root: to.root,
                            path: to.path.clone(),
                            name: to.name.clone(),
                            container: to.container.clone(),
                            kind: Some(to.kind),
                            language: to.language.clone(),
                            start_line: to.start_line,
                            end_line: to.end_line,
                            signature: None,
                        },
                        confidence: e.confidence,
                        source: e.source,
                        disputed: e.disputed,
                    });
                }
                report.sources = named.map.sources;
            }
            Err(e) => graph_failed = Some(format!("the code graph failed: {}", e.message)),
        }
    }
    let calls_of = |i: usize| calls.get(&i).map(Vec::as_slice).unwrap_or(&[]);
    let call_to = |i: usize, to: &str| {
        calls_of(i)
            .iter()
            .find(|c| ident(c.symbol.root, &c.symbol.path, &c.symbol.qualified()) == to)
    };
    let sources = report.sources.clone();
    let source_of = |language: &str| -> Option<&LanguageSource> {
        sources.iter().find(|s| s.language == language)
    };
    // A ready server answered for the language: a call it didn't list is
    // not there.
    let server_answered = |language: &str| {
        source_of(language).is_some_and(|s| s.used == LinksFrom::IndexAndServer && !s.partial)
    };
    let no_server = |language: &str| match source_of(language) {
        Some(s) if s.server == ServerReadiness::Ready && s.partial => {
            ", and the language server did not answer in time"
        }
        Some(s) if s.server == ServerReadiness::Ready => "",
        _ => ", and no language server was ready",
    };
    // The text of a box's definition now (its whole file when unmapped).
    let code_of = |r: &Real<'_>| -> String {
        let text = file_of(&r.file).text.as_deref().unwrap_or("");
        match &r.def {
            Some(s) if r.mapped => lines_of(text, s.start_line, s.end_line),
            _ => text.to_owned(),
        }
    };

    // An end of a link or edge as an identity, and as words.
    let end_ident = |e: &GraphEnd| -> String {
        match e {
            GraphEnd::Box(id) => real_of(id).map_or_else(|| id.clone(), Real::ident),
            GraphEnd::Node(k) => key_ident(k).to_owned(),
        }
    };
    let end_name = |e: &GraphEnd| -> String {
        match e {
            GraphEnd::Box(id) => real_of(id).map_or_else(|| id.clone(), |r| r.b.qualified()),
            GraphEnd::Node(k) => approved.graph.node(k).map_or_else(
                || key_ident(k).rsplit(':').next().unwrap_or(k).to_owned(),
                |n| n.symbol.qualified(),
            ),
        }
    };

    // ---- planned and removed links ------------------------------------------------
    for l in &approved.links {
        let GraphEnd::Box(from_id) = &l.from else {
            continue;
        };
        let Some((i, from)) = reals.iter().enumerate().find(|(_, r)| &r.b.id == from_id) else {
            continue;
        };
        if let GraphEnd::Box(to_id) = &l.to
            && real_of(to_id).is_some_and(|r| r.missing)
        {
            continue;
        }
        let to = end_ident(&l.to);
        let to_name = end_name(&l.to);
        let words = format!("`{}` \u{2192} `{to_name}`", from.b.qualified());
        let target = Some(Target::of_link(&l.id));
        let language = from.def.as_ref().map_or("", |s| s.language.as_str());
        let named = mentions(&code_of(from), own_name(&to_name));
        match l.kind {
            LinkKind::Planned => {
                if from.missing {
                    continue;
                }
                if from.mapped && from.def.is_some() && call_to(i, &to).is_some() {
                    continue;
                }
                let (certainty, reason) = if !from.mapped {
                    (
                        if named {
                            DriftCertainty::CantConfirm
                        } else {
                            DriftCertainty::Differs
                        },
                        Some(format!(
                            "{} is not mapped, so Coqo can't see its calls; its code names `{to_name}`",
                            file_of(&from.file)
                                .language
                                .unwrap_or("its file's language")
                        )),
                    )
                } else if let Some(why) = &graph_failed {
                    (DriftCertainty::CantConfirm, Some(why.clone()))
                } else if named && !server_answered(language) {
                    (
                        DriftCertainty::CantConfirm,
                        Some(format!(
                            "`{}` names `{}`, but the index could not tie a call to it{}{}",
                            from.b.qualified(),
                            own_name(&to_name),
                            no_server(language),
                            if truncated {
                                ", and the search was cut at its time budget"
                            } else {
                                ""
                            }
                        )),
                    )
                } else {
                    (DriftCertainty::Differs, None)
                };
                out.push(
                    DriftKind::LinkMissing,
                    &l.id,
                    certainty,
                    reason,
                    target,
                    from.def.clone(),
                    from.def.as_ref().map(place_of),
                    Some(words.clone()),
                    None,
                    format!("Planned link `{}` {words} is not in the code.", l.id),
                );
            }
            LinkKind::Removed => {
                if from.mapped && from.def.is_none() {
                    // The box is gone, and its calls with it.
                    continue;
                }
                let found = if from.mapped {
                    call_to(i, &to).cloned()
                } else {
                    None
                };
                let (certainty, reason) = match &found {
                    Some(call) => call_certainty(call),
                    None if !from.mapped && named => (
                        DriftCertainty::CantConfirm,
                        Some(format!(
                            "{} is not mapped: its code still names `{to_name}`",
                            file_of(&from.file)
                                .language
                                .unwrap_or("its file's language")
                        )),
                    ),
                    None if from.mapped && named && !server_answered(language) => (
                        DriftCertainty::CantConfirm,
                        Some(format!(
                            "`{}` still names `{}`, though the index finds no call to it{}",
                            from.b.qualified(),
                            own_name(&to_name),
                            no_server(language)
                        )),
                    ),
                    None => continue,
                };
                out.push(
                    DriftKind::LinkNotRemoved,
                    &l.id,
                    certainty,
                    reason,
                    target,
                    from.def.clone(),
                    from.def.as_ref().map(place_of),
                    Some(format!("no call {words}")),
                    Some(words.clone()),
                    format!(
                        "Link `{}` removes the call {words}, and it is still there.",
                        l.id
                    ),
                );
            }
        }
    }

    // ---- calls nobody planned -----------------------------------------------------
    for (i, r) in reals.iter().enumerate() {
        if !r.mapped || r.def.is_none() || r.b.change == BoxChange::Remove {
            continue;
        }
        let me = r.ident();
        let before: HashSet<String> = approved
            .graph
            .edges
            .iter()
            .filter(|e| e.from == GraphEnd::Box(r.b.id.clone()))
            .map(|e| end_ident(&e.to))
            .collect();
        let planned: HashSet<String> = approved
            .links
            .iter()
            .filter(|l| l.from == GraphEnd::Box(r.b.id.clone()))
            .map(|l| end_ident(&l.to))
            .collect();
        for call in calls_of(i) {
            let to = ident(
                call.symbol.root,
                &call.symbol.path,
                &call.symbol.qualified(),
            );
            if to == me
                || before.contains(&to)
                || planned.contains(&to)
                || !callable(call.symbol.kind)
            {
                continue;
            }
            let to_name = match box_of_ident.get(&to) {
                Some(b) => format!("{} (box `{b}`)", call.symbol.qualified()),
                None => call.symbol.qualified(),
            };
            let (certainty, reason) = call_certainty(call);
            out.push(
                DriftKind::LinkUnplanned,
                &format!("{}>{to}", r.b.id),
                certainty,
                reason,
                Some(Target::of_box(&r.b.id)),
                Some(call.symbol.clone()),
                r.def.as_ref().map(place_of),
                None,
                Some(format!("`{}` \u{2192} `{to_name}`", r.b.qualified())),
                format!(
                    "{} calls `{to_name}`, which it did not call before and no link planned.",
                    capital(&r.label())
                ),
            );
        }
    }

    // ---- changes in no box --------------------------------------------------------
    let box_files: HashSet<&str> = reals
        .iter()
        .filter(|r| r.file.root == scope_root.0)
        .map(|r| &*r.file.path)
        .collect();
    let box_ranges = |path: &str| -> Vec<(u32, u32)> {
        reals
            .iter()
            .filter(|r| r.file.root == scope_root.0 && &*r.file.path == path)
            .filter_map(|r| r.def.as_ref().map(|s| (s.start_line, s.end_line)))
            .collect()
    };
    // Per file of no box: its hunks, lines added and removed, first lines.
    let mut outside: Vec<(String, u32, u32, u32, LineRange)> = Vec::new();
    let mut extra: Vec<(String, Definition)> = Vec::new();
    for h in &hunks {
        let file = FileKey::new(scope_root.0, h.path.as_str());
        let f = file_of(&file);
        let in_box_file = box_files.contains(h.path.as_str());
        let mut top_level = false;
        match h.whole_file {
            Some(WholeFile::Deleted | WholeFile::Binary) => top_level = true,
            _ if !f.mapped => top_level = true,
            _ => {
                let ranges = box_ranges(&h.path);
                let lines: Vec<u32> = if h.new_lines == 0 {
                    // Lines only removed: in the definition on both sides
                    // of them, else at the top level.
                    let a = h.new_start.checked_sub(1).and_then(|l| innermost(f, l));
                    let b = innermost(f, h.new_start);
                    match (a, b) {
                        (Some(a), Some(b)) if a == b => vec![h.new_start],
                        _ => {
                            top_level = true;
                            Vec::new()
                        }
                    }
                } else {
                    (h.new_start..h.new_start + h.new_lines).collect()
                };
                for l in lines {
                    let Some(d) = innermost(f, l) else {
                        top_level = true;
                        continue;
                    };
                    let range = (d.start_line, d.end_line);
                    let in_box = ranges.iter().any(|r| r.0 <= range.0 && range.1 <= r.1);
                    let holds_box = ranges.iter().any(|r| range.0 <= r.0 && r.1 <= range.1);
                    if in_box {
                        continue;
                    }
                    if holds_box {
                        top_level = true;
                        continue;
                    }
                    if !is_test(&h.path, d) && !extra.iter().any(|(p, e)| *p == h.path && e == d) {
                        extra.push((h.path.clone(), d.clone()));
                    }
                }
            }
        }
        if top_level && !in_box_file && !coqo_symbols::changemap::is_test(&h.path, "") {
            let at = LineRange {
                start: h.new_start,
                end: h.new_start + h.new_lines.saturating_sub(1),
            };
            match outside.iter_mut().find(|(p, ..)| *p == h.path) {
                Some((_, n, a, r, _)) => {
                    *n += 1;
                    *a += h.new_lines;
                    *r += h.old_lines;
                }
                None => outside.push((h.path.clone(), 1, h.new_lines, h.old_lines, at)),
            }
        }
    }
    for (path, d) in extra {
        let file = FileKey::new(scope_root.0, path.as_str());
        let s = symbol_of(&file, file_of(&file), &d);
        let name = s.qualified();
        out.push(
            DriftKind::BoxExtra,
            &ident(scope_root, &path, &name),
            DriftCertainty::Differs,
            None,
            None,
            Some(s.clone()),
            Some(place_of(&s)),
            None,
            Some(name.clone()),
            format!("`{name}` in {path} changed, and it is no box of the skeleton."),
        );
    }
    for (path, n, added, removed, at) in outside {
        out.push(
            DriftKind::ChangeOutside,
            &ident(scope_root, &path, ""),
            DriftCertainty::Differs,
            None,
            None,
            None,
            Some((scope_root, path.clone(), at)),
            None,
            Some(format!("+{added} \u{2212}{removed}")),
            format!(
                "{path} changed outside every box ({n} hunk{}, +{added} \u{2212}{removed}).",
                if n == 1 { "" } else { "s" }
            ),
        );
    }
    report.items = out.items;

    // ---- step coverage -----------------------------------------------------------
    if let Some(walk) = &c.walk {
        // (box id, step id)
        let mut covered: HashSet<(&str, &str)> = HashSet::new();
        for (refs, anchors) in &walk.steps {
            for r in refs {
                // What the ref names: a box, a part or a step, and its steps.
                let Ok(named) = resolve_ref(approved, r) else {
                    continue;
                };
                let b = named.map_box();
                let Some(real) = reals.iter().find(|real| real.b.id == b.id) else {
                    continue;
                };
                if real.missing {
                    continue;
                }
                let (root, path) = real.b.file();
                let inside = match &real.def {
                    Some(s) if real.mapped => anchors.iter().any(|(r, p, l)| {
                        *r == root
                            && p == path
                            && overlaps((l.start, l.end), (s.start_line, s.end_line))
                    }),
                    // Removed: there is no definition to anchor in.
                    None if real.b.change == BoxChange::Remove => true,
                    // Unmapped: its file.
                    _ => anchors.iter().any(|(r, p, _)| *r == root && p == path),
                };
                if inside {
                    covered.extend(named.step_ids().into_iter().map(|id| (b.id.as_str(), id)));
                }
            }
        }
        for b in &approved.boxes {
            for (_, at) in b.body.all_steps() {
                if !covered.contains(&(b.id.as_str(), at.step.id.as_str())) {
                    report.uncovered.push(Target::of_step(&b.id, &at.step.id));
                }
            }
        }
    }
    report
}

/// `text` with its first letter in capitals.
fn capital(text: &str) -> String {
    let mut c = text.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// What a walkthrough step's `skeleton_refs` entry names in an approved
/// record: `b1` a box, `b1/p1` a part of it, `b1/s2` a step of it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Named<'a> {
    Box(&'a MapBox),
    Part(&'a MapBox, &'a Part),
    Step(&'a MapBox, &'a Step),
}

impl<'a> Named<'a> {
    /// The box it is, or is in.
    pub(crate) fn map_box(&self) -> &'a MapBox {
        match self {
            Self::Box(b) | Self::Part(b, _) | Self::Step(b, _) => b,
        }
    }

    /// The ids of the steps it covers: all of a box's or a part's, a step
    /// and its branches.
    pub(crate) fn step_ids(&self) -> Vec<&'a str> {
        let mut ids = Vec::new();
        match self {
            Self::Box(b) => {
                for (_, at) in b.body.all_steps() {
                    ids.push(at.step.id.as_str());
                }
            }
            Self::Part(_, p) => flatten(&p.steps, &mut ids),
            Self::Step(_, st) => {
                ids.push(st.id.as_str());
                flatten(&st.steps, &mut ids);
            }
        }
        ids
    }
}

/// What `r` names in `approved`, or why it names nothing (the message for
/// the agent). A part or step is named with its box (`b1/s2`), since their
/// ids are unique within their box only; a bare step id is refused with how
/// to write it.
pub(crate) fn resolve_ref<'a>(
    approved: &'a ApprovedSkeleton,
    r: &str,
) -> Result<Named<'a>, String> {
    let r = r.trim();
    let boxes = || {
        approved
            .boxes
            .iter()
            .map(|b| format!("`{}`", b.id))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match r.split_once('/') {
        None => {
            if let Some(b) = approved.boxes.iter().find(|b| b.id == r) {
                return Ok(Named::Box(b));
            }
            // A part or step id without its box.
            let within: Vec<String> = approved
                .boxes
                .iter()
                .filter(|b| {
                    b.body.parts().iter().any(|p| p.id == r)
                        || b.body.all_steps().iter().any(|(_, at)| at.step.id == r)
                })
                .map(|b| format!("`{}/{r}`", b.id))
                .collect();
            if within.is_empty() {
                Err(format!(
                    "`{r}` is not a box of the approved skeleton (its boxes are {}); name a box as `b1`, a part or step with its box as `b1/s2`",
                    boxes()
                ))
            } else {
                Err(format!(
                    "`{r}` is a part or step id: name it with its box, as {}",
                    within.join(" or ")
                ))
            }
        }
        Some((box_id, id)) => {
            let Some(b) = approved.boxes.iter().find(|b| b.id == box_id) else {
                return Err(format!(
                    "`{r}`: `{box_id}` is not a box of the approved skeleton (its boxes are {})",
                    boxes()
                ));
            };
            if let Some(p) = b.body.parts().iter().find(|p| p.id == id) {
                return Ok(Named::Part(b, p));
            }
            b.body
                .all_steps()
                .into_iter()
                .find(|(_, at)| at.step.id == id)
                .map(|(_, at)| Named::Step(b, at.step))
                .ok_or_else(|| format!("`{r}`: box `{box_id}` has no part or step `{id}`"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_ids_are_stable_and_differ_by_kind() {
        assert_eq!(
            item_id(DriftKind::BoxMissing, "b1"),
            item_id(DriftKind::BoxMissing, "b1")
        );
        assert_ne!(
            item_id(DriftKind::BoxMissing, "b1"),
            item_id(DriftKind::BoxNotRemoved, "b1")
        );
        let id = item_id(DriftKind::LinkMissing, "l1");
        assert_eq!(id.len(), 9);
        assert!(id.starts_with('d'));
    }

    #[test]
    fn a_mention_is_a_whole_identifier() {
        assert!(mentions("let x = audit(amount);", "audit"));
        assert!(!mentions("let x = audit_all(amount);", "audit"));
        assert!(!mentions("preaudit()", "audit"));
        assert!(mentions("self.audit", "audit"));
    }
}
