// SPDX-License-Identifier: Apache-2.0

//! `symbols/changeMap` (spike #798): the work tree's change as a map of
//! symbols. The hunks come from git as the coverage guard computes them
//! (`walkthroughs::coverage`, untracked files included), the symbols,
//! callers and callees from the symbol index ([`coqo_symbols::changemap`]).
//!
//! `symbols/namedMap` (#1258) is the same map around symbols named rather
//! than found in a diff: the skeleton's plan, and the agent's `map_symbols`
//! tool.
//!
//! **Language servers** (#1264): for the symbols at a map's centre whose
//! language has a server that runs and is Ready, the server is asked for
//! incoming and outgoing calls (references for the callers when it has no
//! call hierarchy), concurrently with the index's own search and within the
//! same deadline; what arrived by then is merged over the index's map
//! ([`coqo_symbols::changemap::merge_server`]). A server that is loading,
//! not installed or off is not asked and never started: the result says so
//! per language ([`LanguageSource`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coqo_git::Side;
use coqo_lsp_client::{DocRef, Readiness};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::editor::{Position, Range};
use coqo_protocol::methods::lsp::{self as lspm, HierarchyItem, Target};
use coqo_protocol::methods::symbols::{
    self as sm, ChangeMapEdge, ChangeMapNode, ChangeMapParams, ChangeMapResult, ChangeRole,
    LanguageSource, LinksFrom, MAX_NAMED_SYMBOLS, NameCandidate, NameStatus, NamedMapParams,
    NamedMapResult, NamedSymbol, NeighbourDirection, NeighboursParams, ServerReadiness,
};
use coqo_protocol::methods::walkthroughs::WholeFile;
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_protocol::{Access, ErrorObject, Router};
use coqo_symbols::FileKey;
use coqo_symbols::changemap::{
    Candidate, CentreSymbol, ChangeMap, ChangedFile, Direction, EdgeConfidence, Hunk, LinkSource,
    MapLimits, Named, Role, ServerAnswer, ServerSite, SiteKind, SymbolName, change_centre,
    change_map, merge_server, named_centre, named_map, neighbours,
};

use crate::git::GitService;
use crate::lsp::LspService;
use crate::symbols::{SymbolService, syntax_kind};
use crate::syntax::wire_kind;
use crate::walkthroughs::coverage::{self, HunksError};

/// How long a map may take: the callers search, and the language servers'
/// answers.
pub const BUDGET: Duration = Duration::from_secs(8);

/// The service behind `symbols/changeMap`.
#[derive(Debug)]
pub struct ChangeMaps {
    git: Arc<GitService>,
    symbols: Arc<SymbolService>,
    /// The language servers, when the daemon runs them.
    lsp: Option<Arc<LspService>>,
    budget: Duration,
}

impl ChangeMaps {
    pub fn new(
        git: Arc<GitService>,
        symbols: Arc<SymbolService>,
        lsp: Option<Arc<LspService>>,
    ) -> Arc<Self> {
        Self::with_budget(git, symbols, lsp, BUDGET)
    }

