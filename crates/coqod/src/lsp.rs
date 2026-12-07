// SPDX-License-Identifier: Apache-2.0

//! `lsp/*`: language servers (PLAN §7.1, ADR 0042, issue #47), run by
//! [`coqo_lsp_client::LspManager`].
//!
//! This module joins the manager to the daemon:
//!
//! - **Buffers → servers.** Every open buffer of a file some server handles
//!   is mirrored: loaded → `didOpen`, its changes → incremental `didChange`,
//!   a save → `didSave`, unloaded → `didClose`, moved → closed and reopened
//!   under the new path. A mirror that misses a change is reset from the
//!   buffer's head.
//! - **Workspaces → servers.** A workspace the servers serve is followed:
//!   its `fs/changes` become `workspace/didChangeWatchedFiles` for the
//!   servers that registered a matching watcher; a root added or removed
//!   reaches the manager; closed or removed, its servers stop and its
//!   mirrors end (they start again if it opens again).
//! - **Servers → files.** Rename, code actions and formatting go through the
//!   buffers' write path ([`BufferService::replace_in_file_as`]): an open
//!   buffer gets one `replace` (or `format`) change, refused if it moved on
//!   since the server computed it; other files are written atomically.
//!   Files outside the workspace are never written.
//! - **What a server needs** before it starts (#687): a managed runtime
//!   (a JDK, Maven) or a check of a project file (a Gradle wrapper), is
//!   provided by the installer ([`LspService::set_provider`]), with the
//!   instance showing what it installs.
//! - **Settings.** `lsp.<server>.command` (user-only: a repository's
//!   settings must not choose a program to run) overrides how a server is
//!   started. A server's own options (`lsp.<server>.<key>`, declared by its
//!   language integration in `coqo_lsp_client::lang`) are read for its
//!   workspace before each start.
//!
//! **Access:** daemon token only. Agents have no language-server tools
//! (ADR 0014); their harness brings its own.

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use coqo_lsp_client::hook::NavRoute;
use coqo_lsp_client::runtimes::Requirement;
use coqo_lsp_client::{
    BoxFuture, Caller, DocRef, EditOrigin, HostEdit, Indent, LspHost, LspManager, ManagerConfig,
    ProvideProgress, ServerDef, registry,
};
use coqo_protocol::daemon::IdlePhase;
use coqo_protocol::methods::buffer::{BufferId, OriginKind};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::fs::ChangesParams;
use coqo_protocol::methods::lsp::{self as lspm, Applied, ApplyFailure};
use coqo_protocol::methods::workspace::{EventsParams, RootId, WorkspaceEvent, WorkspaceId};
use coqo_protocol::{Access, ErrorObject, EventStream, RequestContext, Router};
use futures_util::StreamExt;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use crate::buffers::{BufferLifecycle, BufferService, FileReplace};
use crate::langservers::LangServers;
use crate::settings::SettingsService;
use crate::workspace::WorkspaceService;

/// How the manager reaches the daemon.
#[derive(Debug)]
struct Host {
    buffers: Arc<BufferService>,
    workspaces: Arc<WorkspaceService>,
    settings: Option<Arc<SettingsService>>,
    /// Installs what servers need before they start (#687).
    provider: Mutex<Option<LangServers>>,
}

