// SPDX-License-Identifier: Apache-2.0

//! `run/*`: run configurations and their runs (ADR 0066, #1315).
//!
//! A run is one configuration running in one workspace (a worktree), keyed
//! by (workspace, configuration name), in one of the daemon's terminals:
//! `/bin/sh -c` with the pre-run step first, in the configured directory,
//! with the env file, the inline env and `PORT`. So it outlives the UI,
//! keeps the daemon busy like any terminal, and the UI shows its output as
//! it shows a terminal's. One run is kept per key, the latest.
//!
//! - [`config`]: reading and writing `.coqo/run.toml`, merging the
//!   configurations saved in Coqo.
//! - [`store`]: the configurations saved in Coqo, per project.
//! - [`trust`]: the `.coqo/run.toml` contents the user trusts, by hash.
//! - [`detect`]: configurations suggested by the worktree's build files
//!   (`run/detect`, #1319), saved only when the user accepts one.
//! - [`output`]: each run's output as plain text lines, for agents.
//! - [`tools`]: the agents' tools (`run_list`, `run_start`, `run_stop`,
//!   `run_logs`, `run_wait_ready`; #1320), daemon MCP tools.
//!
//! Stopping sends SIGTERM to the run's process group and SIGKILL after
//! [`STOP_GRACE`]. A removed workspace's runs stop and are forgotten. Every
//! route takes the daemon token only.

pub mod config;
pub mod detect;
pub mod output;
pub mod store;
pub mod tools;
pub mod trust;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coqo_protocol::methods::codes;
use coqo_protocol::methods::run::{
    self as proto, ConfigsParams, MoveParams, RUN_INVALID_CONFIG, RUN_START_FAILED,
    RUN_UNKNOWN_CONFIG, RUN_UNTRUSTED, RunAgent, RunConfigs, RunDetected, RunEvent, RunInfo,
    RunList, RunParams, RunSource, RunState, SaveParams, TrustParams,
};
use coqo_protocol::methods::terminal::TermSize;
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, Router, SeqLog};
use tokio_util::sync::CancellationToken;

use crate::terminal::{SpawnSpec, Stop, Terminal, Terminals};
use crate::workspace::WorkspaceService;

use config::{Config, Loaded, PORT_VAR, WORKTREE_VAR};
use output::OutputLog;
use store::RunStore;
use trust::TrustStore;

/// How long a stopped run has to exit after SIGTERM before SIGKILL.
pub const STOP_GRACE: Duration = Duration::from_secs(5);

/// The size a run's terminal starts with; the first view resizes it.
const START_SIZE: TermSize = TermSize {
    cols: 120,
    rows: 32,
};

/// Events kept for `run/changes` resumes.
const LOG_CAPACITY: usize = 256;

type Key = (WorkspaceId, String);

/// One run and its terminal.
#[derive(Debug)]
struct Entry {
    info: RunInfo,
    terminal: Terminal,
    /// `run/stop` or `run/restart` asked it to end: its exit is "stopped".
    stopping: bool,
    /// Its output as lines, for agents.
    output: Arc<OutputLog>,
    /// The configuration's `ready` pattern when it started.
    ready: Option<String>,
}

/// A run as the agents' tools see it: its state, its output, and how to
/// tell it is ready or has ended.
#[derive(Clone, Debug)]
pub struct RunHandle {
    pub info: RunInfo,
    pub output: Arc<OutputLog>,
    pub terminal: Terminal,
    /// The configuration's `ready` pattern when it started.
    pub ready: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    runs: HashMap<Key, Entry>,
    /// The last port each key had, offered again while it is free.
    ports: HashMap<Key, u16>,
    /// One lock per key, so starts, stops and restarts of a run go one at
    /// a time.
    ops: HashMap<Key, Arc<tokio::sync::Mutex<()>>>,
}

/// The run service. See the module docs.
#[derive(Debug)]
pub struct RunService {
    workspaces: Arc<WorkspaceService>,
    terminals: Terminals,
    trust: TrustStore,
    /// The configurations saved in Coqo; `Err` says why the database
    /// would not open.
    store: Arc<Result<RunStore, String>>,
    /// One edit of a project's configurations at a time.
    edits: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    log: Arc<SeqLog<RunEvent>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(RUN_INVALID_CONFIG, message)
}

