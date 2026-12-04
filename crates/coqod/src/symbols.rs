// SPDX-License-Identifier: Apache-2.0

//! `symbols/*`: the workspace symbol index (PLAN §7.1.1, issues #301 and
//! #205, ADR 0043), from `coqo-symbols`.
//!
//! **Building.** Each open workspace's file index ([`FileIndex`]) gets a
//! symbol index next to it. It starts from what was saved in the
//! workspace's data folder (`symbols.idx`), so a restart is warm, then
//! compares it with the files once the file index is ready: a file whose
//! modification time and size are unchanged is not read again; others are
//! read and parsed on a few background threads ([`BUILD_THREADS`]; on
//! Linux at a lower priority, `BUILD_NICE`, #649), in batches the
//! searches see as they land. After that it follows the file
//! index's updates: each watcher batch re-reads the files it names (and
//! drops the ones gone), a `.gitignore` change or a rescan compares
//! everything again. Only code files are indexed
//! ([`coqo_symbols::INDEXED_LANGUAGES`]), up to
//! [`coqo_symbols::MAX_FILE_BYTES`] each, with the file index's ignore
//! rules (`.gitignore`, nested repositories, caches). The index is saved
//! when it first catches up, at most every [`SAVE_EVERY`] after changes,
//! when its workspace closes and when the daemon shuts down.
//!
//! **Open buffers** are laid over their files at query time: their symbols
//! are extracted from the buffer's current text (cached per revision), so
//! unsaved edits are found and the saved version of those files is not.
//!
//! **Language servers.** [`WorkspaceSymbolProvider`] is the seam for
//! them: a provider answers `workspace/symbol`, and `symbols/search` merges
//! its results (`source: "lsp"`, preferred over the index's entry for the
//! same place). [`LspSymbols`] is the one the daemon registers: the LSP
//! framework's (#47) Ready servers, which run only while their language's
//! ⚡ bolt is on, so with it off nothing is asked; one still starting or
//! loading the project isn't asked either, so the index's answer never
//! waits for it (ADR 0049, #620).
//!
//! **Access:** `symbols/search` and `symbols/referencesAt` also take a
//! session token for its own workspace (the `find_symbol` and
//! `find_references_approx` tools, #205); `symbols/definitionAt` is the
//! daemon token's (the editor's navigation, #451).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use coqo_kernel::BoxFuture;
use coqo_protocol::methods::buffer::BufferId;
use coqo_protocol::methods::editor::{Position, Range};
use coqo_protocol::methods::fs::FsChanges;
use coqo_protocol::methods::symbols::{
    self as sm, DefinitionLocation, DefinitionResult, IdentifierAt, PositionParams,
    ReferenceLocation, ReferencesParams, ReferencesResult, SearchParams, SearchResult, SymbolMatch,
    SymbolSource,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_protocol::{Access, ErrorObject, Router};
use coqo_storage::DataDirs;
use coqo_symbols::nav::{self, Analyzed, RefLimits};
use coqo_symbols::{
    FileKey, FileSymbols, MAX_FILE_BYTES, Pos, SearchQuery, Snapshot, Stamp, SymbolIndex,
    indexed_language, persist,
};
use coqo_syntax::{Document, Language};
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::buffers::BufferService;
use crate::syntax::wire_kind;
use crate::workspace::{FileIndex, IndexUpdate, WorkspaceService};

/// At most this many threads read and parse files for one index. The
/// build is background work: it leaves the rest of the machine to the user.
pub const BUILD_THREADS: usize = 4;
/// How much the build threads lower their priority, on Linux (where a
/// thread has its own nice value): a large build gives way to what the user
/// waits for, such as `git/status` and the tree's listings (#649).
#[cfg(target_os = "linux")]
const BUILD_NICE: i32 = 10;

/// Lower the calling thread's priority by [`BUILD_NICE`]. Only for threads
/// that end with the build: the nice value stays with the thread.
fn lower_build_priority() {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{getpriority_process, setpriority_process};
        let nice = getpriority_process(None).map_or(BUILD_NICE, |n| (n + BUILD_NICE).min(19));
        if let Err(e) = setpriority_process(None, nice) {
            tracing::debug!(error = %e, "cannot lower the symbol index build's priority");
        }
    }
}

/// Files parsed between two merges into the index, so searches see a
/// large build's progress.
const BATCH: usize = 512;
/// A changed index is saved at most this often.
pub const SAVE_EVERY: Duration = Duration::from_secs(30);
/// How long a references search may take.
const REFERENCES_BUDGET: Duration = Duration::from_secs(5);
/// The file name of a saved index in a workspace's data folder.
const INDEX_FILE: &str = "symbols.idx";
/// How long `symbols/search` waits for an index that is still being built
/// (or brought up to date after a restart) before it answers with what
/// there is, and `indexing` (#651). Like `fs/find`'s wait for the file
/// index, so a client that asks again while `indexing` is set is paced by
/// the daemon, not by a timer of its own.
const SEARCH_WAIT: Duration = Duration::from_secs(2);

/// A language server's workspace symbols (the bolt on): the seam for the
/// LSP framework.
pub trait WorkspaceSymbolProvider: Send + Sync + 'static {
    /// The symbols matching `query` in `workspace` from the servers running
    /// for it, at most `limit`; empty when none runs. Each has `source:
    /// "lsp"`; the score is ignored (results are ranked with the index's).
    fn search(
        &self,
        workspace: &WorkspaceId,
        query: &str,
        limit: usize,
    ) -> BoxFuture<'static, Vec<SymbolMatch>>;
}

/// The symbol index of one workspace.
#[derive(Debug)]
struct WorkspaceSymbols {
    roots: Vec<(RootId, PathBuf)>,
    /// What it follows; gone when the workspace closes.
    files: Weak<FileIndex>,
    index: Mutex<SymbolIndex>,
    /// Whether it has caught up with the files once.
    ready: watch::Sender<bool>,
    /// Changed since it was last saved.
    dirty: AtomicBool,
    save_path: Option<PathBuf>,
    task: Mutex<Option<tokio::task::AbortHandle>>,
    /// How many files it has read and parsed, for tests.
    #[cfg(test)]
    parsed: std::sync::atomic::AtomicUsize,
}