    /// [`Self::new`] with a map's time budget other than [`BUDGET`].
    pub fn with_budget(
        git: Arc<GitService>,
        symbols: Arc<SymbolService>,
        lsp: Option<Arc<LspService>>,
        budget: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            git,
            symbols,
            lsp,
            budget,
        })
    }

    /// `symbols/changeMap`.
    pub async fn change_map(&self, p: ChangeMapParams) -> Result<ChangeMapResult, ErrorObject> {
        let started = Instant::now();
        let base = p.base.clone().unwrap_or_else(|| "HEAD".to_owned());
        let side = Side::Rev(base.clone());
        let hunks = self
            .git
            .with_repo(&p.workspace, p.root, move |repo| {
                Ok(coverage::scope_hunks(repo, &side, &Side::Worktree, true))
            })
            .await?;
        let empty = |why: String| ChangeMapResult {
            base: base.clone(),
            nodes: Vec::new(),
            edges: Vec::new(),
            files: 0,
            unmapped_hunks: 0,
            more_changed: 0,
            ambiguous_calls: 0,
            truncated: false,
            indexing: false,
            unavailable: Some(why),
            elapsed_ms: 0,
            sources: Vec::new(),
        };
        let hunks = match hunks {
            Ok(h) => h,
            Err(HunksError::TooMany(n)) => {
                return Ok(empty(format!(
                    "{n} files changed; more than {} are not mapped",
                    coverage::MAX_FILES
                )));
            }
            Err(HunksError::Git(e)) => {
                return Ok(empty(format!(
                    "the diff could not be computed: {}",
                    e.message
                )));
            }
        };
        // Per file, its hunks in the new text's lines.
        let mut changed: Vec<(FileKey, Vec<Hunk>)> = Vec::new();
        for h in hunks {
            if matches!(h.whole_file, Some(WholeFile::Deleted | WholeFile::Binary)) {
                continue;
            }
            let lines = if h.new_lines == 0 {
                (h.new_start.saturating_sub(1), h.new_start)
            } else {
                (h.new_start, h.new_start + h.new_lines - 1)
            };
            let hunk = Hunk {
                lines,
                added: h.new_lines,
                removed: h.old_lines,
            };
            let key = FileKey::new(p.root.0, h.path.as_str());
            match changed.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(hunk),
                None => changed.push((key, vec![hunk])),
            }
        }
        let files = u32::try_from(changed.len()).unwrap_or(u32::MAX);
        let deadline = Instant::now() + self.budget;
        let limits = MapLimits {
            deadline: Some(deadline),
            ..MapLimits::default()
        };
        // The changed files' texts, once: the centre and the map are of
        // the same text.
        let ((changed, centre), _) = self
            .symbols
            .with_index(&p.workspace, move |_, read, _| {
                let changed: Vec<ChangedFile> = changed
                    .into_iter()
                    .filter(|(k, _)| coqo_symbols::indexed_language(&k.path).is_some())
                    .filter_map(|(key, hunks)| {
                        Some(ChangedFile {
                            text: read(&key)?,
                            key,
                            hunks,
                        })
                    })
                    .collect();
                let centre = change_centre(&changed, limits);
                (changed, centre)
            })
            .await?;
        let changed = Arc::new(changed);
        let index_map = {
            let changed = Arc::clone(&changed);
            self.symbols
                .with_index(&p.workspace, move |listing, read, index| {
                    change_map(&changed, listing, read, index, limits)
                })
        };
        let (built, asked) =
            tokio::join!(index_map, self.ask_servers(&p.workspace, centre, deadline));
        let (map, indexing) = built?;
        let (map, _) = self.merge(&p.workspace, map, &asked, limits).await?;
        tracing::info!(files, files_searched = map.files_searched, "change map");
        Ok(to_wire(map, base, files, indexing, started, asked.sources))
    }

    /// Ask the ready language servers about `centre` until `deadline`, and
    /// say per language how far its server was. Nothing is asked of a
    /// server that isn't Ready, and none is started.
    async fn ask_servers(
        &self,
        workspace: &WorkspaceId,
        centre: Vec<CentreSymbol>,
        deadline: Instant,
    ) -> Asked {
        let Some(lsp) = &self.lsp else {
            return Asked::default();
        };
        // Per language: the best readiness of its symbols' servers.
        let mut languages: Vec<(&'static str, Readiness)> = Vec::new();
        let mut ready: Vec<(CentreSymbol, DocRef)> = Vec::new();
        for c in centre {
            let readiness = match lsp
                .doc(workspace, RootId(c.file.root), &c.file.path, None)
                .await
            {
                Ok(doc) => {
                    let r = lsp.manager().readiness(&workspace.0, &doc.path);
                    if r == Readiness::Ready {
                        ready.push((c.clone(), doc));
                    }
                    r
                }
                Err(_) => Readiness::Off,
            };
            match languages.iter_mut().find(|(l, _)| *l == c.language) {
                Some((_, r)) => *r = (*r).max(readiness),
                None => languages.push((c.language, readiness)),
            }
        }
        let got: Arc<Mutex<Got>> = Arc::default();
        let asking = ready.into_iter().map(|(c, doc)| {
            let got = Arc::clone(&got);
            let lsp = Arc::clone(lsp);
            let workspace = workspace.clone();
            async move {
                got.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .asked
                    .push(c.language);
                ask_one(&lsp, &workspace, &c, &doc, &got).await;
                got.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .finished
                    .push(c.language);
            }
        });
        let all = futures_util::future::join_all(asking);
        // Cancelled at the deadline: what arrived is kept.
        let _ = tokio::time::timeout_at(deadline.into(), all).await;
        let got = std::mem::take(&mut *got.lock().unwrap_or_else(|e| e.into_inner()));
        let answered = |language: &str| got.answers.values().any(|(l, _)| *l == language);
        let sources = languages
            .into_iter()
            .map(|(language, readiness)| {
                let asked = got.asked.iter().filter(|l| **l == language).count();
                let finished = got.finished.iter().filter(|l| **l == language).count();
                LanguageSource {
                    language: language.to_owned(),
                    server: match readiness {
                        Readiness::Ready => ServerReadiness::Ready,
                        Readiness::Loading => ServerReadiness::Loading,
                        Readiness::NotInstalled => ServerReadiness::NotInstalled,
                        Readiness::Off => ServerReadiness::Off,
                        Readiness::NoServer => ServerReadiness::None,
                    },
                    used: if answered(language) {
                        LinksFrom::IndexAndServer
                    } else {
                        LinksFrom::Index
                    },
                    partial: readiness == Readiness::Ready && finished < asked.max(1),
                }
            })
            .collect();
        Asked {
            answers: got.answers.into_values().map(|(_, a)| a).collect(),
            sources,
        }
    }

    /// Merge `asked`'s answers over `map`: the map, and where each of its
    /// nodes went.
    async fn merge(
        &self,
        workspace: &WorkspaceId,
        map: ChangeMap,
        asked: &Asked,
        limits: MapLimits,
    ) -> Result<(ChangeMap, Vec<usize>), ErrorObject> {
        if asked.answers.is_empty() {
            let same = (0..map.nodes.len()).collect();
            return Ok((map, same));
        }
        let answers = asked.answers.clone();
        let (merged, _) = self
            .symbols
            .with_index(workspace, move |_, read, _| {
                merge_server(map, &answers, read, limits)
            })
            .await?;
        Ok(merged)
    }

    /// `symbols/neighbours`: one more layer of a change map.
    pub async fn neighbours(&self, p: NeighboursParams) -> Result<ChangeMapResult, ErrorObject> {
        let started = Instant::now();
        let key = FileKey::new(p.root.0, p.path.trim_start_matches("./"));
        let at = coqo_symbols::Pos::new(p.position.line, p.position.character);
        let direction = match p.direction {
            NeighbourDirection::Callers => Direction::Callers,
            NeighbourDirection::Callees => Direction::Callees,
        };
        let limits = MapLimits {
            deadline: Some(Instant::now() + self.budget),
            ..MapLimits::default()
        };
        let (map, indexing) = self
            .symbols
            .with_index(&p.workspace, move |listing, read, index| {
                let Some(text) = read(&key) else {
                    return ChangeMap::default();
                };
                neighbours(&key, text, at, direction, listing, read, index, limits)
            })
            .await?;
        Ok(to_wire(
            map,
            String::new(),
            0,
            indexing,
            started,
            Vec::new(),
        ))
    }

    /// `symbols/namedMap`: the map of named symbols.
    pub async fn named_map(&self, p: NamedMapParams) -> Result<NamedMapResult, ErrorObject> {
        let started = Instant::now();
        if p.symbols.len() > MAX_NAMED_SYMBOLS {
            return Err(ErrorObject::invalid_params(format!(
                "{} symbols named; at most {MAX_NAMED_SYMBOLS}",
                p.symbols.len()
            )));
        }
        let names: Vec<SymbolName> = p
            .symbols
            .into_iter()
            .map(|n| SymbolName {
                file: FileKey::new(n.root.0, n.path.trim_start_matches("./")),
                name: n.name,
                container: n.container,
                kinds: n.kinds.into_iter().filter_map(syntax_kind).collect(),
                line: n.line,
            })
            .collect();
        let mut files: Vec<&FileKey> = names.iter().map(|n| &n.file).collect();
        files.sort();
        files.dedup();
        let files = u32::try_from(files.len()).unwrap_or(u32::MAX);
        let deadline = Instant::now() + self.budget;
        let limits = MapLimits {
            deadline: Some(deadline),
            ..MapLimits::default()
        };
        let names = Arc::new(names);
        let (centre, _) = {
            let names = Arc::clone(&names);
            self.symbols
                .with_index(&p.workspace, move |listing, read, index| {
                    named_centre(&names, listing, read, index, limits)
                })
                .await?
        };
        let index_map = self
            .symbols
            .with_index(&p.workspace, move |listing, read, index| {
                named_map(&names, listing, read, index, limits)
            });
        let (built, asked) =
            tokio::join!(index_map, self.ask_servers(&p.workspace, centre, deadline));
        let (named, indexing) = built?;
        let (map, moved) = self.merge(&p.workspace, named.map, &asked, limits).await?;
        let names = named
            .names
            .into_iter()
            .map(|n| match n {
                Named::Mapped(ix) => match moved.get(ix) {
                    Some(&to) if to != usize::MAX => Named::Mapped(to),
                    _ => Named::LeftOut,
                },
                n => n,
            })
            .map(named_wire)
            .collect();
        Ok(NamedMapResult {
            map: to_wire(map, String::new(), files, indexing, started, asked.sources),
            names,
        })
    }
}

