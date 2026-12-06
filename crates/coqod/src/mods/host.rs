// SPDX-License-Identifier: Apache-2.0

//! The mod host (#926, ADR 0055 "The mod model in coqod"): runs each mod
//! that [`Mods`](super::Mods) starts as a supervised child of coqod.
//!
//! - **Launch:** through the kernel [`Supervisor`], [`ChildStdio::Protocol`],
//!   in its own process group, in the mod's folder. `run[0]` is resolved
//!   by [`resolve_program`]: a path with a `/` inside the mod's folder, else
//!   the user's `PATH`, else a managed runtime ([`HostConfig::managed`]).
//! - **Environment:** an allowlist ([`ENV_ALLOWLIST`]) picked from the
//!   daemon's, plus `COQO_MOD_ID`, `COQO_MOD_DIR`, `COQO_MOD_DATA` and
//!   `COQO_MOD_API`. Nothing else: no daemon token, no keys.
//! - **Handshake:** `initialize`, answered within
//!   [`HostConfig::initialize_timeout`] with the manifest's `api`; anything
//!   else is `failed`, and the mod is stopped. Nothing the mod sends after
//!   its answer is read until the process is registered
//!   ([`Host::connection`]) and the handler heard `connected`, so the
//!   mod's first requests already find it by its id (#1010).
//! - **Restarts:** the supervisor's [`RestartPolicy`] (on failure, 1 s
//!   doubling to 30 s, at most 5 in a row, reset after 60 s of running);
//!   after the last, `crashed`. A clean exit nobody asked for is `stopped`.
//!   A protocol violation ([`ModConn`]) kills the process: a crash.
//! - **Shutdown:** `shutdown` (2 s), stdin closed, then the supervisor stops
//!   the group (`SIGTERM`, `SIGKILL` after 3 s). On disable, remove,
//!   restart and daemon exit ([`Host::stop_all`], which the daemon waits
//!   for as [`ExitWork`](crate::ExitWork)). Mods never keep the daemon
//!   busy.
//! - **Logs:** each mod's [`ModLog`], read through `mods/log`.
//!
//! What a mod asks for, and its views, go to the [`ModHandler`]
//! ([`Host::set_handler`]); [`Host::connection`] is the running process's
//! channel.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use coqo_kernel::{
    Backoff, ChildEvent, ChildExit, ChildHandle, ChildSpec, ChildStdio, OutputStream, RestartMode,
    RestartPolicy, Supervisor,
};
use coqo_protocol::SeqLog;
use coqo_protocol::methods::mods::{ModLogLine, ModLogSource};
use coqo_protocol::modwire::{
    CoqoInfo, Initialize, InitializeParams, LogLevel, ModSelf, SettingsChanged,
    SettingsChangedParams, Shutdown, ShutdownParams,
};
use futures_util::future::{BoxFuture, join_all};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::conn::{
    CallError, EVENTS_QUEUED_BYTES, MAX_QUEUED_BYTES, ModConn, ModHandler, NoHandler, QueueLimits,
    Wiring, human,
};
use super::modlog::ModLog;
use super::settings::ModSettingsSource;
use super::status::MAX_STATUS_WORKSPACES;
use super::{ModChanges, ModLaunch, ModRuntime, RuntimeState};

/// Where the host reads a mod's settings at each handshake (#944).
type SettingsSlot = Arc<RwLock<Option<Arc<dyn ModSettingsSource>>>>;

/// The daemon's variables a mod gets (with every `LC_*`), and nothing
/// else of its environment (ADR 0055, "The mod model in coqod").
pub const ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TZ",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

/// Whether the daemon's variable `name` is passed on to mods.
pub fn env_allowed(name: &str) -> bool {
    ENV_ALLOWLIST.contains(&name) || name.starts_with("LC_")
}

/// How many of the last stderr lines a `crashed` state shows.
const CRASH_TAIL: usize = 5;

