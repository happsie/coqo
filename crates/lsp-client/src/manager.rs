// SPDX-License-Identifier: Apache-2.0

//! The LSP manager: every language server of every workspace (ADR 0042).
//!
//! - **Instances.** One server process per `(workspace, server, project
//!   root)`, run by the kernel's process supervisor (its own process group,
//!   restarted with exponential backoff after a crash, RSS reported). A
//!   server is *enabled* per workspace with [`LspManager::start`] (the bolt
//!   switched on); its instances start at once for the project roots in
//!   sight, and later for files in other project roots as they are opened.
//! - **Documents.** The manager mirrors every document a server could serve
//!   ([`LspManager::open_doc`] and friends, fed by the daemon's buffers),
//!   with a version counter. Each instance is told about the documents of its
//!   root with `didOpen`, incremental `didChange` (or the whole text, if the
//!   server wants that), `didSave` and `didClose`; after a restart every
//!   document is opened again, so the new process sees the live text,
//!   unsaved edits included. All notifications to a server are queued under
//!   one lock, so a request sent after a change always sees it.
//! - **Requests** are routed by file: to every running instance whose
//!   server serves the file and whose root holds it. List answers are
//!   merged; single answers (formatting, semantic tokens, …) come from the
//!   first server in registry order that can. A server that fails is
//!   reported in the result's `problems`; the others' answers stand.
//! - **Stale requests.** A newer request of the same kind from the same
//!   caller cancels the older one ([`Caller`]); the server gets
//!   `$/cancelRequest`.
//! - **An expired build** (#817): a server whose stderr says its build has
//!   expired ([`ServerDef::expired`]) is not restarted. Its program is
//!   remembered as expired (until the file changes), and the instance looks
//!   for its server again, skipping it: another copy runs, or the instance
//!   is `Missing` for the daemon to install Coqo's own. One the user's
//!   setting names, or Coqo's own install, is `Failed` and says so.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use coqo_kernel::supervisor::{
    ChildEvent, ChildSpec, ChildState, ChildStdio, OutputStream, RestartMode, RestartPolicy,
    Supervisor,
};
use coqo_protocol::methods::buffer::TextEdit;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::lsp::{
    Applied, ApplyFailure, CallsResult, CodeAction, CodeActionsResult, CommandInfo, CommandSource,
    CompletionItem, CompletionResult, DiagnosticsResult, DocumentSymbolsResult, EditResult,
    FileDiagnostics, FileEdits, FormatResult, HierarchyCall, HighlightsResult, Hover, HoverResult,
    InlayHintsResult, InstanceInfo, Location, LspEvent, MessageLevel, NavResult, Pos,
    PrepareHierarchyResult, PrepareRenameResult, ProblemsResult, Progress, RangeEdit,
    SemanticTokensResult, ServerInfo, ServerProblem, ServerState, SignatureHelpResult, Target,
    TextRange, TypeHierarchyResult, VirtualDocumentResult, WorkspaceSymbolsResult,
};
use coqo_protocol::methods::workspace::RootId;
use coqo_protocol::{ErrorObject, SeqLog};
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::convert::{Converter, file_uri, target, uri_path};
use crate::hook::{NavRoute, RequestHook};
use crate::log::ServerLog;
use crate::registry::{
    ConfigContext, Lookup, Registry, Resolution, Said, ServerDef, probe_version, resolve,
};
use crate::rpc::{CallError, Connection};
use crate::server::{BoxFuture, Server, ServerSink, StartError, SyncKind};
use crate::text::{Encoding, Text};

/// Events kept per workspace for `lsp/events` resumes.
const EVENT_LOG: usize = 4096;
/// Completion lists kept for resolves.
const COMPLETION_LISTS: usize = 4;
/// Other handles (hierarchy items, code actions) kept.
const HANDLES: usize = 8192;
/// Fetched virtual documents kept.
const VIRTUAL_DOCS: usize = 64;
/// How long a document opened from disk for a request stays open.
const DISK_DOC_TTL: Duration = Duration::from_secs(60);

/// Manager tuning.
#[derive(Clone, Debug)]
pub struct ManagerConfig {
    /// The servers.
    pub registry: Registry,
    /// Restarts after a crash.
    pub restart: RestartPolicy,
    /// How long one server may take to answer a request.
    pub request_timeout: Duration,
    /// How long a request waits for a starting server.
    pub start_timeout: Duration,
    /// How long a request with a `rev` waits for the mirror to reach it.
    pub sync_wait: Duration,
    /// How long `shutdown` may take before the process is stopped.
    pub shutdown_timeout: Duration,
    /// `<data>/language-servers` (#452).
    pub managed_dir: Option<PathBuf>,
    /// Coqo's data folder, for servers' per-project state outside the
    /// repository (rust-analyzer's target dir); `None` in tests and tools.
    pub data_dir: Option<PathBuf>,
    /// `PATH` to look for commands on (the daemon's when `None`).
    pub path_env: Option<OsString>,
    /// Run servers' probe commands (`rustup which`).
    pub probe: bool,
    /// The user's home folder, where servers' known install places are
    /// looked in (a VS Code extension's folder, #460); `None`: not looked
    /// in (tests and tools).
    pub home: Option<PathBuf>,
    /// An instance with no open buffer in its project root for this long is
    /// shut down (it starts again when one is opened); `None`: never.
    pub idle_after: Option<Duration>,
    /// A starting or loading instance that has said nothing (no message, no
    /// line on stderr) for this long is `stalled`: it may be stuck (#516).
    /// `None`: never.
    pub stall_after: Option<Duration>,
    /// Middleware around the navigation routes, in order
    /// ([`crate::hook`]); [`crate::hook::builtin`] by default.
    pub hooks: Vec<Arc<dyn RequestHook>>,
}

impl Default for ManagerConfig {
    fn default() -> Self {
        Self {
            registry: Registry::builtin(),
            restart: RestartPolicy {
                mode: RestartMode::Always,
                max_restarts: Some(5),
                reset_after: Duration::from_secs(60),
                ..RestartPolicy::default()
            },
            request_timeout: Duration::from_secs(30),
            start_timeout: Duration::from_secs(120),
            sync_wait: Duration::from_millis(250),
            shutdown_timeout: Duration::from_secs(3),
            managed_dir: None,
            data_dir: None,
            path_env: None,
            probe: true,
            home: None,
            idle_after: Some(Duration::from_secs(30 * 60)),
            stall_after: Some(Duration::from_secs(60)),
            hooks: crate::hook::builtin(),
        }
    }
}

/// Why an edit is applied: names the buffer change's origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    /// A rename or code action.
    Refactor,
    /// Formatting.
    Format,
}

/// Edits to one file, for the host to apply.
#[derive(Clone, Debug)]
pub struct HostEdit {
    /// The file (absolute).
    pub path: PathBuf,
    /// The server's URI for it.
    pub uri: String,
    /// The buffer revision the edits are against, if the file is open: the
    /// host must refuse them if the buffer has moved on.
    pub expected_rev: Option<u64>,
    /// The edits (UTF-8 columns), in the coordinates before any of them.
    pub edits: Vec<RangeEdit>,
    /// Why.
    pub origin: EditOrigin,
}

/// Hears how providing an instance's requirements goes
/// ([`LspHost::provide`]).
pub type ProvideProgress = Arc<dyn Fn(Progress) + Send + Sync>;

/// The token of the progress an instance shows while the daemon provides
/// what it needs ([`LspHost::provide`]): a managed runtime installing.
pub const PROVIDE_TOKEN: &str = "coqo/provide";

/// What the manager needs of the daemon.
pub trait LspHost: Send + Sync + 'static {
    /// The user's `lsp.<server>.command`, if set.
    fn command_override(&self, server: &str) -> Option<String>;
    /// `def`'s options ([`ServerDef::options`], `lsp.<server>.<key>`) as set
    /// for `workspace`, by option key; read before each (re)start. None set
    /// by default.
    fn server_options(&self, workspace: &str, def: &ServerDef) -> BTreeMap<String, Value> {
        let _ = (workspace, def);
        BTreeMap::new()
    }
    /// Apply edits through the normal write path: open buffers are edited,
    /// other files written.
    fn apply_edits(&self, workspace: &str, edits: Vec<HostEdit>) -> BoxFuture<Applied>;
    /// Provide what an instance of `def` in `workspace` needs before it
    /// starts ([`ServerDef::prepare`](crate::ServerDef::prepare), #687):
    /// install managed runtimes, check files against their upstream's
    /// checksums. `progress` shows on the instance meanwhile. `Err` says
    /// why it can't start, for people. Provides nothing by default (tools
    /// and tests without an installer).
    fn provide(
        &self,
        workspace: &str,
        def: &ServerDef,
        needs: Vec<crate::runtimes::Requirement>,
        progress: ProvideProgress,
    ) -> BoxFuture<Result<(), String>> {
        let _ = (workspace, def, needs, progress);
        Box::pin(async { Ok(()) })
    }
}

/// Who is asking, for superseding stale requests: a connection id, say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Caller(pub u64);

/// What happened to a file Coqo wrote, for [`LspManager::notify_changed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChange {
    /// New: a server adds it (and a new folder) to what it knows. JDT LS
    /// ignores a `Changed` file it has never seen (#83).
    Created,
    Changed,
    Deleted,
}

/// The indentation [`LspManager::format`] formats with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Indent {
    /// Exactly this.
    Given { tab_size: u32, insert_spaces: bool },
    /// The file's own (`.editorconfig`, else its text), this where it
    /// says nothing (#498).
    FileOr { tab_size: u32, insert_spaces: bool },
}

impl From<(u32, bool)> for Indent {
    fn from((tab_size, insert_spaces): (u32, bool)) -> Self {
        Indent::Given {
            tab_size,
            insert_spaces,
        }
    }
}

/// A document address the host resolved: workspace and absolute path.
#[derive(Clone, Debug)]
pub struct DocRef {
    /// The workspace id.
    pub workspace: String,
    /// The file's canonical absolute path.
    pub path: PathBuf,
    /// The buffer revision the request is about.
    pub rev: Option<u64>,
}

type InstanceKey = (String, String, PathBuf);
/// An edit a server applied while a command ran, and what applying it did.
type Collected = (Vec<FileEdits>, Applied);
type DocKey = (String, PathBuf);

/// Where a mirrored document's text comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// An open buffer.
    Buffer,
    /// Read from disk for a request.
    Disk,
}

#[derive(Debug)]
struct Doc {
    uri: String,
    text: Text,
    version: i32,
    rev: u64,
    source: Source,
    used: Instant,
    open_in: HashSet<InstanceKey>,
}

#[derive(Debug, Default)]
struct Status {
    state: Option<ServerState>,
    message: Option<String>,
    restarts: u32,
    pid: Option<u32>,
    /// Work-done progress running, by token, with the order it began in:
    /// the oldest is the one shown (the project import, not the latest of
    /// a burst of short background tasks).
    progress: BTreeMap<String, (u64, Progress)>,
    /// Numbers progress as it begins.
    progress_seq: u64,
    /// The server's [`ReadySignal`](crate::registry::ReadySignal) arrived
    /// in this session.
    signalled: bool,
    /// What the server says keeps it from working
    /// ([`ServerDef::notice`](crate::registry::ServerDef::notice)).
    notice: Option<String>,
    /// A one-click question for the user
    /// ([`ServerDef::ask`](crate::registry::ServerDef::ask)).
    ask: Option<coqo_protocol::methods::lsp::Ask>,
    /// Its last lines on stderr, for the message when it exits.
    stderr: VecDeque<String>,
    /// What the running process said on stderr when its build has expired
    /// ([`ServerDef::expired`], #817).
    expired: Option<String>,
    /// Starting or loading, it has said nothing for
    /// [`ManagerConfig::stall_after`].
    stalled: bool,
}

/// Stderr lines kept per instance.
const STDERR_TAIL: usize = 8;

impl Status {
    /// Whether the instance is still loading the project. A server with a
    /// ready signal is loading until the signal arrives, and only then: its
    /// work-done progress afterwards is background work (the IntelliJ
    /// family reports thousands of short "Indexing" tasks a minute while it
    /// answers requests normally, #516). Any other server is loading while
    /// its work-done progress runs.
    fn busy(&self, def: &ServerDef) -> bool {
        match def.ready {
            Some(_) => !self.signalled,
            None => !self.progress.is_empty(),
        }
    }

    /// The work in progress, oldest first.
    fn progress_list(&self) -> Vec<Progress> {
        let mut all: Vec<&(u64, Progress)> = self.progress.values().collect();
        all.sort_by_key(|(seq, _)| *seq);
        all.into_iter().map(|(_, p)| p.clone()).collect()
    }
}

#[derive(Clone, Debug)]
enum Phase {
    Waiting,
    Up(Arc<Server>),
    Down(String),
}

#[derive(Debug)]
struct Instance {
    key: InstanceKey,
    def: Arc<ServerDef>,
    status: Mutex<Status>,
    phase: watch::Sender<Phase>,
    stop: CancellationToken,
    /// Edits a command applied (`workspace/applyEdit` while
    /// `workspace/executeCommand` runs).
    collected: Mutex<Option<Vec<Collected>>>,
    /// Since when it has had no open buffer.
    idle_since: Mutex<Option<Instant>>,
    /// Its log (#516), once it runs.
    log: Mutex<Option<Arc<ServerLog>>>,
    /// The supervisor's number of the last process whose exit its stderr
    /// reader has seen: all it wrote has been read by then.
    exited: watch::Sender<Option<u32>>,
}

impl Instance {
    /// Where its log is, if it has a file.
    fn log_path(&self) -> Option<String> {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        Some(log.as_ref()?.path()?.display().to_string())
    }