/// A definition of a file, as the skeleton's checks look it up (ADR 0064
/// §4): from the file's current text, with its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    pub name: String,
    pub container: Vec<String>,
    pub kind: coqo_syntax::SymbolKind,
    /// Its first and last line, 0-based, inclusive.
    pub start_line: u32,
    pub end_line: u32,
    /// Its declaration without the body, whitespace normalised; `None` for
    /// a language without signature rules.
    pub signature: Option<String>,
}

/// A file as the skeleton's checks see it.
#[derive(Debug, Clone, Default)]
pub(crate) struct FileDefinitions {
    /// There is a file (or an open buffer) with text.
    pub exists: bool,
    /// Its language's name (`Kotlin`), if Coqo knows it.
    pub language: Option<&'static str>,
    /// Its language's id (`kotlin`), if Coqo knows it.
    pub language_id: Option<&'static str>,
    /// The symbol index maps its language: its definitions are below.
    pub mapped: bool,
    pub definitions: Vec<Definition>,
    /// Its text, when [`ChangeMaps::lookup`] was asked to keep it.
    pub text: Option<String>,
}

/// What [`ChangeMaps::lookup`] found.
#[derive(Debug, Default)]
pub(crate) struct Lookup {
    pub files: HashMap<FileKey, FileDefinitions>,
    /// Per name asked about, the files that define it.
    pub defined_in: HashMap<String, Vec<FileKey>>,
}

