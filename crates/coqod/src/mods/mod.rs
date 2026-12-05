// SPDX-License-Identifier: Apache-2.0

//! `mods/*`: the user's installed mods (#924, ADR 0055).
//!
//! The daemon owns one [`Mods`]: it reads the lock
//! (`<data>/mods/installed.toml`) at start, reads each mod's
//! `coqo-mod.toml`, and starts every mod that is on and whose manifest's
//! consent hash is the one the user agreed to. A mod whose hash changed is
//! `needs_consent` and doesn't start. Settings → Mods turns mods on and off
//! through the routes below, all daemon token only.
//!
//! The lock is written by this service only, whole and atomically
//! ([`coqo_mods::Lock::save`]). When it doesn't parse, no mod starts and
//! nothing can change until it is fixed: `mods/list` says what is wrong, and
//! every call reads it again.
//!
//! Processes are the [`ModRuntime`]'s: the daemon's is the mod [`Host`]
//! (#926), which launches, supervises and stops them and keeps their logs
//! (`mods/log`). `mods/restart` stops a mod and starts it again, with its
//! manifest read again.
//!
//! Git sources (#931) are fetched into a bare clone and resolved to a
//! commit by `inspect`, which reads the manifest there and extracts
//! nothing; `install` exports that commit read-only into the store and
//! pins it in the lock ([`git`]).
//!
//! Updates and roll backs (#933) are always the user's: `mods/updatePlan`
//! shows what moving the pin changes, `mods/update` and `mods/rollback`
//! move it, with fresh consent when what the mod runs or may do changed
//! ([`update`]).
//!
//! Views, events and commands (`mods/view`, `mods/event`,
//! `mods/runCommand`) are the [`ViewRouter`]'s ([`views`]); the host hands
//! it what mods send through [`ModDispatch`]. What a running mod may ask
//! Coqo for is the [`ModApi`]'s (#928): the allowlisted methods its grant
//! opens. Its writes (#938) are [`ModWrites`]'s, which also hears when a
//! mod is turned off or removed ([`ModLifecycle`]). Its tools for agents
//! are [`ModTools`]'s and its status items [`StatusItems`]' (#934), both
//! for as long as its process runs.
//!
//! A mod's own settings (#944) are [`ModSettings`]': non-secret values in
//! the user's `settings.toml` under `[mods."<id>"]`, secrets in the
//! keychain (`mods/setSecretSetting`, `mods/clearSecretSetting`). The mod
//! gets them in `initialize` and, after any change, `settings/changed`.

pub mod api;
mod conn;
pub mod devtools;
mod dispatch;
mod git;
mod host;
mod modlog;
mod runtime;
pub mod search;
pub mod settings;
pub mod status;
pub mod tools;
mod update;
mod upstream;
pub mod views;
pub mod writes;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::SystemTime;

use coqo_mods::lock::{
    GitPin, Grant, Kept, KeptSource, Lock, LockSource, LockedMod, MAX_OWN_SECRETS,
};
use coqo_mods::manifest::{self, Checked, Manifest, Problem, Severity, Side};
use coqo_mods::store::Store;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::mods::{
    self as mm, EnableParams, GitSource, IdParams, InspectParams, InstallParams, ListParams,
    LocalSource, ModCommand, ModConsent, ModContributions, ModInfo, ModKeptData, ModLogLine,
    ModPane, ModPin, ModPlan, ModProblem, ModProblems, ModSource, ModState, ModStatusItem, ModTab,
    ModTool, ModsChanged, ModsList, ProblemSeverity, RemoveParams, SecretSettingParams,
    SecretSettingResult, SettingKeyParams, StatusSide,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog};
use futures_util::StreamExt as _;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

pub use api::{ApiServer, MAX_IN_FLIGHT, MAX_SUBSCRIPTIONS, ModApi};
pub use conn::{CallError, EVENTS_QUEUED_BYTES, MAX_QUEUED_BYTES, ModConn, ModHandler, NoHandler};
pub use dispatch::ModDispatch;
pub use git::{GitHubIds, RepositoryIds};
pub use host::{ENV_ALLOWLIST, Host, HostConfig, ManagedRuntimes, env_allowed, resolve_program};
pub use modlog::MAX_LOG_LINE_BYTES;
pub use runtime::{LOG_LINES, ModLaunch, ModRuntime, RuntimeState, StubRuntime};
pub use settings::{ModSettings, ModSettingsSource};
pub use status::StatusItems;
pub use tools::ModTools;
pub use upstream::{LinkHost, Round, UpstreamConfig, check_for_updates_on, link_hosts};
pub use views::ViewRouter;
pub use writes::ModWrites;

/// Change events kept for late subscribers (live only, so few).
const CHANGE_LOG: usize = 16;
/// Mods' own data folders, under the daemon's data directory.
pub const MOD_DATA_DIR: &str = "mod-data";

/// Publishes `mods/changes`. Cheap to clone: the runtime gets one to say
/// a mod's state changed.
#[derive(Clone, Debug)]
pub struct ModChanges {
    log: Arc<SeqLog<ModsChanged>>,
    generation: Arc<AtomicU64>,
}