    fn status(&self) -> MutexGuard<'_, Status> {
        self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn server(&self) -> Option<Arc<Server>> {
        match &*self.phase.borrow() {
            Phase::Up(s) => Some(Arc::clone(s)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandleKind {
    TypeItem,
    CallItem,
    CodeAction,
}

#[derive(Debug)]
struct Handle {
    instance: InstanceKey,
    generation: u64,
    kind: HandleKind,
    raw: Value,
}

#[derive(Debug, Default)]
struct Handles {
    map: HashMap<String, Handle>,
    order: VecDeque<String>,
    next: u64,
    completions: VecDeque<(u64, InstanceKey, u64, String, Vec<Value>)>,
}

#[derive(Debug, Default)]
struct State {
    workspaces: HashMap<String, Vec<(RootId, PathBuf)>>,
    /// Each known workspace's session: numbered when the manager first
    /// learns its roots, forgotten when it closes. A start begun in one
    /// session takes no effect in another (#867).
    sessions: HashMap<String, u64>,
    /// The next session's number.
    next_session: u64,
    enabled: HashSet<(String, String)>,
    instances: HashMap<InstanceKey, Arc<Instance>>,
    docs: HashMap<DocKey, Doc>,
    diagnostics: HashMap<(String, String, String), FileDiagnostics>,
    /// The same, as the server sent them (code actions get them back).
    raw_diagnostics: HashMap<(String, String, String), Vec<Value>>,
    virtual_texts: VecDeque<(String, Text)>,
    supersede: HashMap<(Caller, &'static str, Option<PathBuf>), (u64, CancellationToken)>,
    /// By server and the project folders looked in.
    resolved: HashMap<(String, Vec<PathBuf>), (Option<String>, Resolution)>,
    versions: HashMap<PathBuf, Option<String>>,
    /// [`LspManager::shutdown`] began: nothing starts any more, so a start
    /// racing it can't leave a server running past it.
    closing: bool,
    /// What servers said they lack and Coqo provided, by workspace and
    /// server (#687): each once, so a server that still lacks it says so
    /// instead of restarting again and again.
    remedied: HashSet<(String, String, String)>,
    /// Programs that said their build has expired (#817), as found, with
    /// the modification time of the file they lead to then: one changed
    /// since (an update in place) is tried again.
    expired: Vec<(PathBuf, Option<std::time::SystemTime>)>,
}

/// The modification time of the file `program` leads to.
fn modified(program: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(program).and_then(|m| m.modified()).ok()
}

/// How far a file's language servers are ([`LspManager::readiness`]), the
/// least ready first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Readiness {
    /// No server serves the file's language.
    NoServer,
    /// Its servers are off: not switched on, stopped, failed, or not
    /// running now. The code graph never starts one.
    Off,
    /// Switched on, but its program is not installed.
    NotInstalled,
    /// Starting, or loading the project.
    Loading,
    /// One runs and is Ready.
    Ready,
}

/// Every language server of every workspace.
#[derive(Debug)]
pub struct LspManager {
    config: ManagerConfig,
    host: Arc<dyn LspHostDebug>,
    supervisor: Supervisor,
    state: Mutex<State>,
    handles: Mutex<Handles>,
    events: Mutex<HashMap<String, Arc<SeqLog<LspEvent>>>>,
    synced: Notify,
    seq: AtomicU64,
    /// Numbers every server process this manager starts. Manager-wide, not
    /// per instance: an instance is dropped on stop and idle shutdown, and a
    /// per-instance count would restart at 1 and revive old handles (#477).
    generations: AtomicU64,
    me: Weak<LspManager>,
}

/// [`LspHost`] plus `Debug`, so the manager can derive it.
pub trait LspHostDebug: LspHost + std::fmt::Debug {}
impl<T: LspHost + std::fmt::Debug> LspHostDebug for T {}

/// The project roots `def` starts on in `workspace`, each with its
/// workspace root: those of the open documents it serves, and the
/// workspace roots with one of its root markers. Sorted, without
/// duplicates.
fn candidate_projects(
    st: &State,
    workspace: &str,
    def: &ServerDef,
    roots: &[(RootId, PathBuf)],
) -> Vec<(PathBuf, PathBuf)> {
    let mut projects: Vec<(PathBuf, PathBuf)> = st
        .docs
        .iter()
        .filter(|((w, p), _)| w == workspace && def.language_of(p).is_some())
        .filter_map(|((_, p), _)| {
            let top = roots.iter().map(|(_, r)| r).find(|r| p.starts_with(r))?;
            Some((def.project_root(p, top), top.clone()))
        })
        .collect();
    for (_, r) in roots {
        if def.root_markers.iter().any(|m| r.join(m).exists()) {
            projects.push((r.clone(), r.clone()));
        }
    }
    projects.sort();
    projects.dedup();
    projects
}

fn err(code: i64, message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(code, message)
}

fn call_problem(server: &str, e: &CallError) -> ServerProblem {
    ServerProblem {
        server: server.to_owned(),
        message: e.to_string(),
    }
}

/// A request's outcome per server.
type PerServer<T> = Vec<(Arc<Server>, Result<T, String>)>;

impl LspManager {
    /// A manager with `config`, applying edits through `host`. Needs a Tokio
    /// runtime.
    pub fn new<H: LspHost + std::fmt::Debug>(config: ManagerConfig, host: Arc<H>) -> Arc<Self> {
        let idle = config.idle_after;
        let mgr = Arc::new_cyclic(|me| Self {
            config,
            host,
            supervisor: Supervisor::new(),
            state: Mutex::default(),
            handles: Mutex::default(),
            events: Mutex::default(),
            synced: Notify::new(),
            seq: AtomicU64::new(1),
            generations: AtomicU64::new(0),
            me: me.clone(),
        });
        if let Some(after) = idle {
            let me = Arc::downgrade(&mgr);
            let tick = (after / 4).clamp(Duration::from_millis(10), Duration::from_secs(30));
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(tick).await;
                    let Some(mgr) = me.upgrade() else { return };
                    mgr.reap_idle(after, Instant::now()).await;
                }
            });
        }
        mgr
    }

    /// One idle sweep as of `now`, with the configured `idle_after`. The
    /// background timer calls it with the real clock; tests call it with a
    /// clock they move themselves, so they never wait. Does nothing when
    /// idle shutdown is off.
    pub async fn reap_idle_at(&self, now: Instant) {
        if let Some(after) = self.config.idle_after {
            self.reap_idle(after, now).await;
        }
    }

    /// Shut down the instances that have had no open buffer for `after`.
    async fn reap_idle(&self, after: Duration, now: Instant) {
        let idle: Vec<Arc<Instance>> = {
            let mut st = self.state();
            let mut idle = Vec::new();
            for (key, inst) in &st.instances {
                let (w, _, root) = key;
                let used = st.docs.iter().any(|((dw, path), d)| {
                    d.source == Source::Buffer
                        && dw == w
                        && path.starts_with(root)
                        && inst.def.language_of(path).is_some()
                });
                let mut since = inst.idle_since.lock().unwrap_or_else(|e| e.into_inner());
                match (used, *since) {
                    (true, _) => *since = None,
                    (false, None) => *since = Some(now),
                    (false, Some(t)) if now.duration_since(t) >= after => {
                        idle.push(Arc::clone(inst))
                    }
                    (false, Some(_)) => {}
                }
            }
            for inst in &idle {
                st.instances.remove(&inst.key);
                for doc in st.docs.values_mut() {
                    doc.open_in.remove(&inst.key);
                }
            }
            idle
        };
        for inst in idle {
            tracing::info!(server = %inst.def.id, root = %inst.key.2.display(), "shutting down an idle language server");
            inst.status().message = Some("idle".into());
            inst.stop.cancel();
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn handles(&self) -> MutexGuard<'_, Handles> {
        self.handles.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The registry.
    pub fn registry(&self) -> &Registry {
        &self.config.registry
    }

    /// The event log of `workspace` (`lsp/events`).
    pub fn events(&self, workspace: &str) -> Arc<SeqLog<LspEvent>> {
        let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            events
                .entry(workspace.to_owned())
                .or_insert_with(|| Arc::new(SeqLog::new(EVENT_LOG))),
        )
    }

    fn emit(&self, workspace: &str, event: LspEvent) {
        self.events(workspace).publish(event);
    }

    // ---- workspaces ------------------------------------------------------------

    /// Tell the manager a workspace's roots (canonical folders), again
    /// when they change (#867):
    ///
    /// - a document already open in a root just added is opened in its
    ///   servers now;
    /// - the instances of a project under no root any more stop now, not at
    ///   the idle sweep;
    /// - the servers running in the others that take
    ///   `workspace/didChangeWorkspaceFolders` are told.
    pub fn set_workspace(&self, workspace: &str, roots: Vec<(RootId, PathBuf)>) {
        let inside = |roots: &[(RootId, PathBuf)], path: &Path| {
            roots.iter().any(|(_, r)| path.starts_with(r))
        };
        let (newly_inside, outside): (Vec<DocKey>, Vec<Arc<Instance>>) = {
            let mut guard = self.state();
            let st = &mut *guard;
            let before = st
                .workspaces
                .insert(workspace.to_owned(), roots.clone())
                .unwrap_or_default();
            if !st.sessions.contains_key(workspace) {
                st.next_session += 1;
                st.sessions.insert(workspace.to_owned(), st.next_session);
            }
            let outside: Vec<InstanceKey> = st
                .instances
                .keys()
                .filter(|(w, _, root)| w == workspace && !inside(&roots, root))
                .cloned()
                .collect();
            let outside: Vec<Arc<Instance>> = outside
                .iter()
                .filter_map(|k| st.instances.remove(k))
                .collect();
            for inst in &outside {
                for doc in st.docs.values_mut() {
                    doc.open_in.remove(&inst.key);
                }
            }
            // Under the lock an instance comes up in: one starting now
            // learns them as it does (`run`).
            let folders: Vec<PathBuf> = roots.iter().map(|(_, p)| p.clone()).collect();
            for inst in st.instances.values().filter(|i| i.key.0 == workspace) {
                if let Some(server) = inst.server() {
                    server.set_folders(&folders);
                }
            }
            let newly_inside = st
                .docs
                .keys()
                .filter(|(w, p)| w == workspace && !inside(&before, p) && inside(&roots, p))
                .cloned()
                .collect();
            (newly_inside, outside)
        };
        for inst in outside {
            tracing::info!(server = %inst.def.id, root = %inst.key.2.display(), "stopping a language server: its workspace root was removed");
            inst.stop.cancel();
        }
        for key in &newly_inside {
            self.attach(key);
        }
    }

    /// `workspace`'s session, while the manager knows it: a number that
    /// changes when it closes and opens again.
    pub fn session(&self, workspace: &str) -> Option<u64> {
        self.state().sessions.get(workspace).copied()
    }

    fn roots(&self, workspace: &str) -> Vec<(RootId, PathBuf)> {
        self.state()
            .workspaces
            .get(workspace)
            .cloned()
            .unwrap_or_default()
    }

    /// The workspace root holding `path`.
    fn top_of(&self, workspace: &str, path: &Path) -> Option<PathBuf> {
        self.roots(workspace)
            .into_iter()
            .map(|(_, p)| p)
            .filter(|r| path.starts_with(r))
            .max_by_key(|r| r.components().count())
    }

    /// Stop every server of `workspace` and forget it (the workspace
    /// closed). It is forgotten at once, when this is called: a
    /// [`set_workspace`](Self::set_workspace) after it (the workspace
    /// opened again) starts afresh, and nothing the returned future still
    /// stops is the new one's. The future resolves once the servers are
    /// down.
    pub fn close_workspace(&self, workspace: &str) -> impl Future<Output = ()> + Send + 'static {
        let instances: Vec<Arc<Instance>> = {
            let mut st = self.state();
            st.workspaces.remove(workspace);
            st.sessions.remove(workspace);
            st.enabled.retain(|(w, _)| w != workspace);
            st.docs.retain(|(w, _), _| w != workspace);
            let keys: Vec<InstanceKey> = st
                .instances
                .keys()
                .filter(|(w, _, _)| w == workspace)
                .cloned()
                .collect();
            keys.iter().filter_map(|k| st.instances.remove(k)).collect()
        };
        for inst in &instances {
            inst.stop.cancel();
        }
        let wait = self.config.shutdown_timeout * 3;
        async move {
            for inst in instances {
                let mut phase = inst.phase.subscribe();
                let _ = tokio::time::timeout(wait, phase.wait_for(|p| matches!(p, Phase::Down(_))))
                    .await;
            }
        }
    }

    // ---- lifecycle ---------------------------------------------------------------

    /// The folders a server for `root` in `workspace` looks in for the
    /// project's own copy (#487): `root` and those above it, up to its
    /// workspace root; without a `root`, the workspace's roots.
    pub fn project_folders(&self, workspace: &str, root: Option<&Path>) -> Vec<PathBuf> {
        match root {
            Some(root) => {
                let top = self.top_of(workspace, root);
                root.ancestors()
                    .take_while(|a| top.as_deref().is_some_and(|t| a.starts_with(t)))
                    .map(Path::to_path_buf)
                    .collect()
            }
            None => self.roots(workspace).into_iter().map(|(_, p)| p).collect(),
        }
    }

    /// How `def`'s command resolves now for a server looking in `project`
    /// ([`Self::project_folders`]). Cached until the override changes, or
    /// a project copy appears.
    async fn resolution(&self, def: &Arc<ServerDef>, project: Vec<PathBuf>) -> Resolution {
        let user = self.host.command_override(&def.id);
        let project = if def.project_bins.is_empty() {
            Vec::new()
        } else {
            project
        };
        let key = (def.id.clone(), project.clone());
        let cached = self.state().resolved.get(&key).cloned();
        if let Some((cached_user, r)) = cached
            && cached_user == user
            && !r.is_missing()
        {
            // `npm install` may have brought the project's own since.
            let (d, folders) = (Arc::clone(def), project.clone());
            let appeared = r.source != Some(CommandSource::Project)
                && r.source != Some(CommandSource::User)
                && !project.is_empty()
                && tokio::task::spawn_blocking(move || {
                    crate::registry::project_bin(&d, &folders).is_some()
                })
                .await
                .unwrap_or(false);
            if !appeared {
                return r;
            }
        }
        let lookup = Lookup {
            user: user.clone(),
            path: self.config.path_env.clone(),
            managed: self.config.managed_dir.clone(),
            probe: self.config.probe,
            home: self.config.home.clone(),
            project,
            expired: self.expired_programs(),
        };
        let d = Arc::clone(def);
        let r = tokio::task::spawn_blocking(move || resolve(&d, &lookup))
            .await
            .unwrap_or_default();
        self.state().resolved.insert(key, (user, r.clone()));
        r
    }

    /// `lsp/start`: enable `server` in `workspace` and start its instances.
    /// A workspace that closes meanwhile (even to open again) is left as
    /// the close left it.
    pub async fn start(&self, workspace: &str, server: &str) -> Result<ServerInfo, ErrorObject> {
        let def = self.registry().get(server).cloned().ok_or_else(|| {
            err(
                codes::LSP_NO_SERVER,
                format!("no language server `{server}`"),
            )
        })?;
        let unknown = || {
            err(
                codes::UNKNOWN_WORKSPACE,
                format!("workspace {workspace} is not open"),
            )
        };
        let session = self.session(workspace).ok_or_else(unknown)?;
        let folders = self.project_folders(workspace, None);
        let resolution = self.resolution(&def, folders).await;
        if resolution.is_missing() {
            let mut e = err(
                codes::LSP_SERVER_MISSING,
                format!(
                    "{} is not installed: tried {}",
                    def.name,
                    resolution.tried.join(", ")
                ),
            );
            e.data = Some(json!({"server": def.id, "tried": resolution.tried}));
            return Err(e);
        }
        let projects: Vec<(PathBuf, PathBuf)> = {
            let mut st = self.state();
            // Under the lock `close_workspace` forgets it in (#867).
            if st.sessions.get(workspace) != Some(&session) {
                return Err(unknown());
            }
            let roots = st.workspaces.get(workspace).cloned().unwrap_or_default();
            if roots.is_empty() {
                return Err(err(
                    codes::UNKNOWN_WORKSPACE,
                    format!("workspace {workspace} has no roots"),
                ));
            }
            // Checked under the same lock `shutdown` takes its list in.
            if st.closing {
                return Err(err(
                    codes::LSP_NOT_RUNNING,
                    format!(
                        "not starting {}: the language servers are shutting down",
                        def.name
                    ),
                ));
            }
            st.enabled.insert((workspace.to_owned(), def.id.clone()));
            // Instances that are down (missing, failed) start afresh.
            st.instances.retain(|k, i| {
                !(k.0 == workspace && k.1 == def.id && matches!(&*i.phase.borrow(), Phase::Down(_)))
            });
            let mut projects = candidate_projects(&st, workspace, &def, &roots);
            // A conditional addition has no project of its own: it runs
            // only where its markers are (ADR 0049).
            if projects.is_empty() && def.only_with.is_empty() {
                projects.push((roots[0].1.clone(), roots[0].1.clone()));
            }
            projects
        };
        for (p, top) in projects {
            if def.runs_at(&p, &top) {
                let _ = self.ensure_instance(workspace, &def, p);
            }
        }
        Ok(self.server_info(workspace, &def).await)
    }

    /// Whether `server` runs in some project of `workspace` it would start
    /// on: always, unless it is a conditional addition
    /// ([`ServerDef::only_with`]); then when a workspace root, or the
    /// project of an open document it serves, has one of its markers.
    /// Blocking (it may read files).
    pub fn runs_in(&self, workspace: &str, server: &str) -> bool {
        let Some(def) = self.registry().get(server).cloned() else {
            return false;
        };
        if def.only_with.is_empty() {
            return true;
        }
        let roots = self.roots(workspace);
        let mut projects = candidate_projects(&self.state(), workspace, &def, &roots);
        projects.extend(roots.iter().map(|(_, r)| (r.clone(), r.clone())));
        projects.iter().any(|(p, top)| def.runs_at(p, top))
    }

    /// `lsp/stop`: disable `server` in `workspace`, shutting its instances
    /// down cleanly.
    pub async fn stop(&self, workspace: &str, server: &str) -> Result<ServerInfo, ErrorObject> {
        let def = self.registry().get(server).cloned().ok_or_else(|| {
            err(
                codes::LSP_NO_SERVER,
                format!("no language server `{server}`"),
            )
        })?;
        let instances: Vec<Arc<Instance>> = {
            let mut st = self.state();
            st.enabled.remove(&(workspace.to_owned(), def.id.clone()));
            let keys: Vec<InstanceKey> = st
                .instances
                .keys()
                .filter(|(w, s, _)| w == workspace && *s == def.id)
                .cloned()
                .collect();
            keys.iter().filter_map(|k| st.instances.remove(k)).collect()
        };
        for inst in &instances {
            inst.stop.cancel();
        }
        for inst in &instances {
            let mut phase = inst.phase.subscribe();
            let _ = tokio::time::timeout(
                self.config.shutdown_timeout * 3,
                phase.wait_for(|p| matches!(p, Phase::Down(_))),
            )
            .await;
        }
        {
            let mut st = self.state();
            for inst in &instances {
                for doc in st.docs.values_mut() {
                    doc.open_in.remove(&inst.key);
                }
            }
        }
        Ok(self.server_info(workspace, &def).await)
    }

    /// Stop every running server, all at once, and wait until they are
    /// down (each one's whole process group, #1111). They stay enabled: the
    /// next request or opened document starts them again, and their open
    /// documents are opened in them again. The daemon calls it when nothing
    /// has been attached for a while (`IdlePhase::ServicesStopped`), so a
    /// JVM server doesn't run on for nobody.
    pub async fn release(&self) {
        let instances: Vec<Arc<Instance>> = {
            let mut st = self.state();
            let all: Vec<Arc<Instance>> = st.instances.drain().map(|(_, i)| i).collect();
            for doc in st.docs.values_mut() {
                doc.open_in.clear();
            }
            all
        };
        for inst in &instances {
            inst.status().message = Some("idle".into());
        }
        if !instances.is_empty() {
            tracing::info!(
                servers = instances.len(),
                "stopping language servers: nothing is attached"
            );
        }
        self.stop_all(instances).await;
    }

    /// Cancel `instances` together, then wait for each to be down.
    async fn stop_all(&self, instances: Vec<Arc<Instance>>) {
        for inst in &instances {
            inst.stop.cancel();
        }
        let wait = self.config.shutdown_timeout * 3;
        futures_util::future::join_all(instances.iter().map(|inst| async move {
            let mut phase = inst.phase.subscribe();
            let _ =
                tokio::time::timeout(wait, phase.wait_for(|p| matches!(p, Phase::Down(_)))).await;
        }))
        .await;
    }

    /// Stop everything (the daemon is exiting): every server at once, so
    /// the daemon's exit doesn't wait for one after another.
    pub async fn shutdown(&self) {
        let instances: Vec<Arc<Instance>> = {
            let mut st = self.state();
            st.closing = true;
            st.enabled.clear();
            for doc in st.docs.values_mut() {
                doc.open_in.clear();
            }
            st.instances.drain().map(|(_, i)| i).collect()
        };
        self.stop_all(instances).await;
        self.supervisor.shutdown().await;
    }

    /// Forget how `server`'s command resolved: a managed install was added,
    /// updated, rolled back or removed (#452). The next start looks again.
    pub fn forget_resolution(&self, server: &str) {
        self.state().resolved.retain(|(s, _), _| s != server);
    }

    /// The programs that said their build has expired (#817), as found:
    /// [`resolve`] skips them ([`Lookup::expired`]). One whose file changed
    /// since (updated in place) is forgotten, and tried again. Blocking
    /// (it stats the files), briefly.
    pub fn expired_programs(&self) -> Vec<PathBuf> {
        let mut st = self.state();
        st.expired.retain(|(p, at)| modified(p) == *at);
        st.expired.iter().map(|(p, _)| p.clone()).collect()
    }

    /// `program` said its build has expired: skip it from now on, and look
    /// for every server again.
    pub fn mark_expired(&self, program: &Path) {
        let mut st = self.state();
        if !st.expired.iter().any(|(p, _)| p == program) {
            st.expired.push((program.to_path_buf(), modified(program)));
        }
        st.resolved.clear();
    }

    /// The workspaces `server` is enabled in.
    pub fn enabled_in(&self, server: &str) -> Vec<String> {
        self.state()
            .enabled
            .iter()
            .filter(|(_, s)| s == server)
            .map(|(w, _)| w.clone())
            .collect()
    }

    /// Whether `server` is enabled in `workspace`.
    pub fn is_enabled(&self, workspace: &str, server: &str) -> bool {
        self.state()
            .enabled
            .contains(&(workspace.to_owned(), server.to_owned()))
    }

    /// Whether `def` may have an instance on project `root` (in workspace
    /// root `top`): it has one, or it runs there ([`ServerDef::runs_at`]).
    /// Blocking for a conditional addition without one (it may read files).
    fn may_run(&self, workspace: &str, def: &ServerDef, root: &Path, top: &Path) -> bool {
        if def.only_with.is_empty() {
            return true;
        }
        let key: InstanceKey = (workspace.to_owned(), def.id.clone(), root.to_path_buf());
        self.state().instances.contains_key(&key) || def.runs_at(root, top)
    }

    /// `def`'s instance on project `root`, started if there is none. `None`
    /// if `def` is not enabled in `workspace` (any more: stopped, or the
    /// workspace closed), checked under the lock those take, so nothing
    /// runs that nothing would stop (#867).
    fn ensure_instance(
        &self,
        workspace: &str,
        def: &Arc<ServerDef>,
        root: PathBuf,
    ) -> Option<Arc<Instance>> {
        let key: InstanceKey = (workspace.to_owned(), def.id.clone(), root);
        let mut st = self.state();
        if let Some(i) = st.instances.get(&key) {
            return Some(Arc::clone(i));
        }
        if !st.enabled.contains(&(key.0.clone(), key.1.clone())) {
            return None;
        }
        let (phase, _) = watch::channel(Phase::Waiting);
        let inst = Arc::new(Instance {
            key: key.clone(),
            def: Arc::clone(def),
            status: Mutex::default(),
            phase,
            stop: CancellationToken::new(),
            collected: Mutex::default(),
            idle_since: Mutex::default(),
            log: Mutex::default(),
            exited: watch::Sender::new(None),
        });
        st.instances.insert(key, Arc::clone(&inst));
        drop(st);
        if let Some(me) = self.me.upgrade() {
            tokio::spawn(drive(me, Arc::clone(&inst)));
        }
        Some(inst)
    }

    fn set_state(&self, inst: &Instance, state: ServerState, message: Option<String>) {
        let restarts = {
            let mut s = inst.status();
            if s.state == Some(state) && message.is_none() {
                return;
            }
            s.state = Some(state);
            if message.is_some() {
                s.message.clone_from(&message);
            }
            s.restarts
        };
        self.emit(
            &inst.key.0,
            LspEvent::State {
                server: inst.def.id.clone(),
                root: inst.key.2.display().to_string(),
                state,
                message,
                restarts,
            },
        );
    }

    /// `lsp/servers`.
    pub async fn servers(&self, workspace: &str) -> Vec<ServerInfo> {
        let defs: Vec<Arc<ServerDef>> = self.registry().all().to_vec();
        let mut out = Vec::with_capacity(defs.len());
        for def in defs {
            out.push(self.server_info(workspace, &def).await);
        }
        out
    }

    async fn server_info(&self, workspace: &str, def: &Arc<ServerDef>) -> ServerInfo {
        let r = self
            .resolution(def, self.project_folders(workspace, None))
            .await;
        let version = match (&r.version, &r.program) {
            (Some(v), _) => Some(v.clone()),
            (None, Some(p)) => {
                let cached = self.state().versions.get(p).cloned();
                match cached {
                    Some(v) => v,
                    None => {
                        let (d, p2) = (Arc::clone(def), p.clone());
                        let v = tokio::task::spawn_blocking(move || probe_version(&d, &p2))
                            .await
                            .ok()
                            .flatten();
                        self.state().versions.insert(p.clone(), v.clone());
                        v
                    }
                }
            }
            _ => None,
        };
        let (enabled, instances): (bool, Vec<Arc<Instance>>) = {
            let st = self.state();
            (
                st.enabled.contains(&(workspace.to_owned(), def.id.clone())),
                st.instances
                    .values()
                    .filter(|i| i.key.0 == workspace && i.key.1 == def.id)
                    .cloned()
                    .collect(),
            )
        };
        let mut infos = Vec::with_capacity(instances.len());
        for inst in instances {
            let pid = inst.status().pid;
            let rss = match pid {
                Some(pid) => coqo_kernel::supervisor::tree_usage(pid)
                    .await
                    .ok()
                    .flatten()
                    .map(|u| u.rss_bytes),
                None => None,
            };
            let s = inst.status();
            infos.push(InstanceInfo {
                root: inst.key.2.display().to_string(),
                state: s.state.unwrap_or(ServerState::Starting),
                pid: s.pid,
                rss_bytes: rss,
                restarts: s.restarts,
                message: s.message.clone(),
                notice: s.notice.clone(),
                progress: s.progress_list(),
                stalled: s.stalled,
                log: inst.log_path(),
                ask: s.ask.clone(),
            });
        }
        infos.sort_by(|a, b| a.root.cmp(&b.root));
        ServerInfo {
            id: def.id.clone(),
            name: def.name.clone(),
            languages: def.languages(),
            command: CommandInfo {
                path: r.program.as_ref().map(|p| p.display().to_string()),
                source: r.source,
                version,
                tried: if r.is_missing() {
                    r.tried.clone()
                } else {
                    Vec::new()
                },
                expired: r.expired.iter().map(|p| p.display().to_string()).collect(),
            },
            install: def.install_info(),
            enabled,
            instances: infos,
        }
    }

    // ---- documents ---------------------------------------------------------------

    /// A document is open (a buffer was loaded): mirror it if a server could
    /// serve it, and open it in the running instances that do. Opening a
    /// document already mirrored (from disk for a request) replaces its text.
    pub fn open_doc(&self, workspace: &str, path: &Path, text: &str, rev: u64) {
        if self.registry().for_file(path).is_empty() {
            return;
        }
        let key: DocKey = (workspace.to_owned(), path.to_path_buf());
        {
            let mut guard = self.state();
            let st = &mut *guard;
            match st.docs.get_mut(&key) {
                Some(doc) => {
                    doc.source = Source::Buffer;
                    doc.rev = rev;
                    if doc.text.to_string_lossless() != text {
                        doc.text = Text::new(text);
                        doc.version += 1;
                        for k in &doc.open_in {
                            if let Some(server) = st.instances.get(k).and_then(|i| i.server())
                                && server.sync_kind() != SyncKind::None
                            {
                                server.notify(
                                    "textDocument/didChange",
                                    json!({
                                        "textDocument": {"uri": doc.uri, "version": doc.version},
                                        "contentChanges": [{"text": text}],
                                    }),
                                );
                            }
                        }
                    }
                }
                None => {
                    st.docs.insert(
                        key.clone(),
                        Doc {
                            uri: file_uri(path),
                            text: Text::new(text),
                            version: 1,
                            rev,
                            source: Source::Buffer,
                            used: Instant::now(),
                            open_in: HashSet::new(),
                        },
                    );
                }
            }
        }
        self.attach(&key);
        self.synced.notify_waiters();
    }

    /// Open `key` in every enabled instance that serves it, starting
    /// instances for new project roots.
    fn attach(&self, key: &DocKey) {
        let (workspace, path) = key;
        let Some(top) = self.top_of(workspace, path) else {
            return;
        };
        let defs: Vec<Arc<ServerDef>> = self
            .registry()
            .for_file(path)
            .into_iter()
            .map(|(d, _)| d)
            .filter(|d| self.is_enabled(workspace, &d.id))
            .collect();
        for def in defs {
            let root = def.project_root(path, &top);
            if !self.may_run(workspace, &def, &root, &top) {
                continue;
            }
            let Some(inst) = self.ensure_instance(workspace, &def, root) else {
                continue;
            };
            if let Some(server) = inst.server() {
                let mut st = self.state();
                open_in(&mut st, key, &inst, &server);
            }
        }
    }

    /// A buffer changed: `edits` against the text at `rev - 1`.
    ///
    /// # Errors
    ///
    /// If the edits do not apply to the mirror (it missed a change): call
    /// [`reset_doc`](Self::reset_doc) with the buffer's text.
    pub fn change_doc(
        &self,
        workspace: &str,
        path: &Path,
        edits: &[TextEdit],
        rev: u64,
    ) -> Result<(), crate::text::TextError> {
        let key: DocKey = (workspace.to_owned(), path.to_path_buf());
        let mut guard = self.state();
        let st = &mut *guard;
        let Some(doc) = st.docs.get_mut(&key) else {
            return Ok(());
        };
        if edits.is_empty() {
            // A save, say: nothing for the servers.
            doc.rev = rev;
            drop(guard);
            self.synced.notify_waiters();
            return Ok(());
        }
        let servers: Vec<Arc<Server>> = doc
            .open_in
            .iter()
            .filter_map(|k| st.instances.get(k).and_then(|i| i.server()))
            .collect();
        let mut encodings: Vec<Encoding> = servers
            .iter()
            .filter(|s| s.sync_kind() == SyncKind::Incremental)
            .map(|s| s.encoding())
            .collect();
        encodings.sort_by_key(|e| *e as u8);
        encodings.dedup();
        let changes = doc.text.apply(edits, &encodings)?;
        doc.version += 1;
        doc.rev = rev;
        let mut full = None;
        for s in servers {
            let content = match s.sync_kind() {
                SyncKind::None => continue,
                SyncKind::Full => json!([{"text": full
                    .get_or_insert_with(|| doc.text.to_string_lossless())
                    .clone()}]),
                SyncKind::Incremental => {
                    let i = encodings
                        .iter()
                        .position(|e| *e == s.encoding())
                        .unwrap_or(0);
                    serde_json::to_value(&changes[i]).unwrap_or_default()
                }
            };
            s.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": {"uri": doc.uri, "version": doc.version},
                    "contentChanges": content,
                }),
            );
        }
        drop(guard);
        self.synced.notify_waiters();
        Ok(())
    }

    /// Replace a mirrored document's text (after [`change_doc`](Self::change_doc)
    /// failed, or a reload): a full-text `didChange`.
    pub fn reset_doc(&self, workspace: &str, path: &Path, text: &str, rev: u64) {
        self.open_doc(workspace, path, text, rev);
        if let Some(doc) = self
            .state()
            .docs
            .get_mut(&(workspace.to_owned(), path.to_path_buf()))
        {
            doc.rev = rev;
        }
    }

    /// A buffer was saved.
    pub fn save_doc(&self, workspace: &str, path: &Path) {
        {
            let st = self.state();
            let Some(doc) = st.docs.get(&(workspace.to_owned(), path.to_path_buf())) else {
                return;
            };
            for k in &doc.open_in {
                if let Some(s) = st.instances.get(k).and_then(|i| i.server()) {
                    match s.wants_save() {
                        Some(true) => s.notify(
                            "textDocument/didSave",
                            json!({"textDocument": {"uri": doc.uri}, "text": doc.text.to_string_lossless()}),
                        ),
                        Some(false) => {
                            s.notify(
                                "textDocument/didSave",
                                json!({"textDocument": {"uri": doc.uri}}),
                            );
                        }
                        None => {}
                    }
                }
            }
        }
        if let Some(me) = self.me.upgrade() {
            for hook in &self.config.hooks {
                hook.saved(&me, workspace, path);
            }
        }
    }

    /// A buffer was closed (unloaded): `didClose` and forget it.
    pub fn close_doc(&self, workspace: &str, path: &Path) {
        let mut st = self.state();
        let Some(doc) = st.docs.remove(&(workspace.to_owned(), path.to_path_buf())) else {
            return;
        };
        close_in(&st, &doc);
    }

    /// The buffer revision the mirror of a document is at.
    pub fn doc_rev(&self, workspace: &str, path: &Path) -> Option<u64> {
        self.state()
            .docs
            .get(&(workspace.to_owned(), path.to_path_buf()))
            .map(|d| d.rev)
    }

    /// The mirror's text of a document, unsaved edits included.
    pub fn doc_text(&self, workspace: &str, path: &Path) -> Option<String> {
        self.state()
            .docs
            .get(&(workspace.to_owned(), path.to_path_buf()))
            .map(|d| d.text.to_string_lossless())
    }

    /// Files changed on disk (the workspace watcher): tell the instances
    /// that registered a watcher matching them. `exists` says whether each
    /// path is there now.
    pub fn files_changed(&self, workspace: &str, changes: &[(PathBuf, bool)]) {
        let servers: Vec<Arc<Server>> = {
            let st = self.state();
            st.instances
                .values()
                .filter(|i| i.key.0 == workspace)
                .filter_map(|i| i.server())
                .collect()
        };
        for s in servers {
            let events: Vec<Value> = changes
                .iter()
                .filter(|(p, _)| s.watches(p))
                .map(|(p, exists)| {
                    // 1 created, 2 changed, 3 deleted. A file that is there
                    // is reported changed: servers treat an unknown file's
                    // change as its creation.
                    json!({"uri": file_uri(p), "type": if *exists { 2 } else { 3 }})
                })
                .collect();
            if !events.is_empty() {
                s.notify(
                    "workspace/didChangeWatchedFiles",
                    json!({"changes": events}),
                );
            }
        }
        // Documents opened from disk for a request are stale now.
        let mut st = self.state();
        let stale: Vec<DocKey> = changes
            .iter()
            .map(|(p, _)| (workspace.to_owned(), p.clone()))
            .filter(|k| st.docs.get(k).is_some_and(|d| d.source == Source::Disk))
            .collect();
        for k in stale {
            if let Some(doc) = st.docs.remove(&k) {
                close_in(&st, &doc);
            }
        }
    }

    // ---- requests: plumbing --------------------------------------------------------

    /// Make sure `doc` is mirrored (reading it from disk if no buffer has
    /// it), wait for its `rev`, and return the servers to ask with the text
    /// they see.
    async fn prepare(
        &self,
        doc: &DocRef,
        capability: &str,
    ) -> Result<(Vec<Arc<Server>>, Text, String, u64), ErrorObject> {
        self.prepare_as(doc, capability, false).await
    }

    /// [`Self::prepare`]; with `ready_only`, only the instances that run
    /// and are Ready are asked: none is started or waited for (the code
    /// graph, #1264), and `LSP_NOT_RUNNING` says when there is none.
    async fn prepare_as(
        &self,
        doc: &DocRef,
        capability: &str,
        ready_only: bool,
    ) -> Result<(Vec<Arc<Server>>, Text, String, u64), ErrorObject> {
        let key: DocKey = (doc.workspace.clone(), doc.path.clone());
        let defs = self.registry().for_file(&doc.path);
        if defs.is_empty() {
            return Err(err(
                codes::LSP_NO_SERVER,
                format!("no language server serves {}", doc.path.display()),
            ));
        }
        let enabled: Vec<Arc<ServerDef>> = defs
            .iter()
            .filter(|(d, _)| self.is_enabled(&doc.workspace, &d.id))
            .map(|(d, _)| Arc::clone(d))
            .collect();
        if enabled.is_empty() {
            let ids: Vec<String> = defs.iter().map(|(d, _)| d.id.clone()).collect();
            let mut e = err(
                codes::LSP_NOT_RUNNING,
                format!(
                    "intelligence is off for {}: start {}",
                    doc.path.display(),
                    ids.join(" or ")
                ),
            );
            e.data = Some(json!({"servers": ids}));
            return Err(e);
        }
        self.evict_disk_docs();
        let known = self.state().docs.contains_key(&key);
        if !known {
            let path = doc.path.clone();
            let text = tokio::task::spawn_blocking(move || std::fs::read_to_string(&path))
                .await
                .map_err(|e| ErrorObject::internal(e.to_string()))?
                .map_err(|e| {
                    err(
                        codes::NOT_FOUND,
                        format!("cannot read {}: {e}", doc.path.display()),
                    )
                })?;
            let mut st = self.state();
            st.docs.entry(key.clone()).or_insert_with(|| Doc {
                uri: file_uri(&doc.path),
                text: Text::new(&text),
                version: 1,
                rev: 0,
                source: Source::Disk,
                used: Instant::now(),
                open_in: HashSet::new(),
            });
        }
        if let Some(want) = doc.rev {
            let deadline = tokio::time::Instant::now() + self.config.sync_wait;
            loop {
                let notified = self.synced.notified();
                let at = self.state().docs.get(&key).map(|d| d.rev);
                if at.is_none_or(|r| r >= want) || tokio::time::Instant::now() >= deadline {
                    break;
                }
                let _ = tokio::time::timeout_at(deadline, notified).await;
            }
        }
        let top = self.top_of(&doc.workspace, &doc.path).ok_or_else(|| {
            err(
                codes::PATH_OUTSIDE_WORKSPACE,
                format!("{} is in no root of the workspace", doc.path.display()),
            )
        })?;
        let mut servers = Vec::new();
        let mut down = Vec::new();
        if ready_only {
            for def in &enabled {
                let root = def.project_root(&doc.path, &top);
                let ikey: InstanceKey = (doc.workspace.clone(), def.id.clone(), root);
                let mut st = self.state();
                let Some(inst) = st.instances.get(&ikey).cloned() else {
                    continue;
                };
                if inst.status().state != Some(ServerState::Ready) {
                    continue;
                }
                if let Some(server) = inst.server() {
                    open_in(&mut st, &key, &inst, &server);
                    servers.push(server);
                }
            }
            if servers.is_empty() {
                return Err(err(
                    codes::LSP_NOT_RUNNING,
                    format!("no language server is ready for {}", doc.path.display()),
                ));
            }
        }
        for def in enabled.into_iter().filter(|_| !ready_only) {
            let root = def.project_root(&doc.path, &top);
            if !self.may_run(&doc.workspace, &def, &root, &top) {
                down.push(format!("{}: not used in this project", def.id));
                continue;
            }
            let Some(inst) = self.ensure_instance(&doc.workspace, &def, root) else {
                down.push(format!("{}: stopped", def.id));
                continue;
            };
            let mut phase = inst.phase.subscribe();
            let waited = tokio::time::timeout(
                self.config.start_timeout,
                phase.wait_for(|p| !matches!(p, Phase::Waiting)),
            )
            .await
            .map(|r| r.is_ok());
            let current = phase.borrow().clone();
            match (waited, current) {
                (Ok(_), Phase::Up(server)) => {
                    let mut st = self.state();
                    open_in(&mut st, &key, &inst, &server);
                    servers.push(server);
                }
                (_, Phase::Down(why)) => down.push(format!("{}: {why}", def.id)),
                _ => down.push(format!("{}: still starting", def.id)),
            }
        }
        if servers.is_empty() {
            return Err(err(
                codes::LSP_SERVER_ERROR,
                format!("no server is up: {}", down.join("; ")),
            ));
        }
        let capable: Vec<Arc<Server>> = servers.into_iter().filter(|s| s.has(capability)).collect();
        if capable.is_empty() {
            return Err(err(
                codes::LSP_UNSUPPORTED,
                format!(
                    "no running server of {} offers {capability}",
                    doc.path.display()
                ),
            ));
        }
        let st = self.state();
        let d = st
            .docs
            .get(&key)
            .ok_or_else(|| ErrorObject::internal("the document went away"))?;
        Ok((capable, d.text.clone(), d.uri.clone(), d.rev))
    }

    fn evict_disk_docs(&self) {
        let mut st = self.state();
        let now = Instant::now();
        let old: Vec<DocKey> = st
            .docs
            .iter()
            .filter(|(_, d)| d.source == Source::Disk && now.duration_since(d.used) > DISK_DOC_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for k in old {
            if let Some(doc) = st.docs.remove(&k) {
                close_in(&st, &doc);
            }
        }
    }

    /// A converter for `server`'s answers in `workspace`.
    fn converter(&self, server: &Server, workspace: &str) -> Converter {
        let st = self.state();
        let roots = st.workspaces.get(workspace).cloned().unwrap_or_default();
        let known = if server.encoding() == Encoding::Utf8 {
            HashMap::new()
        } else {
            st.docs
                .iter()
                .filter(|((w, _), _)| w == workspace)
                .map(|(_, d)| (d.uri.clone(), d.text.clone()))
                .chain(st.virtual_texts.iter().map(|(u, t)| (u.clone(), t.clone())))
                .collect()
        };
        Converter::new(
            server.id(),
            server.encoding(),
            roots,
            server.def().virtual_schemes.clone(),
            known,
        )
    }

    /// Run `f` on each server concurrently, each bounded by the request
    /// timeout, superseding an older request of `kind` from `caller`.
    async fn each<T, F, Fut>(
        &self,
        caller: Option<Caller>,
        kind: &'static str,
        scope: Option<PathBuf>,
        servers: Vec<Arc<Server>>,
        f: F,
    ) -> Result<PerServer<T>, ErrorObject>
    where
        F: Fn(Arc<Server>) -> Fut,
        Fut: Future<Output = Result<T, String>>,
    {
        let token = caller.map(|c| self.supersede(c, kind, scope.clone()));
        let timeout = self.config.request_timeout;
        let all = futures_util::future::join_all(servers.into_iter().map(|s| {
            let fut = f(Arc::clone(&s));
            async move {
                let r = match tokio::time::timeout(timeout, fut).await {
                    Ok(r) => r,
                    Err(_) => Err(format!("no answer within {timeout:?}")),
                };
                (s, r)
            }
        }));
        let out = match &token {
            Some((_, t)) => tokio::select! {
                r = all => r,
                () = t.cancelled() => {
                    return Err(err(codes::LSP_CANCELLED, format!("a newer {kind} request superseded this one")));
                }
            },
            None => all.await,
        };
        if let (Some(c), Some((seq, _))) = (caller, token) {
            let mut st = self.state();
            if st
                .supersede
                .get(&(c, kind, scope.clone()))
                .is_some_and(|(s, _)| *s == seq)
            {
                st.supersede.remove(&(c, kind, scope));
            }
        }
        Ok(out)
    }

    fn supersede(
        &self,
        caller: Caller,
        kind: &'static str,
        scope: Option<PathBuf>,
    ) -> (u64, CancellationToken) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        if let Some((_, old)) = self
            .state()
            .supersede
            .insert((caller, kind, scope), (seq, token.clone()))
        {
            old.cancel();
        }
        (seq, token)
    }

    fn store_handle(
        &self,
        server: &Server,
        instance: InstanceKey,
        kind: HandleKind,
        raw: Value,
    ) -> String {
        let mut h = self.handles();
        h.next += 1;
        let id = format!("h{}", h.next);
        h.map.insert(
            id.clone(),
            Handle {
                instance,
                generation: server.generation(),
                kind,
                raw,
            },
        );
        h.order.push_back(id.clone());
        while h.order.len() > HANDLES {
            if let Some(old) = h.order.pop_front() {
                h.map.remove(&old);
            }
        }
        id
    }

    fn instance_key(&self, workspace: &str, server: &Server) -> InstanceKey {
        (
            workspace.to_owned(),
            server.id().to_owned(),
            server.root().to_path_buf(),
        )
    }

    /// The live server and raw value of a handle.
    fn handle(
        &self,
        workspace: &str,
        id: &str,
        kind: HandleKind,
    ) -> Result<(Arc<Server>, Value, InstanceKey), ErrorObject> {
        let stale = || {
            err(
                codes::LSP_STALE_HANDLE,
                format!("{id} is no longer known; ask again"),
            )
        };
        let (key, generation, raw) = {
            let h = self.handles();
            let e = h.map.get(id).filter(|e| e.kind == kind).ok_or_else(stale)?;
            (e.instance.clone(), e.generation, e.raw.clone())
        };
        if key.0 != workspace {
            return Err(stale());
        }
        let server = self
            .state()
            .instances
            .get(&key)
            .and_then(|i| i.server())
            .filter(|s| s.generation() == generation)
            .ok_or_else(stale)?;
        Ok((server, raw, key))
    }

    fn position_params(text: &Text, uri: &str, at: Pos, server: &Server) -> Value {
        let p = text.to_lsp(at, server.encoding());
        json!({"textDocument": {"uri": uri}, "position": p})
    }

    // ---- requests: navigation --------------------------------------------------------

    async fn goto(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
        method: &'static str,
        capability: &str,
        extra: Value,
    ) -> Result<NavResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, capability).await?;
        self.goto_on(
            caller,
            &doc.workspace,
            servers,
            (text, uri, rev),
            at,
            method,
            extra,
        )
        .await
    }

    /// [`Self::goto`] on `servers`, about `doc`'s text, URI and revision.
    #[allow(clippy::too_many_arguments)]
    async fn goto_on(
        &self,
        caller: Option<Caller>,
        workspace: &str,
        servers: Vec<Arc<Server>>,
        doc: (Text, String, u64),
        at: Pos,
        method: &'static str,
        extra: Value,
    ) -> Result<NavResult, ErrorObject> {
        let (text, uri, rev) = doc;
        let kind = if method == "textDocument/references" {
            "references"
        } else {
            "goto"
        };
        let ws = workspace.to_owned();
        let results = self
            .each(caller, kind, None, servers, |s| {
                let mut params = Self::position_params(&text, &uri, at, &s);
                if let (Value::Object(p), Value::Object(e)) = (&mut params, &extra) {
                    p.extend(e.clone());
                }
                let mut conv = self.converter(&s, &ws);
                let uri = uri.clone();
                async move {
                    let mut v = s
                        .request(method, params.clone())
                        .await
                        .map_err(|e| e.to_string())?;
                    // A class with no place in it (#1044): the server
                    // attached the class's sources while it answered, and
                    // knows the place once asked again.
                    if kind == "goto"
                        && unplaced(&v)
                        && let Ok(again) = s.request(method, params).await
                        && !again.is_null()
                    {
                        v = again;
                    }
                    tokio::task::spawn_blocking(move || conv.locations(v, &uri))
                        .await
                        .map_err(|e| e.to_string())?
                }
            })
            .await?;
        let mut out = NavResult {
            rev,
            ..NavResult::default()
        };
        // The word asked about, for a member answered without its name.
        let word = {
            let line = text.line(at.line);
            let (a, b) = word_at(&line, at.col as usize);
            line[a..b].to_owned()
        };
        for (s, r) in results {
            match r {
                Ok(mut locs) => {
                    if kind == "goto" && !word.is_empty() {
                        for l in &mut locs {
                            self.select_name(workspace, s.id(), &word, l).await;
                        }
                    }
                    for l in locs {
                        if !out
                            .locations
                            .iter()
                            .any(|o| o.uri == l.uri && o.range == l.range)
                        {
                            out.locations.push(l);
                        }
                    }
                }
                Err(message) => out.problems.push(ServerProblem {
                    server: s.id().to_owned(),
                    message,
                }),
            }
        }
        Ok(out)
    }

    /// A definition answered as a whole member and no name (#966): JDT LS
    /// does that when it downloads a jar's sources to answer, and the jump
    /// landed on the top of the Javadoc. `word`'s first occurrence in the
    /// member's code, read from the target's text, becomes its selection.
    async fn select_name(&self, workspace: &str, server: &str, word: &str, l: &mut Location) {
        if l.selection.is_some() || l.range.start.line == l.range.end.line {
            return;
        }
        let text = match &l.target {
            Target::Virtual { .. } => self
                .virtual_document(workspace, server, &l.uri)
                .await
                .ok()
                .map(|d| d.text),
            _ => match uri_path(&l.uri) {
                Some(path) => tokio::fs::read_to_string(path).await.ok(),
                None => None,
            },
        };
        if let Some(text) = text {
            l.selection = name_in(&text, l.range, word);
        }
    }

    /// A navigation route: the servers' merged answer, then each hook's
    /// ([`crate::hook`]).
    async fn nav(
        &self,
        caller: Option<Caller>,
        route: NavRoute,
        doc: &DocRef,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        let mut out = self.nav_raw_as(caller, route, doc, at).await?;
        if self.config.hooks.is_empty() {
            return Ok(out);
        }
        let Some(me) = self.me.upgrade() else {
            return Ok(out);
        };
        for hook in &self.config.hooks {
            out = hook.after(&me, route, doc, at, out).await;
        }
        Ok(out)
    }

    /// A navigation route without hooks: the servers' merged answer. For
    /// hooks, which ask other servers through it.
    pub async fn nav_raw(
        &self,
        route: NavRoute,
        doc: &DocRef,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        self.nav_raw_as(None, route, doc, at).await
    }

    async fn nav_raw_as(
        &self,
        caller: Option<Caller>,
        route: NavRoute,
        doc: &DocRef,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        let definition = ("textDocument/definition", "definitionProvider", json!({}));
        let (method, capability, extra) = match route {
            NavRoute::Definition => definition,
            NavRoute::Declaration => {
                match self
                    .goto(
                        caller,
                        doc,
                        at,
                        "textDocument/declaration",
                        "declarationProvider",
                        json!({}),
                    )
                    .await
                {
                    // Servers without declarations are asked for the
                    // definition.
                    Err(e) if e.code == codes::LSP_UNSUPPORTED => definition,
                    // So is one that knows no declaration there (#1074):
                    // JDT LS has none for a declaration itself, and the
                    // definition says that it is one.
                    Ok(r) if r.locations.is_empty() && r.problems.is_empty() => definition,
                    r => return r,
                }
            }
            NavRoute::TypeDefinition => (
                "textDocument/typeDefinition",
                "typeDefinitionProvider",
                json!({}),
            ),
            NavRoute::Implementation => (
                "textDocument/implementation",
                "implementationProvider",
                json!({}),
            ),
            NavRoute::References {
                include_declaration,
            } => (
                "textDocument/references",
                "referencesProvider",
                json!({"context": {"includeDeclaration": include_declaration}}),
            ),
        };
        self.goto(caller, doc, at, method, capability, extra).await
    }

    /// `lsp/navigateOutside` (#949): navigation from a document outside the
    /// workspace that a jump opened read-only: a library file (`file://`)
    /// or a server's own document (`jdt://`). Asked of `server`'s running
    /// instances in the workspace, the ones that showed it. A file is read
    /// from disk and not opened in the server (it is in no project root);
    /// a virtual document's text is the server's.
    pub async fn nav_outside(
        &self,
        caller: Option<Caller>,
        workspace: &str,
        server: &str,
        uri: &str,
        route: NavRoute,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        let (method, capability, extra) = match route {
            NavRoute::Definition => ("textDocument/definition", "definitionProvider", json!({})),
            NavRoute::Declaration => ("textDocument/declaration", "declarationProvider", json!({})),
            NavRoute::TypeDefinition => (
                "textDocument/typeDefinition",
                "typeDefinitionProvider",
                json!({}),
            ),
            NavRoute::Implementation => (
                "textDocument/implementation",
                "implementationProvider",
                json!({}),
            ),
            NavRoute::References {
                include_declaration,
            } => (
                "textDocument/references",
                "referencesProvider",
                json!({"context": {"includeDeclaration": include_declaration}}),
            ),
        };
        let running: Vec<Arc<Server>> = {
            let st = self.state();
            st.instances
                .values()
                .filter(|i| i.key.0 == workspace && i.key.1 == server)
                .filter_map(|i| i.server())
                .collect()
        };
        if running.is_empty() {
            return Err(err(
                codes::LSP_NOT_RUNNING,
                format!("{server} is not running in this workspace"),
            ));
        }
        // A server without declarations is asked for the definition.
        let (method, capability) =
            if method == "textDocument/declaration" && !running.iter().any(|s| s.has(capability)) {
                ("textDocument/definition", "definitionProvider")
            } else {
                (method, capability)
            };
        let servers: Vec<Arc<Server>> = running.into_iter().filter(|s| s.has(capability)).collect();
        if servers.is_empty() {
            return Err(err(
                codes::LSP_UNSUPPORTED,
                format!("{server} does not offer {capability}"),
            ));
        }
        let text = match uri_path(uri) {
            Some(path) => {
                let shown = path.display().to_string();
                tokio::task::spawn_blocking(move || std::fs::read_to_string(&path))
                    .await
                    .map_err(|e| ErrorObject::internal(e.to_string()))?
                    .map_err(|e| err(codes::NOT_FOUND, format!("cannot read {shown}: {e}")))?
            }
            None => self.virtual_document(workspace, server, uri).await?.text,
        };
        self.goto_on(
            caller,
            workspace,
            servers,
            (Text::new(&text), uri.to_owned(), 0),
            at,
            method,
            extra,
        )
        .await
    }

    /// `lsp/definition`.
    pub async fn definition(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        self.nav(caller, NavRoute::Definition, doc, at).await
    }

    /// `lsp/declaration`: servers without declarations are asked for the
    /// definition.
    pub async fn declaration(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        self.nav(caller, NavRoute::Declaration, doc, at).await
    }

    /// `lsp/typeDefinition`.
    pub async fn type_definition(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        self.nav(caller, NavRoute::TypeDefinition, doc, at).await
    }

    /// `lsp/implementation`.
    pub async fn implementation(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
    ) -> Result<NavResult, ErrorObject> {
        self.nav(caller, NavRoute::Implementation, doc, at).await
    }

    /// `lsp/references`.
    pub async fn references(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
        include_declaration: bool,
    ) -> Result<NavResult, ErrorObject> {
        self.nav(
            caller,
            NavRoute::References {
                include_declaration,
            },
            doc,
            at,
        )
        .await
    }

    /// `lsp/highlights`.
    pub async fn highlights(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
    ) -> Result<HighlightsResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "documentHighlightProvider").await?;
        let ws = doc.workspace.clone();
        let results = self
            .each(caller, "highlights", None, servers, |s| {
                let params = Self::position_params(&text, &uri, at, &s);
                let mut conv = self.converter(&s, &ws);
                let uri = uri.clone();
                async move {
                    let v = s
                        .request("textDocument/documentHighlight", params)
                        .await
                        .map_err(|e| e.to_string())?;
                    conv.highlights(v, &uri)
                }
            })
            .await?;
        let mut out = HighlightsResult {
            rev,
            ..HighlightsResult::default()
        };
        for (s, r) in results {
            match r {
                Ok(h) => out.highlights.extend(h),
                Err(message) => out.problems.push(problem(&s, message)),
            }
        }
        Ok(out)
    }

    /// `lsp/documentSymbols`: from the first server that has them.
    pub async fn document_symbols(
        &self,
        doc: &DocRef,
    ) -> Result<DocumentSymbolsResult, ErrorObject> {
        let (servers, _text, uri, rev) = self.prepare(doc, "documentSymbolProvider").await?;
        let mut out = DocumentSymbolsResult {
            rev,
            ..DocumentSymbolsResult::default()
        };
        for s in servers {
            let r = tokio::time::timeout(
                self.config.request_timeout,
                s.request(
                    "textDocument/documentSymbol",
                    json!({"textDocument": {"uri": uri}}),
                ),
            )
            .await;
            let mut conv = self.converter(&s, &doc.workspace);
            match r {
                Ok(Ok(v)) => match conv.document_symbols(v, &uri) {
                    Ok(symbols) => {
                        out.server = Some(s.id().to_owned());
                        out.symbols = symbols;
                        return Ok(out);
                    }
                    Err(m) => out.problems.push(problem(&s, m)),
                },
                Ok(Err(e)) => out.problems.push(call_problem(s.id(), &e)),
                Err(_) => out.problems.push(problem(&s, "timed out".into())),
            }
        }
        Ok(out)
    }

    /// `lsp/workspaceSymbols`: every running instance of the workspace.
    pub async fn workspace_symbols(
        &self,
        caller: Option<Caller>,
        workspace: &str,
        query: &str,
        limit: usize,
    ) -> Result<WorkspaceSymbolsResult, ErrorObject> {
        self.workspace_symbols_of(caller, workspace, query, limit, false)
            .await
    }

    /// [`workspace_symbols`](Self::workspace_symbols) from the instances
    /// that are Ready only: one still starting or loading the project is not
    /// asked, so its answer is not waited for (ADR 0049: the symbol index
    /// answers meanwhile). `LSP_NOT_RUNNING` when none is Ready.
    pub async fn ready_workspace_symbols(
        &self,
        workspace: &str,
        query: &str,
        limit: usize,
    ) -> Result<WorkspaceSymbolsResult, ErrorObject> {
        self.workspace_symbols_of(None, workspace, query, limit, true)
            .await
    }

    /// Workspace symbols from `server`'s instances in `workspace` only, for
    /// hooks. `LSP_NOT_RUNNING` when none runs.
    pub async fn server_symbols(
        &self,
        workspace: &str,
        server: &str,
        query: &str,
        limit: usize,
    ) -> Result<WorkspaceSymbolsResult, ErrorObject> {
        self.symbols_from(None, workspace, Some(server), query, limit, false)
            .await
    }

    async fn workspace_symbols_of(
        &self,
        caller: Option<Caller>,
        workspace: &str,
        query: &str,
        limit: usize,
        ready_only: bool,
    ) -> Result<WorkspaceSymbolsResult, ErrorObject> {
        self.symbols_from(caller, workspace, None, query, limit, ready_only)
            .await
    }

    async fn symbols_from(
        &self,
        caller: Option<Caller>,
        workspace: &str,
        only: Option<&str>,
        query: &str,
        limit: usize,
        ready_only: bool,
    ) -> Result<WorkspaceSymbolsResult, ErrorObject> {
        let instances: Vec<Arc<Instance>> = {
            let st = self.state();
            st.instances
                .values()
                .filter(|i| i.key.0 == workspace)
                .filter(|i| only.is_none_or(|id| i.key.1 == id))
                .cloned()
                .collect()
        };
        let servers: Vec<Arc<Server>> = instances
            .iter()
            .filter(|i| !ready_only || i.status().state == Some(ServerState::Ready))
            .filter_map(|i| i.server())
            .filter(|s| s.has("workspaceSymbolProvider"))
            .collect();
        if servers.is_empty() {
            return Err(err(
                codes::LSP_NOT_RUNNING,
                "no running language server in this workspace offers symbols",
            ));
        }
        let results = self
            .each(caller, "workspaceSymbols", None, servers, |s| {
                let mut conv = self.converter(&s, workspace);
                let query = query.to_owned();
                async move {
                    let v = s
                        .request("workspace/symbol", json!({"query": query}))
                        .await
                        .map_err(|e| e.to_string())?;
                    tokio::task::spawn_blocking(move || conv.workspace_symbols(v))
                        .await
                        .map_err(|e| e.to_string())?
                }
            })
            .await?;
        let mut out = WorkspaceSymbolsResult::default();
        for (s, r) in results {
            match r {
                Ok(syms) => {
                    for sym in syms {
                        if !out
                            .symbols
                            .iter()
                            .any(|o| o.name == sym.name && o.uri == sym.uri && o.range == sym.range)
                        {
                            out.symbols.push(sym);
                        }
                    }
                }
                Err(m) => out.problems.push(problem(&s, m)),
            }
        }
        out.symbols.truncate(limit);
        Ok(out)
    }

    async fn prepare_hierarchy(
        &self,
        doc: &DocRef,
        at: Pos,
        method: &'static str,
        capability: &str,
        kind: fn() -> HandleKind,
    ) -> Result<PrepareHierarchyResult, ErrorObject> {
        self.prepare_hierarchy_as(doc, at, method, capability, kind, false)
            .await
    }

    async fn prepare_hierarchy_as(
        &self,
        doc: &DocRef,
        at: Pos,
        method: &'static str,
        capability: &str,
        kind: fn() -> HandleKind,
        ready_only: bool,
    ) -> Result<PrepareHierarchyResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare_as(doc, capability, ready_only).await?;
        let results = self
            .each(None, method, None, servers, |s| {
                let params = Self::position_params(&text, &uri, at, &s);
                async move { s.request(method, params).await.map_err(|e| e.to_string()) }
            })
            .await?;
        let mut out = PrepareHierarchyResult {
            rev,
            ..PrepareHierarchyResult::default()
        };
        for (s, r) in results {
            match r {
                Ok(v) => {
                    let mut conv = self.converter(&s, &doc.workspace);
                    let key = self.instance_key(&doc.workspace, &s);
                    for raw in v.as_array().cloned().unwrap_or_default() {
                        let handle = self.store_handle(&s, key.clone(), kind(), raw.clone());
                        if let Some(item) = conv.hierarchy_item(&raw, handle) {
                            out.items.push(item);
                        }
                    }
                }
                Err(m) => out.problems.push(problem(&s, m)),
            }
        }
        Ok(out)
    }

    /// `lsp/prepareTypeHierarchy`.
    pub async fn prepare_type_hierarchy(
        &self,
        doc: &DocRef,
        at: Pos,
    ) -> Result<PrepareHierarchyResult, ErrorObject> {
        self.prepare_hierarchy(
            doc,
            at,
            "textDocument/prepareTypeHierarchy",
            "typeHierarchyProvider",
            || HandleKind::TypeItem,
        )
        .await
    }

    /// `lsp/prepareCallHierarchy`.
    pub async fn prepare_call_hierarchy(
        &self,
        doc: &DocRef,
        at: Pos,
    ) -> Result<PrepareHierarchyResult, ErrorObject> {
        self.prepare_hierarchy(
            doc,
            at,
            "textDocument/prepareCallHierarchy",
            "callHierarchyProvider",
            || HandleKind::CallItem,
        )
        .await
    }

    /// [`Self::prepare_call_hierarchy`] of the servers that are Ready only
    /// (the code graph, #1264): none is started or waited for.
    /// `LSP_NOT_RUNNING` when none is Ready, `LSP_UNSUPPORTED` when no Ready
    /// one has a call hierarchy.
    pub async fn ready_call_hierarchy(
        &self,
        doc: &DocRef,
        at: Pos,
    ) -> Result<PrepareHierarchyResult, ErrorObject> {
        self.prepare_hierarchy_as(
            doc,
            at,
            "textDocument/prepareCallHierarchy",
            "callHierarchyProvider",
            || HandleKind::CallItem,
            true,
        )
        .await
    }

    /// The references of the symbol at `at`, its declaration left out, from
    /// the servers that are Ready only (the code graph, #1264), without
    /// hooks.
    pub async fn ready_references(&self, doc: &DocRef, at: Pos) -> Result<NavResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare_as(doc, "referencesProvider", true).await?;
        self.goto_on(
            None,
            &doc.workspace,
            servers,
            (text, uri, rev),
            at,
            "textDocument/references",
            json!({"context": {"includeDeclaration": false}}),
        )
        .await
    }

    /// How far the servers of `path`'s language are in `workspace`, without
    /// starting any: the best of its enabled servers' instances.
    pub fn readiness(&self, workspace: &str, path: &Path) -> Readiness {
        let defs = self.registry().for_file(path);
        if defs.is_empty() {
            return Readiness::NoServer;
        }
        let Some(top) = self.top_of(workspace, path) else {
            return Readiness::Off;
        };
        let mut best = Readiness::Off;
        for (def, _) in defs {
            if !self.is_enabled(workspace, &def.id) {
                continue;
            }
            let key: InstanceKey = (
                workspace.to_owned(),
                def.id.clone(),
                def.project_root(path, &top),
            );
            let st = self.state();
            let Some(inst) = st.instances.get(&key) else {
                continue;
            };
            let now = match inst.status().state {
                Some(ServerState::Ready) if inst.server().is_some() => Readiness::Ready,
                Some(ServerState::Missing) => Readiness::NotInstalled,
                Some(ServerState::Failed | ServerState::Stopped) => Readiness::Off,
                _ => Readiness::Loading,
            };
            best = best.max(now);
        }
        best
    }

    async fn expand(
        &self,
        workspace: &str,
        item: &str,
        method: &str,
        kind: HandleKind,
    ) -> Result<(Arc<Server>, InstanceKey, Value), ErrorObject> {
        let (server, raw, key) = self.handle(workspace, item, kind)?;
        let v = tokio::time::timeout(
            self.config.request_timeout,
            server.request(method, json!({"item": raw})),
        )
        .await
        .map_err(|_| {
            err(
                codes::LSP_SERVER_ERROR,
                format!("{} did not answer in time", server.id()),
            )
        })?
        .map_err(|e| err(codes::LSP_SERVER_ERROR, e.to_string()))?;
        Ok((server, key, v))
    }

    async fn type_items(
        &self,
        workspace: &str,
        item: &str,
        method: &str,
    ) -> Result<TypeHierarchyResult, ErrorObject> {
        let (server, key, v) = self
            .expand(workspace, item, method, HandleKind::TypeItem)
            .await?;
        let mut conv = self.converter(&server, workspace);
        let mut out = TypeHierarchyResult::default();
        for raw in v.as_array().cloned().unwrap_or_default() {
            let handle = self.store_handle(&server, key.clone(), HandleKind::TypeItem, raw.clone());
            out.items.extend(conv.hierarchy_item(&raw, handle));
        }
        Ok(out)
    }

    /// `lsp/supertypes`.
    pub async fn supertypes(
        &self,
        workspace: &str,
        item: &str,
    ) -> Result<TypeHierarchyResult, ErrorObject> {
        self.type_items(workspace, item, "typeHierarchy/supertypes")
            .await
    }

    /// `lsp/subtypes`.
    pub async fn subtypes(
        &self,
        workspace: &str,
        item: &str,
    ) -> Result<TypeHierarchyResult, ErrorObject> {
        self.type_items(workspace, item, "typeHierarchy/subtypes")
            .await
    }

    async fn calls(
        &self,
        workspace: &str,
        item: &str,
        incoming: bool,
    ) -> Result<CallsResult, ErrorObject> {
        let method = if incoming {
            "callHierarchy/incomingCalls"
        } else {
            "callHierarchy/outgoingCalls"
        };
        let source_uri = {
            let h = self.handles();
            h.map
                .get(item)
                .and_then(|e| e.raw.get("uri"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_default()
        };
        let (server, key, v) = self
            .expand(workspace, item, method, HandleKind::CallItem)
            .await?;
        let mut conv = self.converter(&server, workspace);
        let mut out = CallsResult::default();
        for call in v.as_array().cloned().unwrap_or_default() {
            let Some(raw) = call.get(if incoming { "from" } else { "to" }).cloned() else {
                continue;
            };
            let in_uri = if incoming {
                raw.get("uri")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            } else {
                source_uri.clone()
            };
            let ranges = conv.ranges(call.get("fromRanges"), &in_uri);
            let handle = self.store_handle(&server, key.clone(), HandleKind::CallItem, raw.clone());
            if let Some(item) = conv.hierarchy_item(&raw, handle) {
                out.calls.push(HierarchyCall { item, ranges });
            }
        }
        Ok(out)
    }

    /// `lsp/incomingCalls`.
    pub async fn incoming_calls(
        &self,
        workspace: &str,
        item: &str,
    ) -> Result<CallsResult, ErrorObject> {
        self.calls(workspace, item, true).await
    }

    /// `lsp/outgoingCalls`.
    pub async fn outgoing_calls(
        &self,
        workspace: &str,
        item: &str,
    ) -> Result<CallsResult, ErrorObject> {
        self.calls(workspace, item, false).await
    }

    /// `lsp/virtualDocument`: ask `server` (running in `workspace`) for a
    /// virtual document's text, with its own request or LSP's generic one.
    pub async fn virtual_document(
        &self,
        workspace: &str,
        server: &str,
        uri: &str,
    ) -> Result<VirtualDocumentResult, ErrorObject> {
        let s = {
            let st = self.state();
            st.instances
                .values()
                .filter(|i| i.key.0 == workspace && i.key.1 == server)
                .find_map(|i| i.server())
        }
        .ok_or_else(|| {
            err(
                codes::LSP_NOT_RUNNING,
                format!("{server} is not running in this workspace"),
            )
        })?;
        let (method, params) = match &s.def().content_request {
            Some(m) => (m.clone(), json!({"uri": uri})),
            None => (
                "workspace/textDocumentContent".to_owned(),
                json!({"uri": uri}),
            ),
        };
        let v = tokio::time::timeout(self.config.request_timeout, s.request(&method, params))
            .await
            .map_err(|_| {
                err(
                    codes::LSP_SERVER_ERROR,
                    format!("{server} did not answer in time"),
                )
            })?
            .map_err(|e| match e {
                CallError::Rpc(r) if r.code == crate::rpc::METHOD_NOT_FOUND => err(
                    codes::LSP_UNSUPPORTED,
                    format!("{server} cannot show {uri}"),
                ),
                e => err(codes::LSP_SERVER_ERROR, e.to_string()),
            })?;
        let text = match &v {
            Value::String(s) => s.clone(),
            Value::Object(o) => o
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            _ => {
                return Err(err(
                    codes::LSP_UNSUPPORTED,
                    format!("{server} has no text for {uri}"),
                ));
            }
        };
        let mut st = self.state();
        st.virtual_texts.retain(|(u, _)| u != uri);
        st.virtual_texts
            .push_back((uri.to_owned(), Text::new(&text)));
        while st.virtual_texts.len() > VIRTUAL_DOCS {
            st.virtual_texts.pop_front();
        }
        let language = s.def().documents.first().map(|d| d.language_id.clone());
        Ok(VirtualDocumentResult {
            uri: uri.to_owned(),
            text,
            language,
        })
    }

    // ---- requests: editing ----------------------------------------------------------

    /// `lsp/hover`.
    pub async fn hover(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
    ) -> Result<HoverResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "hoverProvider").await?;
        let ws = doc.workspace.clone();
        let results = self
            .each(caller, "hover", None, servers, |s| {
                let params = Self::position_params(&text, &uri, at, &s);
                let mut conv = self.converter(&s, &ws);
                let uri = uri.clone();
                async move {
                    let v = s
                        .request("textDocument/hover", params)
                        .await
                        .map_err(|e| e.to_string())?;
                    conv.hover(v, &uri)
                }
            })
            .await?;
        let mut out = HoverResult {
            rev,
            ..HoverResult::default()
        };
        for (s, r) in results {
            match r {
                Ok(Some((contents, range))) => out.hovers.push(Hover {
                    contents,
                    range,
                    server: s.id().to_owned(),
                }),
                Ok(None) => {}
                Err(m) => out.problems.push(problem(&s, m)),
            }
        }
        Ok(out)
    }

    /// `lsp/signatureHelp`.
    pub async fn signature_help(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
    ) -> Result<SignatureHelpResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "signatureHelpProvider").await?;
        let ws = doc.workspace.clone();
        let results = self
            .each(caller, "signatureHelp", None, servers, |s| {
                let params = Self::position_params(&text, &uri, at, &s);
                let mut conv = self.converter(&s, &ws);
                async move {
                    let v = s
                        .request("textDocument/signatureHelp", params)
                        .await
                        .map_err(|e| e.to_string())?;
                    conv.signature_help(v)
                }
            })
            .await?;
        let mut out = SignatureHelpResult {
            rev,
            ..SignatureHelpResult::default()
        };
        for (s, r) in results {
            match r {
                Ok(Some(h)) if out.help.is_none() => out.help = Some(h),
                Ok(_) => {}
                Err(m) => out.problems.push(problem(&s, m)),
            }
        }
        Ok(out)
    }

    /// `lsp/completion`.
    pub async fn completion(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        at: Pos,
        trigger: Option<&str>,
    ) -> Result<CompletionResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "completionProvider").await?;
        let context = match trigger {
            Some(c) => json!({"triggerKind": 2, "triggerCharacter": c}),
            None => json!({"triggerKind": 1}),
        };
        let results = self
            .each(caller, "completion", None, servers, |s| {
                let mut params = Self::position_params(&text, &uri, at, &s);
                params["context"] = context.clone();
                async move {
                    s.request("textDocument/completion", params)
                        .await
                        .map_err(|e| e.to_string())
                }
            })
            .await?;
        let mut out = CompletionResult {
            rev,
            ..CompletionResult::default()
        };
        for (s, r) in results {
            let v = match r {
                Ok(v) => v,
                Err(m) => {
                    out.problems.push(problem(&s, m));
                    continue;
                }
            };
            let (items, defaults, incomplete) = match v {
                Value::Array(items) => (items, None, false),
                Value::Object(mut o) => (
                    o.remove("items")
                        .and_then(|i| i.as_array().cloned())
                        .unwrap_or_default(),
                    o.remove("itemDefaults"),
                    o.get("isIncomplete")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                ),
                _ => continue,
            };
            out.incomplete |= incomplete;
            let resolvable = s.has_option("completionProvider", "resolveProvider");
            let mut items = items;
            if let Some(data) = defaults.as_ref().and_then(|d| d.get("data")) {
                for i in &mut items {
                    if i.get("data").is_none() {
                        i["data"] = data.clone();
                    }
                }
            }
            let list = if resolvable {
                let mut h = self.handles();
                h.next += 1;
                let seq = h.next;
                h.completions.push_back((
                    seq,
                    self.instance_key(&doc.workspace, &s),
                    s.generation(),
                    uri.clone(),
                    items.clone(),
                ));
                while h.completions.len() > COMPLETION_LISTS {
                    h.completions.pop_front();
                }
                Some(seq)
            } else {
                None
            };
            let mut conv = self.converter(&s, &doc.workspace);
            for (i, item) in items.iter().enumerate() {
                let handle = list.map(|seq| format!("c{seq}.{i}"));
                out.items
                    .extend(conv.completion(item, defaults.as_ref(), &uri, handle));
            }
        }
        Ok(out)
    }

    /// `lsp/resolveCompletion`.
    pub async fn resolve_completion(
        &self,
        workspace: &str,
        handle: &str,
    ) -> Result<CompletionItem, ErrorObject> {
        let stale = || {
            err(
                codes::LSP_STALE_HANDLE,
                format!("{handle} is no longer known"),
            )
        };
        let (seq, index) = handle
            .strip_prefix('c')
            .and_then(|r| r.split_once('.'))
            .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<usize>().ok()?)))
            .ok_or_else(stale)?;
        let (key, generation, uri, raw) = {
            let h = self.handles();
            let (_, key, generation, uri, items) = h
                .completions
                .iter()
                .find(|(s, ..)| *s == seq)
                .ok_or_else(stale)?;
            (
                key.clone(),
                *generation,
                uri.clone(),
                items.get(index).cloned().ok_or_else(stale)?,
            )
        };
        if key.0 != workspace {
            return Err(stale());
        }
        let server = self
            .state()
            .instances
            .get(&key)
            .and_then(|i| i.server())
            .filter(|s| s.generation() == generation)
            .ok_or_else(stale)?;
        let v = tokio::time::timeout(
            self.config.request_timeout,
            server.request("completionItem/resolve", raw),
        )
        .await
        .map_err(|_| err(codes::LSP_SERVER_ERROR, "the server did not answer in time"))?
        .map_err(|e| err(codes::LSP_SERVER_ERROR, e.to_string()))?;
        let mut conv = self.converter(&server, workspace);
        conv.completion(&v, None, &uri, Some(handle.to_owned()))
            .ok_or_else(|| {
                err(
                    codes::LSP_SERVER_ERROR,
                    "the resolved completion did not parse",
                )
            })
    }

    /// `lsp/prepareRename`.
    pub async fn prepare_rename(
        &self,
        doc: &DocRef,
        at: Pos,
    ) -> Result<PrepareRenameResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "renameProvider").await?;
        let mut out = PrepareRenameResult {
            rev,
            ..PrepareRenameResult::default()
        };
        let Some(s) = servers.into_iter().next() else {
            return Ok(out);
        };
        out.server = Some(s.id().to_owned());
        if !s.has_option("renameProvider", "prepareProvider") {
            // No prepare step: the word at the position.
            let line = text.line(at.line);
            let (a, b) = word_at(&line, at.col as usize);
            if a < b {
                out.range = Some(TextRange::new(
                    Pos::new(at.line, a as u32),
                    Pos::new(at.line, b as u32),
                ));
                out.placeholder = Some(line[a..b].to_owned());
            }
            return Ok(out);
        }
        let params = Self::position_params(&text, &uri, at, &s);
        match tokio::time::timeout(
            self.config.request_timeout,
            s.request("textDocument/prepareRename", params),
        )
        .await
        {
            Ok(Ok(v)) => {
                let enc = s.encoding();
                let range = v
                    .get("range")
                    .cloned()
                    .or_else(|| v.get("start").map(|_| v.clone()))
                    .and_then(|r| serde_json::from_value::<lsp_types::Range>(r).ok());
                if let Some(r) = range {
                    let r = text.range_from_lsp(r, enc);
                    out.placeholder = v
                        .get("placeholder")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| {
                            (r.start.line == r.end.line).then(|| {
                                let line = text.line(r.start.line);
                                line.get(r.start.col as usize..r.end.col as usize)
                                    .unwrap_or("")
                                    .to_owned()
                            })
                        });
                    out.range = Some(r);
                } else if v.get("defaultBehavior").and_then(Value::as_bool) == Some(true) {
                    let line = text.line(at.line);
                    let (a, b) = word_at(&line, at.col as usize);
                    out.range = Some(TextRange::new(
                        Pos::new(at.line, a as u32),
                        Pos::new(at.line, b as u32),
                    ));
                    out.placeholder = Some(line[a..b].to_owned());
                }
            }
            Ok(Err(e)) => out.problems.push(call_problem(s.id(), &e)),
            Err(_) => out.problems.push(problem(&s, "timed out".into())),
        }
        Ok(out)
    }

    /// `lsp/rename`.
    pub async fn rename(
        &self,
        doc: &DocRef,
        at: Pos,
        new_name: &str,
        apply: bool,
    ) -> Result<EditResult, ErrorObject> {
        let (servers, text, uri, _rev) = self.prepare(doc, "renameProvider").await?;
        let s = servers
            .into_iter()
            .next()
            .ok_or_else(|| err(codes::LSP_UNSUPPORTED, "no server can rename"))?;
        let mut params = Self::position_params(&text, &uri, at, &s);
        params["newName"] = json!(new_name);
        let v = tokio::time::timeout(
            self.config.request_timeout,
            s.request("textDocument/rename", params),
        )
        .await
        .map_err(|_| {
            err(
                codes::LSP_SERVER_ERROR,
                format!("{} did not answer in time", s.id()),
            )
        })?
        .map_err(|e| err(codes::LSP_SERVER_ERROR, e.to_string()))?;
        let (files, host, failed) =
            self.workspace_edit(&doc.workspace, &s, &v, EditOrigin::Refactor);
        let mut out = EditResult {
            files,
            ..EditResult::default()
        };
        if apply {
            let mut applied = self.host.apply_edits(&doc.workspace, host).await;
            applied.failed.extend(failed);
            out.applied = Some(applied);
        }
        Ok(out)
    }

    /// Turn a `WorkspaceEdit` into the protocol's file edits and the host's,
    /// plus failures (resource operations, version mismatches).
    fn workspace_edit(
        &self,
        workspace: &str,
        server: &Server,
        edit: &Value,
        origin: EditOrigin,
    ) -> (Vec<FileEdits>, Vec<HostEdit>, Vec<ApplyFailure>) {
        let mut per_uri: Vec<(String, Option<i64>, Vec<Value>)> = Vec::new();
        let mut failed = Vec::new();
        if let Some(changes) = edit.get("documentChanges").and_then(Value::as_array) {
            for c in changes {
                if let Some(kind) = c.get("kind").and_then(Value::as_str) {
                    failed.push(ApplyFailure {
                        uri: c
                            .get("uri")
                            .or_else(|| c.get("oldUri"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        message: format!("file operations ({kind}) are not supported yet"),
                    });
                    continue;
                }
                let Some(uri) = c.pointer("/textDocument/uri").and_then(Value::as_str) else {
                    continue;
                };
                let version = c.pointer("/textDocument/version").and_then(Value::as_i64);
                let edits = c
                    .get("edits")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                per_uri.push((uri.to_owned(), version, edits));
            }
        } else if let Some(changes) = edit.get("changes").and_then(Value::as_object) {
            for (uri, edits) in changes {
                per_uri.push((
                    uri.clone(),
                    None,
                    edits.as_array().cloned().unwrap_or_default(),
                ));
            }
        }
        let mut conv = self.converter(server, workspace);
        let mut files = Vec::new();
        let mut host = Vec::new();
        for (uri, version, edits) in per_uri {
            let range_edits = conv.edits(&edits, &uri);
            let target = conv.target(&uri);
            let in_workspace = matches!(target, Target::Workspace { .. });
            files.push(FileEdits {
                target,
                uri: uri.clone(),
                edits: range_edits.clone(),
            });
            if !in_workspace {
                // Library sources, decompiled classes: read-only.
                failed.push(ApplyFailure {
                    uri,
                    message: "outside the workspace (read-only)".into(),
                });
                continue;
            }
            let Some(path) = uri_path(&uri) else {
                failed.push(ApplyFailure {
                    uri,
                    message: "not a file".into(),
                });
                continue;
            };
            let (expected_rev, mismatch) = {
                let st = self.state();
                match st.docs.get(&(workspace.to_owned(), path.clone())) {
                    Some(d) if d.source == Source::Buffer => (
                        Some(d.rev),
                        version.is_some_and(|v| v != i64::from(d.version)),
                    ),
                    _ => (None, false),
                }
            };
            if mismatch {
                failed.push(ApplyFailure {
                    uri,
                    message: "the file changed since the server computed the edit".into(),
                });
                continue;
            }
            host.push(HostEdit {
                path,
                uri,
                expected_rev,
                edits: range_edits,
                origin,
            });
        }
        (files, host, failed)
    }

    /// `lsp/codeActions`.
    pub async fn code_actions(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        range: TextRange,
        only: &[String],
    ) -> Result<CodeActionsResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "codeActionProvider").await?;
        let pushed: HashMap<String, Vec<Value>> = {
            let st = self.state();
            servers
                .iter()
                .map(|s| {
                    let raw = st
                        .raw_diagnostics
                        .get(&(doc.workspace.clone(), uri.clone(), s.id().to_owned()))
                        .cloned()
                        .unwrap_or_default();
                    (s.id().to_owned(), raw)
                })
                .collect()
        };
        let results = self
            .each(caller, "codeActions", None, servers, |s| {
                // The server's diagnostics on the range's lines.
                let (from, to) = (range.start.line, range.end.line);
                let diagnostics: Vec<Value> = pushed
                    .get(s.id())
                    .into_iter()
                    .flatten()
                    .filter(|d| {
                        let a = d
                            .pointer("/range/start/line")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                        let b = d
                            .pointer("/range/end/line")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32;
                        a <= to && b >= from
                    })
                    .cloned()
                    .collect();
                let mut context = json!({"diagnostics": diagnostics, "triggerKind": 1});
                if !only.is_empty() {
                    context["only"] = json!(only);
                }
                let params = json!({
                    "textDocument": {"uri": uri},
                    "range": text.range_to_lsp(range, s.encoding()),
                    "context": context,
                });
                async move {
                    s.request("textDocument/codeAction", params)
                        .await
                        .map_err(|e| e.to_string())
                }
            })
            .await?;
        let mut out = CodeActionsResult {
            rev,
            ..CodeActionsResult::default()
        };
        for (s, r) in results {
            match r {
                Ok(v) => {
                    let key = self.instance_key(&doc.workspace, &s);
                    for raw in v.as_array().cloned().unwrap_or_default() {
                        let title = raw
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let is_command = raw.get("command").is_some_and(Value::is_string);
                        let handle =
                            self.store_handle(&s, key.clone(), HandleKind::CodeAction, raw.clone());
                        out.actions.push(CodeAction {
                            handle,
                            title,
                            kind: (!is_command)
                                .then(|| raw.get("kind").and_then(Value::as_str).map(str::to_owned))
                                .flatten(),
                            preferred: raw
                                .get("isPreferred")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            disabled: raw
                                .pointer("/disabled/reason")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            server: s.id().to_owned(),
                        });
                    }
                }
                Err(m) => out.problems.push(problem(&s, m)),
            }
        }
        Ok(out)
    }

    /// `lsp/applyCodeAction`: resolve it if needed, apply its edit, run its
    /// command (applying the edits the server sends back meanwhile).
    pub async fn apply_code_action(
        &self,
        workspace: &str,
        handle: &str,
    ) -> Result<EditResult, ErrorObject> {
        let (server, mut raw, key) = self.handle(workspace, handle, HandleKind::CodeAction)?;
        let timeout = self.config.request_timeout;
        let is_command = raw.get("command").is_some_and(Value::is_string);
        if !is_command
            && raw.get("edit").is_none()
            && server.has_option("codeActionProvider", "resolveProvider")
        {
            raw = tokio::time::timeout(timeout, server.request("codeAction/resolve", raw.clone()))
                .await
                .map_err(|_| err(codes::LSP_SERVER_ERROR, "the server did not answer in time"))?
                .map_err(|e| err(codes::LSP_SERVER_ERROR, e.to_string()))?;
        }
        let mut out = EditResult::default();
        if let Some(edit) = raw.get("edit") {
            let (files, host, failed) =
                self.workspace_edit(workspace, &server, edit, EditOrigin::Refactor);
            let mut applied = self.host.apply_edits(workspace, host).await;
            applied.failed.extend(failed);
            out.files = files;
            out.applied = Some(applied);
        }
        let command = if is_command {
            Some(raw.clone())
        } else {
            raw.get("command").cloned()
        };
        if let Some(cmd) = command {
            let inst = self.state().instances.get(&key).cloned();
            if let Some(inst) = &inst {
                *inst.collected.lock().unwrap_or_else(|e| e.into_inner()) = Some(Vec::new());
            }
            let r = tokio::time::timeout(
                timeout,
                server.request(
                    "workspace/executeCommand",
                    json!({"command": cmd.get("command"), "arguments": cmd.get("arguments").cloned().unwrap_or(json!([]))}),
                ),
            )
            .await;
            let collected = inst
                .and_then(|i| i.collected.lock().unwrap_or_else(|e| e.into_inner()).take())
                .unwrap_or_default();
            for (files, applied) in collected {
                out.files.extend(files);
                let total = out.applied.get_or_insert_with(Applied::default);
                total.buffers += applied.buffers;
                total.files += applied.files;
                total.failed.extend(applied.failed);
            }
            match r {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => out.problems.push(call_problem(server.id(), &e)),
                Err(_) => out
                    .problems
                    .push(problem(&server, "the command timed out".into())),
            }
        }
        if out.applied.is_none() && out.problems.is_empty() {
            out.applied = Some(Applied::default());
        }
        Ok(out)
    }

    /// `lsp/format`.
    pub async fn format(
        &self,
        doc: &DocRef,
        range: Option<TextRange>,
        indent: impl Into<Indent>,
        apply: bool,
    ) -> Result<FormatResult, ErrorObject> {
        let indent = indent.into();
        let capability = if range.is_some() {
            "documentRangeFormattingProvider"
        } else {
            "documentFormattingProvider"
        };
        let (servers, text, uri, rev) = self.prepare(doc, capability).await?;
        let s = servers
            .into_iter()
            .next()
            .ok_or_else(|| err(codes::LSP_UNSUPPORTED, "no server can format"))?;
        // A formatter the project brings (Prettier) wins over the server's.
        if range.is_none()
            && let Some((formatter, bin)) = self.external_formatter(doc, s.def()).await
        {
            let before = text.to_string_lossless();
            let after = run_formatter(
                &formatter,
                &bin,
                &doc.path,
                &before,
                self.config.request_timeout,
            )
            .await?;
            let edits = minimal_edit(&text, &before, &after).into_iter().collect();
            return self
                .finish_format(doc, rev, uri, edits, formatter.name, apply)
                .await;
        }
        let (tab_size, insert_spaces) = match indent {
            Indent::Given {
                tab_size,
                insert_spaces,
            } => (tab_size, insert_spaces),
            Indent::FileOr {
                tab_size,
                insert_spaces,
            } => {
                let (path, body) = (doc.path.clone(), text.to_string_lossless());
                tokio::task::spawn_blocking(move || {
                    crate::indent::file_indent(&path, &body).resolve((tab_size, insert_spaces))
                })
                .await
                .unwrap_or((tab_size, insert_spaces))
            }
        };
        let options = json!({"tabSize": tab_size, "insertSpaces": insert_spaces, "trimTrailingWhitespace": true});
        let (method, params) = match range {
            Some(r) => (
                "textDocument/rangeFormatting",
                json!({"textDocument": {"uri": uri}, "range": text.range_to_lsp(r, s.encoding()), "options": options}),
            ),
            None => (
                "textDocument/formatting",
                json!({"textDocument": {"uri": uri}, "options": options}),
            ),
        };
        let v = tokio::time::timeout(self.config.request_timeout, s.request(method, params))
            .await
            .map_err(|_| {
                err(
                    codes::LSP_SERVER_ERROR,
                    format!("{} did not answer in time", s.id()),
                )
            })?
            .map_err(|e| err(codes::LSP_SERVER_ERROR, e.to_string()))?;
        let raw = v.as_array().cloned().unwrap_or_default();
        let mut conv = self.converter(&s, &doc.workspace);
        let edits = conv.edits(&raw, &uri);
        self.finish_format(doc, rev, uri, edits, s.id().to_owned(), apply)
            .await
    }

    /// The project's formatter for `doc` and its program, if `def` has one
    /// that handles the file and the project has it installed.
    async fn external_formatter(
        &self,
        doc: &DocRef,
        def: &ServerDef,
    ) -> Option<(crate::registry::ExternalFormatter, PathBuf)> {
        let formatter = def.formatter.clone()?;
        let options = self.host.server_options(&doc.workspace, def);
        if !formatter.handles(&doc.path, &options) {
            return None;
        }
        let top = self
            .roots(&doc.workspace)
            .into_iter()
            .map(|(_, p)| p)
            .find(|r| doc.path.starts_with(r))?;
        let (f, path) = (formatter.clone(), doc.path.clone());
        let bin = tokio::task::spawn_blocking(move || f.find(&path, &top))
            .await
            .ok()
            .flatten()?;
        Some((formatter, bin))
    }

    /// Report a formatting's `edits`, and apply them if asked.
    async fn finish_format(
        &self,
        doc: &DocRef,
        rev: u64,
        uri: String,
        edits: Vec<RangeEdit>,
        server: String,
        apply: bool,
    ) -> Result<FormatResult, ErrorObject> {
        let mut out = FormatResult {
            rev,
            edits: edits.clone(),
            server: Some(server),
            ..FormatResult::default()
        };
        if apply && !edits.is_empty() {
            let expected_rev = {
                let st = self.state();
                st.docs
                    .get(&(doc.workspace.clone(), doc.path.clone()))
                    .filter(|d| d.source == Source::Buffer)
                    .map(|_| rev)
            };
            out.applied = Some(
                self.host
                    .apply_edits(
                        &doc.workspace,
                        vec![HostEdit {
                            path: doc.path.clone(),
                            uri,
                            expected_rev,
                            edits,
                            origin: EditOrigin::Format,
                        }],
                    )
                    .await,
            );
        }
        Ok(out)
    }

    /// `lsp/inlayHints`.
    pub async fn inlay_hints(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        range: TextRange,
    ) -> Result<InlayHintsResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "inlayHintProvider").await?;
        let ws = doc.workspace.clone();
        let results = self
            .each(caller, "inlayHints", Some(doc.path.clone()), servers, |s| {
                let params = json!({"textDocument": {"uri": uri}, "range": text.range_to_lsp(range, s.encoding())});
                let mut conv = self.converter(&s, &ws);
                let uri = uri.clone();
                async move {
                    let v = s
                        .request("textDocument/inlayHint", params)
                        .await
                        .map_err(|e| e.to_string())?;
                    let hints: Option<Vec<lsp_types::InlayHint>> =
                        serde_json::from_value(v).map_err(|e| e.to_string())?;
                    Ok(hints
                        .unwrap_or_default()
                        .into_iter()
                        .map(|h| conv.inlay_hint(h, &uri))
                        .collect::<Vec<_>>())
                }
            })
            .await?;
        let mut out = InlayHintsResult {
            rev,
            ..InlayHintsResult::default()
        };
        for (s, r) in results {
            match r {
                Ok(h) => out.hints.extend(h),
                Err(m) => out.problems.push(problem(&s, m)),
            }
        }
        out.hints.sort_by_key(|h| h.at);
        Ok(out)
    }

    /// `lsp/semanticTokens`: from the first server that classifies.
    pub async fn semantic_tokens(
        &self,
        caller: Option<Caller>,
        doc: &DocRef,
        range: Option<TextRange>,
    ) -> Result<SemanticTokensResult, ErrorObject> {
        let (servers, text, uri, rev) = self.prepare(doc, "semanticTokensProvider").await?;
        let s = servers
            .into_iter()
            .next()
            .ok_or_else(|| err(codes::LSP_UNSUPPORTED, "no server classifies"))?;
        let ranged = range.is_some() && s.has_option("semanticTokensProvider", "range");
        let (method, params) = match range.filter(|_| ranged) {
            Some(r) => (
                "textDocument/semanticTokens/range",
                json!({"textDocument": {"uri": uri}, "range": text.range_to_lsp(r, s.encoding())}),
            ),
            None => (
                "textDocument/semanticTokens/full",
                json!({"textDocument": {"uri": uri}}),
            ),
        };
        let legend = s.token_legend();
        let mut conv = self.converter(&s, &doc.workspace);
        let uri2 = uri.clone();
        let results = self
            .each(
                caller,
                "semanticTokens",
                Some(doc.path.clone()),
                vec![Arc::clone(&s)],
                |s| {
                    let params = params.clone();
                    async move { s.request(method, params).await.map_err(|e| e.to_string()) }
                },
            )
            .await?;
        let mut out = SemanticTokensResult {
            rev,
            server: Some(s.id().to_owned()),
            ..SemanticTokensResult::default()
        };
        for (s, r) in results {
            match r {
                Ok(v) => {
                    let data: Vec<u32> = v
                        .get("data")
                        .and_then(|d| serde_json::from_value(d.clone()).ok())
                        .unwrap_or_default();
                    out.tokens = conv.semantic_tokens(&data, &uri2, &legend);
                }
                Err(m) => out.problems.push(problem(&s, m)),
            }
        }
        Ok(out)
    }

    /// `lsp/diagnostics`: pulled from servers that support it, plus what
    /// every server pushed. Servers may do both: rust-analyzer's own
    /// diagnostics are pulled while flycheck's (`cargo check` on save) are
    /// only pushed.
    pub async fn diagnostics(&self, doc: &DocRef) -> Result<DiagnosticsResult, ErrorObject> {
        let (servers, _text, uri, rev) = match self.prepare(doc, "textDocumentSync").await {
            Ok(x) => x,
            Err(e) if e.code == codes::LSP_UNSUPPORTED => {
                return Ok(DiagnosticsResult::default());
            }
            Err(e) => return Err(e),
        };
        let mut out = DiagnosticsResult {
            rev,
            ..DiagnosticsResult::default()
        };
        for s in servers {
            if s.has("diagnosticProvider") {
                let r = tokio::time::timeout(
                    self.config.request_timeout,
                    s.request(
                        "textDocument/diagnostic",
                        json!({"textDocument": {"uri": uri}}),
                    ),
                )
                .await;
                match r {
                    Ok(Ok(v)) if v.get("kind").and_then(Value::as_str) == Some("full") => {
                        let items: Vec<lsp_types::Diagnostic> = v
                            .get("items")
                            .and_then(|i| serde_json::from_value(i.clone()).ok())
                            .unwrap_or_default();
                        let mut conv = self.converter(&s, &doc.workspace);
                        out.diagnostics
                            .extend(items.into_iter().map(|d| conv.diagnostic(d, &uri)));
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => out.problems.push(call_problem(s.id(), &e)),
                    Err(_) => out.problems.push(problem(&s, "timed out".into())),
                }
            }
            let pushed = self
                .state()
                .diagnostics
                .get(&(doc.workspace.clone(), uri.clone(), s.id().to_owned()))
                .map(|d| d.diagnostics.clone())
                .unwrap_or_default();
            for d in pushed {
                if !out.diagnostics.contains(&d) {
                    out.diagnostics.push(d);
                }
            }
        }
        Ok(out)
    }

    /// Every pushed diagnostic set of `workspace`, with the `lsp/events` seq
    /// to resume from (`lsp/problems`). The seq is read first, so no event
    /// is missed; one that lands in between is in both, which is harmless.
    pub fn problems(&self, workspace: &str) -> ProblemsResult {
        let seq = self.events(workspace).head();
        ProblemsResult {
            seq,
            files: self.pushed_diagnostics(workspace),
        }
    }

    /// Every pushed diagnostic set of `workspace`.
    pub fn pushed_diagnostics(&self, workspace: &str) -> Vec<FileDiagnostics> {
        self.state()
            .diagnostics
            .iter()
            .filter(|((w, ..), _)| w == workspace)
            .map(|(_, d)| d.clone())
            .collect()
    }

    /// The running server of an instance, for language integrations' own
    /// requests (`java/…`) and tests.
    pub fn server_for(&self, workspace: &str, server: &str, root: &Path) -> Option<Arc<Server>> {
        self.state()
            .instances
            .get(&(workspace.to_owned(), server.to_owned(), root.to_path_buf()))
            .and_then(|i| i.server())
    }

    /// The project root `server` would serve `path` from in `workspace`
    /// (its root rule within the workspace root holding it), for hooks.
    pub fn project_root_of(&self, workspace: &str, server: &str, path: &Path) -> Option<PathBuf> {
        let top = self.top_of(workspace, path)?;
        let def = self.registry().get(server)?;
        Some(def.project_root(path, &top))
    }

    /// Coqo's data folder, if it has one: where it installs runtimes.
    pub fn data_dir(&self) -> Option<&Path> {
        self.config.data_dir.as_deref()
    }

    /// The workspace's roots, for hooks.
    pub fn workspace_roots(&self, workspace: &str) -> Vec<(RootId, PathBuf)> {
        self.roots(workspace)
    }

    /// Whether `server`'s instance for `root` runs and has said it is ready.
    pub fn is_ready(&self, workspace: &str, server: &str, root: &Path) -> bool {
        self.state()
            .instances
            .get(&(workspace.to_owned(), server.to_owned(), root.to_path_buf()))
            .is_some_and(|i| i.server().is_some() && i.status().state == Some(ServerState::Ready))
    }

    /// Tell `server`'s instance for `root` that `changes` happened, in
    /// order, whatever it registered to watch: for files Coqo
    /// itself writes where the workspace watcher doesn't look (build
    /// output), ADR 0041.
    pub fn notify_changed(
        &self,
        workspace: &str,
        server: &str,
        root: &Path,
        changes: &[(PathBuf, FileChange)],
    ) -> bool {
        let Some(s) = self.server_for(workspace, server, root) else {
            return false;
        };
        if changes.is_empty() {
            return true;
        }
        let events: Vec<Value> = changes
            .iter()
            .map(|(p, change)| {
                let kind = match change {
                    FileChange::Created => 1,
                    FileChange::Changed => 2,
                    FileChange::Deleted => 3,
                };
                json!({"uri": file_uri(p), "type": kind})
            })
            .collect();
        s.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": events}),
        );
        true
    }

    /// A hook's notice on the row of `server`'s instance for `root` (#819):
    /// what keeps it from fully working, as the server's own notices are.
    /// Like those, a new process of the server starts without it.
    pub fn say_notice(&self, workspace: &str, server: &str, root: &Path, notice: String) {
        let inst = self.instance_of(workspace, server, root);
        if let Some(inst) = inst {
            self.said_notice(&inst, Some(notice));
        }
    }

    /// Take back a notice [`say_notice`](Self::say_notice) set, if the row
    /// still shows it.
    pub fn unsay_notice(&self, workspace: &str, server: &str, root: &Path, notice: &str) {
        let Some(inst) = self.instance_of(workspace, server, root) else {
            return;
        };
        if inst.status().notice.as_deref() == Some(notice) {
            self.set_notice(&inst, None);
        }
    }

    fn instance_of(&self, workspace: &str, server: &str, root: &Path) -> Option<Arc<Instance>> {
        self.state()
            .instances
            .get(&(workspace.to_owned(), server.to_owned(), root.to_path_buf()))
            .cloned()
    }

    /// The process id of an instance, for tests.
    pub fn pid_of(&self, workspace: &str, server: &str, root: &Path) -> Option<u32> {
        self.state()
            .instances
            .get(&(workspace.to_owned(), server.to_owned(), root.to_path_buf()))
            .and_then(|i| i.status().pid)
    }

    // ---- notifications from servers -----------------------------------------------

    async fn on_notification(
        &self,
        inst: &Arc<Instance>,
        server: &Arc<Server>,
        method: &str,
        params: Value,
    ) {
        let ws = inst.key.0.clone();
        let root = inst.key.2.display().to_string();
        let mut claimed = false;
        if let Some(f) = inst.def.notice {
            let said = Said::Notification {
                method,
                params: &params,
            };
            if let Some(notice) = f(&said) {
                claimed = true;
                self.said_notice(inst, notice);
            }
        }
        if let Some(f) = inst.def.ask
            && let Some(ask) = f(&Said::Notification {
                method,
                params: &params,
            })
        {
            self.set_ask(inst, ask);
        }
        if let Some(f) = inst.def.remedy
            && let Some(need) = f(&Said::Notification {
                method,
                params: &params,
            })
        {
            self.remedy(inst, need);
        }
        match method {
            "textDocument/publishDiagnostics" => {
                let Some(uri) = params.get("uri").and_then(Value::as_str).map(str::to_owned) else {
                    return;
                };
                let raw: Vec<Value> = params
                    .get("diagnostics")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let items: Vec<lsp_types::Diagnostic> = raw
                    .iter()
                    .filter_map(|d| serde_json::from_value(d.clone()).ok())
                    .collect();
                let version = params.get("version").and_then(Value::as_i64);
                let mut conv = self.converter(server, &ws);
                let u = uri.clone();
                let diagnostics = tokio::task::spawn_blocking(move || {
                    items
                        .into_iter()
                        .map(|d| conv.diagnostic(d, &u))
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                let rev = {
                    let st = self.state();
                    uri_path(&uri)
                        .and_then(|p| st.docs.get(&(ws.clone(), p)))
                        .filter(|d| version.is_some_and(|v| v == i64::from(d.version)))
                        .map(|d| d.rev)
                };
                let fd = FileDiagnostics {
                    target: target(&uri, &self.roots(&ws), &server.def().virtual_schemes),
                    uri: uri.clone(),
                    server: server.id().to_owned(),
                    rev,
                    diagnostics,
                };
                let key = (ws.clone(), uri, server.id().to_owned());
                {
                    let mut st = self.state();
                    if fd.diagnostics.is_empty() {
                        st.diagnostics.remove(&key);
                        st.raw_diagnostics.remove(&key);
                    } else {
                        st.diagnostics.insert(key.clone(), fd.clone());
                        st.raw_diagnostics.insert(key, raw);
                    }
                }
                self.emit(&ws, LspEvent::Diagnostics(fd));
            }
            "$/progress" => {
                let token = match params.get("token") {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                    None => return,
                };
                let value = params.get("value").cloned().unwrap_or_default();
                let kind = value.get("kind").and_then(Value::as_str).unwrap_or("");
                let (progress, done, now_busy) = {
                    let mut s = inst.status();
                    s.progress_seq += 1;
                    let seq = s.progress_seq;
                    let (_, entry) = s.progress.entry(token.clone()).or_insert_with(|| {
                        (
                            seq,
                            Progress {
                                token: token.clone(),
                                title: String::new(),
                                message: None,
                                percentage: None,
                            },
                        )
                    });
                    if let Some(t) = value.get("title").and_then(Value::as_str) {
                        entry.title = t.to_owned();
                    }
                    if let Some(m) = value.get("message").and_then(Value::as_str) {
                        entry.message = Some(m.to_owned());
                    }
                    if let Some(p) = value.get("percentage").and_then(Value::as_u64) {
                        entry.percentage = Some(p as u32);
                    }
                    let progress = entry.clone();
                    let done = kind == "end";
                    if done {
                        s.progress.remove(&token);
                    }
                    (progress, done, s.busy(&inst.def))
                };
                self.emit(
                    &ws,
                    LspEvent::Progress {
                        server: inst.def.id.clone(),
                        root,
                        progress,
                        done,
                    },
                );
                let state = inst.status().state;
                if now_busy && state == Some(ServerState::Ready) {
                    self.set_state(inst, ServerState::Indexing, None);
                } else if !now_busy && state == Some(ServerState::Indexing) {
                    self.set_state(inst, ServerState::Ready, None);
                }
            }
            m if inst
                .def
                .ready
                .as_ref()
                .is_some_and(|r| r.matches(m, &params)) =>
            {
                inst.status().signalled = true;
                self.settle(inst);
                if let Some(me) = self.me.upgrade() {
                    for hook in &self.config.hooks {
                        hook.ready(&me, &inst.key.0, &inst.def.id, &inst.key.2);
                    }
                }
            }
            "window/showMessage" => {
                let level = match params.get("type").and_then(Value::as_u64) {
                    Some(1) => MessageLevel::Error,
                    Some(2) => MessageLevel::Warning,
                    Some(3) => MessageLevel::Info,
                    _ => MessageLevel::Log,
                };
                let text = params
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                // An error it shows the user is what keeps it from working
                // ("Failed to load workspaces"), unless it says more in its
                // own words: the row says so until it restarts (#522).
                let first = inst.status().notice.is_none();
                if level == MessageLevel::Error && !claimed && first && !text.trim().is_empty() {
                    self.set_notice(inst, Some(format!("{}: {}", inst.def.id, text.trim())));
                }
                self.emit(
                    &ws,
                    LspEvent::Message {
                        server: inst.def.id.clone(),
                        root,
                        level,
                        text,
                    },
                );
            }
            _ => {}
        }
    }

    /// A notice `inst`'s definition read from what it said: set (or
    /// cleared), unless the definition keeps the first cause it said
    /// ([`ServerDef::notice_keeps_cause`](crate::registry::ServerDef::notice_keeps_cause))
    /// and one is already shown.
    fn said_notice(&self, inst: &Instance, notice: Option<String>) {
        if notice.is_some() && inst.def.notice_keeps_cause && inst.status().notice.is_some() {
            return;
        }
        self.set_notice(inst, notice);
    }

    /// Set (or clear) `inst`'s question, telling followers when it changed.
    /// Provide `need`, which `inst` said it lacks, then restart its server
    /// with it (#687). Once per need, workspace and server; a failure is
    /// the instance's notice.
    fn remedy(&self, inst: &Arc<Instance>, need: crate::runtimes::Requirement) {
        let once = (inst.key.0.clone(), inst.def.id.clone(), format!("{need:?}"));
        if !self.state().remedied.insert(once) {
            return;
        }
        let Some(mgr) = self.me.upgrade() else {
            return;
        };
        let inst = Arc::clone(inst);
        tokio::spawn(async move {
            let (ws, id) = (inst.key.0.clone(), inst.def.id.clone());
            tracing::info!(workspace = %ws, server = %id, need = ?need, "a language server lacks what Coqo can provide");
            let provided = tokio::select! {
                r = provide_needs(&mgr, &inst, vec![need]) => r,
                () = inst.stop.cancelled() => return,
            };
            match provided {
                Ok(()) if mgr.is_enabled(&ws, &id) => {
                    let _ = mgr.stop(&ws, &id).await;
                    if let Err(e) = mgr.start(&ws, &id).await {
                        tracing::warn!(workspace = %ws, server = %id, error = %e.message, "a language server did not restart");
                    }
                }
                Ok(()) => {}
                Err(why) => mgr.said_notice(&inst, Some(why)),
            }
        });
    }

    fn set_ask(&self, inst: &Instance, ask: Option<coqo_protocol::methods::lsp::Ask>) {
        let (state, restarts, message) = {
            let mut s = inst.status();
            if s.ask == ask {
                return;
            }
            s.ask.clone_from(&ask);
            (
                s.state.unwrap_or(ServerState::Starting),
                s.restarts,
                s.notice.clone(),
            )
        };
        self.emit(
            &inst.key.0,
            LspEvent::State {
                server: inst.def.id.clone(),
                root: inst.key.2.display().to_string(),
                state,
                message,
                restarts,
            },
        );
    }

    /// Set (or clear) `inst`'s notice, telling followers when it changed.
    fn set_notice(&self, inst: &Instance, notice: Option<String>) {
        let (state, restarts) = {
            let mut s = inst.status();
            if s.notice == notice {
                return;
            }
            s.notice.clone_from(&notice);
            (s.state.unwrap_or(ServerState::Starting), s.restarts)
        };
        if let Some(n) = &notice {
            tracing::warn!(server = %inst.def.id, notice = %n, "a language server reports a problem");
        }
        self.emit(
            &inst.key.0,
            LspEvent::State {
                server: inst.def.id.clone(),
                root: inst.key.2.display().to_string(),
                state,
                message: notice,
                restarts,
            },
        );
    }

    /// Whether `inst` is stalled: starting or loading, it has said nothing
    /// for `after`. Tells followers when that changes.
    fn check_stall(&self, inst: &Instance, after: Duration) {
        let silent = inst
            .log
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|l| l.silent_for());
        let (state, restarts, changed) = {
            let mut s = inst.status();
            let loading = matches!(s.state, Some(ServerState::Starting | ServerState::Indexing));
            let stalled = loading && silent.is_some_and(|d| d >= after);
            let changed = s.stalled != stalled;
            s.stalled = stalled;
            (
                s.state.unwrap_or(ServerState::Starting),
                s.restarts,
                changed,
            )
        };
        if !changed {
            return;
        }
        let stalled = inst.status().stalled;
        if stalled {
            tracing::warn!(server = %inst.def.id, root = %inst.key.2.display(), "a language server has said nothing for a while");
        }
        self.emit(
            &inst.key.0,
            LspEvent::State {
                server: inst.def.id.clone(),
                root: inst.key.2.display().to_string(),
                state,
                message: None,
                restarts,
            },
        );
    }

    /// An `Indexing` instance that is no longer busy is `Ready`.
    fn settle(&self, inst: &Instance) {
        let (state, busy) = {
            let s = inst.status();
            (s.state, s.busy(&inst.def))
        };
        if state == Some(ServerState::Indexing) && !busy {
            self.set_state(inst, ServerState::Ready, None);
        }
    }

    async fn on_apply_edit(
        &self,
        inst: &Arc<Instance>,
        server: &Arc<Server>,
        params: Value,
    ) -> Value {
        let ws = inst.key.0.clone();
        let Some(edit) = params.get("edit") else {
            return json!({"applied": false, "failureReason": "no edit"});
        };
        let (files, host, failed) = self.workspace_edit(&ws, server, edit, EditOrigin::Refactor);
        let mut applied = self.host.apply_edits(&ws, host).await;
        applied.failed.extend(failed);
        let ok = applied.failed.is_empty();
        let reason = applied.failed.first().map(|f| f.message.clone());
        if let Some(c) = inst
            .collected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            c.push((files, applied));
        }
        match reason {
            None if ok => json!({"applied": true}),
            reason => json!({"applied": false, "failureReason": reason}),
        }
    }
}