impl ChangeMaps {
    /// Wait up to `timeout` for `workspace`'s symbol index to be built;
    /// whether it is.
    pub(crate) async fn index_ready(&self, workspace: &WorkspaceId, timeout: Duration) -> bool {
        self.symbols.wait_ready(workspace, timeout).await
    }

    /// The definitions of `files` as they are now (an open buffer's text,
    /// else the disk's), and which files define each of `names`.
    pub(crate) async fn lookup(
        &self,
        workspace: &WorkspaceId,
        files: Vec<FileKey>,
        names: Vec<String>,
    ) -> Result<Lookup, ErrorObject> {
        self.lookup_with(workspace, files, names, false).await
    }

    /// The changed hunks between `base` and `head` in `root` (untracked
    /// files too, when `untracked`), as the coverage guard computes them;
    /// `Err` says why not.
    pub(crate) async fn hunks(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
        base: Side,
        head: Side,
        untracked: bool,
    ) -> Result<Vec<coverage::Changed>, String> {
        let hunks = self
            .git
            .with_repo(workspace, root, move |repo| {
                Ok(coverage::scope_hunks(repo, &base, &head, untracked))
            })
            .await;
        match hunks {
            Ok(Ok(h)) => Ok(h),
            Ok(Err(HunksError::TooMany(n))) => Err(format!(
                "{n} files changed; more than {} are not checked",
                coverage::MAX_FILES
            )),
            Ok(Err(HunksError::Git(e))) => {
                Err(format!("the diff could not be computed: {}", e.message))
            }
            Err(e) => Err(format!("git: {}", e.message)),
        }
    }