impl ModChanges {
    fn new() -> Self {
        Self {
            log: Arc::new(SeqLog::new(CHANGE_LOG)),
            generation: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Tell subscribers the list or a state changed.
    pub fn notify(&self) {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.log.publish(ModsChanged { generation });
    }
}

/// What else happens when the user turns a mod off or removes it: its
/// alerts are resolved, and a removed mod's questions closed (#938).
pub trait ModLifecycle: Send + Sync + std::fmt::Debug {
    /// The user turned the mod `id` off.
    fn turned_off(&self, id: &str) -> futures_util::future::BoxFuture<'static, ()>;
    /// The user removed the mod `id`.
    fn removed(&self, id: &str) -> futures_util::future::BoxFuture<'static, ()>;
}

/// Where `mod/secretSet` records the names of a mod's own keychain entries
/// in the lock, so Remove can delete them (#1018): the [`Mods`], once they
/// exist (the mod API is built before them). Cheap to clone.
#[derive(Clone, Debug, Default)]
pub struct OwnSecrets(Arc<OnceLock<Weak<Mods>>>);

impl OwnSecrets {
    /// Record names in `mods`' lock. Set once, at startup.
    pub fn attach(&self, mods: &Arc<Mods>) {
        if self.0.set(Arc::downgrade(mods)).is_err() {
            tracing::warn!(target: "mod", "the own secrets' lock is set already");
        }
    }

    fn mods(&self) -> Result<Arc<Mods>, ErrorObject> {
        self.0
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| ErrorObject::internal("The daemon is starting"))
    }

    /// Record that mod `id` keeps `name` in the keychain, before it does:
    /// a name that isn't recorded is never written.
    pub async fn record(&self, id: &str, name: &str) -> Result<(), ErrorObject> {
        self.mods()?.record_own_secret(id, name).await
    }

    /// Mod `id` deleted its entry `name`.
    pub async fn forget(&self, id: &str, name: &str) {
        if let Ok(mods) = self.mods() {
            mods.forget_own_secret(id, name).await;
        }
    }
}

/// The installed mods: the lock, their manifests, and which run.
#[derive(Debug)]
pub struct Mods {
    /// The daemon's data directory.
    data: PathBuf,
    runtime: Arc<dyn ModRuntime>,
    changes: ModChanges,
    inner: Mutex<Inner>,
    /// Git mods' bare clones and pinned folders.
    store: Arc<Store>,
    /// Repository ids recorded at install (github.com).
    repository_ids: Arc<dyn RepositoryIds>,
    /// One install or remove at a time: an install checks the id is free,
    /// then fetches and exports without holding `inner`.
    installing: Mutex<()>,
    /// What the upstream check found, by mod id (#932).
    upstream: std::sync::Mutex<HashMap<String, mm::ModUpstream>>,
    /// The timed checks' settings, once started.
    upstream_config: std::sync::OnceLock<UpstreamConfig>,
    /// Completed timed rounds.
    rounds: tokio::sync::watch::Sender<Round>,
    /// Told when a mod is turned off or removed.
    lifecycle: OnceLock<Arc<dyn ModLifecycle>>,
    /// The mods' own settings (#944).
    settings: Arc<ModSettings>,
}

#[derive(Debug)]
struct Inner {
    /// The lock, or why it can't be used.
    lock: Result<Lock, String>,
    /// Each locked mod's folder and checked manifest, by id.
    loaded: HashMap<String, Loaded>,
    /// The mods the runtime was told to start, with the consent hash they
    /// were started with.
    started: HashMap<String, String>,
    /// The mods an agent started last (`mod_restart`): they run without
    /// their secrets until the user starts them (#1019). Not kept across
    /// daemon restarts.
    by_agent: std::collections::HashSet<String>,
}

/// A locked mod's manifest, as last read.
#[derive(Debug)]
struct Loaded {
    dir: PathBuf,
    checked: Checked,
    manifest: Option<Arc<Manifest>>,
    consent_sha256: Option<String>,
}

impl Loaded {
    fn read(data: &Path, entry: &LockedMod) -> Self {
        let dir = mod_dir(data, entry);
        let mut checked = manifest::read(&dir);
        keep_id(&mut checked, &entry.id);
        let manifest = checked.manifest.clone().map(Arc::new);
        let consent_sha256 = manifest.as_deref().map(coqo_mods::consent_sha256);
        Self {
            dir,
            checked,
            manifest,
            consent_sha256,
        }
    }
}

/// A manifest whose id isn't `id` is an error: the id is what the lock,
/// the grant and the mod's data are keyed by, so a manifest that changed it
/// is another mod.
fn keep_id(checked: &mut Checked, id: &str) {
    if let Some(m) = &checked.manifest
        && m.id != id
    {
        checked.problems.push(Problem::error(
            "id",
            format!(
                "is `{}`, but this mod was installed as `{id}`; a mod's id never changes",
                m.id
            ),
        ));
        checked.manifest = None;
    }
}

/// Where a locked mod's files are: a local folder in place, a git mod's
/// pinned folder in the store, named by the full commit (#1024).
fn mod_dir(data: &Path, entry: &LockedMod) -> PathBuf {
    match &entry.source {
        LockSource::Local(path) => path.clone(),
        LockSource::Git(pin) => store_dir(data, &entry.id).join(&pin.commit),
    }
}

fn store_dir(data: &Path, id: &str) -> PathBuf {
    data.join(coqo_mods::lock::DIR)
        .join(coqo_mods::store::STORE_DIR)
        .join(id)
}

fn error(code: i64, message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(code, message)
}

fn joined_error(e: tokio::task::JoinError) -> ErrorObject {
    error(
        coqo_protocol::codes::INTERNAL_ERROR,
        format!("the git work stopped: {e}"),
    )
}

fn unknown(id: &str) -> ErrorObject {
    error(
        codes::MOD_UNKNOWN,
        format!("No installed mod has the id `{id}`"),
    )
}

fn problems(checked: &Checked) -> Vec<ModProblem> {
    checked
        .problems
        .iter()
        .map(|p| ModProblem {
            severity: match p.severity {
                Severity::Error => ProblemSeverity::Error,
                Severity::Warning => ProblemSeverity::Warning,
            },
            field: p.field.clone(),
            message: p.message.clone(),
        })
        .collect()
}

/// `MOD_INVALID` for a manifest with errors, every problem as `data`.
fn invalid_manifest(checked: &Checked) -> ErrorObject {
    error(codes::MOD_INVALID, failure(checked)).with_data(ModProblems {
        problems: problems(checked),
    })
}

/// One line for a manifest with errors: the first, and how many more.
fn failure(checked: &Checked) -> String {
    let mut errors = checked.errors();
    let Some(first) = errors.next() else {
        return "The manifest has problems".into();
    };
    let first = if first.field.is_empty() {
        first.message.clone()
    } else {
        format!("{} {first}", manifest::FILE_NAME)
    };
    match errors.count() {
        0 => first,
        more => format!("{first} (and {more} more)"),
    }
}

fn contributions(m: &Manifest) -> ModContributions {
    ModContributions {
        tabs: m
            .tabs
            .iter()
            .map(|t| ModTab {
                id: t.id.clone(),
                title: t.title.clone(),
                icon: t.icon.clone(),
            })
            .collect(),
        panes: m
            .panes
            .iter()
            .map(|p| ModPane {
                id: p.id.clone(),
                title: p.title.clone(),
                order: p.order,
                icon: p.icon.clone(),
            })
            .collect(),
        commands: m
            .commands
            .iter()
            .map(|c| ModCommand {
                id: c.id.clone(),
                title: c.title.clone(),
                tab: c.tab.clone(),
            })
            .collect(),
        status_items: m
            .status_items
            .iter()
            .map(|s| ModStatusItem {
                id: s.id.clone(),
                side: match s.side {
                    Side::Start => StatusSide::Start,
                    Side::End => StatusSide::End,
                },
                order: s.order,
            })
            .collect(),
        settings: m.settings.iter().map(settings::declaration).collect(),
    }
}

fn consent(m: &Manifest, dir: &Path, hash: &str, granted: bool) -> ModConsent {
    let p = &m.permissions;
    ModConsent {
        run: m.run.clone(),
        folder: dir.to_string_lossy().into_owned(),
        coqo: p.coqo.iter().map(|p| p.id().to_owned()).collect(),
        network: p.network.clone(),
        processes: p.processes.clone(),
        files: p.files.clone(),
        tools: m
            .tools
            .iter()
            .map(|t| ModTool {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.input_schema.clone(),
            })
            .collect(),
        consent_sha256: hash.to_owned(),
        granted,
    }
}

fn source_info(source: &LockSource) -> (ModSource, Option<ModPin>) {
    match source {
        LockSource::Local(path) => (
            ModSource::Local(LocalSource {
                path: path.to_string_lossy().into_owned(),
            }),
            None,
        ),
        LockSource::Git(GitPin {
            url,
            track,
            subdir,
            commit,
            committed_at,
            ..
        }) => (
            ModSource::Git(GitSource {
                url: url.clone(),
                reference: Some(track.clone()),
                subdir: subdir.clone(),
            }),
            Some(ModPin {
                commit: commit.clone(),
                committed_at: committed_at.clone(),
                subject: None,
            }),
        ),
    }
}

/// Whether the user agreed to exactly the manifest's current hash.
fn granted(entry: &LockedMod, loaded: &Loaded) -> bool {
    match (&entry.grant, &loaded.consent_sha256) {
        (Some(grant), Some(hash)) => &grant.consent_sha256 == hash,
        _ => false,
    }
}

/// A local folder source, checked: absolute, an existing folder, UTF-8;
/// made canonical.
fn local_dir(source: &LocalSource) -> Result<PathBuf, ErrorObject> {
    let path = Path::new(&source.path);
    if !path.is_absolute() {
        return Err(error(
            codes::MOD_INVALID,
            format!("`{}` is not an absolute path", source.path),
        ));
    }
    let dir = std::fs::canonicalize(path).map_err(|e| {
        error(
            codes::MOD_INVALID,
            format!("Can't open the folder {}: {e}", path.display()),
        )
    })?;
    if !dir.is_dir() {
        return Err(error(
            codes::MOD_INVALID,
            format!("{} is not a folder", dir.display()),
        ));
    }
    if dir.to_str().is_none() {
        return Err(error(
            codes::MOD_INVALID,
            format!("{} is not a UTF-8 path", dir.display()),
        ));
    }
    Ok(dir)
}

impl Mods {
    /// Open the mods of the daemon data directory `data`: read the lock
    /// and the manifests, and start every mod that may run on the runtime
    /// `runtime` makes (it gets the change publisher).
    pub fn open(data: &Path, runtime: impl FnOnce(ModChanges) -> Arc<dyn ModRuntime>) -> Arc<Self> {
        Self::open_with(data, runtime, Arc::new(GitHubIds::for_daemon()))
    }