impl RunService {
    /// The service, its trust store in `data_dir/run/trust.json` and the
    /// configurations saved in Coqo in the global database at `db`. Runs
    /// are the daemon's `terminals`.
    pub fn new(
        workspaces: Arc<WorkspaceService>,
        terminals: Terminals,
        data_dir: &Path,
        db: &Path,
    ) -> Arc<Self> {
        let store = RunStore::open(db);
        if let Err(e) = &store {
            tracing::warn!(error = %e, "run configurations saved in Coqo are unavailable");
        }
        Arc::new(Self {
            workspaces,
            terminals,
            trust: TrustStore::open(data_dir.join("run").join("trust.json")),
            store: Arc::new(store),
            edits: tokio::sync::Mutex::new(()),
            state: Mutex::new(State::default()),
            // Numbered from the start time, as terminal ids are, so a
            // client resuming from an earlier daemon's seq gets a gap.
            log: Arc::new(SeqLog::starting_after(
                now_ms().saturating_mul(1000),
                LOG_CAPACITY,
            )),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stop and forget the runs of workspaces that are removed, as
    /// `closings` reports them, until `shutdown`.
    pub fn follow_removals(
        self: &Arc<Self>,
        mut closings: tokio::sync::broadcast::Receiver<WorkspaceId>,
        shutdown: CancellationToken,
    ) {
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let id = tokio::select! {
                    () = shutdown.cancelled() => return,
                    id = closings.recv() => id,
                };
                let id = match id {
                    Ok(id) => id,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                };
                let Some(this) = this.upgrade() else { return };
                // A closed workspace keeps its runs; a removed one is gone.
                let gone = this
                    .workspaces
                    .get(WorkspaceParams { id: id.clone() })
                    .await
                    .is_err_and(|e| e.code == codes::UNKNOWN_WORKSPACE);
                if gone {
                    this.forget_workspace(&id);
                }
            }
        });
    }

    /// Stop `workspace`'s runs, close their terminals and forget them.
    pub fn forget_workspace(&self, workspace: &WorkspaceId) {
        let gone: Vec<(Key, Entry)> = {
            let mut st = self.lock();
            st.ports.retain(|(w, _), _| w != workspace);
            st.ops.retain(|(w, _), _| w != workspace);
            let keys: Vec<Key> = st
                .runs
                .keys()
                .filter(|(w, _)| w == workspace)
                .cloned()
                .collect();
            let gone: Vec<(Key, Entry)> = keys
                .into_iter()
                .filter_map(|k| st.runs.remove(&k).map(|e| (k, e)))
                .collect();
            for ((w, config), _) in &gone {
                self.log.publish(RunEvent::Removed {
                    workspace: w.clone(),
                    config: config.clone(),
                });
            }
            gone
        };
        for (_, entry) in gone {
            self.terminals.close(entry.terminal.id());
        }
    }

    /// The workspace and its worktree root (its first root).
    async fn workspace(&self, id: &WorkspaceId) -> Result<(WorkspaceInfo, PathBuf), ErrorObject> {
        let info = self
            .workspaces
            .get(WorkspaceParams { id: id.clone() })
            .await?;
        let root = info
            .roots
            .first()
            .map(|r| PathBuf::from(&r.path))
            .ok_or_else(|| ErrorObject::internal("the workspace has no root"))?;
        Ok((info, root))
    }