fn problem(s: &Server, message: String) -> ServerProblem {
    ServerProblem {
        server: s.id().to_owned(),
        message,
    }
}

/// Whether go-to answer `v` is a document only its server can show (a
/// class in a jar) with no place in it: plain locations, one of them the
/// empty range at the document's start (#1044).
///
/// That is JDT LS's "default location for the class file", which it
/// answers when it knows the class and not where the declaration is in
/// its text. It does so for a class whose jar got its sources during this
/// very request (it downloads and attaches them while it answers): the
/// declaration was resolved before the sources were there, and the URI and
/// the text are already the sources'. The jump then landed on line 1, the
/// licence comment. The same request again is answered from the attached
/// sources, with the name's range.
fn unplaced(v: &Value) -> bool {
    let one = |l: &Value| {
        let zero = |p: &str| {
            let at = |k: &str| {
                l.pointer(&format!("/range/{p}/{k}"))
                    .and_then(Value::as_u64)
            };
            at("line") == Some(0) && at("character") == Some(0)
        };
        l.get("uri")
            .and_then(Value::as_str)
            .is_some_and(|u| !u.starts_with("file:"))
            && zero("start")
            && zero("end")
    };
    match v {
        Value::Array(ls) => ls.iter().any(one),
        l => one(l),
    }
}