impl LspHost for Host {
    fn command_override(&self, server: &str) -> Option<String> {
        let value = self
            .settings
            .as_ref()?
            .set_value(None, &registry::setting_key(server))?;
        value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    fn server_options(
        &self,
        workspace: &str,
        def: &coqo_lsp_client::ServerDef,
    ) -> BTreeMap<String, serde_json::Value> {
        let Some(settings) = &self.settings else {
            return BTreeMap::new();
        };
        def.options
            .iter()
            .filter_map(|o| {
                let key = registry::option_key(&def.id, &o.key);
                Some((o.key.clone(), settings.set_value(Some(workspace), &key)?))
            })
            .collect()
    }

    fn provide(
        &self,
        _workspace: &str,
        def: &ServerDef,
        needs: Vec<Requirement>,
        progress: ProvideProgress,
    ) -> BoxFuture<Result<(), String>> {
        let provider = self
            .provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let server = def.id.clone();
        Box::pin(async move {
            match provider {
                Some(p) => p.provide(&server, needs, progress).await,
                None => Ok(()),
            }
        })
    }

    fn apply_edits(&self, workspace: &str, edits: Vec<HostEdit>) -> BoxFuture<Applied> {
        let buffers = Arc::clone(&self.buffers);
        let workspaces = Arc::clone(&self.workspaces);
        let workspace = WorkspaceId(workspace.to_owned());
        Box::pin(async move {
            let roots = workspaces
                .roots(workspace.clone())
                .await
                .unwrap_or_default();
            let mut applied = Applied::default();
            for e in edits {
                let Some(real) = confined(&workspaces, &workspace, &roots, &e.path).await else {
                    applied.failed.push(ApplyFailure {
                        uri: e.uri,
                        message: "outside the workspace (read-only)".into(),
                    });
                    continue;
                };
                let origin = match e.origin {
                    EditOrigin::Format => OriginKind::Format,
                    _ => OriginKind::Replace,
                };
                let bad = Arc::new(Mutex::new(None));
                let bad_in = Arc::clone(&bad);
                let range_edits = e.edits;
                let result = buffers
                    .replace_in_file_as(&workspace, real, origin, e.expected_rev, move |text| {
                        match coqo_lsp_client::range_edits_to_bytes(text, &range_edits) {
                            Ok(edits) => edits,
                            Err(why) => {
                                *bad_in.lock().unwrap_or_else(|e| e.into_inner()) = Some(why);
                                Vec::new()
                            }
                        }
                    })
                    .await;
                let bad = bad.lock().unwrap_or_else(|e| e.into_inner()).take();
                match (result, bad) {
                    (_, Some(message)) => applied.failed.push(ApplyFailure {
                        uri: e.uri,
                        message,
                    }),
                    (Ok(FileReplace::Buffer { .. }), None) => applied.buffers += 1,
                    (Ok(FileReplace::Written { .. }), None) => applied.files += 1,
                    (Ok(FileReplace::Unchanged), None) => {}
                    (Err(err), None) => applied.failed.push(ApplyFailure {
                        uri: e.uri,
                        message: err.message,
                    }),
                }
            }
            applied
        })
    }
}

/// The real file a server's edit of `path` writes, if it is a file inside
/// one of `roots`: checked like a client's path (`fs/read`), so neither a
/// `..` (a URI's `%2F..` decodes to one) nor a symlink out of the root
/// gets a write outside the workspace.
async fn confined(
    workspaces: &Arc<WorkspaceService>,
    workspace: &WorkspaceId,
    roots: &[(RootId, PathBuf)],
    path: &Path,
) -> Option<PathBuf> {
    let (root, rest) = roots
        .iter()
        .find_map(|(id, root)| Some((*id, path.strip_prefix(root).ok()?)))?;
    let mut rel = Vec::new();
    for c in rest.components() {
        match c {
            Component::Normal(name) => rel.push(name.to_str()?),
            _ => return None,
        }
    }
    workspaces
        .resolve_file(workspace.clone(), root, rel.join("/"))
        .await
        .ok()
        .map(|r| r.real)
}

/// A mirrored buffer.
#[derive(Debug)]
struct Tracked {
    workspace: WorkspaceId,
    path: PathBuf,
    /// Which mirror task this is: a task whose entry was removed, or
    /// replaced (the buffer moved), no longer touches the manager.
    generation: u64,
    task: tokio::task::JoinHandle<()>,
}

/// Workspace closings seen at once, for [`LspService::closed_workspaces`].
const CLOSINGS_SEEN: usize = 64;

/// The daemon's language servers.
#[derive(Debug)]
pub struct LspService {
    manager: Arc<LspManager>,
    host: Arc<Host>,
    buffers: Arc<BufferService>,
    workspaces: Arc<WorkspaceService>,
    /// Workspaces the manager knows (roots set, workspace followed).
    known: tokio::sync::Mutex<HashSet<WorkspaceId>>,
    tracked: Mutex<HashMap<BufferId, Tracked>>,
    /// The next [`Tracked::generation`].
    generations: AtomicU64,
    /// Workspaces whose servers were stopped because they closed.
    closed: broadcast::Sender<WorkspaceId>,
    shutdown: CancellationToken,
}

impl LspService {
    /// A service over the daemon's buffers and workspaces. Servers that are
    /// installed by Coqo live under `managed_dir` (#452). Must be called
    /// inside a Tokio runtime; follows the buffers until `shutdown`, then
    /// stops every server.
    pub fn new(
        mut config: ManagerConfig,
        buffers: Arc<BufferService>,
        workspaces: Arc<WorkspaceService>,
        settings: Option<Arc<SettingsService>>,
        managed_dir: Option<PathBuf>,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        if config.managed_dir.is_none() {
            config.managed_dir = managed_dir;
        }
        let host = Arc::new(Host {
            buffers: Arc::clone(&buffers),
            workspaces: Arc::clone(&workspaces),
            settings,
            provider: Mutex::new(None),
        });
        let svc = Arc::new(Self {
            manager: LspManager::new(config, Arc::clone(&host)),
            host,
            buffers,
            workspaces,
            known: tokio::sync::Mutex::default(),
            tracked: Mutex::default(),
            generations: AtomicU64::new(0),
            closed: broadcast::channel(CLOSINGS_SEEN).0,
            shutdown: shutdown.clone(),
        });
        svc.follow_buffers();
        let manager = Arc::clone(&svc.manager);
        tokio::spawn(async move {
            shutdown.cancelled().await;
            manager.shutdown().await;
        });
        svc
    }