    /// The workspace's configurations, read now: its file's, then the
    /// project's saved in Coqo.
    async fn load(&self, info: &WorkspaceInfo, root: &Path) -> Result<Loaded, ErrorObject> {
        let home = home(info, root);
        let project = Self::trust_key(info, root);
        let root = root.to_path_buf();
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || {
            let mut loaded = config::load(&root, &home);
            match store.as_ref() {
                Ok(store) => match store.list(&project) {
                    Ok(saved) => loaded.merge(saved),
                    Err(e) => loaded.problems.push(coqo_problem(&e)),
                },
                Err(e) => loaded.problems.push(coqo_problem(e)),
            }
            loaded
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("reading run configurations failed: {e}")))
    }

    /// Run `f` on the store, on a blocking thread.
    async fn with_store<R: Send + 'static>(
        &self,
        f: impl FnOnce(&RunStore) -> Result<R, String> + Send + 'static,
    ) -> Result<R, ErrorObject> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || match store.as_ref() {
            Ok(store) => f(store),
            Err(e) => Err(e.clone()),
        })
        .await
        .map_err(|e| ErrorObject::internal(e.to_string()))?
        .map_err(|e| ErrorObject::new(codes::IO_ERROR, format!("run configurations: {e}")))
    }

    /// The key trust is kept under: the project, or the folder.
    fn trust_key(info: &WorkspaceInfo, root: &Path) -> String {
        info.project
            .as_ref()
            .map_or_else(|| root.to_string_lossy().into_owned(), |p| p.id.clone())
    }

    /// `run/configs`.
    pub async fn configs(&self, p: ConfigsParams) -> Result<RunConfigs, ErrorObject> {
        let (info, root) = self.workspace(&p.workspace).await?;
        self.answer(&info, &root).await
    }

    /// The configurations as `run/configs` answers them.
    async fn answer(&self, info: &WorkspaceInfo, root: &Path) -> Result<RunConfigs, ErrorObject> {
        let loaded = self.load(info, root).await?;
        let key = Self::trust_key(info, root);
        let trust = loaded
            .shared
            .clone()
            .filter(|t| !self.trust.is_trusted(&key, &t.hash));
        let file = loaded.file.as_ref().map(|f| {
            f.strip_prefix(root).map_or_else(
                |_| f.to_string_lossy().into_owned(),
                |rel| rel.to_string_lossy().into_owned(),
            )
        });
        Ok(RunConfigs {
            configs: loaded.wire(),
            problems: loaded.problems,
            root: root.to_string_lossy().into_owned(),
            file,
            trust,
        })
    }

    /// `run/detect`: suggestions from the worktree's build files, without
    /// the ones the project has. Reads only.
    pub async fn detect(&self, p: ConfigsParams) -> Result<RunDetected, ErrorObject> {
        let (info, root) = self.workspace(&p.workspace).await?;
        let loaded = self.load(&info, &root).await?;
        let existing: Vec<(String, String, String)> = loaded
            .configs
            .iter()
            .map(|f| {
                (
                    f.config.name.clone(),
                    f.config.command.clone(),
                    f.config.cwd().to_owned(),
                )
            })
            .collect();
        let found = tokio::task::spawn_blocking(move || detect::detect(&root))
            .await
            .map_err(|e| {
                ErrorObject::internal(format!("detecting run configurations failed: {e}"))
            })?;
        Ok(RunDetected {
            suggestions: detect::fresh(found, &existing),
        })
    }

    /// `run/save`.
    pub async fn save(&self, p: SaveParams) -> Result<RunConfigs, ErrorObject> {
        let (info, root) = self.workspace(&p.workspace).await?;
        let _edit = self.edits.lock().await;
        let config = Config::from_spec(p.config);
        config.check().map_err(invalid)?;
        let loaded = self.load(&info, &root).await?;
        let from = match &p.previous {
            Some(previous) => match loaded.get(previous) {
                Some(found) => Some((previous.clone(), found.source)),
                None => {
                    return Err(ErrorObject::new(
                        RUN_UNKNOWN_CONFIG,
                        format!("no run configuration named {previous:?}"),
                    ));
                }
            },
            None => None,
        };
        if p.previous.as_deref() != Some(config.name.as_str()) && loaded.get(&config.name).is_some()
        {
            return Err(invalid(format!(
                "a run configuration named {:?} exists already",
                config.name
            )));
        }
        let project = Self::trust_key(&info, &root);
        // Where it goes is written first, then it leaves where it was: a
        // failure in between never loses it.
        let in_file = |source| (source == RunSource::File).then_some(());
        if p.to_file {
            let replaced = from
                .as_ref()
                .and_then(|(name, source)| in_file(*source).map(|()| name.as_str()));
            self.write_file(&info, &root, &loaded, replaced, Some(&config))
                .await?;
            if let Some((previous, RunSource::Coqo)) = from {
                self.with_store(move |s| s.remove(&project, &previous).map(drop))
                    .await?;
            }
        } else {
            let replaced = from
                .as_ref()
                .filter(|(_, source)| *source == RunSource::Coqo)
                .map(|(name, _)| name.clone());
            self.with_store(move |s| s.save(&project, replaced.as_deref(), &config))
                .await?;
            if let Some((previous, RunSource::File)) = &from {
                self.write_file(&info, &root, &loaded, Some(previous), None)
                    .await?;
            }
        }
        self.answer(&info, &root).await
    }

    /// `run/move`.
    pub async fn move_config(&self, p: MoveParams) -> Result<RunConfigs, ErrorObject> {
        let (info, root) = self.workspace(&p.workspace).await?;
        let _edit = self.edits.lock().await;
        let loaded = self.load(&info, &root).await?;
        let from = match p.to {
            RunSource::File => RunSource::Coqo,
            RunSource::Coqo => RunSource::File,
        };
        let Some(found) = loaded.get(&p.config).filter(|f| f.source == from).cloned() else {
            return Err(ErrorObject::new(
                RUN_UNKNOWN_CONFIG,
                format!("no run configuration named {:?} to move", p.config),
            ));
        };
        let project = Self::trust_key(&info, &root);
        let config = found.config;
        match p.to {
            RunSource::File => {
                self.write_file(&info, &root, &loaded, None, Some(&config))
                    .await?;
                let name = config.name.clone();
                self.with_store(move |s| s.remove(&project, &name).map(drop))
                    .await?;
            }
            RunSource::Coqo => {
                // Saved first: a failure leaves it in the file, never lost.
                let saved = config.clone();
                self.with_store(move |s| s.save(&project, None, &saved))
                    .await?;
                self.write_file(&info, &root, &loaded, Some(&config.name), None)
                    .await?;
            }
        }
        self.answer(&info, &root).await
    }

    /// `run/delete`.
    pub async fn delete(&self, p: RunParams) -> Result<RunConfigs, ErrorObject> {
        let (info, root) = self.workspace(&p.workspace).await?;
        let _edit = self.edits.lock().await;
        let project = Self::trust_key(&info, &root);
        let name = p.config.clone();
        let removed = self.with_store(move |s| s.remove(&project, &name)).await?;
        if !removed {
            return Err(ErrorObject::new(
                RUN_UNKNOWN_CONFIG,
                format!("no run configuration named {:?} is saved in Coqo", p.config),
            ));
        }
        self.answer(&info, &root).await
    }

    /// Change the worktree's `.coqo/run.toml`: drop `remove`, append `add`.
    /// A checkout without the file starts it from the main checkout's (the
    /// one it listed), so nothing it showed goes away. Coqo's own edit of
    /// content the user trusted (or of none) stays trusted.
    async fn write_file(
        &self,
        info: &WorkspaceInfo,
        root: &Path,
        loaded: &Loaded,
        remove: Option<&str>,
        add: Option<&Config>,
    ) -> Result<(), ErrorObject> {
        let key = Self::trust_key(info, root);
        let trusted = loaded
            .shared
            .as_ref()
            .is_none_or(|t| self.trust.is_trusted(&key, &t.hash));
        let source = loaded.file.clone();
        let target = root.join(proto::SHARED_FILE);
        let (remove, add) = (remove.map(str::to_owned), add.cloned());
        let bytes = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let text = match &source {
                Some(path) => std::fs::read_to_string(path)
                    .map_err(|e| format!("cannot read {}: {e}", path.display()))?,
                None => String::new(),
            };
            let text = config::edit_file(&text, remove.as_deref(), add.as_ref())?;
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&target, &text)
                .map_err(|e| format!("cannot write {}: {e}", target.display()))?;
            Ok(text.into_bytes())
        })
        .await
        .map_err(|e| ErrorObject::internal(e.to_string()))?
        .map_err(invalid)?;
        if trusted {
            self.trust.trust(&key, &config::hash(&bytes)).map_err(|e| {
                ErrorObject::new(codes::IO_ERROR, format!("cannot save trust: {e}"))
            })?;
        }
        Ok(())
    }

    /// `run/trust`.
    pub async fn trust(&self, p: TrustParams) -> Result<(), ErrorObject> {
        let (info, root) = self.workspace(&p.workspace).await?;
        if p.hash.len() != 64 || !p.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ErrorObject::invalid_params("`hash` is a SHA-256 in hex"));
        }
        let key = Self::trust_key(&info, &root);
        self.trust
            .trust(&key, &p.hash.to_ascii_lowercase())
            .map_err(|e| ErrorObject::new(codes::IO_ERROR, format!("cannot save trust: {e}")))
    }

    fn op_lock(&self, key: &Key) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(self.lock().ops.entry(key.clone()).or_default())
    }

    fn current(&self, key: &Key) -> Option<RunInfo> {
        self.lock().runs.get(key).map(|e| e.info.clone())
    }

    /// `run/start`.
    pub async fn start(self: &Arc<Self>, p: RunParams) -> Result<RunInfo, ErrorObject> {
        self.start_as(p, None).await
    }

    /// Start a run for `agent` (the user's when `None`). The trust check is
    /// the same: a file's configuration the user has not trusted is
    /// refused with [`RUN_UNTRUSTED`], whoever asks.
    pub async fn start_as(
        self: &Arc<Self>,
        p: RunParams,
        agent: Option<RunAgent>,
    ) -> Result<RunInfo, ErrorObject> {
        let key = (p.workspace.clone(), p.config.clone());
        let op = self.op_lock(&key);
        let _op = op.lock().await;
        self.start_locked(key, agent).await
    }

    async fn start_locked(
        self: &Arc<Self>,
        key: Key,
        agent: Option<RunAgent>,
    ) -> Result<RunInfo, ErrorObject> {
        if let Some(info) = self.current(&key).filter(|i| i.state.is_running()) {
            return Ok(info);
        }
        let (info, root) = self.workspace(&key.0).await?;
        let loaded = self.load(&info, &root).await?;
        let Some(found) = loaded.get(&key.1).cloned() else {
            let problem = loaded
                .problems
                .iter()
                .find(|pr| pr.config.as_deref() == Some(key.1.as_str()));
            return Err(match problem {
                Some(pr) => invalid(format!("{}: {}: {}", pr.file, key.1, pr.message)),
                None => ErrorObject::new(
                    RUN_UNKNOWN_CONFIG,
                    format!("no run configuration named {:?}", key.1),
                ),
            });
        };
        if found.source == RunSource::File
            && let Some(request) = &loaded.shared
            && !self
                .trust
                .is_trusted(&Self::trust_key(&info, &root), &request.hash)
        {
            return Err(ErrorObject::new(
                RUN_UNTRUSTED,
                format!(
                    "{} is not trusted yet: its commands run once you trust them",
                    proto::SHARED_FILE
                ),
            )
            .with_data(request));
        }
        let config = found.config;
        let prepared = {
            let root = root.clone();
            let config = config.clone();
            tokio::task::spawn_blocking(move || prepare(&root, &config))
                .await
                .map_err(|e| ErrorObject::internal(format!("preparing the run failed: {e}")))??
        };
        let port = if config.wants_port() {
            Some(self.pick_port(&key)?)
        } else {
            None
        };
        let port_text = port.map(|p| p.to_string()).unwrap_or_default();
        let output = Arc::new(OutputLog::new());
        let tap = Arc::clone(&output);
        let mut spec = SpawnSpec::command("/bin/sh")
            .arg("-c")
            .arg(config.script())
            .cwd(&prepared.cwd)
            .size(START_SIZE)
            .title(config.name.clone())
            .tap(move |bytes| tap.feed(bytes));
        for (k, v) in prepared.env {
            spec = spec.env(k, v);
        }
        let worktree = root.to_string_lossy().into_owned();
        for (k, v) in &config.env {
            let v = v
                .replace(PORT_VAR, &port_text)
                .replace(WORKTREE_VAR, &worktree);
            spec = spec.env(k, v);
        }
        // `${WORKTREE}` in the command and `before` is the shell's.
        spec = spec.env("WORKTREE", &worktree);
        if let Some(port) = port {
            spec = spec.env("PORT", port.to_string());
        }
        let terminal = self
            .terminals
            .spawn(spec)
            .map_err(|e| ErrorObject::new(RUN_START_FAILED, e.to_string()))?;
        let run = RunInfo {
            workspace: key.0.clone(),
            config: key.1.clone(),
            terminal: terminal.id(),
            port,
            state: RunState::Running,
            started_at_ms: now_ms(),
            ended_at_ms: None,
            command: config.command.clone(),
            cwd: prepared.cwd.to_string_lossy().into_owned(),
            agent,
        };
        let old = {
            let mut st = self.lock();
            if let Some(port) = port {
                st.ports.insert(key.clone(), port);
            }
            let old = st.runs.insert(
                key.clone(),
                Entry {
                    info: run.clone(),
                    terminal: terminal.clone(),
                    stopping: false,
                    output,
                    ready: config.ready.clone(),
                },
            );
            self.log.publish(RunEvent::Changed { run: run.clone() });
            old
        };
        // The previous run's output goes with it.
        if let Some(old) = old {
            self.terminals.close(old.terminal.id());
        }
        self.watch(key, terminal);
        Ok(run)
    }

    /// Mark the run ended when its process exits.
    fn watch(self: &Arc<Self>, key: Key, terminal: Terminal) {
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            let code = terminal.wait().await;
            if let Some(this) = this.upgrade() {
                this.ended(&key, &terminal, code);
            }
        });
    }

    /// The run of `key` on `terminal` ended with `code`: record it once.
    fn ended(&self, key: &Key, terminal: &Terminal, code: Option<i32>) {
        let mut st = self.lock();
        let Some(entry) = st.runs.get_mut(key) else {
            return;
        };
        if entry.terminal.id() != terminal.id() || !entry.info.state.is_running() {
            return;
        }
        entry.info.state = if entry.stopping {
            RunState::Stopped
        } else {
            RunState::Exited { code }
        };
        entry.info.ended_at_ms = Some(now_ms());
        let run = entry.info.clone();
        self.log.publish(RunEvent::Changed { run });
    }

    /// `run/stop`.
    pub async fn stop(self: &Arc<Self>, p: RunParams) -> Result<RunInfo, ErrorObject> {
        let key = (p.workspace, p.config);
        let op = self.op_lock(&key);
        let _op = op.lock().await;
        self.stop_locked(&key).await
    }

    async fn stop_locked(&self, key: &Key) -> Result<RunInfo, ErrorObject> {
        let terminal = {
            let mut st = self.lock();
            let entry = st.runs.get_mut(key).ok_or_else(|| {
                ErrorObject::new(
                    RUN_UNKNOWN_CONFIG,
                    format!("{:?} has not run in this workspace", key.1),
                )
            })?;
            if !entry.info.state.is_running() {
                return Ok(entry.info.clone());
            }
            entry.stopping = true;
            entry.terminal.clone()
        };
        terminal.stop(Stop::Terminate(STOP_GRACE));
        let code = terminal.wait().await;
        self.ended(key, &terminal, code);
        self.current(key)
            .ok_or_else(|| ErrorObject::internal("the run went away while it stopped"))
    }

    /// `run/restart`.
    pub async fn restart(self: &Arc<Self>, p: RunParams) -> Result<RunInfo, ErrorObject> {
        self.restart_as(p, None).await
    }

    /// Restart a run for `agent` (the user's when `None`).
    pub async fn restart_as(
        self: &Arc<Self>,
        p: RunParams,
        agent: Option<RunAgent>,
    ) -> Result<RunInfo, ErrorObject> {
        let key = (p.workspace, p.config);
        let op = self.op_lock(&key);
        let _op = op.lock().await;
        if self.current(&key).is_some_and(|i| i.state.is_running()) {
            self.stop_locked(&key).await?;
        }
        self.start_locked(key, agent).await
    }

    /// The run of `config` in `workspace`, if it has run in this daemon.
    pub fn handle(&self, workspace: &WorkspaceId, config: &str) -> Option<RunHandle> {
        let st = self.lock();
        let entry = st.runs.get(&(workspace.clone(), config.to_owned()))?;
        Some(RunHandle {
            info: entry.info.clone(),
            output: Arc::clone(&entry.output),
            terminal: entry.terminal.clone(),
            ready: entry.ready.clone(),
        })
    }

    /// The runs of `workspace`.
    pub fn runs_of(&self, workspace: &WorkspaceId) -> Vec<RunInfo> {
        self.list()
            .runs
            .into_iter()
            .filter(|r| &r.workspace == workspace)
            .collect()
    }

    /// `run/clear`.
    pub fn clear(&self, p: &RunParams) -> Result<(), ErrorObject> {
        let st = self.lock();
        let entry = st
            .runs
            .get(&(p.workspace.clone(), p.config.clone()))
            .ok_or_else(|| {
                ErrorObject::new(
                    RUN_UNKNOWN_CONFIG,
                    format!("{:?} has not run in this workspace", p.config),
                )
            })?;
        entry.terminal.clear();
        entry.output.clear();
        Ok(())
    }

    /// `run/list`.
    pub fn list(&self) -> RunList {
        let st = self.lock();
        let mut runs: Vec<RunInfo> = st.runs.values().map(|e| e.info.clone()).collect();
        runs.sort_by(|a, b| (&a.workspace, &a.config).cmp(&(&b.workspace, &b.config)));
        RunList {
            runs,
            seq: self.log.head(),
        }
    }

    /// A free port for `key`: the one it had, if nothing took it, else a
    /// new one from the OS that no other run has.
    fn pick_port(&self, key: &Key) -> Result<u16, ErrorObject> {
        let (last, taken) = {
            let st = self.lock();
            let taken: HashSet<u16> = st
                .ports
                .iter()
                .filter(|(k, _)| *k != key)
                .map(|(_, p)| *p)
                .collect();
            (st.ports.get(key).copied(), taken)
        };
        if let Some(port) = last
            && !taken.contains(&port)
            && TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
        {
            return Ok(port);
        }
        for _ in 0..32 {
            let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .and_then(|l| l.local_addr())
                .map_err(|e| ErrorObject::new(RUN_START_FAILED, format!("no free port: {e}")))?
                .port();
            if !taken.contains(&port) {
                return Ok(port);
            }
        }
        Err(ErrorObject::new(RUN_START_FAILED, "no free port"))
    }
}