/// Finds a managed runtime's program by name (`node`, `uv`).
pub type ManagedRuntimes = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// How the host runs mods. [`Default`] is ADR 0055's; tests shorten the
/// waits and pick the environment.
#[derive(Clone)]
pub struct HostConfig {
    /// When and how fast a mod is restarted.
    pub restart: RestartPolicy,
    /// How long `initialize` may take.
    pub initialize_timeout: Duration,
    /// How long `shutdown` may take before stdin is closed.
    pub shutdown_timeout: Duration,
    /// How long the group has after `SIGTERM` before `SIGKILL`.
    pub stop_timeout: Duration,
    /// How long a mod may take to answer `view/event`.
    pub view_event_timeout: Duration,
    /// How long a mod may take to answer `command/run`.
    pub command_timeout: Duration,
    /// How long a mod may take to answer `tool/call`.
    pub tool_timeout: Duration,
    /// Longest an agent's `mod_view` waits for a view to render (#1028).
    pub view_wait: Duration,
    /// Where `run[0]` without a `/` is looked up, and the mod's `PATH`.
    /// `None`: the daemon's `PATH`, the user's login-shell one (#505).
    pub path: Option<OsString>,
    /// The environment the allowlist picks from. `None`: the daemon's.
    pub environment: Option<Vec<(OsString, OsString)>>,
    /// Coqo's managed runtimes (#688), tried when `run[0]` isn't on the
    /// `PATH`. `None` until the installer provides them.
    pub managed: Option<ManagedRuntimes>,
    /// Where `mods/search` finds GitHub's API. `None`: github.com. Tests
    /// point it at a fake on a loopback address (plain `http`).
    pub github_api: Option<String>,
    /// How many bytes Coqo may have waiting for a mod to read on its
    /// stdin; over that is a protocol violation ([`MAX_QUEUED_BYTES`]).
    pub max_queued_bytes: usize,
    /// How many bytes may be waiting before a subscription's events stop
    /// and it ends as lagged ([`EVENTS_QUEUED_BYTES`]).
    pub events_queued_bytes: usize,
    /// How many workspaces one status item may have values for
    /// ([`MAX_STATUS_WORKSPACES`]).
    pub status_workspaces: usize,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            restart: RestartPolicy {
                mode: RestartMode::OnFailure,
                backoff: Backoff {
                    initial: Duration::from_secs(1),
                    max: Duration::from_secs(30),
                    multiplier: 2,
                },
                max_restarts: Some(5),
                reset_after: Duration::from_secs(60),
            },
            initialize_timeout: Duration::from_secs(10),
            shutdown_timeout: Duration::from_secs(2),
            stop_timeout: Duration::from_secs(3),
            view_event_timeout: Duration::from_secs(10),
            command_timeout: Duration::from_secs(30),
            tool_timeout: Duration::from_secs(120),
            view_wait: super::devtools::VIEW_WAIT,
            path: None,
            environment: None,
            managed: None,
            github_api: None,
            max_queued_bytes: MAX_QUEUED_BYTES,
            events_queued_bytes: EVENTS_QUEUED_BYTES,
            status_workspaces: MAX_STATUS_WORKSPACES,
        }
    }
}

impl fmt::Debug for HostConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The environment may hold secrets: only its size.
        f.debug_struct("HostConfig")
            .field("restart", &self.restart)
            .field("initialize_timeout", &self.initialize_timeout)
            .field("shutdown_timeout", &self.shutdown_timeout)
            .field("stop_timeout", &self.stop_timeout)
            .field("view_event_timeout", &self.view_event_timeout)
            .field("command_timeout", &self.command_timeout)
            .field("tool_timeout", &self.tool_timeout)
            .field("view_wait", &self.view_wait)
            .field("path", &self.path)
            .field("environment", &self.environment.as_ref().map(Vec::len))
            .field("managed", &self.managed.is_some())
            .field("github_api", &self.github_api)
            .field("max_queued_bytes", &self.max_queued_bytes)
            .field("events_queued_bytes", &self.events_queued_bytes)
            .field("status_workspaces", &self.status_workspaces)
            .finish()
    }
}

/// Runs mods' processes: the daemon's [`ModRuntime`].
pub struct Host {
    changes: ModChanges,
    config: HostConfig,
    supervisor: Supervisor,
    handler: Arc<RwLock<Arc<dyn ModHandler>>>,
    settings: SettingsSlot,
    started: Mutex<HashMap<String, Started>>,
    logs: Mutex<HashMap<String, Arc<ModLog>>>,
    /// Run once by [`ModRuntime::start`] between spawning the driver and
    /// listing the mod: a test holds that window open (#1030, #1062).
    #[cfg(test)]
    before_listing: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let started: Vec<String> = self.started().keys().cloned().collect();
        f.debug_struct("Host")
            .field("config", &self.config)
            .field("started", &started)
            .finish_non_exhaustive()
    }
}

/// A mod the host was told to start.
struct Started {
    shared: Arc<Shared>,
    stop: CancellationToken,
    /// Its driver; `None` when it never launched.
    driver: Option<JoinHandle<()>>,
}

/// What the host and a mod's driver share.
struct Shared {
    state: Mutex<RuntimeState>,
    /// The running process's channel, once its handshake is done.
    conn: Mutex<Option<Arc<ModConn>>>,
    /// The settings the running process was last given, in `initialize` or
    /// `settings/changed`.
    settings: Mutex<Option<SettingsChangedParams>>,
    changes: ModChanges,
    /// What it was started with: whether its settings are sent whole.
    launch: Arc<ModLaunch>,
}

impl Shared {
    fn new(changes: ModChanges, launch: Arc<ModLaunch>) -> Self {
        Self {
            state: Mutex::new(RuntimeState::Starting),
            conn: Mutex::new(None),
            settings: Mutex::new(None),
            changes,
            launch,
        }
    }

    fn state(&self) -> RuntimeState {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_state(&self, next: RuntimeState) {
        let changed = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let changed = *state != next;
            *state = next;
            changed
        };
        if changed {
            self.changes.notify();
        }
    }