/// The first `word` (a whole identifier) in `range` of `text` that is
/// code: not in a comment, a string or a character literal (#966).
fn name_in(text: &str, range: TextRange, word: &str) -> Option<TextRange> {
    let t = Text::new(text);
    let (start, end) = (t.offset(range.start), t.offset(range.end).min(text.len()));
    let span = text.get(start..end)?;
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let bytes = span.as_bytes();
    let mut i = 0;
    while i < span.len() {
        let rest = &span[i..];
        if rest.starts_with("/*") {
            i += rest.find("*/").map_or(rest.len(), |e| e + 2);
        } else if rest.starts_with("//") {
            i += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with('"') || rest.starts_with('\'') {
            let quote = bytes[i];
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != quote && bytes[j] != b'\n' {
                j += if bytes[j] == b'\\' { 2 } else { 1 };
            }
            i = (j + 1).min(span.len());
        } else {
            let c = rest.chars().next()?;
            if is_word(c) {
                let len = rest.find(|c: char| !is_word(c)).unwrap_or(rest.len());
                if &rest[..len] == word {
                    return Some(TextRange::new(t.pos(start + i), t.pos(start + i + len)));
                }
                i += len;
            } else {
                i += c.len_utf8();
            }
        }
    }
    None
}

/// The word around byte `col` of `line`.
fn word_at(line: &str, col: usize) -> (usize, usize) {
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut col = col.min(line.len());
    while !line.is_char_boundary(col) {
        col -= 1;
    }
    let start = line[..col]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map_or(col, |(i, _)| i);
    let end = line[col..]
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map_or(line.len(), |(i, _)| col + i);
    (start, end)
}

/// `didOpen` `key` in `inst` unless it is open there already.
fn open_in(st: &mut State, key: &DocKey, inst: &Instance, server: &Server) {
    let Some(doc) = st.docs.get_mut(key) else {
        return;
    };
    doc.used = Instant::now();
    if doc.open_in.contains(&inst.key) || !key.1.starts_with(&inst.key.2) {
        return;
    }
    doc.open_in.insert(inst.key.clone());
    if !server.wants_open_close() {
        return;
    }
    let language = inst.def.language_of(&key.1).unwrap_or("plaintext");
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": doc.uri,
            "languageId": language,
            "version": doc.version,
            "text": doc.text.to_string_lossless(),
        }}),
    );
}