/// What a run needs from disk before it starts.
#[derive(Debug)]
struct Prepared {
    cwd: PathBuf,
    env: Vec<(String, String)>,
}

/// Resolve the directory (inside the root) and read the env file.
fn prepare(root: &Path, config: &config::Config) -> Result<Prepared, ErrorObject> {
    let canonical_root = root
        .canonicalize()
        .map_err(|e| invalid(format!("{}: {e}", root.display())))?;
    let cwd = canonical_root
        .join(config.cwd())
        .canonicalize()
        .map_err(|e| invalid(format!("{}: directory {}: {e}", config.name, config.cwd())))?;
    if !cwd.starts_with(&canonical_root) {
        return Err(invalid(format!(
            "{}: directory {} is outside the worktree",
            config.name,
            config.cwd()
        )));
    }
    if !cwd.is_dir() {
        return Err(invalid(format!(
            "{}: {} is not a directory",
            config.name,
            config.cwd()
        )));
    }
    let env = match &config.env_file {
        None => Vec::new(),
        Some(file) => {
            let path = canonical_root.join(file);
            let text = std::fs::read_to_string(&path)
                .map_err(|e| invalid(format!("{}: env file {file}: {e}", config.name)))?;
            config::parse_env_file(&text)
        }
    };
    Ok(Prepared { cwd, env })
}