    /// [`Self::lookup`], keeping each file's text when `keep_text`.
    pub(crate) async fn lookup_with(
        &self,
        workspace: &WorkspaceId,
        files: Vec<FileKey>,
        names: Vec<String>,
        keep_text: bool,
    ) -> Result<Lookup, ErrorObject> {
        let (found, _) = self
            .symbols
            .with_index(workspace, move |_, read, index| {
                let mut out = Lookup::default();
                for key in files {
                    let path: &str = &key.path;
                    let language = coqo_syntax::Language::for_path(path);
                    let text = read(&key);
                    let mut f = FileDefinitions {
                        exists: text.is_some(),
                        language: language.map(|l| l.name()),
                        language_id: language.map(|l| l.id()),
                        mapped: coqo_symbols::indexed_language(path).is_some(),
                        definitions: Vec::new(),
                        text: None,
                    };
                    if keep_text {
                        f.text.clone_from(&text);
                    }
                    if let (Some(text), Some(language), true) = (text, language, f.mapped) {
                        let doc = coqo_syntax::Document::new(language, text);
                        f.definitions = coqo_symbols::signatures(&doc)
                            .into_iter()
                            .filter(|(s, _)| s.kind != coqo_syntax::SymbolKind::Impl)
                            .map(|(s, signature)| Definition {
                                name: s.name,
                                container: s.container,
                                kind: s.kind,
                                start_line: u32::try_from(s.start_line).unwrap_or(u32::MAX),
                                end_line: u32::try_from(s.end_line).unwrap_or(u32::MAX),
                                signature,
                            })
                            .collect();
                    }
                    out.files.insert(key, f);
                }
                for name in names {
                    let mut keys: Vec<FileKey> =
                        coqo_symbols::exact(index.snapshot, index.overlay, &name, 50)
                            .into_iter()
                            .map(|(k, _, _)| k)
                            .collect();
                    keys.sort();
                    keys.dedup();
                    out.defined_in.insert(name, keys);
                }
                out
            })
            .await?;
        Ok(found)
    }
}

/// What the language servers said, and how far each language's server was.
#[derive(Debug, Default)]
struct Asked {
    answers: Vec<ServerAnswer>,
    sources: Vec<LanguageSource>,
}