fn close_in(st: &State, doc: &Doc) {
    for k in &doc.open_in {
        if let Some(s) = st.instances.get(k).and_then(|i| i.server())
            && s.wants_open_close()
        {
            s.notify(
                "textDocument/didClose",
                json!({"textDocument": {"uri": doc.uri}}),
            );
        }
    }
}

/// The sink of one instance's sessions: notifications are handled in order
/// by one task per session.
struct Sink {
    manager: Weak<LspManager>,
    instance: Arc<Instance>,
    queue: mpsc::UnboundedSender<(Arc<Server>, String, Value)>,
}

impl ServerSink for Sink {
    fn notification(&self, server: &Arc<Server>, method: &str, params: Value) {
        let _ = self
            .queue
            .send((Arc::clone(server), method.to_owned(), params));
    }

    fn apply_edit(&self, server: Arc<Server>, params: Value) -> BoxFuture<Value> {
        let manager = self.manager.clone();
        let inst = Arc::clone(&self.instance);
        Box::pin(async move {
            match manager.upgrade() {
                Some(m) => m.on_apply_edit(&inst, &server, params).await,
                None => json!({"applied": false, "failureReason": "shutting down"}),
            }
        })
    }
}

/// Run one instance: resolve its command, spawn it under the supervisor,
/// and run a session on each process instance until it is stopped or the
/// supervisor gives up.
/// Run `formatter` (`bin`) on `text` of `path` and return what it prints.
/// It runs in the folder holding the project's `node_modules` (or Composer's
/// `vendor`), so its config files are found.
async fn run_formatter(
    formatter: &crate::registry::ExternalFormatter,
    bin: &Path,
    path: &Path,
    text: &str,
    timeout: Duration,
) -> Result<String, ErrorObject> {
    use tokio::io::AsyncWriteExt as _;
    let fail = |m: String| err(codes::LSP_SERVER_ERROR, format!("{}: {m}", formatter.name));
    let cwd = bin
        .ancestors()
        .find(|d| {
            d.file_name()
                .is_some_and(|n| n == "node_modules" || n == "vendor")
        })
        .and_then(Path::parent)
        .or_else(|| path.parent())
        .unwrap_or_else(|| Path::new("/"))
        .to_path_buf();
    let mut child = tokio::process::Command::new(bin)
        .args(formatter.args_for(path))
        .current_dir(cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| fail(format!("cannot start {}: {e}", bin.display())))?;
    let mut stdin = child.stdin.take().ok_or_else(|| fail("no stdin".into()))?;
    let input = text.to_owned();
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(input.as_bytes()).await;
    });
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| fail(format!("took longer than {timeout:?}")))?
        .map_err(|e| fail(e.to_string()))?;
    let _ = writer.await;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let first = why
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("failed");
        return Err(fail(first.trim().to_owned()));
    }
    String::from_utf8(out.stdout).map_err(|_| fail("printed text that is not UTF-8".into()))
}

