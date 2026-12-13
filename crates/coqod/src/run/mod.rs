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
//! - [`config`]: reading `.coqo/run.toml` and `.coqo/run.local.toml`.
//! - [`trust`]: the shared files the user trusts, by content hash.
//!
//! Stopping sends SIGTERM to the run's process group and SIGKILL after
//! [`STOP_GRACE`]. A removed workspace's runs stop and are forgotten. Every
//! route takes the daemon token only.

pub mod config;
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
    self as proto, ConfigsParams, RUN_INVALID_CONFIG, RUN_START_FAILED, RUN_UNKNOWN_CONFIG,
    RUN_UNTRUSTED, RunConfigs, RunEvent, RunInfo, RunList, RunParams, RunSource, RunState,
    TrustParams,
};
use coqo_protocol::methods::terminal::TermSize;
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceInfo, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, Router, SeqLog};
use tokio_util::sync::CancellationToken;

use crate::terminal::{SpawnSpec, Stop, Terminal, Terminals};
use crate::workspace::WorkspaceService;

use config::{Loaded, PORT_VAR};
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
    /// The service, its trust store in `data_dir/run/trust.json`. Runs are
    /// the daemon's `terminals`.
    pub fn new(
        workspaces: Arc<WorkspaceService>,
        terminals: Terminals,
        data_dir: &Path,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspaces,
            terminals,
            trust: TrustStore::open(data_dir.join("run").join("trust.json")),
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

    /// The workspace's configurations, read now.
    async fn load(&self, info: &WorkspaceInfo, root: &Path) -> Result<Loaded, ErrorObject> {
        let main = info
            .project
            .as_ref()
            .and_then(|p| p.main_worktree.clone())
            .map(PathBuf::from);
        let in_repo = info.project.is_some();
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || {
            config::load(&root, main.as_deref(), |dir, file| {
                in_repo && git_tracks(dir, file)
            })
        })
        .await
        .map_err(|e| ErrorObject::internal(format!("reading run configurations failed: {e}")))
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
        let loaded = self.load(&info, &root).await?;
        let key = Self::trust_key(&info, &root);
        let trust = loaded
            .shared
            .clone()
            .filter(|t| !self.trust.is_trusted(&key, &t.hash));
        let personal_file = loaded.personal_file.as_ref().map(|f| {
            f.strip_prefix(&root).map_or_else(
                |_| f.to_string_lossy().into_owned(),
                |rel| rel.to_string_lossy().into_owned(),
            )
        });
        Ok(RunConfigs {
            configs: loaded.wire(),
            problems: loaded.problems,
            root: root.to_string_lossy().into_owned(),
            personal_file,
            trust,
        })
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
        let key = (p.workspace.clone(), p.config.clone());
        let op = self.op_lock(&key);
        let _op = op.lock().await;
        self.start_locked(key).await
    }

    async fn start_locked(self: &Arc<Self>, key: Key) -> Result<RunInfo, ErrorObject> {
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
        if found.source == RunSource::Shared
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
        let mut spec = SpawnSpec::command("/bin/sh")
            .arg("-c")
            .arg(config.script())
            .cwd(&prepared.cwd)
            .size(START_SIZE)
            .title(config.name.clone());
        for (k, v) in prepared.env {
            spec = spec.env(k, v);
        }
        for (k, v) in &config.env {
            spec = spec.env(k, v.replace(PORT_VAR, &port_text));
        }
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
        let key = (p.workspace, p.config);
        let op = self.op_lock(&key);
        let _op = op.lock().await;
        if self.current(&key).is_some_and(|i| i.state.is_running()) {
            self.stop_locked(&key).await?;
        }
        self.start_locked(key).await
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
fn git_tracks(dir: &Path, file: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "--error-unmatch", "--", file])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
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
    let router = router.method_with::<proto::List, _, _>(Access::daemon(), move |_, _| {
        let list = s.list();
        async move { Ok(list) }
    });
    router.topic_with::<proto::Changes, _, _>(Access::daemon(), move |_, _, since| {
        let result = svc.log.subscribe(since);
        async move { result }
    })
}