/// What came back so far, while the servers are asked.
#[derive(Debug, Default)]
struct Got {
    /// Per centre symbol: its language and the answer.
    answers: HashMap<(FileKey, coqo_symbols::Pos), (&'static str, ServerAnswer)>,
    /// The language of each symbol asked about, and of each fully answered.
    asked: Vec<&'static str>,
    finished: Vec<&'static str>,
}

impl Got {
    /// Keep one side of `c`'s answer.
    fn keep(
        &mut self,
        c: &CentreSymbol,
        callers: Option<Vec<ServerSite>>,
        callees: Option<Vec<ServerSite>>,
    ) {
        let a = &mut self
            .answers
            .entry((c.file.clone(), c.start))
            .or_insert_with(|| {
                (
                    c.language,
                    ServerAnswer {
                        file: c.file.clone(),
                        start: c.start,
                        callers: None,
                        callees: None,
                    },
                )
            })
            .1;
        if callers.is_some() {
            a.callers = callers;
        }
        if callees.is_some() {
            a.callees = callees;
        }
    }
}

/// A server's place as a map's site, if it is in the workspace.
fn site(target: &Target, at: lspm::Pos, what: SiteKind, sites: usize) -> Option<ServerSite> {
    let Target::Workspace { root, path } = target else {
        return None;
    };
    Some(ServerSite {
        file: FileKey::new(root.0, path.as_str()),
        line: at.line,
        utf8_col: at.col,
        what,
        sites: u32::try_from(sites.max(1)).unwrap_or(u32::MAX),
    })
}

/// A call hierarchy item as a site: the definition it names, or a file's
/// top-level code.
fn item_site(item: &HierarchyItem, calls: usize) -> Option<ServerSite> {
    let what = match item.kind {
        lspm::SymbolKind::File | lspm::SymbolKind::Module => SiteKind::File,
        _ => SiteKind::Definition,
    };
    site(&item.target, item.selection.start, what, calls)
}

/// Ask a ready server about one symbol at a map's centre, keeping each side
/// in `got` as it arrives: a function's incoming and outgoing calls (not a
/// test's callees), or the references of anything else, or of a function
/// when the server has no call hierarchy.
async fn ask_one(
    lsp: &LspService,
    workspace: &WorkspaceId,
    c: &CentreSymbol,
    doc: &DocRef,
    got: &Mutex<Got>,
) {
    let manager = lsp.manager();
    let keep = |callers, callees| {
        got.lock()
            .unwrap_or_else(|e| e.into_inner())
            .keep(c, callers, callees);
    };
    let at = lspm::Pos::new(c.start.line, c.utf8_col);
    if c.callable() {
        match manager.ready_call_hierarchy(doc, at).await {
            Ok(prep) if !prep.items.is_empty() && prep.problems.is_empty() => {
                // Callers first: the blast radius.
                let mut callers = Some(Vec::new());
                for item in &prep.items {
                    match manager.incoming_calls(&workspace.0, &item.handle).await {
                        Ok(r) => {
                            if let Some(v) = &mut callers {
                                v.extend(
                                    r.calls.iter().filter_map(|call| {
                                        item_site(&call.item, call.ranges.len())
                                    }),
                                );
                            }
                        }
                        Err(_) => callers = None,
                    }
                }
                keep(callers, None);
                if c.test {
                    return;
                }
                let mut callees = Some(Vec::new());
                for item in &prep.items {
                    match manager.outgoing_calls(&workspace.0, &item.handle).await {
                        Ok(r) => {
                            if let Some(v) = &mut callees {
                                v.extend(
                                    r.calls.iter().filter_map(|call| {
                                        item_site(&call.item, call.ranges.len())
                                    }),
                                );
                            }
                        }
                        Err(_) => callees = None,
                    }
                }
                keep(None, callees);
                return;
            }
            // No call hierarchy: the references, for the callers.
            Err(e) if e.code == codes::LSP_UNSUPPORTED => {}
            // It knows no function there, or it failed: no answer.
            _ => return,
        }
    }
    if let Ok(r) = manager.ready_references(doc, at).await
        && r.problems.is_empty()
    {
        let sites = r
            .locations
            .iter()
            .filter_map(|l| site(&l.target, l.range.start, SiteKind::Use, 1))
            .collect();
        keep(Some(sites), None);
    }
}

/// What became of a name, as the protocol carries it.
fn named_wire(n: Named) -> NamedSymbol {
    let candidates = |c: Vec<Candidate>| {
        c.into_iter()
            .map(|c| NameCandidate {
                range: name_range(c.start, &c.name),
                kind: wire_kind(c.kind),
                language: c.language.to_owned(),
                start_line: c.lines.0,
                end_line: c.lines.1,
                name: c.name,
                container: c.container,
            })
            .collect()
    };
    let (status, node, candidates) = match n {
        Named::Mapped(ix) => (NameStatus::Mapped, u32::try_from(ix).ok(), Vec::new()),
        Named::LeftOut => (NameStatus::LeftOut, None, Vec::new()),
        Named::NoFile => (NameStatus::NoFile, None, Vec::new()),
        Named::Unknown(c) => (NameStatus::Unknown, None, candidates(c)),
        Named::Ambiguous(c) => (NameStatus::Ambiguous, None, candidates(c)),
    };
    NamedSymbol {
        status,
        node,
        candidates,
    }
}

/// The range of a name that starts at `start`.
fn name_range(start: coqo_symbols::Pos, name: &str) -> Range {
    let end = coqo_symbols::Pos::new(start.line, start.character + name.chars().count() as u32);
    Range::new(
        Position::new(start.line, start.character),
        Position::new(end.line, end.character),
    )
}

/// A map as the protocol carries it.
fn to_wire(
    map: ChangeMap,
    base: String,
    files: u32,
    indexing: bool,
    started: Instant,
    sources: Vec<LanguageSource>,
) -> ChangeMapResult {
    let nodes = map
        .nodes
        .into_iter()
        .map(|n| ChangeMapNode {
            root: RootId(n.file.root),
            path: n.file.path.to_string(),
            container: n.container,
            kind: wire_kind(n.kind),
            language: n.language.to_owned(),
            range: name_range(n.start, &n.name),
            start_line: n.lines.0,
            end_line: n.lines.1,
            role: match n.role {
                Role::Changed => ChangeRole::Changed,
                Role::Caller => ChangeRole::Caller,
                Role::Callee => ChangeRole::Callee,
            },
            added: n.added,
            removed: n.removed,
            more_callers: n.more_callers,
            test: n.test,
            name: n.name,
        })
        .collect();
    let edges = map
        .edges
        .into_iter()
        .map(|e| ChangeMapEdge {
            from: e.from as u32,
            to: e.to as u32,
            confidence: match e.confidence {
                EdgeConfidence::Certain => sm::EdgeConfidence::Certain,
                EdgeConfidence::Likely => sm::EdgeConfidence::Likely,
            },
            sites: e.sites,
            source: match e.source {
                LinkSource::Index => sm::LinkSource::Index,
                LinkSource::Server => sm::LinkSource::Server,
                LinkSource::Both => sm::LinkSource::Both,
            },
            disputed: e.disputed,
        })
        .collect();
    ChangeMapResult {
        base,
        nodes,
        edges,
        files,
        unmapped_hunks: map.unmapped_hunks,
        more_changed: map.more_changed,
        ambiguous_calls: map.ambiguous_calls,
        truncated: map.truncated,
        indexing,
        unavailable: None,
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        sources,
    }
}

/// Register `symbols/changeMap` and `symbols/neighbours` (daemon token
/// only), and `symbols/namedMap` (also a session in its own workspace, for
/// the agent's `map_symbols`).
pub fn register(router: Router, svc: Arc<ChangeMaps>) -> Router {
    let layers = Arc::clone(&svc);
    let named = Arc::clone(&svc);
    router
        .method_with::<sm::NamedMap, _, _>(Access::workspace(|p| &p.workspace.0), move |_ctx, p| {
            let s = Arc::clone(&named);
            async move { s.named_map(p).await }
        })
        .method_with::<sm::ChangeMap, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&svc);
            async move { s.change_map(p).await }
        })
        .method_with::<sm::Neighbours, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&layers);
            async move { s.neighbours(p).await }
        })
}