    /// Stop every language server whenever the daemon reaches
    /// [`IdlePhase::ServicesStopped`] (no client attached and nothing busy
    /// for a while, PLAN §4.3), until `shutdown`. They stay enabled and
    /// start again on the next request or opened document (#1111).
    pub fn release_when_idle(&self, mut idle: tokio::sync::watch::Receiver<IdlePhase>) {
        let manager = Arc::clone(&self.manager);
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    seen = async { idle.wait_for(|p| *p == IdlePhase::ServicesStopped).await.is_ok() } => {
                        if !seen {
                            return;
                        }
                    }
                }
                manager.release().await;
                // Once per idle stretch: wait for a client before the next.
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    seen = async { idle.wait_for(|p| *p != IdlePhase::ServicesStopped).await.is_ok() } => {
                        if !seen {
                            return;
                        }
                    }
                }
            }
        });
    }

    /// Install what servers need before they start through `provider`
    /// (#687): without one, nothing is installed and a server whose
    /// runtime is missing says so when it starts.
    pub fn set_provider(&self, provider: LangServers) {
        *self.host.provider.lock().unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    /// The manager, for tests and language integrations.
    pub fn manager(&self) -> &Arc<LspManager> {
        &self.manager
    }

    /// Each workspace whose servers stopped because it closed (or was
    /// removed), so what decided to run them can decide again when it
    /// opens.
    pub fn closed_workspaces(&self) -> broadcast::Receiver<WorkspaceId> {
        self.closed.subscribe()
    }

    fn tracked(&self) -> MutexGuard<'_, HashMap<BufferId, Tracked>> {
        self.tracked.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- workspaces --------------------------------------------------------------

    /// Tell the manager about `workspace` (its roots), follow it, and
    /// mirror its open buffers, once (and again after it closed).
    pub(crate) async fn ensure_workspace(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
    ) -> Result<(), ErrorObject> {
        let mut known = self.known.lock().await;
        if known.contains(workspace) {
            return Ok(());
        }
        // Before reading the roots, so a root added in between is not missed.
        let events = self
            .workspaces
            .events(
                EventsParams {
                    workspace: Some(workspace.clone()),
                },
                None,
            )
            .await?;
        let roots = self.workspaces.roots(workspace.clone()).await?;
        self.manager.set_workspace(&workspace.0, roots.clone());
        known.insert(workspace.clone());
        drop(known);
        self.follow_workspace(workspace.clone(), roots, events.events);
        // Buffers whose mirrors ended when it closed are mirrored again.
        for (id, real, _) in self.buffers.open_buffers_in(workspace) {
            self.track(id, workspace.clone(), real);
        }
        Ok(())
    }

    /// Follow `workspace` until it closes: its file changes to the
    /// servers, its roots to the manager.
    fn follow_workspace(
        self: &Arc<Self>,
        workspace: WorkspaceId,
        mut roots: Vec<(RootId, PathBuf)>,
        events: EventStream<WorkspaceEvent>,
    ) {
        let me = Arc::downgrade(self);
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            let Some(svc) = me.upgrade() else { return };
            let feed = svc
                .workspaces
                .fs_changes(
                    ChangesParams {
                        workspace: workspace.clone(),
                    },
                    None,
                )
                .await;
            drop(svc);
            let mut changes = match feed {
                Ok(f) => Some(f.events),
                Err(e) => {
                    tracing::debug!(workspace = %workspace.0, error = %e.message, "language servers cannot follow fs/changes");
                    if e.code == codes::WORKSPACE_CLOSED {
                        if let Some(svc) = me.upgrade() {
                            svc.close_workspace(&workspace).await;
                        }
                        return;
                    }
                    None
                }
            };
            let mut events = Some(events);
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    item = next_of(&mut changes) => {
                        // The watcher stopped: the workspace closed.
                        let Some(item) = item else { break };
                        let Ok(batch) = item else { continue };
                        let Some(svc) = me.upgrade() else { return };
                        let c = batch.event;
                        let Some((_, root)) = roots.iter().find(|(id, _)| *id == c.root) else {
                            continue;
                        };
                        let paths: Vec<PathBuf> = c.paths.iter().map(|p| root.join(p)).collect();
                        let changed = tokio::task::spawn_blocking(move || {
                            paths
                                .into_iter()
                                .map(|p| {
                                    let exists = p.exists();
                                    (p, exists)
                                })
                                .collect::<Vec<_>>()
                        })
                        .await
                        .unwrap_or_default();
                        svc.manager.files_changed(&workspace.0, &changed);
                    }
                    item = next_of(&mut events) => {
                        let Some(svc) = me.upgrade() else { return };
                        match item {
                            Some(Ok(e)) => match e.event {
                                WorkspaceEvent::Changed { workspace: info } => {
                                    roots = info
                                        .roots
                                        .iter()
                                        .map(|r| (r.id, PathBuf::from(&r.path)))
                                        .collect();
                                    svc.manager.set_workspace(&workspace.0, roots.clone());
                                }
                                WorkspaceEvent::Closed { .. } | WorkspaceEvent::Removed { .. } => {
                                    break;
                                }
                                _ => {}
                            },
                            // Some were missed: read the roots again.
                            Some(Err(_)) => {
                                if let Ok(now) = svc.workspaces.roots(workspace.clone()).await {
                                    roots = now;
                                    svc.manager.set_workspace(&workspace.0, roots.clone());
                                }
                            }
                            None => events = None,
                        }
                    }
                }
            }
            if let Some(svc) = me.upgrade() {
                svc.close_workspace(&workspace).await;
            }
        });
    }

    /// `workspace` closed (or was removed): forget it, end its mirrors and
    /// stop its servers. [`Self::ensure_workspace`] starts over if it opens
    /// again.
    async fn close_workspace(&self, workspace: &WorkspaceId) {
        let stopping = {
            let mut known = self.known.lock().await;
            if !known.remove(workspace) {
                return;
            }
            self.tracked().retain(|_, t| {
                let ends = t.workspace == *workspace;
                if ends {
                    t.task.abort();
                }
                !ends
            });
            self.manager.close_workspace(&workspace.0)
        };
        let _ = self.closed.send(workspace.clone());
        stopping.await;
    }

    // ---- buffers -----------------------------------------------------------------

    fn follow_buffers(self: &Arc<Self>) {
        let mut events = self.buffers.lifecycle();
        let me = Arc::downgrade(self);
        let shutdown = self.shutdown.clone();
        for (id, ws, real) in self.buffers.open_buffers() {
            self.track(id, ws, real);
        }
        tokio::spawn(async move {
            loop {
                let ev = tokio::select! {
                    () = shutdown.cancelled() => return,
                    ev = events.recv() => ev,
                };
                let Some(svc) = me.upgrade() else { return };
                match ev {
                    Ok(BufferLifecycle::Loaded {
                        buffer,
                        workspace,
                        real,
                    }) => svc.track(buffer, workspace, real),
                    Ok(BufferLifecycle::Moved {
                        buffer,
                        workspace,
                        from,
                        to,
                    }) => svc.moved(buffer, workspace, &from, to),
                    Ok(BufferLifecycle::Unloaded {
                        buffer, workspace, ..
                    }) => svc.untrack(buffer, &workspace),
                    Err(RecvError::Lagged(n)) => {
                        tracing::debug!(
                            missed = n,
                            "the language servers lagged behind the buffers; resyncing"
                        );
                        svc.resync();
                    }
                    Err(RecvError::Closed) => return,
                }
            }
        });
    }

    /// Bring the mirrors in line with the open buffers (after a lag).
    fn resync(self: &Arc<Self>) {
        let open = self.buffers.open_buffers();
        let ids: HashSet<BufferId> = open.iter().map(|(id, ..)| *id).collect();
        let gone: Vec<(BufferId, WorkspaceId)> = self
            .tracked()
            .iter()
            .filter(|(id, _)| !ids.contains(id))
            .map(|(id, t)| (*id, t.workspace.clone()))
            .collect();
        for (id, ws) in gone {
            self.untrack(id, &ws);
        }
        for (id, ws, real) in open {
            let path = self.tracked().get(&id).map(|t| t.path.clone());
            match path {
                None => self.track(id, ws, real),
                Some(p) if p != real => self.moved(id, ws, &p, real),
                Some(_) => {}
            }
        }
    }

    /// Mirror buffer `id` of `real`, if a server handles the file.
    fn track(self: &Arc<Self>, id: BufferId, workspace: WorkspaceId, real: PathBuf) {
        if self.manager.registry().for_file(&real).is_empty() {
            return;
        }
        let mut tracked = self.tracked();
        if tracked.contains_key(&id) {
            return;
        }
        let generation = self.generations.fetch_add(1, Ordering::Relaxed);
        let me = Arc::downgrade(self);
        let ws = workspace.clone();
        let task = tokio::spawn(async move {
            let Some(svc) = me.upgrade() else { return };
            if let Err(e) = svc.ensure_workspace(&ws).await {
                tracing::debug!(workspace = %ws.0, error = %e.message, "no language servers for a buffer");
                return;
            }
            svc.mirror(id, ws, generation).await;
        });
        tracked.insert(
            id,
            Tracked {
                workspace,
                path: real,
                generation,
                task,
            },
        );
    }

    /// Run `f` on buffer `id`'s path if mirror `generation` is still its
    /// mirror; `false` if it isn't. Under the lock [`Self::untrack`] takes,
    /// so an unload or a move can't fall between the check and `f`: `f`
    /// never opens a document that nothing would close.
    fn as_mirror(&self, id: BufferId, generation: u64, f: impl FnOnce(&Path)) -> bool {
        let tracked = self.tracked();
        match tracked.get(&id) {
            Some(t) if t.generation == generation => {
                f(&t.path);
                true
            }
            _ => false,
        }
    }

    /// Follow buffer `id`'s changes into its mirror (`generation`) until it
    /// is unloaded, moved, or its workspace closes.
    async fn mirror(self: &Arc<Self>, id: BufferId, ws: WorkspaceId, generation: u64) {
        // Subscribe before reading the head, so no change falls between.
        let Ok(mut changes) = self.buffers.follow_changes(id) else {
            return;
        };
        let Ok((mut rev, text)) = self.buffers.head(id) else {
            return;
        };
        let reset = |text: &str, r: u64| {
            self.as_mirror(id, generation, |path| {
                self.manager.reset_doc(&ws.0, path, text, r);
            })
        };
        if !self.as_mirror(id, generation, |path| {
            self.manager.open_doc(&ws.0, path, &text, rev);
        }) {
            return;
        }
        while let Some(item) = changes.next().await {
            let change = match item {
                Ok(c) => c.event,
                Err(_) => {
                    // Lagged: start over from the head.
                    if let Ok((r, text)) = self.buffers.head(id) {
                        if !reset(&text, r) {
                            return;
                        }
                        rev = r;
                    }
                    continue;
                }
            };
            if change.rev <= rev {
                continue;
            }
            let mut ok = false;
            if !self.as_mirror(id, generation, |path| {
                ok = change.rev == rev + 1
                    && self
                        .manager
                        .change_doc(&ws.0, path, &change.edits, change.rev)
                        .is_ok();
            }) {
                return;
            }
            if ok {
                rev = change.rev;
            } else if let Ok((r, text)) = self.buffers.head(id) {
                tracing::debug!(buffer = %id, "a language-server mirror missed a change; resetting it");
                if !reset(&text, r) {
                    return;
                }
                rev = r;
            }
            if change.origin.kind == OriginKind::Save
                && !self.as_mirror(id, generation, |path| self.manager.save_doc(&ws.0, path))
            {
                return;
            }
        }
        // Unloaded.
        self.untrack_mirror(id, &ws, Some(generation));
    }

    fn untrack(&self, id: BufferId, workspace: &WorkspaceId) {
        self.untrack_mirror(id, workspace, None);
    }

    /// Stop mirroring buffer `id` (only if its mirror is `generation`, when
    /// given) and close its document.
    fn untrack_mirror(&self, id: BufferId, workspace: &WorkspaceId, generation: Option<u64>) {
        let mut tracked = self.tracked();
        if generation.is_some_and(|g| tracked.get(&id).is_none_or(|t| t.generation != g)) {
            return;
        }
        let Some(t) = tracked.remove(&id) else {
            return;
        };
        t.task.abort();
        // Under the lock: a mirror of the same path opened after this one
        // is not closed by it.
        self.manager.close_doc(&workspace.0, &t.path);
    }

    /// Close the old path's mirror; mirror the buffer under the new one
    /// (which another server may handle, or none).
    fn moved(
        self: &Arc<Self>,
        id: BufferId,
        workspace: WorkspaceId,
        from: &std::path::Path,
        to: PathBuf,
    ) {
        {
            let mut tracked = self.tracked();
            if let Some(t) = tracked.remove(&id) {
                t.task.abort();
                self.manager.close_doc(&workspace.0, from);
            }
        }
        self.track(id, workspace, to);
    }

    // ---- requests ----------------------------------------------------------------

    /// A route's document: its workspace known, its file resolved.
    pub(crate) async fn doc(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        root: RootId,
        path: &str,
        rev: Option<u64>,
    ) -> Result<DocRef, ErrorObject> {
        self.ensure_workspace(workspace).await?;
        let file = self
            .workspaces
            .resolve_file(workspace.clone(), root, path.to_owned())
            .await?;
        Ok(DocRef {
            workspace: workspace.0.clone(),
            path: file.real,
            rev,
        })
    }
}