/// Whether git tracks `file` (relative) in the worktree `dir`.
/// The project's own folder, which lends its `.coqo/run.toml` to a
/// worktree whose checkout has none (ADR 0066): the repository's main
/// checkout, a bare repository's git directory, or the workspace's folder
/// outside a repository.
fn home(info: &WorkspaceInfo, root: &Path) -> PathBuf {
    match &info.project {
        Some(p) => PathBuf::from(p.main_worktree.as_deref().unwrap_or(&p.id)),
        None => root.to_path_buf(),
    }
}

/// A problem reading the configurations saved in Coqo.
fn coqo_problem(message: &str) -> proto::RunProblem {
    proto::RunProblem {
        file: "coqo".into(),
        config: None,
        message: format!("the run configurations saved in Coqo are unavailable: {message}"),
    }
}

/// Register `run/*` and `run/changes`. Daemon token only.
pub fn register(router: Router, svc: Arc<RunService>) -> Router {
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Configs, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.configs(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Start, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.start(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Stop, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.stop(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Restart, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.restart(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Clear, _, _>(Access::daemon(), move |_, p| {
        let result = s.clear(&p);
        async move { result }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Trust, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.trust(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Detect, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.detect(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Save, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.save(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Move, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.move_config(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::Delete, _, _>(Access::daemon(), move |_, p| {
        let s = Arc::clone(&s);
        async move { s.delete(p).await }
    });
    let s = Arc::clone(&svc);
    let router = router.method_with::<proto::List, _, _>(Access::daemon(), move |_, _| {
        let list = s.list();
        async move { Ok(list) }
    });
    router.topic_with::<proto::Changes, _, _>(Access::daemon(), move |_, _, since| {
        let result = svc.log.subscribe(since);
        async move { result }
    })
}