    /// [`Self::open`], looking repository ids up with `repository_ids`.
    pub fn open_with(
        data: &Path,
        runtime: impl FnOnce(ModChanges) -> Arc<dyn ModRuntime>,
        repository_ids: Arc<dyn RepositoryIds>,
    ) -> Arc<Self> {
        Self::open_full(data, runtime, repository_ids, ModSettings::detached())
    }

    /// [`Self::open_with`], with the mods' own settings kept in `settings`
    /// (the daemon's: its settings file and keychain).
    pub fn open_full(
        data: &Path,
        runtime: impl FnOnce(ModChanges) -> Arc<dyn ModRuntime>,
        repository_ids: Arc<dyn RepositoryIds>,
        settings: Arc<ModSettings>,
    ) -> Arc<Self> {
        let changes = ModChanges::new();
        let runtime = runtime(changes.clone());
        let mods = Self {
            data: data.to_owned(),
            runtime,
            changes,
            inner: Mutex::new(Inner {
                lock: Ok(Lock::default()),
                loaded: HashMap::new(),
                started: HashMap::new(),
                by_agent: std::collections::HashSet::new(),
            }),
            store: Arc::new(Store::new(data, coqo_git::GitOptions::default())),
            repository_ids,
            installing: Mutex::new(()),
            upstream: std::sync::Mutex::new(HashMap::new()),
            upstream_config: std::sync::OnceLock::new(),
            rounds: tokio::sync::watch::channel(Round::default()).0,
            lifecycle: OnceLock::new(),
            settings,
        };
        mods.upgrade_store();
        {
            let mut inner = mods.inner.try_lock().expect("not shared yet");
            mods.load_lock(&mut inner);
            mods.sync_settings(&inner);
            // Nothing runs yet, so nothing needs stopping: start what may run.
            for id in mods.ids(&inner) {
                mods.start_if_allowed(&mut inner, &id);
            }
        }
        Arc::new(mods)
    }

    /// Tell `lifecycle` when a mod is turned off or removed. Set once, at
    /// startup.
    pub fn on_lifecycle(&self, lifecycle: Arc<dyn ModLifecycle>) {
        if self.lifecycle.set(lifecycle).is_err() {
            tracing::warn!(target: "mod", "the mods' lifecycle is set already");
        }
    }

    fn lock_path(&self) -> PathBuf {
        Lock::path_in(&self.data)
    }

    /// Before anything starts: the store folders of git mods installed
    /// before #1024, named by 12 hex digits, exported again under the full
    /// commit from their clones (no network). A mod that can't be is
    /// logged, and fails to load until it is installed again.
    fn upgrade_store(&self) {
        let Ok(lock) = Lock::load(&self.lock_path()) else {
            return;
        };
        for entry in &lock.mods {
            let LockSource::Git(pin) = &entry.source else {
                continue;
            };
            match self.store.upgrade_layout(&entry.id, pin) {
                Ok(true) => {
                    tracing::info!(target: "mod", id = %entry.id, "the mod's store folder is now named by its full commit");
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(target: "mod", id = %entry.id, error = %e, "can't move the mod's store folder to its full commit");
                }
            }
        }
    }

    /// Tell the mods' settings what each loaded manifest declares.
    fn sync_settings(&self, inner: &Inner) {
        self.settings.declare(
            inner
                .loaded
                .iter()
                .filter_map(|(id, l)| Some((id.clone(), l.manifest.as_ref()?.settings.clone())))
                .collect::<BTreeMap<_, _>>(),
        );
    }

    /// Give mod `id`'s running process its settings when they changed, and
    /// tell the list (a value or "Needs setup" may have changed).
    async fn push_settings(&self, id: &str) {
        if let Some(now) = self.settings.changed(id).await {
            self.runtime.settings_changed(id, now);
            self.changes.notify();
        }
    }