    fn conn(&self) -> Option<Arc<ModConn>> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_conn(&self, conn: Option<Arc<ModConn>>) {
        *self.conn.lock().unwrap_or_else(|e| e.into_inner()) = conn;
    }

    /// Give the running process `settings` with `settings/changed`, unless
    /// it has them already. Never logged: they may hold a secret.
    fn send_settings(&self, settings: SettingsChangedParams) {
        let Some(conn) = self.conn() else { return };
        // An agent-started process never gets a secret (#1019).
        let settings = self.launch.visible_settings(settings);
        let mut sent = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        if sent.as_ref() == Some(&settings) {
            return;
        }
        if conn.notify_typed::<SettingsChanged>(settings.clone()) {
            *sent = Some(settings);
        }
    }
}

impl Host {
    /// A host that tells `changes` when a mod's state changes. The daemon
    /// calls [`Self::stop_all`] as it exits.
    pub fn new(changes: ModChanges, config: HostConfig) -> Arc<Self> {
        Arc::new(Self {
            changes,
            config,
            supervisor: Supervisor::new(),
            handler: Arc::new(RwLock::new(Arc::new(NoHandler))),
            settings: Arc::new(RwLock::new(None)),
            started: Mutex::new(HashMap::new()),
            logs: Mutex::new(HashMap::new()),
            #[cfg(test)]
            before_listing: Mutex::new(None),
        })
    }

    /// Install what handles mods' requests and notifications, and hears of
    /// their processes (#927, #928). Mods already running are not told
    /// again: see [`Self::connections`].
    pub fn set_handler(&self, handler: Arc<dyn ModHandler>) {
        *self.handler.write().unwrap_or_else(|e| e.into_inner()) = handler;
    }

    /// Where each mod's settings come from, for `initialize` (#944). Set
    /// before the first mod starts.
    pub fn set_settings(&self, source: Arc<dyn ModSettingsSource>) {
        *self.settings.write().unwrap_or_else(|e| e.into_inner()) = Some(source);
    }

    /// The channel of mod `id`'s running process, once its handshake is
    /// done; `None` while it starts, restarts, or is down. Set before
    /// anything the process sent after its `initialize` answer is handled.
    pub fn connection(&self, id: &str) -> Option<Arc<ModConn>> {
        self.started().get(id)?.shared.conn()
    }

    /// The channels of every running mod.
    pub fn connections(&self) -> Vec<Arc<ModConn>> {
        self.started()
            .values()
            .filter_map(|s| s.shared.conn())
            .collect()
    }

    fn started(&self) -> std::sync::MutexGuard<'_, HashMap<String, Started>> {
        self.started.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn log_for(&self, id: &str) -> Arc<ModLog> {
        let mut logs = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            logs.entry(id.to_owned())
                .or_insert_with(|| Arc::new(ModLog::new(id))),
        )
    }

    /// The `PATH` mods get and `run[0]` is looked up on.
    fn search_path(&self) -> Option<OsString> {
        if let Some(path) = &self.config.path {
            return Some(path.clone());
        }
        match &self.config.environment {
            Some(env) => env
                .iter()
                .find(|(k, _)| k == "PATH")
                .map(|(_, v)| v.clone()),
            None => std::env::var_os("PATH"),
        }
    }

    /// The child spec for `launch`, or why it can't start.
    fn spec(&self, launch: &ModLaunch) -> Result<ChildSpec, String> {
        let Some((first, args)) = launch.manifest.run.split_first() else {
            return Err("Its manifest has an empty `run`".into());
        };
        let path = self.search_path();
        let program = resolve_program(
            first,
            &launch.dir,
            path.as_ref(),
            self.config.managed.as_ref(),
        )?;
        std::fs::create_dir_all(&launch.data_dir).map_err(|e| {
            format!(
                "Can't create its data folder {}: {e}",
                launch.data_dir.display()
            )
        })?;
        let mut spec = ChildSpec::new(format!("mod {}", launch.id), program)
            .args(args)
            .current_dir(&launch.dir)
            .stdio(ChildStdio::Protocol)
            .restart(self.config.restart)
            .stop_timeout(self.config.stop_timeout)
            .env_clear();
        for (key, value) in environment(&self.config, path, launch) {
            spec = spec.env(key, value);
        }
        Ok(spec)
    }

    /// Stop every mod, each as [`ModRuntime::stop`] does, and resolve once
    /// all are gone: as the daemon exits.
    pub async fn stop_all(&self) {
        let ids: Vec<String> = self.started().keys().cloned().collect();
        join_all(ids.iter().map(|id| self.stop(id))).await;
    }
}