/// One edit turning `before` (whose positions `text` knows) into `after`:
/// the changed middle, so marks outside it stay put. `None` if equal.
fn minimal_edit(text: &Text, before: &str, after: &str) -> Option<RangeEdit> {
    if before == after {
        return None;
    }
    let mut start = before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !before.is_char_boundary(start) || !after.is_char_boundary(start) {
        start -= 1;
    }
    let max = before.len().min(after.len()) - start;
    let mut suffix = before
        .bytes()
        .rev()
        .zip(after.bytes().rev())
        .take(max)
        .take_while(|(a, b)| a == b)
        .count();
    while !before.is_char_boundary(before.len() - suffix)
        || !after.is_char_boundary(after.len() - suffix)
    {
        suffix -= 1;
    }
    Some(RangeEdit {
        range: TextRange {
            start: text.pos(start),
            end: text.pos(before.len() - suffix),
        },
        text: after[start..after.len() - suffix].to_owned(),
    })
}

/// Lines a launcher prints that say nothing about why a server stopped.
fn is_launcher_noise(line: &str) -> bool {
    let l = line.trim_start();
    l.starts_with("IJ_JAVA_OPTIONS=")
        || l.starts_with("idea.config.path=")
        || l.starts_with("Log file:")
        || l.starts_with("WARNING:")
        || l.contains("has been deprecated")
}