    /// Follow the settings file until `shutdown`: a change to a mod's
    /// settings reaches the mod as `settings/changed` (#944).
    pub fn follow_settings(self: &Arc<Self>, shutdown: CancellationToken) {
        let Some(feed) = self.settings.service().and_then(|s| s.follow().ok()) else {
            return;
        };
        let mods = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut events = feed.events;
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    event = events.next() => {
                        if event.is_none() {
                            break;
                        }
                        let Some(mods) = mods.upgrade() else { break };
                        for id in mods.settings.ids() {
                            mods.push_settings(&id).await;
                        }
                    }
                }
            }
        });
    }

    /// Read the lock and every locked mod's manifest.
    fn load_lock(&self, inner: &mut Inner) {
        inner.lock = Lock::load(&self.lock_path()).map_err(|e| {
            tracing::warn!(target: "mod", error = %e, "the mods lock can't be used; no mod starts");
            e.to_string()
        });
        inner.loaded = match &inner.lock {
            Ok(lock) => lock
                .mods
                .iter()
                .map(|m| (m.id.clone(), Loaded::read(&self.data, m)))
                .collect(),
            Err(_) => HashMap::new(),
        };
    }

    fn ids(&self, inner: &Inner) -> Vec<String> {
        match &inner.lock {
            Ok(lock) => lock.mods.iter().map(|m| m.id.clone()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// The lock, to read or change. A broken one is read again first, and
    /// when it now parses, the mods that may run start.
    async fn usable(&self, inner: &mut Inner) -> Result<(), ErrorObject> {
        if inner.lock.is_err() {
            self.load_lock(inner);
            if inner.lock.is_ok() {
                for id in self.ids(inner) {
                    self.reconcile(inner, &id).await;
                }
                self.changes.notify();
            }
        }
        match &inner.lock {
            Ok(_) => Ok(()),
            Err(problem) => Err(error(
                codes::MOD_INVALID,
                format!("{problem}. Fix it or delete it; no mod runs until then."),
            )),
        }
    }

    /// What may run: on, a valid manifest, and the user agreed to its hash.
    fn launch(&self, inner: &Inner, id: &str) -> Option<ModLaunch> {
        let entry = inner.lock.as_ref().ok()?.get(id)?;
        let loaded = inner.loaded.get(id)?;
        if !entry.enabled || !granted(entry, loaded) {
            return None;
        }
        let manifest = loaded.manifest.clone()?;
        Some(ModLaunch {
            id: id.to_owned(),
            dir: loaded.dir.clone(),
            data_dir: self.data.join(MOD_DATA_DIR).join(id),
            granted: manifest.permissions.coqo.clone(),
            consent_sha256: loaded.consent_sha256.clone()?,
            by_agent: inner.by_agent.contains(id),
            manifest,
        })
    }

    fn start_if_allowed(&self, inner: &mut Inner, id: &str) {
        if let Some(launch) = self.launch(inner, id) {
            inner
                .started
                .insert(id.to_owned(), launch.consent_sha256.clone());
            self.runtime.start(launch);
        }
    }

    /// Make the runtime match the lock and the manifest for `id`: start it
    /// when it may run, stop it when it may not, restart it when what the
    /// user agreed to changed.
    async fn reconcile(&self, inner: &mut Inner, id: &str) {
        let wanted = self.launch(inner, id).map(|l| l.consent_sha256);
        let running = inner.started.get(id).cloned();
        if running.is_some() && running != wanted {
            self.runtime.stop(id).await;
            inner.started.remove(id);
        }
        if wanted.is_some() && !inner.started.contains_key(id) {
            self.start_if_allowed(inner, id);
        }
    }

    /// Write `next` as the lock, then take it as the current one.
    fn save(&self, inner: &mut Inner, next: Lock) -> Result<(), ErrorObject> {
        next.save(&self.lock_path()).map_err(|e| {
            error(
                codes::IO_ERROR,
                format!("Can't write {}: {e}", self.lock_path().display()),
            )
        })?;
        inner.lock = Ok(next);
        Ok(())
    }

    fn current_lock(inner: &Inner) -> Lock {
        inner.lock.clone().unwrap_or_default()
    }

    fn state(
        &self,
        inner: &Inner,
        entry: &LockedMod,
        loaded: &Loaded,
    ) -> (ModState, Option<String>) {
        if !entry.enabled {
            return (ModState::Off, None);
        }
        if loaded.manifest.is_none() {
            return (ModState::Failed, Some(failure(&loaded.checked)));
        }
        if !granted(entry, loaded) {
            let message = if entry.grant.is_some() {
                "What it runs or asks for changed since you agreed"
            } else {
                "It needs your consent to run"
            };
            return (ModState::NeedsConsent, Some(message.into()));
        }
        if !inner.started.contains_key(&entry.id) {
            return (ModState::Stopped, None);
        }
        match self.runtime.state(&entry.id) {
            Some(RuntimeState::Starting) => (ModState::Starting, None),
            Some(RuntimeState::Running) => (ModState::Running, None),
            Some(RuntimeState::Stopped) | None => (ModState::Stopped, None),
            Some(RuntimeState::Crashed(why)) => (ModState::Crashed, Some(why)),
            Some(RuntimeState::Failed(why)) => (ModState::Failed, Some(why)),
        }
    }

    fn info(&self, inner: &Inner, id: &str) -> Option<ModInfo> {
        let entry = inner.lock.as_ref().ok()?.get(id)?;
        let loaded = inner.loaded.get(id)?;
        let m = loaded.manifest.as_deref();
        let (source, pin) = source_info(&entry.source);
        let (state, message) = self.state(inner, entry, loaded);
        Some(ModInfo {
            id: entry.id.clone(),
            name: m.map_or_else(|| entry.id.clone(), |m| m.name.clone()),
            version: m.map(|m| m.version.to_string()).unwrap_or_default(),
            description: m.and_then(|m| m.description.clone()),
            authors: m.map(|m| m.authors.clone()).unwrap_or_default(),
            homepage: m.and_then(|m| m.homepage.clone()),
            source,
            upstream: pin
                .as_ref()
                .and_then(|p| self.upstream_of(&entry.id, &p.commit)),
            previous: pin.as_ref().and(entry.previous.as_ref()).map(|p| ModPin {
                commit: p.commit.clone(),
                committed_at: p.committed_at.clone().unwrap_or_default(),
                subject: None,
            }),
            pin,
            state,
            message,
            problems: problems(&loaded.checked),
            consent: m
                .zip(loaded.consent_sha256.as_deref())
                .map(|(m, hash)| consent(m, &loaded.dir, hash, granted(entry, loaded))),
            contributions: m
                .map(|m| ModContributions {
                    settings: self.settings.describe(id, &m.settings),
                    ..contributions(m)
                })
                .unwrap_or_default(),
            secrets_withheld: inner.by_agent.contains(id)
                && inner.started.contains_key(id)
                && m.is_some_and(has_secrets),
        })
    }

    fn info_or_unknown(&self, inner: &Inner, id: &str) -> Result<ModInfo, ErrorObject> {
        self.info(inner, id).ok_or_else(|| unknown(id))
    }

    /// `mods/list`.
    pub async fn list(&self) -> ModsList {
        let mut inner = self.inner.lock().await;
        if let Err(e) = self.usable(&mut inner).await {
            return ModsList {
                mods: Vec::new(),
                lock_problem: Some(e.message),
            };
        }
        for id in self.ids(&inner) {
            self.settings.learn_secrets(&id).await;
        }
        ModsList {
            mods: self
                .ids(&inner)
                .iter()
                .filter_map(|id| self.info(&inner, id))
                .collect(),
            lock_problem: None,
        }
    }

    /// `mods/inspect`.
    pub async fn inspect(&self, source: ModSource) -> Result<ModPlan, ErrorObject> {
        match source {
            ModSource::Local(local) => {
                let dir = local_dir(&local)?;
                let checked = manifest::read(&dir);
                let source = ModSource::Local(LocalSource {
                    path: dir.to_string_lossy().into_owned(),
                });
                let identity = (KeptSource::Local(dir.clone()), None);
                Ok(self
                    .plan(source, None, &checked, identity, |_| dir.clone())
                    .await)
            }
            ModSource::Git(g) => {
                let resolved = git::resolve(&self.store, &g, None).await?;
                let source = ModSource::Git(GitSource {
                    url: resolved.url.clone(),
                    reference: g.reference.clone(),
                    subdir: resolved.subdir.clone(),
                });
                let pin = ModPin {
                    commit: resolved.commit.clone(),
                    committed_at: resolved.committed_at.clone(),
                    subject: Some(resolved.subject.clone()),
                };
                let commit = resolved.commit.clone();
                let identity = (
                    KeptSource::git(&resolved.url, None),
                    Some(resolved.url.as_str()),
                );
                Ok(self
                    .plan(source, Some(pin), &resolved.checked, identity, |id| {
                        self.store.mod_dir(id, &commit)
                    })
                    .await)
            }
        }
    }

    /// What installing `source` would do, from its checked manifest; `dir`
    /// is the folder the mod with that id would run from. `identity` is
    /// the source's, with a git repository's URL to look its id up when
    /// that decides whether kept data is its own.
    async fn plan(
        &self,
        source: ModSource,
        pin: Option<ModPin>,
        checked: &Checked,
        identity: (KeptSource, Option<&str>),
        dir: impl FnOnce(&str) -> PathBuf,
    ) -> ModPlan {
        let m = checked.manifest.as_ref();
        let hash = m.map(coqo_mods::consent_sha256);
        let id = m.map(|m| m.id.clone());
        let installed = match &id {
            Some(id) => {
                let inner = self.inner.lock().await;
                inner.lock.as_ref().is_ok_and(|l| l.get(id).is_some())
            }
            None => false,
        };
        let kept_data = match &id {
            Some(id) if !installed => self.kept_data(id, m, identity).await,
            _ => None,
        };
        let dir = id.as_deref().map(dir).unwrap_or_default();
        ModPlan {
            source,
            pin,
            id,
            name: m.map(|m| m.name.clone()),
            version: m.map(|m| m.version.to_string()),
            description: m.and_then(|m| m.description.clone()),
            authors: m.map(|m| m.authors.clone()).unwrap_or_default(),
            homepage: m.and_then(|m| m.homepage.clone()),
            problems: problems(checked),
            consent: m
                .zip(hash.as_deref())
                .map(|(m, hash)| consent(m, &dir, hash, false)),
            contributions: m.map(contributions).unwrap_or_default(),
            installed,
            kept_data,
        }
    }

    /// What a plan says of the data a removed mod `id` left: who left it,
    /// and whether the source being inspected is that one and gets it
    /// back (#1018). Data with no record (a removal before #1018) is no
    /// one's, so it is deleted.
    async fn kept_data(
        &self,
        id: &str,
        m: Option<&Manifest>,
        (source, url): (KeptSource, Option<&str>),
    ) -> Option<ModKeptData> {
        let kept = self.kept(id).await;
        match kept {
            Some(k) => {
                let source = self.with_repository_id(source, &k.source, url).await;
                Some(ModKeptData {
                    from: Some(k.source.describe()),
                    same: k.source.same(&source),
                })
            }
            None => self.left_over(id, m).await.then_some(ModKeptData {
                from: None,
                same: false,
            }),
        }
    }

    /// The record of what a removed mod `id` left.
    async fn kept(&self, id: &str) -> Option<Kept> {
        let inner = self.inner.lock().await;
        inner.lock.as_ref().ok()?.kept(id).cloned()
    }

    /// `source` with the repository id github.com gives for `url`, when
    /// that is what tells it from `kept` (the same repository name, and
    /// `kept` has an id). Otherwise as it is: the id isn't looked up for
    /// nothing.
    async fn with_repository_id(
        &self,
        source: KeptSource,
        kept: &KeptSource,
        url: Option<&str>,
    ) -> KeptSource {
        match (&source, kept, url) {
            (
                KeptSource::Git {
                    remote,
                    repository_id: None,
                },
                KeptSource::Git {
                    remote: was,
                    repository_id: Some(_),
                },
                Some(url),
            ) if remote == was => KeptSource::Git {
                remote: remote.clone(),
                repository_id: self.repository_ids.repository_id(url).await,
            },
            _ => source,
        }
    }

    /// Whether mod `id` has data that no record explains: a `mod-data`
    /// folder, a settings table, or one of `m`'s secret settings in the
    /// keychain.
    async fn left_over(&self, id: &str, m: Option<&Manifest>) -> bool {
        if self.data.join(MOD_DATA_DIR).join(id).exists() {
            return true;
        }
        let keys = m.map(secret_keys).unwrap_or_default();
        self.settings.has_data(id, &keys).await
    }

    /// Delete the data under mod `id` that isn't the mod being installed's
    /// (#1018): what `kept` records, `m`'s secret settings, its settings
    /// table, `mod-data` and the log the daemon kept of it.
    async fn delete_left(&self, id: &str, kept: Option<&Kept>, m: &Manifest) {
        let mut keys = kept.map(|k| k.secret_settings.clone()).unwrap_or_default();
        for key in secret_keys(m) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let own = kept.map(|k| k.own_secrets.clone()).unwrap_or_default();
        let had = kept.is_some() || self.left_over(id, Some(m)).await;
        self.settings.delete(id, &keys, &own).await;
        self.runtime.clear_log(id);
        let data = self.data.join(MOD_DATA_DIR).join(id);
        if data.exists()
            && let Err(e) = coqo_mods::store::remove_tree(&data)
        {
            tracing::warn!(target: "mod", id = %id, error = %e, "can't delete the data another source left");
        }
        if had {
            let from =
                kept.map_or_else(|| "an earlier install".to_owned(), |k| k.source.describe());
            tracing::info!(target: "mod", id = %id, from = %from, "deleted the data another source left under this id");
        }
    }

    /// `mods/install`.
    pub async fn install(&self, params: InstallParams) -> Result<ModInfo, ErrorObject> {
        let _installing = self.installing.lock().await;
        let (checked, source, how) = match &params.source {
            ModSource::Local(local) => {
                let dir = local_dir(local)?;
                (manifest::read(&dir), Pending::Local(dir), "a local folder")
            }
            ModSource::Git(g) => {
                let resolved = git::resolve(&self.store, g, params.commit.clone()).await?;
                (
                    resolved.checked.clone(),
                    Pending::Git(Box::new(resolved)),
                    "a git repository",
                )
            }
        };
        let Some(m) = checked.manifest.as_ref() else {
            return Err(invalid_manifest(&checked));
        };
        let id = m.id.clone();
        {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            if Self::current_lock(&inner).get(&id).is_some() {
                return Err(error(
                    codes::MOD_EXISTS,
                    format!("A mod with the id `{id}` is installed already"),
                ));
            }
        }
        let hash = coqo_mods::consent_sha256(m);
        if params.enable && params.consent_sha256.as_deref() != Some(hash.as_str()) {
            return Err(error(
                codes::MOD_CONSENT_MISMATCH,
                "What the mod runs or asks for is not what you agreed to; review it again",
            ));
        }
        let lock_source = match source {
            Pending::Local(dir) => LockSource::Local(dir),
            Pending::Git(resolved) => {
                let repository_id = self.repository_ids.repository_id(&resolved.url).await;
                git::export(&self.store, &id, &resolved).await?;
                LockSource::Git(GitPin {
                    url: resolved.url,
                    track: resolved.track,
                    subdir: resolved.subdir,
                    commit: resolved.commit,
                    committed_at: resolved.committed_at,
                    repository_id,
                })
            }
        };
        // Data kept under this id is this source's only when it left it;
        // anyone else's is deleted first, so it never reaches this code
        // (#1018).
        let kept = self.kept(&id).await;
        let identity = KeptSource::of(&lock_source);
        let mut entry = LockedMod::new(id.clone(), lock_source);
        match kept {
            Some(k) if k.source.same(&identity) => {
                entry.secret_settings = k.secret_settings;
                entry.own_secrets = k.own_secrets;
            }
            other => self.delete_left(&id, other.as_ref(), m).await,
        }
        // Its secret settings in the keychain: kept from before.
        for key in self.settings.secrets_in_keychain(&id, &m.settings).await {
            if !entry.secret_settings.contains(&key) {
                entry.secret_settings.push(key);
            }
        }
        if params.enable {
            entry.enabled = true;
            entry.grant = Some(grant_for(m, hash));
        }
        let mut inner = self.inner.lock().await;
        self.usable(&mut inner).await?;
        let mut next = Self::current_lock(&inner);
        next.unkeep(&id);
        next.mods.push(entry.clone());
        self.save(&mut inner, next)?;
        inner
            .loaded
            .insert(id.clone(), Loaded::read(&self.data, &entry));
        self.sync_settings(&inner);
        self.settings.learn_secrets(&id).await;
        self.reconcile(&mut inner, &id).await;
        self.changes.notify();
        tracing::info!(target: "mod", id = %id, enabled = entry.enabled, from = how, "mod installed");
        self.info_or_unknown(&inner, &id)
    }

    /// `mods/enable`.
    pub async fn enable(&self, params: EnableParams) -> Result<ModInfo, ErrorObject> {
        let EnableParams { id, consent_sha256 } = params;
        let mut inner = self.inner.lock().await;
        self.usable(&mut inner).await?;
        let mut next = Self::current_lock(&inner);
        let entry = next.get_mut(&id).ok_or_else(|| unknown(&id))?;
        // The manifest as it is now: what the user agrees to must be it.
        let loaded = Loaded::read(&self.data, entry);
        let result = match (loaded.manifest.as_deref(), loaded.consent_sha256.as_deref()) {
            (Some(m), Some(hash)) if hash == consent_sha256 => {
                entry.enabled = true;
                if entry.grant.as_ref().map(|g| g.consent_sha256.as_str()) != Some(hash) {
                    entry.grant = Some(grant_for(m, hash.to_owned()));
                }
                Ok(())
            }
            (Some(_), _) => Err(error(
                codes::MOD_CONSENT_MISMATCH,
                "What the mod runs or asks for changed since it was shown; review it again",
            )),
            (None, _) => Err(invalid_manifest(&loaded.checked)),
        };
        inner.loaded.insert(id.clone(), loaded);
        self.sync_settings(&inner);
        if result.is_ok() {
            self.save(&mut inner, next)?;
        }
        // Turned on by the user: a mod an agent started that is still
        // running stays as it was; one that starts now is the user's.
        if !inner.started.contains_key(&id) {
            inner.by_agent.remove(&id);
        }
        // A changed manifest may stop a running mod, even when refused.
        self.reconcile(&mut inner, &id).await;
        self.changes.notify();
        result?;
        tracing::info!(target: "mod", id = %id, "mod turned on");
        self.info_or_unknown(&inner, &id)
    }

    /// `mods/disable`.
    pub async fn disable(&self, IdParams { id }: IdParams) -> Result<ModInfo, ErrorObject> {
        let mut inner = self.inner.lock().await;
        self.usable(&mut inner).await?;
        let mut next = Self::current_lock(&inner);
        let entry = next.get_mut(&id).ok_or_else(|| unknown(&id))?;
        if entry.enabled {
            entry.enabled = false;
            self.save(&mut inner, next)?;
            self.reconcile(&mut inner, &id).await;
            inner.by_agent.remove(&id);
            if let Some(lifecycle) = self.lifecycle.get() {
                lifecycle.turned_off(&id).await;
            }
            self.changes.notify();
            tracing::info!(target: "mod", id = %id, "mod turned off");
        }
        self.info_or_unknown(&inner, &id)
    }

    /// `mods/remove`.
    pub async fn remove(&self, params: RemoveParams) -> Result<(), ErrorObject> {
        let RemoveParams { id, keep_data } = params;
        let _installing = self.installing.lock().await;
        let mut inner = self.inner.lock().await;
        self.usable(&mut inner).await?;
        let mut next = Self::current_lock(&inner);
        let removed = next.remove(&id).ok_or_else(|| unknown(&id))?;
        // Every secret setting it may have in the keychain: those ever set,
        // and those its manifest declares now.
        let mut secret_keys = removed.secret_settings.clone();
        if let Some(m) = inner.loaded.get(&id).and_then(|l| l.manifest.as_ref()) {
            for s in m.settings.iter().filter(|s| s.is_secret()) {
                if !secret_keys.contains(&s.key) {
                    secret_keys.push(s.key.clone());
                }
            }
        }
        // What it leaves, and where from, so only that source gets it back
        // (#1018).
        let own = removed.own_secrets.clone();
        if keep_data {
            next.keep(Kept::new(
                id.clone(),
                KeptSource::of(&removed.source),
                secret_keys.clone(),
                own.clone(),
            ));
        } else {
            next.unkeep(&id);
        }
        // The bare clone stays while another mod comes from it.
        let unused_clone = match &removed.source {
            LockSource::Git(pin) => {
                let clone = self.store.repo_dir(&pin.url);
                let shared = next.mods.iter().any(|m| {
                    matches!(&m.source, LockSource::Git(p) if self.store.repo_dir(&p.url) == clone)
                });
                (!shared).then(|| pin.url.clone())
            }
            LockSource::Local(_) => None,
        };
        self.save(&mut inner, next)?;
        inner.loaded.remove(&id);
        self.sync_settings(&inner);
        self.reconcile(&mut inner, &id).await;
        inner.by_agent.remove(&id);
        if let Some(lifecycle) = self.lifecycle.get() {
            lifecycle.removed(&id).await;
        }
        self.settings
            .forget(&id, &secret_keys, &own, keep_data)
            .await;
        // The id is a valid mod id (the lock checks it), so these stay
        // inside the data directory. Pinned folders are read-only.
        let warn = |what: &str, e: std::io::Error| {
            tracing::warn!(target: "mod", id = %id, error = %e, "can't delete a removed mod's {what}");
        };
        if let Err(e) = self.store.remove_mod(&id) {
            warn("pinned folders", e);
        }
        if let Some(url) = unused_clone
            && let Err(e) = self.store.remove_repo(&url)
        {
            warn("repository clone", e);
        }
        if !keep_data
            && let Err(e) = coqo_mods::store::remove_tree(&self.data.join(MOD_DATA_DIR).join(&id))
        {
            warn("data", e);
        }
        self.changes.notify();
        tracing::info!(target: "mod", id = %id, keep_data, "mod removed");
        Ok(())
    }
}

impl Mods {
    /// `mods/restart`: read the manifest again, stop the mod, and start it
    /// when it may run. Clears `crashed` and `failed`.
    pub async fn restart(&self, IdParams { id }: IdParams) -> Result<ModInfo, ErrorObject> {
        self.restart_as(id, false).await
    }

    /// `mod_restart`: as [`Self::restart`], but the process an agent starts
    /// gets no secrets until the user starts the mod (#1019).
    pub async fn restart_by_agent(&self, id: &str) -> Result<ModInfo, ErrorObject> {
        self.restart_as(id.to_owned(), true).await
    }

    async fn restart_as(&self, id: String, by_agent: bool) -> Result<ModInfo, ErrorObject> {
        let mut inner = self.inner.lock().await;
        self.usable(&mut inner).await?;
        let entry = Self::current_lock(&inner)
            .get(&id)
            .cloned()
            .ok_or_else(|| unknown(&id))?;
        inner
            .loaded
            .insert(id.clone(), Loaded::read(&self.data, &entry));
        self.sync_settings(&inner);
        if inner.started.remove(&id).is_some() {
            self.runtime.stop(&id).await;
        }
        if by_agent {
            inner.by_agent.insert(id.clone());
        } else {
            inner.by_agent.remove(&id);
        }
        self.start_if_allowed(&mut inner, &id);
        self.changes.notify();
        tracing::info!(target: "mod", id = %id, by_agent, "mod restarted");
        self.info_or_unknown(&inner, &id)
    }

    /// `mods/log`: the lines kept first (or those after `since`), then
    /// each new one.
    pub async fn log(
        &self,
        IdParams { id }: IdParams,
        since: Option<u64>,
    ) -> Result<EventFeed<ModLogLine>, ErrorObject> {
        {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            if Self::current_lock(&inner).get(&id).is_none() {
                return Err(unknown(&id));
            }
        }
        let lines = self.runtime.log(&id);
        match since {
            Some(since) => lines.subscribe(Some(since)),
            None => Ok(lines.subscribe_retained()),
        }
    }
}

impl Mods {
    /// Mod `id`'s secret setting `key`, as its manifest declares it now.
    fn secret_setting(inner: &Inner, id: &str, key: &str) -> Result<(), ErrorObject> {
        let loaded = inner.loaded.get(id).ok_or_else(|| unknown(id))?;
        let Some(m) = loaded.manifest.as_ref() else {
            return Err(invalid_manifest(&loaded.checked));
        };
        match m.setting(key) {
            Some(s) if s.is_secret() => Ok(()),
            _ => Err(ErrorObject::invalid_params(format!(
                "`{key}` is not a secret setting of the mod `{id}`"
            ))),
        }
    }

    /// `mods/setSecretSetting`: into the keychain, never anywhere else. The
    /// lock remembers the key (not the value), so removing the mod deletes
    /// it even if a later manifest no longer declares it.
    pub async fn set_secret_setting(
        &self,
        p: SecretSettingParams,
    ) -> Result<SecretSettingResult, ErrorObject> {
        let SecretSettingParams { id, key, value } = p;
        {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            let mut next = Self::current_lock(&inner);
            let entry = next.get_mut(&id).ok_or_else(|| unknown(&id))?;
            Self::secret_setting(&inner, &id, &key)?;
            if value.expose().is_empty() {
                return Err(ErrorObject::invalid_params("The value is empty"));
            }
            if !entry.secret_settings.contains(&key) {
                entry.secret_settings.push(key.clone());
                self.save(&mut inner, next)?;
            }
            self.settings.set_secret(&id, &key, value).await?;
        }
        self.push_settings(&id).await;
        self.changes.notify();
        Ok(SecretSettingResult { set: true })
    }

    /// `mods/clearSecretSetting`: out of the keychain.
    pub async fn clear_secret_setting(
        &self,
        p: SettingKeyParams,
    ) -> Result<SecretSettingResult, ErrorObject> {
        let SettingKeyParams { id, key } = p;
        {
            let mut inner = self.inner.lock().await;
            self.usable(&mut inner).await?;
            if Self::current_lock(&inner).get(&id).is_none() {
                return Err(unknown(&id));
            }
            Self::secret_setting(&inner, &id, &key)?;
            self.settings.clear_secret(&id, &key).await?;
        }
        self.push_settings(&id).await;
        self.changes.notify();
        Ok(SecretSettingResult { set: false })
    }
}

impl Mods {
    /// Record in the lock that mod `id` keeps its own entry `name` in the
    /// keychain (#1018). At most [`MAX_OWN_SECRETS`] names: another is
    /// `MOD_BUSY`.
    async fn record_own_secret(&self, id: &str, name: &str) -> Result<(), ErrorObject> {
        let mut inner = self.inner.lock().await;
        self.usable(&mut inner).await?;
        let mut next = Self::current_lock(&inner);
        let entry = next.get_mut(id).ok_or_else(|| unknown(id))?;
        if entry.own_secrets.iter().any(|n| n == name) {
            return Ok(());
        }
        if entry.own_secrets.len() >= MAX_OWN_SECRETS {
            return Err(error(
                codes::MOD_BUSY,
                format!("It keeps {MAX_OWN_SECRETS} keychain entries already; delete one first"),
            ));
        }
        entry.own_secrets.push(name.to_owned());
        self.save(&mut inner, next)
    }

    /// Mod `id` deleted its own keychain entry `name`: no longer recorded.
    async fn forget_own_secret(&self, id: &str, name: &str) {
        let mut inner = self.inner.lock().await;
        if self.usable(&mut inner).await.is_err() {
            return;
        }
        let mut next = Self::current_lock(&inner);
        let Some(entry) = next.get_mut(id) else {
            return;
        };
        let before = entry.own_secrets.len();
        entry.own_secrets.retain(|n| n != name);
        if entry.own_secrets.len() != before
            && let Err(e) = self.save(&mut inner, next)
        {
            tracing::warn!(target: "mod", id = %id, error = %e.message, "can't update the lock");
        }
    }
}

/// Whether `m` has secrets a process could be given: a secret setting, or
/// the `keychain` permission.
fn has_secrets(m: &Manifest) -> bool {
    m.settings.iter().any(|s| s.is_secret())
        || m.permissions
            .coqo
            .contains(&coqo_mods::Permission::Keychain)
}

/// The keys of `m`'s secret settings.
fn secret_keys(m: &Manifest) -> Vec<String> {
    m.settings
        .iter()
        .filter(|s| s.is_secret())
        .map(|s| s.key.clone())
        .collect()
}

/// What an install puts in the lock, once it is checked.
enum Pending {
    Local(PathBuf),
    Git(Box<coqo_mods::store::Resolved>),
}

fn grant_for(m: &Manifest, consent_sha256: String) -> Grant {
    Grant::new(
        consent_sha256,
        m.permissions
            .coqo
            .iter()
            .map(|p| p.id().to_owned())
            .collect(),
        coqo_mods::rfc3339(SystemTime::now()),
    )
}

/// Register `mods/*`. Every route takes the daemon token only.
pub fn register(router: Router, mods: Arc<Mods>) -> Router {
    let log = Arc::clone(&mods.changes.log);
    let m = || Arc::clone(&mods);
    let (list, inspect, install, enable, disable, remove) = (m(), m(), m(), m(), m(), m());
    let (restart, log_lines, check, set_secret, clear_secret) = (m(), m(), m(), m(), m());
    let (plan, update, rollback) = (m(), m(), m());
    router
        .method_with::<mm::List, _, _>(Access::daemon(), move |_, ListParams {}| {
            let mods = Arc::clone(&list);
            async move { Ok(mods.list().await) }
        })
        .method_with::<mm::Inspect, _, _>(Access::daemon(), move |_, p: InspectParams| {
            let mods = Arc::clone(&inspect);
            async move { mods.inspect(p.source).await }
        })
        .method_with::<mm::Install, _, _>(Access::daemon(), move |_, p: InstallParams| {
            let mods = Arc::clone(&install);
            async move { mods.install(p).await }
        })
        .method_with::<mm::Enable, _, _>(Access::daemon(), move |_, p: EnableParams| {
            let mods = Arc::clone(&enable);
            async move { mods.enable(p).await }
        })
        .method_with::<mm::Disable, _, _>(Access::daemon(), move |_, p: IdParams| {
            let mods = Arc::clone(&disable);
            async move { mods.disable(p).await }
        })
        .method_with::<mm::Remove, _, _>(Access::daemon(), move |_, p: RemoveParams| {
            let mods = Arc::clone(&remove);
            async move { mods.remove(p).await }
        })
        .method_with::<mm::Restart, _, _>(Access::daemon(), move |_, p: IdParams| {
            let mods = Arc::clone(&restart);
            async move { mods.restart(p).await }
        })
        .method_with::<mm::CheckUpdates, _, _>(
            Access::daemon(),
            move |_, p: mm::CheckUpdatesParams| {
                let mods = Arc::clone(&check);
                async move { mods.check_updates(p).await }
            },
        )
        .method_with::<mm::SetSecretSetting, _, _>(
            Access::daemon(),
            move |_, p: SecretSettingParams| {
                let mods = Arc::clone(&set_secret);
                async move { mods.set_secret_setting(p).await }
            },
        )
        .method_with::<mm::ClearSecretSetting, _, _>(
            Access::daemon(),
            move |_, p: SettingKeyParams| {
                let mods = Arc::clone(&clear_secret);
                async move { mods.clear_secret_setting(p).await }
            },
        )
        .method_with::<mm::UpdatePlan, _, _>(Access::daemon(), move |_, p: mm::UpdatePlanParams| {
            let mods = Arc::clone(&plan);
            async move { mods.update_plan(p).await }
        })
        .method_with::<mm::Update, _, _>(Access::daemon(), move |_, p: mm::UpdateParams| {
            let mods = Arc::clone(&update);
            async move { mods.update(p).await }
        })
        .method_with::<mm::Rollback, _, _>(Access::daemon(), move |_, p: mm::RollbackParams| {
            let mods = Arc::clone(&rollback);
            async move { mods.rollback(p).await }
        })
        .topic_with::<mm::Changes, _, _>(Access::daemon(), move |_, _, _| {
            std::future::ready(log.subscribe(None))
        })
        .topic_with::<mm::Log, _, _>(Access::daemon(), move |_, p: IdParams, since| {
            let mods = Arc::clone(&log_lines);
            async move { mods.log(p, since).await }
        })
}