impl Drop for WorkspaceSymbols {
    fn drop(&mut self) {
        if let Some(task) = self.task.lock().unwrap_or_else(|e| e.into_inner()).take() {
            task.abort();
        }
    }
}

impl WorkspaceSymbols {
    fn lock(&self) -> MutexGuard<'_, SymbolIndex> {
        self.index.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait until it has caught up with its files once, at most `timeout`.
    /// Whether it has.
    async fn wait_ready(&self, timeout: Duration) -> bool {
        let mut rx = self.ready.subscribe();
        tokio::time::timeout(timeout, rx.wait_for(|r| *r))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    fn root_path(&self, root: u32) -> Option<&Path> {
        self.roots
            .iter()
            .find(|(id, _)| id.0 == root)
            .map(|(_, p)| p.as_path())
    }

    fn saved_roots(&self) -> Vec<(u32, String)> {
        self.roots
            .iter()
            .map(|(id, p)| (id.0, p.to_string_lossy().into_owned()))
            .collect()
    }

    /// Save it if it changed. Blocking.
    fn save(&self) {
        let Some(path) = &self.save_path else { return };
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        // Serialising a large index takes a while: copy the entries out
        // rather than hold the lock.
        let copy = {
            let index = self.lock();
            let mut copy = SymbolIndex::new();
            for (k, e) in index.entries() {
                copy.insert(k.clone(), e.stamp, Arc::clone(&e.symbols));
            }
            copy
        };
        if let Err(e) = persist::save(&copy, &self.saved_roots(), path) {
            self.dirty.store(true, Ordering::Release);
            tracing::warn!(path = %path.display(), error = %e, "cannot save the symbol index");
        }
    }

    /// Put parsed files into the index.
    fn merge(&self, batch: Vec<(FileKey, Stamp, Arc<FileSymbols>)>) {
        if batch.is_empty() {
            return;
        }
        let mut index = self.lock();
        for (k, stamp, symbols) in batch {
            index.insert(k, stamp, symbols);
        }
        self.dirty.store(true, Ordering::Release);
    }

    fn drop_files(&self, keep: impl FnMut(&FileKey) -> bool) {
        if self.lock().retain(keep) > 0 {
            self.dirty.store(true, Ordering::Release);
        }
    }

    /// Read and parse `files` whose stamp changed, on a few threads, merging
    /// as they go. Blocking.
    fn refresh(&self, files: Vec<(FileKey, PathBuf)>) {
        if files.is_empty() {
            return;
        }
        let known: Vec<Option<Stamp>> = {
            let index = self.lock();
            files.iter().map(|(k, _)| index.stamp(k)).collect()
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        let gone = Mutex::new(Vec::new());
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get() / 2)
            .clamp(1, BUILD_THREADS)
            .min(files.len().div_ceil(64));
        let work = || {
            let mut batch = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((key, abs)) = files.get(i) else {
                    break;
                };
                let Some(stamp) = Stamp::read(abs) else {
                    gone.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(key.clone());
                    continue;
                };
                if known[i] == Some(stamp) {
                    continue;
                }
                #[cfg(test)]
                self.parsed.fetch_add(1, Ordering::Relaxed);
                batch.push((key.clone(), stamp, Arc::new(extract(&key.path, abs, stamp))));
                if batch.len() >= BATCH {
                    self.merge(std::mem::take(&mut batch));
                }
            }
            self.merge(batch);
        };
        if threads <= 1 {
            work();
        } else {
            std::thread::scope(|s| {
                for _ in 0..threads {
                    s.spawn(|| {
                        lower_build_priority();
                        work();
                    });
                }
            });
        }
        let gone: HashSet<FileKey> = gone
            .into_inner()
            .unwrap_or_else(|e| e.into_inner())
            .into_iter()
            .collect();
        if !gone.is_empty() {
            self.drop_files(|k| !gone.contains(k));
        }
    }

    /// The indexed files the file index holds, and where they are.
    fn wanted(&self, files: &FileIndex, only_root: Option<RootId>) -> Vec<(FileKey, PathBuf)> {
        let mut out = Vec::new();
        for (root, list) in files.snapshot() {
            if only_root.is_some_and(|r| r != root) {
                continue;
            }
            let Some(base) = self.root_path(root.0) else {
                continue;
            };
            for rel in list.iter() {
                if indexed_language(rel).is_some() {
                    out.push((FileKey::new(root.0, Arc::clone(rel)), join(base, rel)));
                }
            }
        }
        out
    }

    /// Compare the whole index with the files. Blocking.
    fn reconcile(&self, files: &FileIndex) {
        let wanted = self.wanted(files, None);
        let keys: HashSet<&FileKey> = wanted.iter().map(|(k, _)| k).collect();
        self.drop_files(|k| keys.contains(k));
        self.refresh(wanted);
    }

    /// Follow one watcher batch. Blocking.
    fn follow(&self, files: &FileIndex, changes: &FsChanges) {
        if self.root_path(changes.root.0).is_none() {
            return;
        }
        let gitignore = changes
            .paths
            .iter()
            .any(|p| p.rsplit('/').next() == Some(".gitignore"));
        // Many paths at once (a branch switch): compare everything, which
        // skips the unchanged files by their stamps.
        if changes.rescan || gitignore || changes.paths.len() > 64 {
            self.reconcile(files);
            return;
        }
        let root = changes.root.0;
        let wanted = self.wanted(files, Some(changes.root));
        let by_key: HashMap<&FileKey, &PathBuf> = wanted.iter().map(|(k, p)| (k, p)).collect();
        // The changed paths, and every file under a changed folder: in the
        // file index (to read) or in the symbol index (to drop).
        let changed: Vec<&str> = changes.paths.iter().map(String::as_str).collect();
        let under = |k: &FileKey| changed.iter().any(|p| k.is_at_or_under(root, p));
        let mut read: Vec<(FileKey, PathBuf)> = Vec::new();
        for (k, p) in &wanted {
            if under(k) {
                read.push((k.clone(), p.clone()));
            }
        }
        self.drop_files(|k| !under(k) || by_key.contains_key(k));
        self.refresh(read);
    }
}