/// Resolve `run[0]` (ADR 0055): a path with a `/` must be a file inside the
/// mod's folder `dir`, symlinks followed; a bare name is looked up on
/// `path`, then among the managed runtimes. The error is what the user
/// sees.
pub fn resolve_program(
    program: &str,
    dir: &Path,
    path: Option<&OsString>,
    managed: Option<&ManagedRuntimes>,
) -> Result<PathBuf, String> {
    if program.contains('/') {
        let outside = || format!("`{program}` is outside the mod's folder");
        let relative = Path::new(program);
        // `..` past the folder, or an absolute path: refused before it is
        // looked at.
        let mut depth = 0usize;
        for part in relative.components() {
            match part {
                Component::Normal(_) => depth += 1,
                Component::CurDir => {}
                Component::ParentDir => depth = depth.checked_sub(1).ok_or_else(outside)?,
                Component::RootDir | Component::Prefix(_) => return Err(outside()),
            }
        }
        let folder = dir
            .canonicalize()
            .map_err(|e| format!("Can't open the mod's folder {}: {e}", dir.display()))?;
        let found = dir
            .join(relative)
            .canonicalize()
            .map_err(|_| format!("`{program}` was not found in the mod's folder"))?;
        // A symlink inside pointing out.
        if !found.starts_with(&folder) {
            return Err(outside());
        }
        if !found.is_file() {
            return Err(format!("`{program}` is not a file"));
        }
        return Ok(found);
    }
    if let Ok(found) = which::which_in(program, path, dir) {
        return Ok(found);
    }
    if let Some(found) = managed.and_then(|m| m(program)) {
        return Ok(found);
    }
    Err(format!("`{program}` was not found"))
}

/// The mod's environment: the allowlisted variables of the daemon's (or
/// the configured one), `PATH` as resolved, and the mod's own.
fn environment(
    config: &HostConfig,
    path: Option<OsString>,
    launch: &ModLaunch,
) -> Vec<(OsString, OsString)> {
    let daemon: Vec<(OsString, OsString)> = match &config.environment {
        Some(env) => env.clone(),
        None => std::env::vars_os().collect(),
    };
    let mut env: Vec<(OsString, OsString)> = daemon
        .into_iter()
        .filter(|(k, _)| k != "PATH" && k.to_str().is_some_and(env_allowed))
        .collect();
    if let Some(path) = path {
        env.push(("PATH".into(), path));
    }
    env.push(("COQO_MOD_ID".into(), launch.id.clone().into()));
    env.push(("COQO_MOD_DIR".into(), launch.dir.clone().into()));
    env.push(("COQO_MOD_DATA".into(), launch.data_dir.clone().into()));
    env.push((
        "COQO_MOD_API".into(),
        launch.manifest.api.to_string().into(),
    ));
    env
}

impl ModRuntime for Host {
    fn start(&self, launch: ModLaunch) {
        let id = launch.id.clone();
        let log = self.log_for(&id);
        // Mods stops a mod before starting it again, so one still here is
        // down (crashed, failed or stopped); one that isn't is stopped.
        if let Some(old) = self.started().remove(&id) {
            old.stop.cancel();
        }
        let launch = Arc::new(launch);
        let shared = Arc::new(Shared::new(self.changes.clone(), Arc::clone(&launch)));
        log.coqo(
            LogLevel::Info,
            &format!("Starting `{}`", launch.manifest.run.join(" ")),
        );
        if launch.by_agent {
            log.coqo(
                LogLevel::Info,
                "Started by an agent: its secrets are withheld until the user restarts it",
            );
        }
        let stop = CancellationToken::new();
        let spawned = self.spec(&launch).and_then(|spec| {
            self.supervisor
                .spawn(spec)
                .map_err(|e| format!("`{}` couldn't be run: {e}", launch.manifest.run[0]))
        });
        let driver = match spawned {
            Ok(child) => {
                let driver = Driver {
                    launch,
                    shared: Arc::clone(&shared),
                    log,
                    handler: Arc::clone(&self.handler),
                    settings: Arc::clone(&self.settings),
                    initialize_timeout: self.config.initialize_timeout,
                    shutdown_timeout: self.config.shutdown_timeout,
                    max_restarts: self.config.restart.max_restarts,
                    limits: QueueLimits {
                        max: self.config.max_queued_bytes,
                        events: self.config.events_queued_bytes,
                    },
                };
                Some((driver, child))
            }
            Err(why) => {
                log.coqo(LogLevel::Error, &format!("Can't start: {why}"));
                shared.set_state(RuntimeState::Failed(why));
                None
            }
        };
        // Listed before its driver runs: the driver does the handshake and
        // tells the handler `connected`, and by then `Host::connection`
        // must find the process (#1030). The lock is held only while the
        // driver is spawned, not while it runs.
        let mut started = self.started();
        let driver = driver.map(|(driver, child)| tokio::spawn(driver.run(child, stop.clone())));
        #[cfg(test)]
        if let Some(hold) = self.before_listing.lock().unwrap().take() {
            hold();
        }
        started.insert(
            id,
            Started {
                shared,
                stop,
                driver,
            },
        );
        drop(started);
        self.changes.notify();
    }