/// The last line on `stderr` that says something: a server's last words.
fn last_words(stderr: &VecDeque<String>) -> Option<String> {
    stderr
        .iter()
        .rev()
        .find(|l| !is_launcher_noise(l))
        .or_else(|| stderr.back())
        .cloned()
}

/// `what (exit): last words`.
fn exit_message(what: &str, exit: Option<String>, said: Option<String>) -> String {
    let exit = exit.unwrap_or_else(|| "unknown".into());
    match said {
        Some(line) => format!("{what} ({exit}): {line}"),
        None => format!("{what} ({exit})"),
    }
}

/// Keep `inst`'s last stderr lines, and its notices from them.
fn follow_stderr(
    mgr: &Weak<LspManager>,
    inst: &Arc<Instance>,
    mut events: tokio::sync::broadcast::Receiver<ChildEvent>,
) {
    let (mgr, inst) = (mgr.clone(), Arc::clone(inst));
    tokio::spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(e) => e,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            let out = match event {
                ChildEvent::Output(out) => out,
                // Its output has all been read by now.
                ChildEvent::Exited { instance, .. } => {
                    inst.exited.send_replace(Some(instance));
                    continue;
                }
                _ => continue,
            };
            let line = out.line.trim();
            if out.stream != OutputStream::Stderr || line.is_empty() {
                continue;
            }
            if inst.def.expired.is_some_and(|f| f(line)) {
                inst.status().expired = Some(line.to_owned());
            }
            if let Some(log) = inst.log.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                log.stderr(line);
            }
            {
                let mut s = inst.status();
                if s.stderr.len() == STDERR_TAIL {
                    s.stderr.pop_front();
                }
                s.stderr.push_back(line.to_owned());
            }
            if let Some(f) = inst.def.notice
                && let Some(notice) = f(&Said::Stderr(line))
                && let Some(m) = mgr.upgrade()
            {
                m.said_notice(&inst, notice);
            }
            if let Some(f) = inst.def.ask
                && let Some(ask) = f(&Said::Stderr(line))
                && let Some(m) = mgr.upgrade()
            {
                m.set_ask(&inst, ask);
            }
        }
    });
}