/// The definitions of the file at `abs` (`rel` names its language). A file
/// too large, unreadable or not UTF-8 has none.
fn extract(rel: &str, abs: &Path, stamp: Stamp) -> FileSymbols {
    let Some(lang) = indexed_language(rel) else {
        return FileSymbols::empty("text");
    };
    if stamp.size > MAX_FILE_BYTES {
        return FileSymbols::empty(lang.id());
    }
    match std::fs::read(abs).map(String::from_utf8) {
        Ok(Ok(text)) => FileSymbols::extract(lang, &text),
        _ => FileSymbols::empty(lang.id()),
    }
}

fn join(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    p.extend(rel.split('/').filter(|c| !c.is_empty()));
    p
}

/// Which text of a file an analysis is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Version {
    /// An open buffer's, at a revision.
    Buffer(BufferId, u64),
    /// The file on disk, at a stamp.
    Disk(Stamp),
}

/// How many analyzed files navigation keeps (#574): the files the user is
/// reading and jumping between.
const ANALYZED_KEPT: usize = 8;

/// Analyzed files: workspace, file, version, analysis; the most recently
/// used last.
type AnalyzedFiles = VecDeque<(WorkspaceId, FileKey, Version, Arc<Analyzed>)>;

/// An open buffer's symbols, at a revision.
#[derive(Debug, Clone)]
struct Overlaid {
    rev: u64,
    key: FileKey,
    symbols: Arc<FileSymbols>,
}

/// The daemon's symbol service. See the module docs.
pub struct SymbolService {
    workspaces: Arc<WorkspaceService>,
    buffers: Arc<BufferService>,
    data: Option<DataDirs>,
    indexes: Mutex<HashMap<WorkspaceId, Arc<WorkspaceSymbols>>>,
    overlays: Mutex<HashMap<BufferId, Overlaid>>,
    analyzed: Mutex<AnalyzedFiles>,
    providers: Mutex<Vec<Arc<dyn WorkspaceSymbolProvider>>>,
    /// While `true`, indexes wait before they compare with the files, so a
    /// test sees one being built. For tests.
    #[cfg(test)]
    held: watch::Sender<bool>,
}

impl std::fmt::Debug for SymbolService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SymbolService")
            .field("indexes", &self.lock().len())
            .finish_non_exhaustive()
    }
}

fn to_pos(p: Pos) -> Position {
    Position::new(p.line, p.character)
}

fn from_pos(p: Position) -> Pos {
    Pos::new(p.line, p.character)
}

fn range(start: Pos, end: Pos) -> Range {
    Range::new(to_pos(start), to_pos(end))
}

fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// A path filter for `pattern`: a glob over the root-relative path; one
/// without `/` matches any path component, and one with no glob
/// characters any path containing it (ignoring case).
type KeepFile = Box<dyn Fn(&FileKey) -> bool + Send + Sync>;

fn path_filter(pattern: &str) -> Result<KeepFile, ErrorObject> {
    let pattern = pattern.trim().trim_start_matches("./");
    if !pattern.contains(['*', '?', '[', '{']) {
        let needle = pattern.to_lowercase();
        return Ok(Box::new(move |k: &FileKey| {
            k.path.to_lowercase().contains(&needle)
        }));
    }
    let glob = globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map_err(|e| ErrorObject::invalid_params(format!("invalid path glob: {e}")))?
        .compile_matcher();
    if pattern.contains('/') {
        Ok(Box::new(move |k: &FileKey| glob.is_match(&*k.path)))
    } else {
        Ok(Box::new(move |k: &FileKey| {
            k.path.split('/').any(|c| glob.is_match(c))
        }))
    }
}