    fn stop(&self, id: &str) -> BoxFuture<'static, ()> {
        let Some(started) = self.started().remove(id) else {
            return Box::pin(std::future::ready(()));
        };
        started.stop.cancel();
        Box::pin(async move {
            if let Some(driver) = started.driver {
                let _ = driver.await;
            }
        })
    }

    fn state(&self, id: &str) -> Option<RuntimeState> {
        Some(self.started().get(id)?.shared.state())
    }

    fn log(&self, id: &str) -> Arc<SeqLog<ModLogLine>> {
        self.log_for(id).lines()
    }

    fn clear_log(&self, id: &str) {
        self.logs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    fn settings_changed(&self, id: &str, settings: SettingsChangedParams) {
        let shared = self.started().get(id).map(|s| Arc::clone(&s.shared));
        if let Some(shared) = shared {
            shared.send_settings(settings);
        }
    }
}

/// Follows one started mod: its processes, handshakes, output and exits.
struct Driver {
    launch: Arc<ModLaunch>,
    shared: Arc<Shared>,
    log: Arc<ModLog>,
    handler: Arc<RwLock<Arc<dyn ModHandler>>>,
    settings: SettingsSlot,
    initialize_timeout: Duration,
    shutdown_timeout: Duration,
    max_restarts: Option<u32>,
    /// How much may wait for each process to read.
    limits: QueueLimits,
}

/// A process's handshake: done (with the settings it was given, and what
/// lets its channel read on), failed (why), or its process went away.
enum Handshake {
    /// Nothing the mod sent after its `initialize` answer is read until
    /// `release` is sent (or dropped): the driver sends it once the process
    /// is registered and the handler heard `connected` (#1010).
    Done {
        given: SettingsChangedParams,
        release: oneshot::Sender<()>,
    },
    Failed(String),
    Gone,
}