/// Provide what `inst` needs before it starts ([`LspHost::provide`]),
/// showing its progress on the instance, and removing it after.
async fn provide(
    mgr: &Arc<LspManager>,
    inst: &Arc<Instance>,
    program: &Path,
) -> Result<(), String> {
    let needs = {
        let (d, root, program) = (
            Arc::clone(&inst.def),
            inst.key.2.clone(),
            program.to_path_buf(),
        );
        let data = mgr.config.data_dir.clone();
        let options = mgr.host.server_options(&inst.key.0, &inst.def);
        tokio::task::spawn_blocking(move || {
            d.requirements(
                &program,
                &ConfigContext {
                    root: &root,
                    data_dir: data.as_deref(),
                    options: &options,
                },
            )
        })
        .await
        .unwrap_or_default()
    };
    provide_needs(mgr, inst, needs).await
}

/// Provide `needs` for `inst`, showing the progress on it.
async fn provide_needs(
    mgr: &Arc<LspManager>,
    inst: &Arc<Instance>,
    needs: Vec<crate::runtimes::Requirement>,
) -> Result<(), String> {
    if needs.is_empty() {
        return Ok(());
    }
    let weak = Arc::downgrade(mgr);
    let shown = Arc::clone(inst);
    let progress: ProvideProgress = Arc::new(move |p: Progress| {
        let Some(m) = weak.upgrade() else { return };
        let p = Progress {
            token: PROVIDE_TOKEN.to_owned(),
            ..p
        };
        // First in line: it is what the row shows.
        shown
            .status()
            .progress
            .insert(PROVIDE_TOKEN.to_owned(), (0, p.clone()));
        m.emit(
            &shown.key.0,
            LspEvent::Progress {
                server: shown.def.id.clone(),
                root: shown.key.2.display().to_string(),
                progress: p,
                done: false,
            },
        );
    });
    let result = mgr
        .host
        .provide(&inst.key.0, &inst.def, needs, progress)
        .await;
    let ended = inst.status().progress.remove(PROVIDE_TOKEN);
    if let Some((_, p)) = ended {
        mgr.emit(
            &inst.key.0,
            LspEvent::Progress {
                server: inst.def.id.clone(),
                root: inst.key.2.display().to_string(),
                progress: p,
                done: true,
            },
        );
    }
    result
}

/// What [`run`] leaves an instance to do next.
enum Next {
    /// It is down (stopped, failed, missing) or was stopped.
    Done,
    /// Its program has expired (#817): look for its server again.
    Again,
}

/// How long the stderr of a process that ended may take to be read to its
/// end, before deciding whether it said its build has expired.
const EXIT_READ: Duration = Duration::from_secs(5);

async fn drive(mgr: Arc<LspManager>, inst: Arc<Instance>) {
    while let Next::Again = run(Arc::clone(&mgr), Arc::clone(&inst)).await {}
}

/// Whether process `instance` of `inst`, which has ended, said its build
/// has expired: decided once its stderr has been read to the end (its
/// exit), or after [`EXIT_READ`].
async fn said_expired(inst: &Instance, instance: u32) -> bool {
    if inst.def.expired.is_none() {
        return false;
    }
    let mut exited = inst.exited.subscribe();
    let _ = tokio::time::timeout(
        EXIT_READ,
        exited.wait_for(|e| e.is_some_and(|n| n >= instance)),
    )
    .await;
    inst.status().expired.is_some()
}

/// Resolve `inst`'s server and run it until it is down or stopped, or its
/// program has expired.
async fn run(mgr: Arc<LspManager>, inst: Arc<Instance>) -> Next {
    let weak = Arc::downgrade(&mgr);
    mgr.set_state(&inst, ServerState::Starting, None);
    let folders = mgr.project_folders(&inst.key.0, Some(&inst.key.2));
    let resolution = mgr.resolution(&inst.def, folders).await;
    let note = resolution.expired_note(&inst.def).map(|(text, _)| text);
    let Some(program) = resolution.program.clone() else {
        // The expired copy skipped says why, more than where else it was
        // looked for.
        let why =
            note.unwrap_or_else(|| format!("not installed: tried {}", resolution.tried.join(", ")));
        mgr.set_state(&inst, ServerState::Missing, Some(why.clone()));
        inst.phase.send_replace(Phase::Down(why));
        return Next::Done;
    };
    // The user's own pick, or Coqo's install, that has expired: said, not
    // run, and not replaced behind the user's back (#817).
    if resolution.runs_expired() {
        let why = note.unwrap_or_else(|| format!("{} has expired", program.display()));
        mgr.set_state(&inst, ServerState::Failed, Some(why.clone()));
        inst.phase.send_replace(Phase::Down(why));
        return Next::Done;
    }
    let def = Arc::clone(&inst.def);
    // What it needs first (#687): a managed runtime, a file to check.
    if def.may_need() {
        // Stopped meanwhile: the install is dropped, and its staging
        // folder is cleaned up by the next one.
        let provided = tokio::select! {
            r = provide(&mgr, &inst, &program) => r,
            () = inst.stop.cancelled() => return Next::Done,
        };
        if let Err(why) = provided {
            tracing::warn!(server = %def.id, why = %why, "a language server's needs were not met");
            mgr.set_state(&inst, ServerState::Failed, Some(why.clone()));
            inst.phase.send_replace(Phase::Down(why));
            return Next::Done;
        }
    }
    // The hooks' work before the process starts (#819: the Kotlin class
    // folders JDT LS's `.classpath` names, made again before its import).
    if !mgr.config.hooks.is_empty() {
        let hooks = mgr.config.hooks.clone();
        let (ws, id, root) = (inst.key.0.clone(), def.id.clone(), inst.key.2.clone());
        let _ = tokio::task::spawn_blocking(move || {
            for hook in &hooks {
                hook.starting(&ws, &id, &root);
            }
        })
        .await;
    }
    let resolved = program.clone();
    // How this instance runs: its arguments may depend on its root (JDT
    // LS's `-data`, #465) and on the program found.
    let launch = {
        let (d, root) = (Arc::clone(&def), inst.key.2.clone());
        let data = mgr.config.data_dir.clone();
        let options = mgr.host.server_options(&inst.key.0, &def);
        tokio::task::spawn_blocking(move || {
            d.launched(
                &program,
                &ConfigContext {
                    root: &root,
                    data_dir: data.as_deref(),
                    options: &options,
                },
            )
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    };
    let launch = match launch {
        Ok(l) => l,
        Err(why) => {
            tracing::warn!(server = %def.id, why = %why, "a language server cannot run");
            mgr.set_state(&inst, ServerState::Failed, Some(why.clone()));
            inst.phase.send_replace(Phase::Down(why));
            return Next::Done;
        }
    };
    // Its log, begun afresh (#516); a watchdog for silence while it starts
    // or loads the project.
    let log = Arc::new(ServerLog::begin(
        mgr.config.data_dir.as_deref(),
        &def.id,
        &crate::lang::project_folder(&inst.key.2),
    ));
    *inst.log.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&log));
    let started_as = std::iter::once(launch.program.display().to_string())
        .chain(launch.args.iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let watchdog = inst.stop.child_token();
    let _watchdog = watchdog.clone().drop_guard();
    if let Some(after) = mgr.config.stall_after {
        let (weak, inst) = (weak.clone(), Arc::clone(&inst));
        let tick = (after / 4).max(Duration::from_millis(20));
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = tokio::time::sleep(tick) => {}
                    () = watchdog.cancelled() => return,
                }
                let Some(m) = weak.upgrade() else { return };
                m.check_stall(&inst, after);
            }
        });
    }
    let mut spec = ChildSpec::new(def.id.clone(), launch.program.into_os_string())
        .args(launch.args)
        .current_dir(inst.key.2.clone())
        .stdio(ChildStdio::Protocol)
        .restart(mgr.config.restart)
        .stop_timeout(mgr.config.shutdown_timeout);
    for (k, v) in launch.env {
        spec = spec.env(k, v);
    }
    let mut handle = match mgr.supervisor.spawn(spec) {
        Ok(h) => h,
        Err(e) => {
            let why = format!("cannot start: {e}");
            mgr.set_state(&inst, ServerState::Failed, Some(why.clone()));
            inst.phase.send_replace(Phase::Down(why));
            return Next::Done;
        }
    };
    let status = handle.watch_status();
    // A new child: its processes are numbered from 0 again.
    inst.exited.send_replace(None);
    inst.status().expired = None;
    follow_stderr(&weak, &inst, handle.subscribe());
    // Cancelled once the server was asked to shut down (or is to be
    // stopped before it started): then the process group is stopped.
    let kill = CancellationToken::new();
    let mut io_rx = {
        let (tx, rx) = mpsc::unbounded_channel();
        let stop = kill.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    io = handle.next_io() => match io {
                        Some(io) => { if tx.send(io).is_err() { break; } }
                        None => break,
                    },
                    () = stop.cancelled() => {
                        handle.stop().await;
                        break;
                    }
                }
            }
        });
        rx
    };
    // Its build has expired (#817): it is not restarted.
    let mut expired = false;
    loop {
        let io = tokio::select! {
            io = io_rx.recv() => io,
            () = inst.stop.cancelled() => None,
        };
        let Some(io) = io else { break };
        let process = io.instance;
        let generation = mgr.generations.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let st = status.borrow().clone();
            let mut s = inst.status();
            s.pid = st.pid();
            s.restarts = st.restarts;
            s.progress.clear();
            s.signalled = false;
            // A new process says again what keeps it from working.
            s.notice = None;
            s.ask = None;
        }
        log.restart(&started_as);
        mgr.set_state(&inst, ServerState::Starting, None);
        let (conn, incoming) =
            Connection::start_logged(io.stdout, io.stdin, Some(Arc::clone(&log)));
        let (queue, mut notes) = mpsc::unbounded_channel::<(Arc<Server>, String, Value)>();
        let sink = Arc::new(Sink {
            manager: weak.clone(),
            instance: Arc::clone(&inst),
            queue,
        });
        {
            let weak = weak.clone();
            let inst = Arc::clone(&inst);
            tokio::spawn(async move {
                while let Some((server, method, params)) = notes.recv().await {
                    let Some(m) = weak.upgrade() else { return };
                    m.on_notification(&inst, &server, &method, params).await;
                }
            });
        }
        let folders: Vec<PathBuf> = mgr.roots(&inst.key.0).into_iter().map(|(_, p)| p).collect();
        // Its configuration for this root, from the options as set now: a
        // settings change applies when the server (re)starts.
        let options = mgr.host.server_options(&inst.key.0, &def);
        let configured = def.configured(&ConfigContext {
            root: &inst.key.2,
            data_dir: mgr.config.data_dir.as_deref(),
            options: &options,
        });
        let started = Server::start(
            Arc::clone(&def),
            configured,
            inst.key.2.clone(),
            folders,
            generation,
            Arc::clone(&conn),
            incoming,
            sink,
        );
        let server = tokio::select! {
            r = started => r,
            () = inst.stop.cancelled() => break,
        };
        let server = match server {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(server = %def.id, error = %e, "a language server did not initialize");
                // Wait for the process to go; the supervisor restarts it,
                // unless its build has expired.
                conn.closed().await;
                // A server that exits before it answers `initialize` says
                // why on its way out (#818): its exit code and last words,
                // as for a later exit.
                let message = if matches!(e, StartError::Initialize(CallError::Closed)) {
                    let mut reaped = status.clone();
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        reaped.wait_for(|s| !matches!(s.state, ChildState::Running { .. })),
                    )
                    .await;
                    let exit = status.borrow().last_exit.map(|e| e.to_string());
                    let said = last_words(&inst.status().stderr);
                    exit_message("exited during initialize", exit, said)
                } else {
                    e.to_string()
                };
                inst.status().message = Some(message);
                if said_expired(&inst, process).await {
                    expired = true;
                    break;
                }
                continue;
            }
        };
        // Open every document of its root: the live text, unsaved edits
        // included (a restart resyncs here).
        {
            let mut st = mgr.state();
            let keys: Vec<DocKey> = st
                .docs
                .keys()
                .filter(|(w, p)| {
                    *w == inst.key.0 && p.starts_with(&inst.key.2) && def.language_of(p).is_some()
                })
                .cloned()
                .collect();
            for d in st.docs.values_mut() {
                d.open_in.remove(&inst.key);
            }
            // Roots added or removed while it initialized (#867).
            if let Some(roots) = st.workspaces.get(&inst.key.0) {
                let folders: Vec<PathBuf> = roots.iter().map(|(_, p)| p.clone()).collect();
                server.set_folders(&folders);
            }
            inst.phase.send_replace(Phase::Up(Arc::clone(&server)));
            for k in keys {
                open_in(&mut st, &k, &inst, &server);
            }
        }
        let busy = inst.status().busy(&def);
        mgr.set_state(
            &inst,
            if busy {
                ServerState::Indexing
            } else {
                ServerState::Ready
            },
            None,
        );
        // The ready signal may have arrived meanwhile, before the state was
        // `Indexing` for it to end.
        if busy {
            mgr.settle(&inst);
        }
        tokio::select! {
            () = server.closed() => {}
            () = inst.stop.cancelled() => {
                server.shutdown(mgr.config.shutdown_timeout).await;
                break;
            }
        }
        if inst.stop.is_cancelled() {
            break;
        }
        // It exited on its own.
        inst.phase.send_replace(Phase::Waiting);
        clear_diagnostics(&mgr, &inst);
        // Its pipes close before the supervisor reaps it: wait for that, for
        // the exit status.
        let mut reaped = status.clone();
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            reaped.wait_for(|s| !matches!(s.state, ChildState::Running { .. })),
        )
        .await;
        if said_expired(&inst, process).await {
            expired = true;
            break;
        }
        let exit = status.borrow().last_exit.map(|e| e.to_string());
        let restarts = status.borrow().restarts;
        let said = {
            let mut s = inst.status();
            s.pid = None;
            s.restarts = restarts + 1;
            s.progress.clear();
            last_words(&s.stderr)
        };
        tracing::warn!(server = %def.id, root = %inst.key.2.display(), exit = ?exit, "a language server exited; restarting");
        mgr.set_state(
            &inst,
            ServerState::Restarting,
            Some(exit_message("exited", exit, said)),
        );
    }
    kill.cancel();
    clear_diagnostics(&mgr, &inst);
    inst.status().pid = None;
    if inst.stop.is_cancelled() {
        let mut st = status.clone();
        let _ = tokio::time::timeout(
            mgr.config.shutdown_timeout * 2,
            st.wait_for(|s| s.state.is_terminal()),
        )
        .await;
        mgr.set_state(&inst, ServerState::Stopped, None);
        inst.phase.send_replace(Phase::Down("stopped".into()));
    } else if expired {
        // Stopped before the supervisor's next try, then looked for again
        // without this copy.
        let mut st = status.clone();
        let _ = tokio::time::timeout(
            mgr.config.shutdown_timeout * 2,
            st.wait_for(|s| s.state.is_terminal()),
        )
        .await;
        let said = inst.status().expired.take().unwrap_or_default();
        tracing::warn!(server = %def.id, program = %resolved.display(), said = %said, "a language server's build has expired; looking for another copy");
        mgr.mark_expired(&resolved);
        // What the expired copy said on its way out is not the next one's.
        inst.status().message = None;
        inst.phase.send_replace(Phase::Waiting);
        return Next::Again;
    } else {
        let gave_up = matches!(status.borrow().state, ChildState::Failed);
        let why = if gave_up {
            // Keep what it said last: that is the reason.
            match inst.status().message.clone() {
                Some(m) => format!("{m} (it kept crashing)"),
                None => "it kept crashing; start it again".to_owned(),
            }
        } else {
            "it exited".to_owned()
        };
        // It stays listed as Failed, with what it said (a missing Node.js,
        // #625), until it is started again (`start` replaces an instance
        // that is down). Forgetting it here showed its language as
        // sleeping, with nothing said.
        mgr.set_state(&inst, ServerState::Failed, Some(why.clone()));
        inst.phase.send_replace(Phase::Down(why));
    }
    Next::Done
}

fn clear_diagnostics(mgr: &LspManager, inst: &Instance) {
    let gone: Vec<FileDiagnostics> = {
        let mut st = mgr.state();
        let keys: Vec<_> = st
            .diagnostics
            .keys()
            .filter(|(w, uri, s)| {
                *w == inst.key.0
                    && *s == inst.def.id
                    && uri_path(uri).is_some_and(|p| p.starts_with(&inst.key.2))
            })
            .cloned()
            .collect();
        for k in &keys {
            st.raw_diagnostics.remove(k);
        }
        keys.iter()
            .filter_map(|k| st.diagnostics.remove(k))
            .collect()
    };
    for mut d in gone {
        d.diagnostics.clear();
        d.rev = None;
        mgr.emit(&inst.key.0, LspEvent::Diagnostics(d));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Pos, TextRange, name_in, unplaced, word_at};

    /// Only a class with no place in it is asked for again (#1044).
    #[test]
    fn only_a_class_without_a_place_is_unplaced() {
        let at = |uri: &str, line: u32, end: u32| {
            json!({"uri": uri, "range": {
                "start": {"line": line, "character": 0},
                "end": {"line": line, "character": end},
            }})
        };
        let class = "jdt://contents/spring-context.jar/org.acme/Service.java?=app";
        // JDT LS's answer in the macOS run.
        assert!(unplaced(&json!([at(class, 0, 0)])));
        assert!(unplaced(&at(class, 0, 0)));
        // A place in the class, a file, a link, nothing.
        assert!(!unplaced(&json!([at(class, 47, 7)])));
        assert!(!unplaced(&json!([at(class, 0, 7)])));
        assert!(!unplaced(&json!([at("file:///a/Service.java", 0, 0)])));
        let zero =
            json!({"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}});
        assert!(!unplaced(
            &json!([{"targetUri": class, "targetRange": zero, "targetSelectionRange": zero}])
        ));
        assert!(!unplaced(&Value::Null));
        assert!(!unplaced(&json!([])));
    }

    #[test]
    fn words_around_a_column() {
        assert_eq!(word_at("let fooBar = 1", 6), (4, 10));
        // #966: a member's name, past its Javadoc and annotations.
        let src = "class S {\n    /**\n     * capitalize(\"a\") = \"A\"\n     * {@link #capitalize}\n     */\n    @Deprecated(since = \"capitalize\") // capitalize\n    public static String capitalize(final String str) {\n        return str;\n    }\n}\n";
        let member = TextRange::new(Pos::new(1, 4), Pos::new(8, 5));
        assert_eq!(
            name_in(src, member, "capitalize"),
            Some(TextRange::new(Pos::new(6, 25), Pos::new(6, 35)))
        );
        // A word only part of another, or only in comments: none.
        assert_eq!(name_in(src, member, "capital"), None);
        assert_eq!(
            name_in(
                "/** x */\nint y;",
                TextRange::new(Pos::new(0, 0), Pos::new(1, 6)),
                "x"
            ),
            None
        );
        assert_eq!(word_at("let fooBar = 1", 10), (4, 10));
        assert_eq!(word_at("x", 0), (0, 1));
        assert_eq!(word_at("  ", 1), (1, 1));
    }
}