/// The next item of `stream`; never, without one.
async fn next_of<S: futures_util::Stream + Unpin>(stream: &mut Option<S>) -> Option<S::Item> {
    match stream {
        Some(s) => s.next().await,
        None => std::future::pending().await,
    }
}

fn caller(ctx: &RequestContext) -> Option<Caller> {
    Some(Caller(ctx.peer.connection()))
}

/// Register every `lsp/*` method and the `lsp/events` topic on `router`.
/// All of them take the daemon token.
#[allow(clippy::too_many_lines)]
pub fn register(router: Router, svc: Arc<LspService>) -> Router {
    macro_rules! at {
        ($router:expr, $method:ty, $call:ident) => {{
            let s = Arc::clone(&svc);
            $router.method_with::<$method, _, _>(Access::daemon(), move |ctx, p| {
                let s = Arc::clone(&s);
                let who = caller(&ctx);
                async move {
                    let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
                    s.manager.$call(who, &doc, p.at).await
                }
            })
        }};
    }
    macro_rules! at_no_caller {
        ($router:expr, $method:ty, $call:ident) => {{
            let s = Arc::clone(&svc);
            $router.method_with::<$method, _, _>(Access::daemon(), move |_ctx, p| {
                let s = Arc::clone(&s);
                async move {
                    let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
                    s.manager.$call(&doc, p.at).await
                }
            })
        }};
    }
    macro_rules! item {
        ($router:expr, $method:ty, $call:ident) => {{
            let s = Arc::clone(&svc);
            $router.method_with::<$method, _, _>(Access::daemon(), move |_ctx, p| {
                let s = Arc::clone(&s);
                async move {
                    s.ensure_workspace(&p.workspace).await?;
                    s.manager.$call(&p.workspace.0, &p.item).await
                }
            })
        }};
    }

    let r = router;
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Servers, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            Ok(lspm::ServersResult {
                servers: s.manager.servers(&p.workspace.0).await,
            })
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Start, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            s.manager.start(&p.workspace.0, &p.server).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Stop, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            s.manager.stop(&p.workspace.0, &p.server).await
        }
    });
    let r = at!(r, lspm::Definition, definition);
    let r = at!(r, lspm::Declaration, declaration);
    let r = at!(r, lspm::TypeDefinition, type_definition);
    let r = at!(r, lspm::Implementation, implementation);
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::References, _, _>(Access::daemon(), move |ctx, p| {
        let s = Arc::clone(&s);
        let who = caller(&ctx);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager
                .references(who, &doc, p.at, p.include_declaration)
                .await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::NavigateOutside, _, _>(Access::daemon(), move |ctx, p| {
        let s = Arc::clone(&s);
        let who = caller(&ctx);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            let route = match p.what {
                lspm::NavWhat::Definition => NavRoute::Definition,
                lspm::NavWhat::Declaration => NavRoute::Declaration,
                lspm::NavWhat::TypeDefinition => NavRoute::TypeDefinition,
                lspm::NavWhat::Implementation => NavRoute::Implementation,
                lspm::NavWhat::References => NavRoute::References {
                    include_declaration: true,
                },
            };
            s.manager
                .nav_outside(who, &p.workspace.0, &p.server, &p.uri, route, p.at)
                .await
        }
    });
    let r = at!(r, lspm::Highlights, highlights);
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::DocumentSymbols, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager.document_symbols(&doc).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::WorkspaceSymbols, _, _>(Access::daemon(), move |ctx, p| {
        let s = Arc::clone(&s);
        let who = caller(&ctx);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            let limit = p.limit.unwrap_or(200).min(2000) as usize;
            s.manager
                .workspace_symbols(who, &p.workspace.0, &p.query, limit)
                .await
        }
    });
    let r = at_no_caller!(r, lspm::PrepareTypeHierarchy, prepare_type_hierarchy);
    let r = item!(r, lspm::Supertypes, supertypes);
    let r = item!(r, lspm::Subtypes, subtypes);
    let r = at_no_caller!(r, lspm::PrepareCallHierarchy, prepare_call_hierarchy);
    let r = item!(r, lspm::IncomingCalls, incoming_calls);
    let r = item!(r, lspm::OutgoingCalls, outgoing_calls);
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::VirtualDocument, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            s.manager
                .virtual_document(&p.workspace.0, &p.server, &p.uri)
                .await
        }
    });
    let r = at!(r, lspm::HoverInfo, hover);
    let r = at!(r, lspm::SignatureHelpInfo, signature_help);
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Completion, _, _>(Access::daemon(), move |ctx, p| {
        let s = Arc::clone(&s);
        let who = caller(&ctx);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager
                .completion(who, &doc, p.at, p.trigger.as_deref())
                .await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::ResolveCompletion, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            s.manager
                .resolve_completion(&p.workspace.0, &p.handle)
                .await
        }
    });
    let r = at_no_caller!(r, lspm::PrepareRename, prepare_rename);
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Rename, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager.rename(&doc, p.at, &p.new_name, p.apply).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::CodeActions, _, _>(Access::daemon(), move |ctx, p| {
        let s = Arc::clone(&s);
        let who = caller(&ctx);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager.code_actions(who, &doc, p.range, &p.only).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::ApplyCodeAction, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move { s.manager.apply_code_action(&p.workspace.0, &p.handle).await }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::InlayHints, _, _>(Access::daemon(), move |ctx, p| {
        let s = Arc::clone(&s);
        let who = caller(&ctx);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager.inlay_hints(who, &doc, p.range).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::SemanticTokens, _, _>(Access::daemon(), move |ctx, p| {
        let s = Arc::clone(&s);
        let who = caller(&ctx);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager.semantic_tokens(who, &doc, p.range).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Format, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            let (tab_size, insert_spaces) = (p.tab_size, p.insert_spaces);
            let indent = if p.file_indent {
                Indent::FileOr {
                    tab_size,
                    insert_spaces,
                }
            } else {
                Indent::Given {
                    tab_size,
                    insert_spaces,
                }
            };
            s.manager.format(&doc, p.range, indent, p.apply).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Diagnostics, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            let doc = s.doc(&p.workspace, p.root, &p.path, p.rev).await?;
            s.manager.diagnostics(&doc).await
        }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<lspm::Problems, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            Ok(s.manager.problems(&p.workspace.0))
        }
    });
    let s = Arc::clone(&svc);
    r.topic_with::<lspm::Events, _, _>(Access::daemon(), move |_ctx, p, since| {
        let s = Arc::clone(&s);
        async move {
            s.ensure_workspace(&p.workspace).await?;
            s.manager.events(&p.workspace.0).subscribe(since)
        }
    })
}