impl Driver {
    fn handler(&self) -> Arc<dyn ModHandler> {
        Arc::clone(&self.handler.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn initialize_params(&self) -> InitializeParams {
        let launch = &self.launch;
        let handler = self.handler();
        InitializeParams {
            api: launch.manifest.api,
            coqo: CoqoInfo {
                version: crate::daemon::VERSION.to_owned(),
            },
            this: ModSelf {
                id: launch.id.clone(),
                dir: launch.dir.to_string_lossy().into_owned(),
                data_dir: launch.data_dir.to_string_lossy().into_owned(),
            },
            granted: launch.granted.iter().map(|p| p.id().to_owned()).collect(),
            methods: handler.methods(launch),
            primitives: handler.primitives(),
            // Filled in by the handshake, from the settings source.
            settings: Default::default(),
            missing: Vec::new(),
        }
    }

    fn settings_source(&self) -> Option<Arc<dyn ModSettingsSource>> {
        self.settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    async fn run(self, mut child: ChildHandle, stop: CancellationToken) {
        let (violations_tx, mut violations) = mpsc::unbounded_channel::<(u32, String)>();
        let (handshakes_tx, mut handshakes) = mpsc::unbounded_channel::<(u32, Handshake)>();
        // The current process: its channel and pid.
        let mut current: Option<(Arc<ModConn>, u32)> = None;
        let mut tail: VecDeque<String> = VecDeque::new();
        let mut last_exit: Option<ChildExit> = None;
        // Set when it failed for good: later exits don't change the state.
        let mut failed = false;
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => {
                    self.stop_gracefully(&mut child, current.take().map(|(c, _)| c)).await;
                    return;
                }
                event = child.next_event() => {
                    let Some(event) = event else { break };
                    match event {
                        ChildEvent::Started { instance, pid } => {
                            self.log.coqo(LogLevel::Info, &format!("Started (pid {pid})"));
                            // The kernel hands over a process's stdio right
                            // after it says it started (an older one left
                            // over only if its `Started` was skipped).
                            let mut io = None;
                            while let Some(next) = child.next_io().await {
                                if next.instance >= instance {
                                    io = Some(next);
                                    break;
                                }
                            }
                            let Some(io) = io.filter(|io| io.instance == instance) else {
                                self.log.coqo(LogLevel::Error, "Its stdin and stdout are missing; stopping it");
                                kill_group(pid);
                                continue;
                            };
                            let conn = ModConn::spawn(
                                Arc::clone(&self.launch),
                                io,
                                Wiring {
                                    log: Arc::clone(&self.log),
                                    handler: self.handler(),
                                    violations: violations_tx.clone(),
                                    limits: self.limits,
                                },
                            );
                            current = Some((Arc::clone(&conn), pid));
                            tokio::spawn(handshake(
                                conn,
                                Arc::clone(&self.launch),
                                self.initialize_params(),
                                self.settings_source(),
                                self.initialize_timeout,
                                handshakes_tx.clone(),
                            ));
                        }
                        ChildEvent::Output(line) => {
                            if line.stream == OutputStream::Stderr {
                                self.log.push(ModLogSource::Stderr, None, &line.line);
                                if tail.len() == CRASH_TAIL {
                                    tail.pop_front();
                                }
                                tail.push_back(super::modlog::cut(&line.line, 200).0);
                            }
                        }
                        ChildEvent::Exited { instance, exit, .. } => {
                            last_exit = Some(exit);
                            if current.as_ref().is_some_and(|(c, _)| c.instance() == instance) {
                                self.disconnect(current.take().map(|(c, _)| c));
                            }
                            if exit.success() {
                                self.log.coqo(LogLevel::Info, "Exited with code 0");
                                if !failed {
                                    self.shared.set_state(RuntimeState::Stopped);
                                }
                            } else {
                                self.log.coqo(LogLevel::Warn, &format!("Exited ({exit})"));
                            }
                        }
                        ChildEvent::RestartScheduled { attempt, delay } => {
                            let of = self.max_restarts.map(|m| format!(" of {m}")).unwrap_or_default();
                            self.log.coqo(
                                LogLevel::Warn,
                                &format!("Restarting in {} (restart {attempt}{of})", human(delay)),
                            );
                            if !failed {
                                self.shared.set_state(RuntimeState::Starting);
                            }
                        }
                        ChildEvent::GaveUp { attempts } => {
                            let exit = last_exit.map_or_else(|| "it couldn't start".into(), |e| e.to_string());
                            let mut why = format!("Crashed {} times in a row; last: {exit}", attempts + 1);
                            self.log.coqo(
                                LogLevel::Error,
                                &format!("{why}. It stays down until it is restarted."),
                            );
                            for line in &tail {
                                why.push('\n');
                                why.push_str(line);
                            }
                            if !failed {
                                self.shared.set_state(RuntimeState::Crashed(why));
                            }
                        }
                        ChildEvent::SpawnFailed { error } => {
                            self.log.coqo(LogLevel::Error, &format!("Can't start it again: {error}"));
                        }
                        // A stop asked for (a failed handshake), or an event
                        // the kernel adds later.
                        _ => {}
                    }
                }
                Some((instance, why)) = violations.recv() => {
                    if let Some((_, pid)) = current.as_ref().filter(|(c, _)| c.instance() == instance) {
                        self.log.coqo(
                            LogLevel::Error,
                            &format!("Protocol violation: {why}. Restarting it as a crash."),
                        );
                        kill_group(*pid);
                    }
                }
                Some((instance, result)) = handshakes.recv() => {
                    let Some(conn) = current
                        .as_ref()
                        .map(|(c, _)| Arc::clone(c))
                        .filter(|c| c.instance() == instance)
                    else {
                        continue;
                    };
                    match result {
                        Handshake::Done { given, release } => {
                            self.log.coqo(LogLevel::Info, "Running");
                            *self.shared.settings.lock().unwrap_or_else(|e| e.into_inner()) = Some(given);
                            self.shared.set_conn(Some(Arc::clone(&conn)));
                            // A change while it started reached no one:
                            // compare with the settings now.
                            if let Some(source) = self.settings_source() {
                                let (shared, id) = (Arc::clone(&self.shared), self.launch.id.clone());
                                tokio::spawn(async move {
                                    let now = source.current(&id).await;
                                    if shared.conn().is_some_and(|c| Arc::ptr_eq(&c, &conn)) {
                                        shared.send_settings(now);
                                    }
                                });
                            }
                            if !failed {
                                self.shared.set_state(RuntimeState::Running);
                            }
                            if let Some(conn) = self.shared.conn() {
                                self.handler().connected(&conn);
                            }
                            // Only now may what it sent after its answer be
                            // read: a lookup by its id finds it.
                            let _ = release.send(());
                        }
                        Handshake::Failed(why) => {
                            failed = true;
                            self.log.coqo(LogLevel::Error, &format!("Can't start: {why}"));
                            self.shared.set_state(RuntimeState::Failed(why));
                            child.request_stop();
                        }
                        Handshake::Gone => {}
                    }
                }
            }
        }
        self.disconnect(current.take().map(|(c, _)| c));
    }

    /// The process of `conn` is gone.
    fn disconnect(&self, conn: Option<Arc<ModConn>>) {
        let Some(conn) = conn else { return };
        let was_running = self.shared.conn().is_some_and(|c| Arc::ptr_eq(&c, &conn));
        if was_running {
            self.shared.set_conn(None);
            self.handler().disconnected(&conn);
        }
    }

    /// `shutdown`, stdin closed, then the group stopped.
    async fn stop_gracefully(&self, child: &mut ChildHandle, conn: Option<Arc<ModConn>>) {
        self.log.coqo(LogLevel::Info, "Stopping");
        if let Some(conn) = &conn {
            let running = self.shared.conn().is_some_and(|c| Arc::ptr_eq(&c, conn));
            if running
                && let Err(e) = conn
                    .call::<Shutdown>(ShutdownParams {}, self.shutdown_timeout)
                    .await
                && e != CallError::Closed
            {
                self.log.coqo(LogLevel::Warn, &format!("`shutdown`: {e}"));
            }
            conn.close_stdin();
        }
        child.stop().await;
        self.disconnect(conn);
        // What it said on the way out.
        while let Some(event) = child.next_event().await {
            if let ChildEvent::Output(line) = event
                && line.stream == OutputStream::Stderr
            {
                self.log.push(ModLogSource::Stderr, None, &line.line);
            }
        }
        self.log.coqo(LogLevel::Info, "Stopped");
    }
}

/// `initialize` on a new process, with the mod's settings as they are now;
/// the answer goes to the driver. Once the mod answered, its channel reads
/// nothing more until the driver released it ([`Handshake::Done`]). The
/// params are never logged: they may hold a secret.
async fn handshake(
    conn: Arc<ModConn>,
    launch: Arc<ModLaunch>,
    mut params: InitializeParams,
    settings: Option<Arc<dyn ModSettingsSource>>,
    timeout: Duration,
    done: mpsc::UnboundedSender<(u32, Handshake)>,
) {
    let want = params.api;
    let given = match settings {
        Some(source) => source.current(conn.id()).await,
        None => SettingsChangedParams::default(),
    };
    // An agent-started process never gets a secret (#1019).
    let given = launch.visible_settings(given);
    params.settings = given.settings.clone();
    params.missing = given.missing.clone();
    let (release, hold) = oneshot::channel();
    let result = match conn.call_holding::<Initialize>(params, timeout, hold).await {
        Ok(answer) if answer.api == want => Handshake::Done { given, release },
        Ok(answer) => Handshake::Failed(format!(
            "it speaks mod API {}, but its manifest says {want}",
            answer.api
        )),
        Err(CallError::Closed) => Handshake::Gone,
        Err(CallError::Timeout(after)) => Handshake::Failed(format!(
            "it didn't answer `initialize` within {}",
            human(after)
        )),
        Err(e) => Handshake::Failed(format!("`initialize`: {e}")),
    };
    let _ = done.send((conn.instance(), result));
}

/// `SIGKILL` to the process group led by `pid`: a protocol violation is a
/// crash.
fn kill_group(pid: u32) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    if let Ok(raw) = i32::try_from(pid) {
        // Already gone is fine.
        let _ = killpg(Pid::from_raw(raw), Signal::SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{OnceLock, Weak};

    use serde_json::{Value, json};

    use super::*;
    use crate::mods::ModChanges;

    /// What [`Probe`] saw when the mod's first request came: whether the
    /// handler had heard `connected` for its process, and whether the host
    /// found the process by the mod's id.
    #[derive(Debug, PartialEq)]
    struct Seen {
        connected: bool,
        found: bool,
    }

    /// A handler that, on the mod's request, looks its process up by id as
    /// `question/answered` and `edit/resolved` do.
    #[derive(Debug, Default)]
    struct Probe {
        host: OnceLock<Weak<Host>>,
        connected: Mutex<Vec<Arc<ModConn>>>,
        /// Told that the mod's request came, before the lookup.
        asked: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        seen: Mutex<Option<oneshot::Sender<Seen>>>,
    }

    impl ModHandler for Probe {
        fn connected(&self, conn: &Arc<ModConn>) {
            self.connected.lock().unwrap().push(Arc::clone(conn));
        }

        fn request(
            &self,
            conn: &Arc<ModConn>,
            _method: String,
            _params: Option<Value>,
        ) -> BoxFuture<'static, Result<Value, coqo_protocol::ErrorObject>> {
            let connected = self
                .connected
                .lock()
                .unwrap()
                .iter()
                .any(|c| Arc::ptr_eq(c, conn));
            if let Some(asked) = self.asked.lock().unwrap().take() {
                let _ = asked.send(());
            }
            let found = self
                .host
                .get()
                .and_then(Weak::upgrade)
                .and_then(|host| host.connection(conn.id()))
                .is_some_and(|c| Arc::ptr_eq(&c, conn));
            if let Some(seen) = self.seen.lock().unwrap().take() {
                let _ = seen.send(Seen { connected, found });
            }
            Box::pin(std::future::ready(Ok(json!({}))))
        }
    }

    /// A mod that sends its first request in the same write as its
    /// `initialize` answer, then answers the probe and `shutdown`.
    fn asks_at_once(tmp: &Path) -> ModLaunch {
        let dir = tmp.join("mod");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("mod.sh"),
            r#"IFS= read -r initialize
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"api":1}}' '{"jsonrpc":"2.0","id":1,"method":"probe"}'
IFS= read -r probed
IFS= read -r shutdown
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
"#,
        )
        .unwrap();
        let manifest = coqo_mods::manifest::parse(
            r#"
api = 1
id = "me.probe"
name = "Probe"
version = "0.1.0"
description = "Asks at once."
run = ["sh", "mod.sh"]
"#,
        )
        .manifest
        .expect("a valid manifest");
        ModLaunch {
            id: "me.probe".into(),
            dir,
            data_dir: tmp.join("data"),
            manifest: Arc::new(manifest),
            granted: Vec::new(),
            consent_sha256: "0".repeat(64),
            by_agent: false,
        }
    }

    /// A host whose handler is a [`Probe`], and what the probe will see.
    fn probed_host() -> (Arc<Host>, Arc<Probe>, oneshot::Receiver<Seen>) {
        let host = Host::new(ModChanges::new(), HostConfig::default());
        let probe = Arc::new(Probe::default());
        probe.host.set(Arc::downgrade(&host)).unwrap();
        let (tx, seen) = oneshot::channel();
        *probe.seen.lock().unwrap() = Some(tx);
        host.set_handler(Arc::clone(&probe) as Arc<dyn ModHandler>);
        (host, probe, seen)
    }

    async fn saw(seen: oneshot::Receiver<Seen>) -> Seen {
        tokio::time::timeout(Duration::from_secs(10), seen)
            .await
            .expect("the mod's request arrives")
            .unwrap()
    }

    /// #1010: the request a mod sends right after its `initialize` answer
    /// (in the same write) is handled once the host registered the process:
    /// the handler heard `connected`, and a lookup by the mod's id finds it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_first_request_after_initialize_finds_the_process_by_id() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, _probe, seen) = probed_host();
        host.start(asks_at_once(tmp.path()));
        assert_eq!(
            saw(seen).await,
            Seen {
                connected: true,
                found: true
            }
        );
        host.stop("me.probe").await;
    }

    /// #1030, #1062: `start` is held between spawning the driver and
    /// listing the mod until the mod's first request has come. The driver
    /// finished the handshake and told the handler `connected` by then, and
    /// the request's lookup by id still finds the process: it waits for
    /// the listing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_that_comes_before_start_listed_the_mod_finds_the_process() {
        let tmp = tempfile::tempdir().unwrap();
        let (host, probe, seen) = probed_host();
        let (tx, asked) = std::sync::mpsc::channel();
        *probe.asked.lock().unwrap() = Some(tx);
        *host.before_listing.lock().unwrap() = Some(Box::new(move || {
            asked
                .recv_timeout(Duration::from_secs(10))
                .expect("the mod's request comes while `start` is held");
        }));
        host.start(asks_at_once(tmp.path()));
        assert_eq!(
            saw(seen).await,
            Seen {
                connected: true,
                found: true
            }
        );
        host.stop("me.probe").await;
    }

    #[test]
    fn the_defaults_are_the_adrs() {
        let config = HostConfig::default();
        let restart = config.restart;
        assert_eq!(restart.mode, RestartMode::OnFailure);
        assert_eq!(restart.max_restarts, Some(5));
        assert_eq!(restart.reset_after, Duration::from_secs(60));
        let delays: Vec<u64> = (0..7).map(|n| restart.backoff.delay(n).as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 30, 30]);
        assert_eq!(config.initialize_timeout, Duration::from_secs(10));
        assert_eq!(config.shutdown_timeout, Duration::from_secs(2));
        assert_eq!(config.stop_timeout, Duration::from_secs(3));
        assert_eq!(config.view_event_timeout, Duration::from_secs(10));
        assert_eq!(config.command_timeout, Duration::from_secs(30));
        assert_eq!(config.max_queued_bytes, 16 * 1024 * 1024);
        assert_eq!(config.events_queued_bytes, 4 * 1024 * 1024);
        assert_eq!(config.status_workspaces, 32);
    }

    #[test]
    fn the_allowlist() {
        for name in [
            "PATH",
            "HOME",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "https_proxy",
            "NODE_EXTRA_CA_CERTS",
        ] {
            assert!(env_allowed(name), "{name}");
        }
        for name in [
            "GITHUB_TOKEN",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CONFIG_DIR",
            "COQO_DAEMON_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "LD_PRELOAD",
            "lc_all",
        ] {
            assert!(!env_allowed(name), "{name}");
        }
    }

    #[test]
    fn run_paths_stay_inside_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("mod");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/tool"), "").unwrap();
        std::fs::write(tmp.path().join("outside"), "").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("outside"), dir.join("link")).unwrap();
        let resolve = |p: &str| resolve_program(p, &dir, Some(&OsString::new()), None);

        let inside = resolve("./bin/tool").unwrap();
        assert_eq!(inside, dir.join("bin/tool").canonicalize().unwrap());
        assert_eq!(resolve("bin/../bin/tool").unwrap(), inside);
        for escaping in ["../outside", "bin/../../outside", "/bin/sh", "./link"] {
            assert_eq!(
                resolve(escaping).unwrap_err(),
                format!("`{escaping}` is outside the mod's folder")
            );
        }
        assert_eq!(
            resolve("./missing").unwrap_err(),
            "`./missing` was not found in the mod's folder"
        );
        assert_eq!(resolve("./bin").unwrap_err(), "`./bin` is not a file");
        // A bare name: the `PATH`, then a managed runtime.
        assert_eq!(resolve("node").unwrap_err(), "`node` was not found");
        let bin = dir.join("bin").canonicalize().unwrap();
        let managed: ManagedRuntimes =
            Arc::new(move |name| (name == "node").then(|| bin.join("tool")));
        assert_eq!(
            resolve_program("node", &dir, Some(&OsString::new()), Some(&managed)).unwrap(),
            dir.join("bin/tool").canonicalize().unwrap()
        );
    }
}