impl SymbolService {
    /// A service over `workspaces` and `buffers`, saving indexes in `data`
    /// (none: in memory only). It follows every file index the workspaces
    /// start, and saves what changed when `shutdown` is cancelled. Must run
    /// inside a Tokio runtime.
    pub fn new(
        workspaces: Arc<WorkspaceService>,
        buffers: Arc<BufferService>,
        data: Option<DataDirs>,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let started = workspaces.indexes_started();
        let svc = Arc::new(Self {
            workspaces,
            buffers,
            data,
            indexes: Mutex::default(),
            overlays: Mutex::default(),
            analyzed: Mutex::default(),
            providers: Mutex::default(),
            #[cfg(test)]
            held: watch::channel(false).0,
        });
        let weak = Arc::downgrade(&svc);
        tokio::spawn(async move {
            let mut started = started;
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => {
                        if let Some(svc) = weak.upgrade() {
                            let all: Vec<_> = svc.lock().values().cloned().collect();
                            let _ = tokio::task::spawn_blocking(move || {
                                for ws in all {
                                    ws.save();
                                }
                            })
                            .await;
                        }
                        return;
                    }
                    next = started.recv() => match next {
                        Ok((id, files)) => match weak.upgrade() {
                            Some(svc) => {
                                svc.follow_index(&id, &files);
                            }
                            None => return,
                        },
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => return,
                    },
                }
            }
        });
        svc
    }

    /// Merge `provider`'s workspace symbols into `symbols/search` (the LSP
    /// framework, when a server runs).
    pub fn add_provider(&self, provider: Arc<dyn WorkspaceSymbolProvider>) {
        self.providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(provider);
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<WorkspaceId, Arc<WorkspaceSymbols>>> {
        self.indexes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The symbol index following `files`, started if needed.
    fn follow_index(
        self: &Arc<Self>,
        id: &WorkspaceId,
        files: &Arc<FileIndex>,
    ) -> Arc<WorkspaceSymbols> {
        let mut indexes = self.lock();
        if let Some(existing) = indexes.get(id)
            && existing
                .files
                .upgrade()
                .is_some_and(|f| Arc::ptr_eq(&f, files))
        {
            return Arc::clone(existing);
        }
        let save_path = self
            .data
            .as_ref()
            .and_then(|d| d.workspace_dir(&id.0).ok())
            .map(|d| d.join(INDEX_FILE));
        let ws = Arc::new(WorkspaceSymbols {
            roots: files.roots(),
            files: Arc::downgrade(files),
            index: Mutex::new(SymbolIndex::new()),
            ready: watch::channel(false).0,
            dirty: AtomicBool::new(false),
            save_path,
            task: Mutex::new(None),
            #[cfg(test)]
            parsed: std::sync::atomic::AtomicUsize::new(0),
        });
        // Subscribe before anything else, so no update is missed.
        let updates = files.updates();
        let task = tokio::spawn(build(
            Arc::clone(&ws),
            updates,
            Arc::downgrade(self),
            id.clone(),
        ));
        *ws.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(task.abort_handle());
        indexes.insert(id.clone(), Arc::clone(&ws));
        ws
    }

    /// The symbol index of an open workspace, started if needed.
    async fn index_of(
        self: &Arc<Self>,
        id: &WorkspaceId,
    ) -> Result<Arc<WorkspaceSymbols>, ErrorObject> {
        let (files, _) = self.workspaces.file_index(id).await?;
        Ok(self.follow_index(id, &files))
    }

    /// The symbols of the workspace's open buffers in indexed languages, at
    /// their current revisions.
    async fn overlay(
        &self,
        id: &WorkspaceId,
        ws: &WorkspaceSymbols,
    ) -> Vec<(FileKey, Arc<FileSymbols>)> {
        let open = self.buffers.open_buffers_in(id);
        let mut out = Vec::new();
        let mut todo = Vec::new();
        {
            let mut cache = self.overlays.lock().unwrap_or_else(|e| e.into_inner());
            let live: HashSet<BufferId> = open.iter().map(|(b, _, _)| *b).collect();
            cache.retain(|b, _| live.contains(b) || self.buffers.rev(*b).is_some());
            for (buffer, real, rev) in open {
                let Some(key) = key_of(ws, &real) else {
                    continue;
                };
                if indexed_language(&key.path).is_none() {
                    continue;
                }
                match cache.get(&buffer) {
                    Some(o) if o.rev == rev && o.key == key => {
                        out.push((key, Arc::clone(&o.symbols)));
                    }
                    // Navigation just analyzed this text: its symbols.
                    _ => match self.cached(id, &key, Version::Buffer(buffer, rev)) {
                        Some(a) => {
                            let symbols = Arc::clone(a.file());
                            out.push((key.clone(), Arc::clone(&symbols)));
                            cache.insert(buffer, Overlaid { rev, key, symbols });
                        }
                        None => todo.push((buffer, key)),
                    },
                }
            }
        }
        if todo.is_empty() {
            return out;
        }
        let buffers = Arc::clone(&self.buffers);
        let parsed = tokio::task::spawn_blocking(move || {
            todo.into_iter()
                .filter_map(|(buffer, key)| {
                    let (rev, text) = buffers.head(buffer).ok()?;
                    let lang = indexed_language(&key.path)?;
                    Some((
                        buffer,
                        Overlaid {
                            rev,
                            key,
                            symbols: Arc::new(FileSymbols::extract(lang, &text)),
                        },
                    ))
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut cache = self.overlays.lock().unwrap_or_else(|e| e.into_inner());
        for (buffer, o) in parsed {
            out.push((o.key.clone(), Arc::clone(&o.symbols)));
            cache.insert(buffer, o);
        }
        out
    }

    /// `symbols/search`.
    pub async fn search(self: &Arc<Self>, p: SearchParams) -> Result<SearchResult, ErrorObject> {
        let limit = p.limit.unwrap_or(sm::DEFAULT_SEARCH_LIMIT);
        if limit > sm::MAX_SEARCH_LIMIT {
            return Err(ErrorObject::invalid_params(format!(
                "limit {limit} is above the maximum of {}",
                sm::MAX_SEARCH_LIMIT
            )));
        }
        let filter = p.path.as_deref().map(path_filter).transpose()?;
        let ws = self.index_of(&p.workspace).await?;
        // While it is built, wait for it a little (#651).
        let ready = *ws.ready.borrow() || ws.wait_ready(SEARCH_WAIT).await;
        let overlay = self.overlay(&p.workspace, &ws).await;
        let (snapshot, files, indexed): (Snapshot, usize, usize) = {
            let mut index = ws.lock();
            (index.snapshot(), index.files(), index.symbols())
        };
        let indexing = !ready;
        let providers: Vec<_> = self
            .providers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let lsp = futures_util::future::join_all(
            providers
                .iter()
                .map(|pr| pr.search(&p.workspace, &p.query, limit as usize)),
        );
        let query = p.query.clone();
        let kinds: Vec<coqo_syntax::SymbolKind> = p
            .kinds
            .iter()
            .flatten()
            .filter_map(|k| syntax_kind(*k))
            .collect();
        let kinds_given = p.kinds.as_ref().is_some_and(|k| !k.is_empty());
        let mut result = tokio::task::spawn_blocking(move || {
            let mut q = SearchQuery::new(&query, limit as usize);
            if kinds_given {
                q = q.kinds(kinds);
                if q.kinds == 0 {
                    // Only kinds the index has none of.
                    return SearchResult::default();
                }
            }
            let keep = filter.as_deref().map(|f| f as coqo_symbols::PathFilter<'_>);
            q.path = keep;
            let out = coqo_symbols::search(&snapshot, &overlay, &q);
            SearchResult {
                total: to_u64(out.total),
                truncated: out.total > out.hits.len(),
                symbols: out
                    .hits
                    .iter()
                    .map(|h| {
                        let s = h.symbol();
                        let (start_line, end_line) = s.lines();
                        SymbolMatch {
                            name: s.name().to_owned(),
                            kind: wire_kind(s.kind()),
                            container: s.container().map(str::to_owned).collect(),
                            root: RootId(h.file.root),
                            path: h.file.path.to_string(),
                            language: s.language().to_owned(),
                            range: range(s.start(), s.end()),
                            start_line,
                            end_line,
                            score: i64::from(h.score),
                            positions: h.positions.clone(),
                            source: if h.unsaved {
                                SymbolSource::Buffer
                            } else {
                                SymbolSource::Index
                            },
                        }
                    })
                    .collect(),
                indexing: false,
                files: 0,
                indexed: 0,
            }
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("symbol search failed: {e}")))?;
        result.indexing = indexing;
        result.files = to_u64(files);
        result.indexed = to_u64(indexed);
        let from_servers: Vec<SymbolMatch> = lsp.await.into_iter().flatten().collect();
        if !from_servers.is_empty() {
            merge_lsp(&mut result, from_servers, &p.query, limit as usize);
        }
        Ok(result)
    }

    /// The file at `p` parsed and analyzed for navigation (its buffer's
    /// text if open), and its key; `None` for a file in no bundled language
    /// (no identifiers to find). The last few analyses are kept per version
    /// of the text (a buffer's revision, a file's stamp), so the next click
    /// in the same file doesn't parse it again (#574).
    async fn analyzed(
        &self,
        p: &PositionParams,
    ) -> Result<Option<(FileKey, Arc<Analyzed>)>, ErrorObject> {
        let resolved = self
            .workspaces
            .resolve_file(p.workspace.clone(), p.root, p.path.clone())
            .await?;
        let key = FileKey::new(p.root.0, p.path.trim_start_matches("./"));
        let buffer = self.buffers.buffer_at(&p.workspace, &resolved.real);
        let real = resolved.real.clone();
        let now = match buffer {
            Some(b) => self.buffers.rev(b).map(|rev| Version::Buffer(b, rev)),
            None => Stamp::read(&real).map(Version::Disk),
        };
        if let Some(v) = now
            && let Some(hit) = self.cached(&p.workspace, &key, v)
        {
            return Ok(Some((key, hit)));
        }
        // The revision and the text taken together, for what is kept.
        let (version, text) = match buffer.map(|b| (b, self.buffers.head(b))) {
            Some((b, Ok((rev, t)))) => (Some(Version::Buffer(b, rev)), Some(t)),
            Some((_, Err(_))) => (None, None),
            None => (now, None),
        };
        let path = p.path.clone();
        let analyzed = tokio::task::spawn_blocking(move || {
            let text = match text {
                Some(t) => t,
                None => std::fs::read_to_string(&real).map_err(|e| {
                    ErrorObject::new(
                        coqo_protocol::methods::codes::IO_ERROR,
                        format!("cannot read {path}: {e}"),
                    )
                })?,
            };
            Ok::<_, ErrorObject>(
                Language::detect(&path, &text)
                    .map(|lang| Arc::new(Analyzed::new(Document::new(lang, text)))),
            )
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("symbols task failed: {e}")))??;
        let Some(analyzed) = analyzed else {
            return Ok(None);
        };
        if let Some(v) = version {
            let mut kept = self.analyzed.lock().unwrap_or_else(|e| e.into_inner());
            kept.retain(|(ws, k, _, _)| !(*ws == p.workspace && *k == key));
            kept.push_back((p.workspace.clone(), key.clone(), v, Arc::clone(&analyzed)));
            while kept.len() > ANALYZED_KEPT {
                kept.pop_front();
            }
        }
        Ok(Some((key, analyzed)))
    }

    /// The kept analysis of `key` at `version`, if any.
    fn cached(&self, ws: &WorkspaceId, key: &FileKey, version: Version) -> Option<Arc<Analyzed>> {
        let mut kept = self.analyzed.lock().unwrap_or_else(|e| e.into_inner());
        let at = kept
            .iter()
            .position(|(w, k, v, _)| w == ws && k == key && *v == version)?;
        // The most recently used last.
        let entry = kept.remove(at)?;
        let hit = Arc::clone(&entry.3);
        kept.push_back(entry);
        Some(hit)
    }

    /// `symbols/definitionAt`.
    pub async fn definition_at(
        self: &Arc<Self>,
        p: PositionParams,
    ) -> Result<DefinitionResult, ErrorObject> {
        let ws = self.index_of(&p.workspace).await?;
        let Some((key, file)) = self.analyzed(&p).await? else {
            return Ok(DefinitionResult {
                identifier: None,
                definitions: Vec::new(),
                approximate: true,
                resolved: false,
                external: false,
                indexing: !*ws.ready.borrow(),
            });
        };
        let overlay = self.overlay(&p.workspace, &ws).await;
        let snapshot = ws.lock().snapshot();
        let indexing = !*ws.ready.borrow();
        let position = p.position;
        tokio::task::spawn_blocking(move || {
            let text = file.doc().text();
            let offset = coqo_symbols::LineStarts::new(text).offset(text, from_pos(position));
            let out = nav::definition_in(&file, &key, offset, &snapshot, &overlay, 20);
            DefinitionResult {
                identifier: out.identifier.map(identifier),
                definitions: out
                    .definitions
                    .into_iter()
                    .map(|d| DefinitionLocation {
                        kind: d.kind.map(wire_kind),
                        root: RootId(d.file.root),
                        path: d.file.path.to_string(),
                        language: d.language.to_owned(),
                        range: range(d.start, d.end),
                        confidence: confidence(d.confidence),
                        name: d.name,
                        container: d.container,
                    })
                    .collect(),
                approximate: true,
                resolved: out.resolved,
                external: out.external,
                indexing,
            }
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("symbols task failed: {e}")))
    }

    /// `symbols/referencesAt`.
    pub async fn references_at(
        self: &Arc<Self>,
        p: ReferencesParams,
    ) -> Result<ReferencesResult, ErrorObject> {
        let limit = p.limit.unwrap_or(sm::DEFAULT_REFERENCES_LIMIT);
        if limit > sm::MAX_REFERENCES_LIMIT {
            return Err(ErrorObject::invalid_params(format!(
                "limit {limit} is above the maximum of {}",
                sm::MAX_REFERENCES_LIMIT
            )));
        }
        let ws = self.index_of(&p.at.workspace).await?;
        let Some((key, file)) = self.analyzed(&p.at).await? else {
            return Ok(ReferencesResult {
                identifier: None,
                references: Vec::new(),
                local: false,
                files_searched: 0,
                truncated: false,
                approximate: true,
                indexing: !*ws.ready.borrow(),
            });
        };
        let listing = ws.lock().listing();
        let overlay = self.overlay(&p.at.workspace, &ws).await;
        let snapshot = ws.lock().snapshot();
        let indexing = !*ws.ready.borrow();
        // Open buffers are read in their current text.
        let mut open: HashMap<FileKey, String> = HashMap::new();
        for (buffer, real, _) in self.buffers.open_buffers_in(&p.at.workspace) {
            if let (Some(k), Some(text)) = (key_of(&ws, &real), self.buffers.text(buffer)) {
                open.insert(k, text);
            }
        }
        let position = p.at.position;
        let ws2 = Arc::clone(&ws);
        tokio::task::spawn_blocking(move || {
            let read = |k: &FileKey| -> Option<String> {
                if let Some(t) = open.get(k) {
                    return Some(t.clone());
                }
                let abs = join(ws2.root_path(k.root)?, &k.path);
                let meta = std::fs::metadata(&abs).ok()?;
                if meta.len() > MAX_FILE_BYTES {
                    return None;
                }
                std::fs::read_to_string(abs).ok()
            };
            let text = file.doc().text();
            let offset = coqo_symbols::LineStarts::new(text).offset(text, from_pos(position));
            let out = nav::references_at(
                file.doc(),
                &key,
                offset,
                &listing,
                &read,
                Some(nav::IndexFiles {
                    snapshot: &snapshot,
                    overlay: &overlay,
                }),
                RefLimits {
                    max_results: limit as usize,
                    deadline: Some(Instant::now() + REFERENCES_BUDGET),
                },
            );
            ReferencesResult {
                identifier: out.identifier.map(identifier),
                references: out
                    .references
                    .into_iter()
                    .map(|r| ReferenceLocation {
                        root: RootId(r.file.root),
                        path: r.file.path.to_string(),
                        range: range(r.start, r.end),
                        preview: r.preview,
                        definition: r.definition,
                        confidence: match r.confidence {
                            nav::RefConfidence::Scoped => sm::ReferenceConfidence::Scoped,
                            nav::RefConfidence::Resolved => sm::ReferenceConfidence::Resolved,
                            nav::RefConfidence::Name => sm::ReferenceConfidence::Name,
                        },
                    })
                    .collect(),
                local: out.local,
                files_searched: to_u64(out.files_searched),
                truncated: out.truncated,
                approximate: true,
                indexing,
            }
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("symbols task failed: {e}")))
    }

    /// The change map of `changed`'s hunks in `workspace` (spike #798):
    /// see [`coqo_symbols::changemap`]. Changed files are read as callers
    /// are: an open buffer's text, else the disk's. Also says whether the
    /// index is still being built.
    pub(crate) async fn change_map(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        changed: Vec<(FileKey, Vec<coqo_symbols::changemap::Hunk>)>,
        limits: coqo_symbols::changemap::MapLimits,
    ) -> Result<(coqo_symbols::changemap::ChangeMap, bool), ErrorObject> {
        let ws = self.index_of(workspace).await?;
        let ready = *ws.ready.borrow() || ws.wait_ready(SEARCH_WAIT).await;
        let listing = ws.lock().listing();
        let overlay = self.overlay(workspace, &ws).await;
        let snapshot = ws.lock().snapshot();
        let mut open: HashMap<FileKey, String> = HashMap::new();
        for (buffer, real, _) in self.buffers.open_buffers_in(workspace) {
            if let (Some(k), Some(text)) = (key_of(&ws, &real), self.buffers.text(buffer)) {
                open.insert(k, text);
            }
        }
        let ws2 = Arc::clone(&ws);
        tokio::task::spawn_blocking(move || {
            let read = |k: &FileKey| -> Option<String> {
                if let Some(t) = open.get(k) {
                    return Some(t.clone());
                }
                let abs = join(ws2.root_path(k.root)?, &k.path);
                let meta = std::fs::metadata(&abs).ok()?;
                if meta.len() > MAX_FILE_BYTES {
                    return None;
                }
                std::fs::read_to_string(abs).ok()
            };
            let files: Vec<coqo_symbols::changemap::ChangedFile> = changed
                .into_iter()
                .filter(|(k, _)| indexed_language(&k.path).is_some())
                .filter_map(|(key, hunks)| {
                    Some(coqo_symbols::changemap::ChangedFile {
                        text: read(&key)?,
                        key,
                        hunks,
                    })
                })
                .collect();
            let map = coqo_symbols::changemap::change_map(
                &files,
                &listing,
                &read,
                nav::IndexFiles {
                    snapshot: &snapshot,
                    overlay: &overlay,
                },
                limits,
            );
            (map, !ready)
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("symbols task failed: {e}")))
    }

    /// Whether `workspace` has a symbol index. For tests.
    #[cfg(test)]
    pub(crate) fn following(&self, workspace: &WorkspaceId) -> bool {
        self.lock().contains_key(workspace)
    }

    /// How many files `workspace`'s index has read and parsed. For tests.
    #[cfg(test)]
    pub(crate) fn parsed(&self, workspace: &WorkspaceId) -> usize {
        self.lock()
            .get(workspace)
            .map_or(0, |w| w.parsed.load(Ordering::Relaxed))
    }

    /// Wait until `workspace`'s index has caught up with its files once, at
    /// most `timeout`. For tests.
    #[cfg(test)]
    pub(crate) async fn wait_ready(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        timeout: Duration,
    ) -> bool {
        let Ok(ws) = self.index_of(workspace).await else {
            return false;
        };
        ws.wait_ready(timeout).await
    }
}

/// `real` (canonical) as a key of the workspace's roots.
fn key_of(ws: &WorkspaceSymbols, real: &Path) -> Option<FileKey> {
    ws.roots.iter().find_map(|(id, root)| {
        let rel = real.strip_prefix(root).ok()?;
        let parts: Vec<_> = rel.iter().map(|c| c.to_string_lossy()).collect();
        Some(FileKey::new(id.0, parts.join("/")))
    })
}

fn identifier(i: nav::Identifier) -> IdentifierAt {
    IdentifierAt {
        range: range(i.start, i.end),
        name: i.name,
        qualifier: i.qualifier,
    }
}

fn confidence(c: nav::Confidence) -> sm::Confidence {
    use nav::Confidence as N;
    use sm::Confidence as W;
    match c {
        N::Declaration => W::Declaration,
        N::Local => W::Local,
        N::Member => W::Member,
        N::SameFile => W::SameFile,
        N::Imported => W::Imported,
        N::SamePackage => W::SamePackage,
        N::NameMatch => W::NameMatch,
    }
}

fn syntax_kind(k: coqo_protocol::methods::syntax::SymbolKind) -> Option<coqo_syntax::SymbolKind> {
    coqo_syntax::SymbolKind::ALL
        .into_iter()
        .find(|s| wire_kind(*s) == k)
}

/// Lay language servers' symbols over the index's: theirs replace the
/// index's entry for the same place, and everything is ranked by the same
/// fuzzy score.
fn merge_lsp(result: &mut SearchResult, servers: Vec<SymbolMatch>, query: &str, limit: usize) {
    let place = |s: &SymbolMatch| (s.root, s.path.clone(), s.range.start.line, s.name.clone());
    let theirs: HashSet<_> = servers.iter().map(place).collect();
    result.symbols.retain(|s| !theirs.contains(&place(s)));
    for mut s in servers {
        let Some(kind) = syntax_kind(s.kind) else {
            continue;
        };
        let Some((score, positions)) = coqo_symbols::rescore(query, &s.name, &s.container, kind)
        else {
            continue;
        };
        s.score = i64::from(score);
        s.positions = positions;
        s.source = SymbolSource::Lsp;
        result.total += 1;
        result.symbols.push(s);
    }
    result
        .symbols
        .sort_by(|a, b| b.score.cmp(&a.score).then(a.name.len().cmp(&b.name.len())));
    result.truncated |= result.symbols.len() > limit;
    result.symbols.truncate(limit);
}

/// Build `ws` and keep it up to date until its file index goes.
async fn build(
    ws: Arc<WorkspaceSymbols>,
    mut updates: broadcast::Receiver<IndexUpdate>,
    service: Weak<SymbolService>,
    id: WorkspaceId,
) {
    // A warm start: what was saved, until the files are compared.
    {
        let ws = Arc::clone(&ws);
        let _ = tokio::task::spawn_blocking(move || {
            let Some(path) = &ws.save_path else { return };
            if let Some(saved) = persist::load(path, &ws.saved_roots()) {
                *ws.lock() = saved;
            }
        })
        .await;
    }
    let mut last_save = Instant::now();
    let mut full = true;
    loop {
        let Some(files) = ws.files.upgrade() else {
            break;
        };
        if full {
            if !files.is_ready() && !files.wait_ready(Duration::from_secs(3600)).await {
                continue;
            }
            #[cfg(test)]
            if let Some(mut held) = service.upgrade().map(|s| s.held.subscribe()) {
                let _ = held.wait_for(|h| !*h).await;
            }
            let (w, f) = (Arc::clone(&ws), Arc::clone(&files));
            if tokio::task::spawn_blocking(move || w.reconcile(&f))
                .await
                .is_err()
            {
                break;
            }
            full = false;
            if !*ws.ready.borrow() {
                // Saved before it says so, so a restart after that is warm.
                let w = Arc::clone(&ws);
                let _ = tokio::task::spawn_blocking(move || w.save()).await;
                last_save = Instant::now();
                ws.ready.send_replace(true);
            }
        }
        drop(files);
        let next = tokio::time::timeout(SAVE_EVERY, updates.recv()).await;
        match next {
            Err(_) => {}
            Ok(Ok(IndexUpdate::Rebuilt)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                full = true;
            }
            Ok(Ok(IndexUpdate::Applied(changes))) => {
                let Some(files) = ws.files.upgrade() else {
                    break;
                };
                let w = Arc::clone(&ws);
                if tokio::task::spawn_blocking(move || w.follow(&files, &changes))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Ok(Err(broadcast::error::RecvError::Closed)) => break,
        }
        if ws.dirty.load(Ordering::Acquire) && last_save.elapsed() >= SAVE_EVERY {
            let w = Arc::clone(&ws);
            let _ = tokio::task::spawn_blocking(move || w.save()).await;
            last_save = Instant::now();
        }
    }
    // The workspace closed: save, and let it go.
    let w = Arc::clone(&ws);
    let _ = tokio::task::spawn_blocking(move || w.save()).await;
    if let Some(svc) = service.upgrade() {
        let mut indexes = svc.lock();
        if indexes.get(&id).is_some_and(|w| Arc::ptr_eq(w, &ws)) {
            indexes.remove(&id);
        }
    }
}

/// How long a search waits for the language servers before answering
/// with the index alone.
pub const LSP_BUDGET: Duration = Duration::from_millis(1500);

/// The language servers' `workspace/symbol`, for `symbols/search`: the
/// servers running in the workspace (none while every bolt is off). Only
/// symbols in the workspace's files are kept (not a library's or a jar's,
/// which the palette cannot open as a file); their UTF-8 columns become
/// characters against the file's text (its buffer's, when open).
pub struct LspSymbols {
    manager: Arc<coqo_lsp_client::LspManager>,
    workspaces: Arc<WorkspaceService>,
    buffers: Arc<BufferService>,
}

impl std::fmt::Debug for LspSymbols {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspSymbols").finish_non_exhaustive()
    }
}

impl LspSymbols {
    /// The provider over `manager`'s servers.
    pub fn new(
        manager: Arc<coqo_lsp_client::LspManager>,
        workspaces: Arc<WorkspaceService>,
        buffers: Arc<BufferService>,
    ) -> Self {
        Self {
            manager,
            workspaces,
            buffers,
        }
    }
}

/// An LSP symbol kind as the index names kinds; `None` for kinds that are
/// not definitions a search lists (strings, numbers, keys, …).
fn from_lsp_kind(k: coqo_protocol::methods::lsp::SymbolKind) -> Option<coqo_syntax::SymbolKind> {
    use coqo_protocol::methods::lsp::SymbolKind as L;
    use coqo_syntax::SymbolKind as S;
    Some(match k {
        L::Module | L::Namespace | L::Package => S::Module,
        L::Class | L::Object => S::Class,
        L::Method => S::Method,
        L::Property | L::Field => S::Field,
        L::Constructor => S::Constructor,
        L::Enum => S::Enum,
        L::Interface => S::Interface,
        L::Function | L::Operator => S::Function,
        L::Variable => S::Variable,
        L::Constant => S::Constant,
        L::EnumMember => S::EnumMember,
        L::Struct => S::Struct,
        L::TypeParameter => S::TypeAlias,
        L::File
        | L::String
        | L::Number
        | L::Boolean
        | L::Array
        | L::Key
        | L::Null
        | L::Event
        | L::Other => return None,
    })
}

/// `col` UTF-8 bytes into `line` of `text`, in characters.
fn chars_at(text: &str, line: u32, col: u32) -> u32 {
    let Some(row) = text.lines().nth(line as usize) else {
        return col;
    };
    let col = (col as usize).min(row.len());
    let mut end = col;
    while !row.is_char_boundary(end) {
        end -= 1;
    }
    u32::try_from(row[..end].chars().count()).unwrap_or(u32::MAX)
}

impl WorkspaceSymbolProvider for LspSymbols {
    fn search(
        &self,
        workspace: &WorkspaceId,
        query: &str,
        limit: usize,
    ) -> BoxFuture<'static, Vec<SymbolMatch>> {
        let (manager, workspaces, buffers) = (
            Arc::clone(&self.manager),
            Arc::clone(&self.workspaces),
            Arc::clone(&self.buffers),
        );
        let (workspace, query) = (workspace.clone(), query.to_owned());
        Box::pin(async move {
            use coqo_protocol::methods::lsp::Target;
            // No Ready server is the common case (bolt off): an error.
            let ask = manager.ready_workspace_symbols(&workspace.0, &query, limit);
            let Ok(Ok(found)) = tokio::time::timeout(LSP_BUDGET, ask).await else {
                return Vec::new();
            };
            let Ok((_, info)) = workspaces.file_index(&workspace).await else {
                return Vec::new();
            };
            let mut out = Vec::new();
            let mut texts: HashMap<(RootId, String), Option<String>> = HashMap::new();
            for s in found.symbols {
                let (Target::Workspace { root, path }, Some(r), Some(kind)) =
                    (&s.target, s.range, from_lsp_kind(s.kind))
                else {
                    continue;
                };
                let text = texts.entry((*root, path.clone())).or_insert_with(|| {
                    let base = info.roots.iter().find(|x| x.id == *root)?;
                    let abs = join(Path::new(&base.path), path);
                    match buffers.buffer_at(&workspace, &abs) {
                        Some(b) => buffers.text(b),
                        None => std::fs::read_to_string(&abs).ok(),
                    }
                });
                let Some(text) = text.as_deref() else {
                    continue;
                };
                let at = |p: coqo_protocol::methods::lsp::Pos| {
                    Position::new(p.line, chars_at(text, p.line, p.col))
                };
                out.push(SymbolMatch {
                    name: s.name.clone(),
                    kind: wire_kind(kind),
                    container: s.container.iter().cloned().collect(),
                    root: *root,
                    path: path.clone(),
                    language: Language::for_path(path).map_or("", |l| l.id()).to_owned(),
                    range: Range::new(at(r.start), at(r.end)),
                    start_line: r.start.line,
                    end_line: r.end.line,
                    score: 0,
                    positions: Vec::new(),
                    source: SymbolSource::Lsp,
                });
            }
            out
        })
    }
}

/// Register `symbols/*` on `router`: search and references for a session
/// in its own workspace, definitions for the daemon token only.
pub fn register(router: Router, svc: Arc<SymbolService>) -> Router {
    let search = Arc::clone(&svc);
    let definition = Arc::clone(&svc);
    router
        .method_with::<sm::Search, _, _>(Access::workspace(|p| &p.workspace.0), move |_ctx, p| {
            let s = Arc::clone(&search);
            async move { s.search(p).await }
        })
        .method_with::<sm::DefinitionAt, _, _>(Access::daemon(), move |_ctx, p| {
            let s = Arc::clone(&definition);
            async move { s.definition_at(p).await }
        })
        .method_with::<sm::ReferencesAt, _, _>(
            Access::workspace(|p| &p.at.workspace.0),
            move |_ctx, p| {
                let s = Arc::clone(&svc);
                async move { s.references_at(p).await }
            },
        )
}

#[cfg(test)]
mod tests;
