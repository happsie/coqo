// SPDX-License-Identifier: Apache-2.0

//! `langservers/*`: installing language servers for the user (#452, ADR
//! 0045), and the ⚡ bolt's [`ServerInstaller`].
//!
//! **Consent.** Nothing is installed until the user turns a language on
//! (Settings or the bolt) or presses Install; the Settings page says first
//! what is fetched, from where, and how big ([`InstallOffer`]).
//!
//! **Where.** Only under `<data>/language-servers/<id>/<version>/`
//! (`coqo_lsp_client::managed`): never system-wide, never on `PATH` or in
//! `~/.local/bin`, never with sudo. A server the user has (their
//! `lsp.<id>.command`, or on `PATH`) always wins; resolution is
//! `coqo_lsp_client::registry::resolve`'s.
//!
//! **How**, per recipe:
//! - **Archive:** an `https` download (the updater's client: no cookies, no
//!   tokens, only a `User-Agent`), its size capped at the pinned size, its
//!   SHA-256 checked against the pinned one *before* anything is unpacked;
//!   then a safe unpack ([`unpack`]) and `chmod +x` of the entry.
//! - **Npm:** the user's own `npm install --prefix <staging>
//!   --ignore-scripts <package>@<version>`: no package's install scripts
//!   run (none of the pinned servers needs one); npm checks the registry's
//!   integrity hashes.
//! - **GoInstall:** `GOBIN=<staging> GOTOOLCHAIN=local go install
//!   <module>@<version>`, the version being the newest the user's Go
//!   builds (#536); Go checks the module against its checksum database and
//!   never fetches a toolchain.
//! - **Pip:** a private virtualenv in the staging folder (`venv/`), made by
//!   the user's uv (`uv venv`, never downloading a Python), else by
//!   Python's own `python3 -m venv`; then `uv pip install` (or the
//!   virtualenv's pip) of the pinned wheels with `--require-hashes
//!   --no-deps --only-binary :all:`, so every wheel is checked against its
//!   pinned SHA-256 and no package's build code runs. The program is a
//!   launcher Coqo writes ([`pip_launcher`]): the virtualenv's own scripts
//!   name the staging folder in their `#!` line.
//!
//! - **Runtimes** (#688): with no Node.js 18 or newer and npm, no `go`, or
//!   neither uv nor a working `python3 -m venv` on `PATH`, Coqo's own
//!   Node.js, Go or uv is installed first (`provide`, pinned and
//!   verified), and npm, Go or uv runs from it; a uv without a Python
//!   fetches one into `<data>/runtimes/.uv-python`.
//!
//! **Atomic.** Everything goes into `<id>/.staging-<version>-<random>/`
//! first; only a finished, verified install is renamed to `<version>/`,
//! and `current` is written (through a rename) after. An interrupted
//! install leaves a staging folder that nothing uses and the next install
//! deletes. Cancelling stops the download or kills npm or Go, and deletes
//! the staging folder.
//!
//! **Updates** come with Coqo: a newer Coqo pins newer versions, and the
//! page offers Update; nothing updates by itself. The version before is
//! kept for Roll back (two versions in all). Remove deletes `<id>/`.

mod provide;
pub mod runtime;
pub mod unpack;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use coqo_lsp_client::lang::tools;
use coqo_lsp_client::registry::{self, InstallRecipe, Lookup, Resolution};
use coqo_lsp_client::{BoxFuture, LspManager, Registry, ServerDef, managed};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::langservers::{
    self as lsm, InUse, InstallOffer, ListResult, ManagedServer, ServersChanged,
};
use coqo_protocol::methods::lsp::{CommandSource, Progress};
use coqo_protocol::{Access, ErrorObject, Router, SeqLog};
use coqo_updater::http::Http;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::intellisense::{InstallProgress, ServerInstaller};
use crate::settings::SettingsService;
use crate::workspace::WorkspaceService;

/// Versions of a server kept: the one in use and one to roll back to.
const KEEP: usize = 2;
/// The most a download without a pinned size may be.
const MAX_DOWNLOAD: u64 = 2 * 1024 * 1024 * 1024;
/// How long a runtime check is reused.
const RUNTIME_TTL: Duration = Duration::from_secs(30);
/// How long npm or `go install` may take.
const TOOL_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Change events kept.
const CHANGE_LOG: usize = 64;

/// About how much an npm or Go install takes, for the confirm line.
fn approx_bytes(server: &str) -> Option<u64> {
    const MB: u64 = 1024 * 1024;
    Some(match server {
        "vtsls" => 45 * MB,
        "intelephense" => 30 * MB,
        "gopls" => 40 * MB,
        // basedpyright's wheel and the Node.js wheel it runs on.
        "basedpyright" => 75 * MB,
        "pyright" => 20 * MB,
        "ruff" => 11 * MB,
        _ => return None,
    })
}

/// What the installer needs.
#[derive(Clone, Debug)]
pub struct LangServersConfig {
    /// `<data>/language-servers`.
    pub root: PathBuf,
    /// The servers.
    pub registry: Registry,
    /// Where to find runtimes and users' servers (the daemon's `PATH` and
    /// `JAVA_HOME` by default).
    pub env: runtime::Env,
    /// This machine's platform (`linux-x64`).
    pub platform: String,
    /// Run servers' probe commands (`rustup which`) when resolving.
    pub probe: bool,
    /// The user's home folder, where servers' known install places are
    /// looked in (the IntelliJ server in a VS Code extension, #460);
    /// `None`: not looked in.
    pub home: Option<PathBuf>,
    /// The runtimes Coqo installs for servers (#687): the builtin ones.
    pub runtimes: Vec<coqo_lsp_client::runtimes::RuntimeRecipe>,
}

impl LangServersConfig {
    /// The daemon's: the builtin servers under `root`.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            registry: Registry::builtin(),
            env: runtime::Env::from_process(),
            platform: registry::current_platform().to_owned(),
            probe: true,
            home: None,
            runtimes: coqo_lsp_client::lang::runtime_recipes(),
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// Running installs: their progress and how to stop them.
    installing: HashMap<String, (Option<Progress>, CancellationToken)>,
    /// The last install error per server.
    errors: HashMap<String, String>,
    /// Runtime checks: when, and why it is missing (`None`: fine).
    runtimes: HashMap<String, (Instant, Option<String>)>,
    /// The Go check: when, and the Go found with its version.
    go: Option<(Instant, runtime::GoFound)>,
}

#[derive(Debug)]
struct Inner {
    config: LangServersConfig,
    http: Result<Http, String>,
    settings: Option<Arc<SettingsService>>,
    /// Weak: the manager holds this service (as its install provider),
    /// so a strong reference back would be an `Arc` cycle that keeps every
    /// service alive after the daemon stops (#859).
    lsp: Mutex<Weak<LspManager>>,
    /// For a workspace's roots, where its projects' own servers are.
    workspaces: Mutex<Option<Arc<WorkspaceService>>>,
    state: Mutex<State>,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    changes: Arc<SeqLog<ServersChanged>>,
}

/// The installer service. Cheap to clone.
#[derive(Clone, Debug)]
pub struct LangServers {
    inner: Arc<Inner>,
}

/// The uv and the Python a Python server's install runs
/// ([`LangServers::python_tools`]).
struct PythonTools {
    /// uv: the user's, or Coqo's.
    uv: Option<PathBuf>,
    /// A Python 3; `None`: uv fetches one.
    python: Option<PathBuf>,
}

/// Why an install failed.
fn failed(server: &str, reason: &str, message: impl Into<String>) -> ErrorObject {
    let mut e = ErrorObject::new(codes::LSP_INSTALL_FAILED, message.into());
    e.data = Some(json!({"server": server, "reason": reason}));
    e
}

fn blocked(server: &str, message: impl Into<String>) -> ErrorObject {
    let mut e = ErrorObject::new(codes::LSP_INSTALL_BLOCKED, message.into());
    e.data = Some(json!({"server": server}));
    e
}

/// A random suffix for staging folders.
fn random_suffix() -> String {
    let mut b = [0u8; 6];
    let _ = getrandom::fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Remove `path` (a folder or a file), off the async workers.
async fn remove_all(path: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || {
        if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        }
    })
    .await;
}

impl LangServers {
    /// The service. `settings` is where the user's `lsp.<id>.command` is
    /// read; `http` the download client (the updater's, `https` only).
    pub fn new(
        config: LangServersConfig,
        http: Result<Http, String>,
        settings: Option<Arc<SettingsService>>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                http,
                settings,
                lsp: Mutex::new(Weak::new()),
                workspaces: Mutex::new(None),
                state: Mutex::default(),
                locks: Mutex::default(),
                changes: Arc::new(SeqLog::new(CHANGE_LOG)),
            }),
        }
    }

    /// The daemon's, with the updater's HTTPS client: every built-in
    /// server.
    pub fn for_daemon(root: PathBuf, settings: Option<Arc<SettingsService>>) -> Self {
        let http = Http::new(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string());
        let config = LangServersConfig {
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from),
            ..LangServersConfig::new(root)
        };
        Self::new(config, http, settings)
    }

    /// Tell `manager` when a managed install changes, so its next start
    /// resolves the command again.
    pub fn attach(&self, manager: &Arc<LspManager>) {
        *self.inner.lsp.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(manager);
    }

    /// Look up workspaces' roots in `workspaces`, so a list for a workspace
    /// shows the servers its projects bring (#487).
    pub fn attach_workspaces(&self, workspaces: Arc<WorkspaceService>) {
        *self
            .inner
            .workspaces
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(workspaces);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn root(&self) -> &Path {
        &self.inner.config.root
    }

    fn def(&self, id: &str) -> Result<Arc<ServerDef>, ErrorObject> {
        self.inner.config.registry.get(id).cloned().ok_or_else(|| {
            ErrorObject::new(codes::LSP_NO_SERVER, format!("no language server `{id}`"))
        })
    }

    fn changed(&self, server: &str) {
        self.inner.changes.publish(ServersChanged {
            server: Some(server.to_owned()),
        });
    }

    fn forget(&self, server: &str) {
        let lsp = self
            .inner
            .lsp
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade();
        if let Some(m) = lsp {
            m.forget_resolution(server);
        }
    }

    /// The user's `lsp.<id>.command`.
    fn user_command(&self, id: &str) -> Option<String> {
        let v = self
            .inner
            .settings
            .as_ref()?
            .set_value(None, &registry::setting_key(id))?;
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    fn lookup(&self, id: &str, project: Vec<PathBuf>) -> Lookup {
        let lsp = self
            .inner
            .lsp
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade();
        Lookup {
            user: self.user_command(id),
            path: self.inner.config.env.path.clone(),
            managed: Some(self.root().to_path_buf()),
            probe: self.inner.config.probe,
            home: self.inner.config.home.clone(),
            project,
            // The copies that said they expired, skipped as the manager
            // skips them (#817).
            expired: lsp.map(|m| m.expired_programs()).unwrap_or_default(),
        }
    }

    /// `workspace`'s roots, for the project's own servers (#487).
    async fn project_folders(&self, workspace: Option<&str>) -> Vec<PathBuf> {
        let workspaces = self
            .inner
            .workspaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match (workspaces, workspace) {
            (Some(s), Some(w)) => s
                .roots(w.into())
                .await
                .map(|roots| roots.into_iter().map(|(_, p)| p).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    // ---- what an install would do ------------------------------------------------

    /// What installing `def` fetches, or why it can't be fetched here.
    fn offer(&self, def: &ServerDef) -> Result<InstallOffer, String> {
        let recipe = def
            .install
            .as_ref()
            .ok_or_else(|| format!("Coqo has no way to install {}.", def.name))?;
        let runtime = def.runtime.as_ref().map(registry::Runtime::describe);
        Ok(match recipe {
            InstallRecipe::Npm {
                package, version, ..
            } => InstallOffer {
                method: "npm".into(),
                what: package.clone(),
                version: version.clone(),
                from: "the npm registry, with your npm".into(),
                bytes: approx_bytes(&def.id),
                approximate: true,
                runtime,
            },
            InstallRecipe::GoInstall { module, .. } => InstallOffer {
                method: "goInstall".into(),
                what: module.clone(),
                version: self
                    .install_version(def)
                    .unwrap_or_else(|_| recipe.version().to_owned()),
                from: "the Go module proxy, with your Go".into(),
                bytes: approx_bytes(&def.id),
                approximate: true,
                runtime: runtime.or_else(|| Some("go".into())),
            },
            InstallRecipe::Pip { packages, .. } => InstallOffer {
                method: "pip".into(),
                what: packages.first().map(|p| p.name.clone()).unwrap_or_default(),
                version: recipe.version().to_owned(),
                from: "PyPI, with your uv or Python's pip, into a virtualenv of Coqo's own".into(),
                bytes: approx_bytes(&def.id),
                approximate: true,
                runtime: runtime.or_else(|| Some("python".into())),
            },
            InstallRecipe::Archive { version, .. } => {
                let (asset, url) =
                    recipe
                        .archive_for(&self.inner.config.platform)
                        .ok_or_else(|| {
                            format!(
                                "Coqo has no {} download for this platform ({}).",
                                def.name, self.inner.config.platform
                            )
                        })?;
                if asset.sha256.is_none() {
                    return Err(format!(
                        "Coqo has no checksum pinned for {}'s {} download, so it won't fetch it.",
                        def.name, asset.asset
                    ));
                }
                InstallOffer {
                    method: "archive".into(),
                    what: asset.asset.clone(),
                    version: version.clone(),
                    from: url,
                    bytes: asset.size,
                    approximate: false,
                    runtime,
                }
            }
        })
    }

    /// The runtimes `def` needs, as `(name, min_major)`: none that Coqo
    /// installs itself when missing (#687, [`registry::Runtime::provided_by`]).
    fn needs(&self, def: &ServerDef) -> Vec<(String, Option<u32>)> {
        let mut out = Vec::new();
        // Node.js and npm, uv or a Python, Go: Coqo's when the user has
        // none (#688, [`Self::install_runtime`]).
        if matches!(
            def.install,
            Some(
                InstallRecipe::Npm { .. }
                    | InstallRecipe::GoInstall { .. }
                    | InstallRecipe::Pip { .. }
            )
        ) && self.provided(def).is_some()
        {
            return out;
        }
        match &def.install {
            Some(InstallRecipe::Npm { .. }) => {
                let min = def.runtime.as_ref().and_then(|r| r.min_major);
                out.push(("node".to_owned(), min));
                out.push(("npm".to_owned(), None));
            }
            Some(InstallRecipe::GoInstall { .. }) => out.push(("go".to_owned(), None)),
            Some(InstallRecipe::Pip { .. }) => {
                let min = def.runtime.as_ref().and_then(|r| r.min_major);
                out.push(("python".to_owned(), min));
            }
            _ => {
                if let Some(r) = &def.runtime {
                    let provided = r.provided_by.as_ref().is_some_and(|(name, version)| {
                        self.runtime_recipe(name, version).is_some_and(|recipe| {
                            recipe
                                .asset_for(&self.inner.config.platform)
                                .is_some_and(|(a, _)| a.archive.sha256.is_some())
                        })
                    });
                    if !provided {
                        out.push((r.name.clone(), r.min_major));
                    }
                }
            }
        }
        out
    }

    /// The managed runtime Coqo installs for `def` when the user has none
    /// that qualifies (`node`/`26`), if it can on this platform.
    fn provided(&self, def: &ServerDef) -> Option<(String, String)> {
        let (name, version) = def.runtime.as_ref()?.provided_by.clone()?;
        let recipe = self.runtime_recipe(&name, &version)?;
        let (asset, _) = recipe.asset_for(&self.inner.config.platform)?;
        asset.archive.sha256.is_some().then_some((name, version))
    }

    /// Install `def`'s managed runtime for an install (#688), showing its
    /// progress as the install's: its home.
    async fn install_runtime(
        &self,
        def: &ServerDef,
        progress: &InstallProgress,
    ) -> Result<PathBuf, ErrorObject> {
        let id = def.id.clone();
        let (name, version) = self.provided(def).ok_or_else(|| {
            blocked(
                &id,
                format!("Coqo has no runtime to install for {} here.", def.name),
            )
        })?;
        let shown: coqo_lsp_client::ProvideProgress = {
            let (progress, token) = (Arc::clone(progress), format!("install-{id}"));
            Arc::new(move |p: Progress| {
                progress(Progress {
                    token: token.clone(),
                    ..p
                });
            })
        };
        self.ensure_runtime(&name, &version, &format!("for {}", def.name), &shown)
            .await
            .map_err(|why| failed(&id, "runtime", why))
    }

    /// The Go on `PATH` and its version. Blocking; cached a little.
    fn go_found(&self) -> runtime::GoFound {
        if let Some((at, found)) = &self.state().go
            && at.elapsed() < RUNTIME_TTL
        {
            return found.clone();
        }
        let found = runtime::go_version(&self.inner.config.env);
        self.state().go = Some((Instant::now(), found.clone()));
        found
    }

    /// The version of `def` to install here: the pinned one, or for a
    /// `go install` the newest the user's Go builds (#536). `Err`: why
    /// none can be, for people. Blocking (it may run `go version`).
    fn install_version(&self, def: &ServerDef) -> Result<String, String> {
        let Some(recipe) = &def.install else {
            return Err(format!("Coqo has no way to install {}.", def.name));
        };
        let InstallRecipe::GoInstall { by_go, bin, .. } = recipe else {
            return Ok(recipe.version().to_owned());
        };
        if by_go.is_empty() {
            return Ok(recipe.version().to_owned());
        }
        let Some((go, have)) = self.go_found() else {
            // No Go: the runtime check says so.
            return Ok(recipe.version().to_owned());
        };
        recipe
            .version_for_go(have)
            .map(str::to_owned)
            .map_err(|needs| {
                let (major, minor, patch) = have.unwrap_or_default();
                format!(
                    "{bin} needs Go {needs} or newer to build; found Go {major}.{minor}.{patch} at {}. Update Go from go.dev, then Install again.",
                    go.display()
                )
            })
    }

    /// Why `def` can't be installed and run here (a missing runtime), or
    /// `None`. Blocking (it runs `java -version`); cached a little.
    fn runtime_problem(&self, def: &ServerDef) -> Option<String> {
        for (name, min) in self.needs(def) {
            // Per server: the problem names the server it is for (#625:
            // Emmet's row said "JSON … needs Node.js").
            let key = format!("{}:{name}:{min:?}", def.id);
            let cached = self
                .state()
                .runtimes
                .get(&key)
                .filter(|(at, _)| at.elapsed() < RUNTIME_TTL)
                .map(|(_, p)| p.clone());
            let problem = match cached {
                Some(p) => p,
                None => {
                    let p = runtime::check(&def.name, &name, min, &self.inner.config.env);
                    self.state()
                        .runtimes
                        .insert(key, (Instant::now(), p.clone()));
                    p
                }
            };
            if problem.is_some() {
                return problem;
            }
        }
        self.install_version(def).err()
    }

    // ---- reading -----------------------------------------------------------------

    /// One server's row, as it runs in `project` folders. Blocking.
    fn row_blocking(&self, def: &ServerDef, project: &[PathBuf]) -> ManagedServer {
        let resolution: Resolution =
            registry::resolve(def, &self.lookup(&def.id, project.to_vec()));
        let installed = managed::installed_versions(self.root(), &def.id);
        let pinned = def.install.as_ref().map(|r| {
            self.install_version(def)
                .unwrap_or_else(|_| r.version().to_owned())
        });
        let in_use = resolution.program.as_ref().map(|p| InUse {
            path: p.display().to_string(),
            source: resolution.source.unwrap_or(CommandSource::Path),
            version: resolution.version.clone(),
        });
        let managed_version = in_use
            .as_ref()
            .filter(|u| u.source == CommandSource::Managed)
            .and_then(|u| u.version.clone());
        let update = match (&managed_version, &pinned) {
            (Some(v), Some(p)) if v != p => Some(p.clone()),
            _ => None,
        };
        let previous = managed_version
            .as_ref()
            .and_then(|v| installed.iter().rev().find(|other| *other != v).cloned());
        let offer = self.offer(def);
        let blocked = match &offer {
            Err(why) => Some(why.clone()),
            Ok(_) => self.runtime_problem(def),
        };
        let (installing, error) = {
            let st = self.state();
            (
                st.installing.get(&def.id).map(|(p, _)| {
                    p.clone().unwrap_or_else(|| Progress {
                        token: format!("install-{}", def.id),
                        title: format!("Installing {}", def.name),
                        message: None,
                        percentage: None,
                    })
                }),
                st.errors.get(&def.id).cloned(),
            )
        };
        ManagedServer {
            id: def.id.clone(),
            name: def.name.clone(),
            languages: def.languages(),
            in_use,
            installed,
            pinned,
            update,
            previous,
            offer: offer.ok(),
            blocked,
            installing,
            error,
            needs: def.needs.clone(),
            tried: if resolution.is_missing() && def.install.is_none() {
                resolution.tried.clone()
            } else {
                Vec::new()
            },
            note: resolution.expired_note(def).map(|(text, _)| text),
        }
    }

    async fn row(&self, def: Arc<ServerDef>) -> ManagedServer {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.row_blocking(&def, &[]))
            .await
            .unwrap_or_else(|e| panic!("langservers row: {e}"))
    }

    /// `langservers/list`: as the servers run in `workspace`'s projects.
    pub async fn list(&self, workspace: Option<&str>) -> ListResult {
        let me = self.clone();
        let project = self.project_folders(workspace).await;
        let servers = tokio::task::spawn_blocking(move || {
            me.inner
                .config
                .registry
                .all()
                .iter()
                .map(|d| me.row_blocking(d, &project))
                .collect()
        })
        .await
        .unwrap_or_default();
        ListResult { servers }
    }

    // ---- writing -----------------------------------------------------------------

    /// `langservers/install`: start installing `server` in the background.
    pub async fn start_install(&self, server: &str) -> Result<ManagedServer, ErrorObject> {
        let def = self.def(server)?;
        {
            let me = self.clone();
            let d = Arc::clone(&def);
            let problem = tokio::task::spawn_blocking(move || match me.offer(&d) {
                Err(why) => Some(why),
                Ok(_) => me.runtime_problem(&d),
            })
            .await
            .ok()
            .flatten();
            if let Some(why) = problem {
                return Err(blocked(server, why));
            }
        }
        // Shown as installing at once.
        self.state()
            .installing
            .entry(server.to_owned())
            .or_insert_with(|| (None, CancellationToken::new()));
        let me = self.clone();
        let d = Arc::clone(&def);
        tokio::spawn(async move {
            let _ = me.install_now(d, None).await;
        });
        Ok(self.row(def).await)
    }

    /// `langservers/cancel`.
    pub async fn cancel(&self, server: &str) -> Result<ManagedServer, ErrorObject> {
        let def = self.def(server)?;
        if let Some((_, token)) = self.state().installing.get(server) {
            token.cancel();
        }
        Ok(self.row(def).await)
    }

    /// `langservers/rollback`.
    pub async fn rollback(&self, server: &str) -> Result<ManagedServer, ErrorObject> {
        let def = self.def(server)?;
        let lock = self.lock_for(server);
        let _guard = lock.lock().await;
        let row = self.row(Arc::clone(&def)).await;
        let previous = row.previous.clone().ok_or_else(|| {
            ErrorObject::new(
                coqo_protocol::message::codes::INVALID_PARAMS,
                format!("there is no earlier {} to roll back to", def.name),
            )
        })?;
        let (root, id, v) = (self.root().to_path_buf(), def.id.clone(), previous.clone());
        tokio::task::spawn_blocking(move || managed::set_current(&root, &id, &v))
            .await
            .map_err(|e| ErrorObject::internal(e.to_string()))?
            .map_err(|e| failed(server, "io", format!("cannot roll back: {e}")))?;
        tracing::info!(server, version = %previous, "rolled back a language server");
        self.forget(server);
        self.changed(server);
        Ok(self.row(def).await)
    }

    /// `langservers/remove`: delete Coqo's installs of `server`.
    pub async fn remove(&self, server: &str) -> Result<ManagedServer, ErrorObject> {
        let def = self.def(server)?;
        if let Some((_, token)) = self.state().installing.get(server) {
            token.cancel();
        }
        let lock = self.lock_for(server);
        let _guard = lock.lock().await;
        let dir = managed::server_dir(self.root(), &def.id);
        if dir.exists() {
            // Out of the way first (one rename), then deleted.
            let trash = self
                .root()
                .join(format!(".trash-{}-{}", def.id, random_suffix()));
            tokio::fs::rename(&dir, &trash).await.map_err(|e| {
                failed(
                    server,
                    "io",
                    format!("cannot remove {}: {e}", dir.display()),
                )
            })?;
            remove_all(trash).await;
            tracing::info!(server, "removed a managed language server");
        }
        self.state().errors.remove(server);
        self.forget(server);
        self.changed(server);
        Ok(self.row(def).await)
    }

    fn lock_for(&self, server: &str) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(
            self.inner
                .locks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(server.to_owned())
                .or_default(),
        )
    }

    /// Install `def`'s pinned version now and make it the one in use;
    /// `progress` also hears how it goes. Installs of one server run one at
    /// a time; one that finds the version already there just uses it.
    pub async fn install_now(
        &self,
        def: Arc<ServerDef>,
        progress: Option<InstallProgress>,
    ) -> Result<String, ErrorObject> {
        let id = def.id.clone();
        let lock = self.lock_for(&id);
        let _guard = lock.lock().await;
        let token = {
            let mut st = self.state();
            st.errors.remove(&id);
            // `langservers/install` may have shown it already (and it may
            // have been cancelled since).
            st.installing
                .entry(id.clone())
                .or_insert_with(|| (None, CancellationToken::new()))
                .1
                .clone()
        };
        self.changed(&id);
        let report: InstallProgress = {
            let me = self.clone();
            let id = id.clone();
            Arc::new(move |p: Progress| {
                if let Some(entry) = me.state().installing.get_mut(&id) {
                    entry.0 = Some(p.clone());
                }
                if let Some(outer) = &progress {
                    outer(p);
                }
                me.changed(&id);
            })
        };
        let result = self.install_locked(&def, &report, &token).await;
        {
            let mut st = self.state();
            st.installing.remove(&id);
            if let Err(e) = &result {
                st.errors.insert(id.clone(), e.message.clone());
            }
        }
        match &result {
            Ok(v) => tracing::info!(server = %id, version = %v, "installed a language server"),
            Err(e) => {
                tracing::warn!(server = %id, error = %e.message, "a language server install failed")
            }
        }
        self.forget(&id);
        self.changed(&id);
        result
    }

    async fn install_locked(
        &self,
        def: &Arc<ServerDef>,
        progress: &InstallProgress,
        token: &CancellationToken,
    ) -> Result<String, ErrorObject> {
        let id = def.id.clone();
        let recipe = def
            .install
            .clone()
            .ok_or_else(|| blocked(&id, format!("Coqo has no way to install {}.", def.name)))?;
        let version = {
            let me = self.clone();
            let d = Arc::clone(def);
            tokio::task::spawn_blocking(move || me.install_version(&d))
                .await
                .map_err(|e| ErrorObject::internal(e.to_string()))?
                .map_err(|why| blocked(&id, why))?
        };
        if !managed::is_version_name(&version) {
            return Err(failed(&id, "io", format!("{version:?} is not a version")));
        }
        let root = self.root().to_path_buf();
        let server_dir = managed::server_dir(&root, &id);
        let final_dir = server_dir.join(&version);
        let entry = recipe.entry();

        // Already there: use it.
        if managed::is_usable(&final_dir.join(&entry)) {
            let (r, i, v) = (root.clone(), id.clone(), version.clone());
            tokio::task::spawn_blocking(move || managed::set_current(&r, &i, &v))
                .await
                .map_err(|e| ErrorObject::internal(e.to_string()))?
                .map_err(|e| failed(&id, "io", e.to_string()))?;
            return Ok(version);
        }

        // The runtime first: a clear message instead of a failed tool.
        {
            let me = self.clone();
            let d = Arc::clone(def);
            let problem = tokio::task::spawn_blocking(move || {
                me.offer(&d).err().or_else(|| me.runtime_problem(&d))
            })
            .await
            .ok()
            .flatten();
            if let Some(why) = problem {
                return Err(blocked(&id, why));
            }
        }

        // Leftovers of an interrupted install go first.
        tokio::fs::create_dir_all(&server_dir).await.map_err(|e| {
            failed(
                &id,
                "io",
                format!("cannot create {}: {e}", server_dir.display()),
            )
        })?;
        if let Ok(mut rd) = tokio::fs::read_dir(&server_dir).await {
            while let Ok(Some(e)) = rd.next_entry().await {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with(".staging-") || name.starts_with(".trash-") {
                    remove_all(e.path()).await;
                }
            }
        }
        let staging = server_dir.join(format!(".staging-{version}-{}", random_suffix()));
        let unpacked = staging.join("root");
        tokio::fs::create_dir_all(&unpacked).await.map_err(|e| {
            failed(
                &id,
                "io",
                format!("cannot create {}: {e}", unpacked.display()),
            )
        })?;

        let work = self.fetch(def, &recipe, &version, &staging, &unpacked, progress);
        let result = tokio::select! {
            r = work => r,
            () = token.cancelled() => Err(failed(&id, "cancelled", format!("The {} install was cancelled; nothing was installed.", def.name))),
        };
        let result = match result {
            Ok(()) if managed::is_usable(&unpacked.join(&entry)) => Ok(()),
            Ok(()) => Err(failed(
                &id,
                "tool",
                format!(
                    "{} installed, but {} is not in it; nothing was installed.",
                    def.name,
                    entry.display()
                ),
            )),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            remove_all(staging).await;
            return Err(e);
        }

        progress(Progress {
            token: format!("install-{id}"),
            title: format!("Installing {}", def.name),
            message: Some("Finishing".into()),
            percentage: Some(99),
        });
        let (r, i, v) = (root.clone(), id.clone(), version.clone());
        let done = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let server_dir = managed::server_dir(&r, &i);
            let final_dir = server_dir.join(&v);
            if final_dir.exists() {
                // A broken install of this version: out of the way.
                let trash = server_dir.join(format!(".trash-{v}-{}", random_suffix()));
                std::fs::rename(&final_dir, &trash)?;
                let _ = std::fs::remove_dir_all(&trash);
            }
            std::fs::rename(staging.join("root"), &final_dir)?;
            let _ = std::fs::remove_dir_all(&staging);
            managed::set_current(&r, &i, &v)?;
            prune(&r, &i, &v);
            Ok(())
        })
        .await
        .map_err(|e| ErrorObject::internal(e.to_string()))?;
        done.map_err(|e| failed(&id, "io", format!("cannot finish the install: {e}")))?;
        Ok(version)
    }

    /// Fetch `recipe`'s `version` into `unpacked` (inside `staging`).
    async fn fetch(
        &self,
        def: &Arc<ServerDef>,
        recipe: &InstallRecipe,
        version: &str,
        staging: &Path,
        unpacked: &Path,
        progress: &InstallProgress,
    ) -> Result<(), ErrorObject> {
        let id = def.id.as_str();
        let step = |message: &str, percentage: Option<u32>| {
            progress(Progress {
                token: format!("install-{id}"),
                title: format!("Installing {}", def.name),
                message: Some(message.to_owned()),
                percentage,
            });
        };
        match recipe {
            InstallRecipe::Archive { .. } => {
                let (asset, url) = recipe
                    .archive_for(&self.inner.config.platform)
                    .ok_or_else(|| blocked(id, "no download for this platform"))?;
                self.download_unpack(id, asset, &url, staging, unpacked, &recipe.entry(), &step)
                    .await
            }
            InstallRecipe::Npm {
                package, version, ..
            } => {
                let env = &self.inner.config.env;
                let min = def.runtime.as_ref().and_then(|r| r.min_major);
                let theirs = runtime::check(&def.name, "node", min, env).is_none()
                    && runtime::check(&def.name, "npm", None, env).is_none();
                let mut cmd = if theirs {
                    let npm = env
                        .which("npm")
                        .ok_or_else(|| blocked(id, "npm was not found"))?;
                    tokio::process::Command::new(npm)
                } else {
                    // Coqo's Node.js and the npm it comes with (#688).
                    let home = self.install_runtime(def, progress).await?;
                    let mut cmd = tokio::process::Command::new(home.join("bin").join("node"));
                    cmd.arg(home.join("lib/node_modules/npm/bin/npm-cli.js"));
                    if let Some(path) = tools::path_with(&home.join("bin"), env.path.as_deref()) {
                        cmd.env("PATH", path);
                    }
                    cmd
                };
                step(&format!("npm install {package}@{version}"), None);
                cmd.arg("install")
                    .arg("--prefix")
                    .arg(unpacked)
                    // No package's install scripts run: none of the pinned
                    // servers needs one (ADR 0045).
                    .arg("--ignore-scripts")
                    .args(["--no-audit", "--no-fund", "--update-notifier=false"])
                    .arg("--loglevel=error")
                    .arg(format!("{package}@{version}"))
                    .current_dir(unpacked);
                self.run_tool(id, "npm", cmd).await
            }
            InstallRecipe::GoInstall { module, bin, .. } => {
                let env = &self.inner.config.env;
                let mut cmd = match env.which("go") {
                    Some(go) => tokio::process::Command::new(go),
                    None => {
                        // Coqo's Go, when there is none (#688).
                        let home = self.install_runtime(def, progress).await?;
                        let mut cmd = tokio::process::Command::new(home.join("bin").join("go"));
                        if let Some(path) = tools::path_with(&home.join("bin"), env.path.as_deref())
                        {
                            cmd.env("PATH", path);
                        }
                        cmd
                    }
                };
                step(&format!("go install {module}@{version}"), None);
                cmd.arg("install")
                    .arg(format!("{module}@{version}"))
                    .env("GOBIN", unpacked)
                    // The user's Go builds it, or it fails and says so; Go
                    // never fetches a toolchain behind their back (#536).
                    .env("GOTOOLCHAIN", "local")
                    .current_dir(unpacked);
                self.run_tool(id, "go", cmd)
                    .await
                    .map_err(|e| go_too_old(e, bin, version))
            }
            InstallRecipe::Pip { bin, .. } => {
                let requirements = recipe.requirements().unwrap_or_default();
                let file = staging.join("requirements.txt");
                tokio::fs::write(&file, &requirements).await.map_err(|e| {
                    failed(id, "io", format!("cannot write {}: {e}", file.display()))
                })?;
                let what: Vec<&str> = requirements
                    .lines()
                    .filter_map(|l| l.split(' ').next())
                    .collect();
                let what = what.join(" ");
                let tools = self.python_tools(def, progress).await?;
                let (uv, python) = (tools.uv, tools.python);
                let venv = unpacked.join("venv");
                let venv_python = venv.join("bin").join("python");
                // Only the pinned wheels, each checked against its hash.
                let pinned = ["--no-deps", "--require-hashes", "--only-binary", ":all:"];
                if let Some(uv) = uv {
                    step("uv venv", None);
                    let mut cmd = tokio::process::Command::new(&uv);
                    cmd.args(["venv", "--quiet", "--no-project"]);
                    match &python {
                        Some(p) => {
                            cmd.arg("--no-python-downloads")
                                .arg("--python")
                                .arg(p)
                                .env("UV_PYTHON_DOWNLOADS", "never");
                        }
                        None => {
                            // No Python: uv fetches one (checked against
                            // the checksums uv pins) into Coqo's folder
                            // (#688).
                            step(&format!("uv venv --python {}", tools::PYTHON), None);
                            cmd.arg("--managed-python")
                                .arg("--python")
                                .arg(tools::PYTHON)
                                .env("UV_PYTHON_DOWNLOADS", "automatic")
                                .env("UV_PYTHON_INSTALL_DIR", tools::python_dir(&self.data_dir()));
                        }
                    }
                    cmd.arg(&venv).current_dir(unpacked);
                    self.run_tool(id, "uv", cmd).await?;
                    step(&format!("uv pip install {what}"), None);
                    let mut cmd = tokio::process::Command::new(&uv);
                    cmd.args(["pip", "install", "--quiet"])
                        .args(pinned)
                        .arg("--python")
                        .arg(&venv_python)
                        .arg("-r")
                        .arg(&file)
                        .env("UV_PYTHON_DOWNLOADS", "never")
                        .current_dir(unpacked);
                    self.run_tool(id, "uv", cmd).await?;
                } else {
                    let python = python.ok_or_else(|| blocked(id, "Python was not found"))?;
                    step("python3 -m venv", None);
                    let mut cmd = tokio::process::Command::new(&python);
                    cmd.args(["-m", "venv"]).arg(&venv).current_dir(unpacked);
                    self.run_tool(id, "python", cmd).await?;
                    step(&format!("pip install {what}"), None);
                    let mut cmd = tokio::process::Command::new(&venv_python);
                    cmd.args(["-m", "pip", "install", "--quiet", "--no-input"])
                        .arg("--disable-pip-version-check")
                        .args(pinned)
                        .arg("-r")
                        .arg(&file)
                        .current_dir(unpacked);
                    self.run_tool(id, "pip", cmd).await?;
                }
                let (bin, into) = (bin.clone(), unpacked.to_path_buf());
                tokio::task::spawn_blocking(move || pip_launcher(&into, &bin))
                    .await
                    .map_err(|e| ErrorObject::internal(e.to_string()))?
                    .map_err(|e| failed(id, "io", format!("cannot write the launcher: {e}")))
            }
        }
    }

    /// The uv and the Python an [`InstallRecipe::Pip`] install runs: the
    /// user's uv, else the user's Python 3 when its `venv` module works,
    /// else Coqo's uv (#688). A uv without a Python fetches one
    /// ([`tools::PYTHON`]). The one place that picks them.
    async fn python_tools(
        &self,
        def: &ServerDef,
        progress: &InstallProgress,
    ) -> Result<PythonTools, ErrorObject> {
        let env = self.inner.config.env.clone();
        let (uv, python, venv_ok) = {
            let min = def.runtime.as_ref().and_then(|r| r.min_major);
            let name = def.name.clone();
            tokio::task::spawn_blocking(move || {
                let python = runtime::find("python", &env)
                    .filter(|f| f.major.is_none_or(|m| m >= min.unwrap_or(3)))
                    .map(|f| f.program);
                let venv_ok = runtime::check_python_venv(&name, min, &env).is_none();
                (env.which("uv"), python, venv_ok)
            })
            .await
            .map_err(|e| ErrorObject::internal(e.to_string()))?
        };
        if uv.is_some() || venv_ok {
            return Ok(PythonTools { uv, python });
        }
        let home = self.install_runtime(def, progress).await?;
        Ok(PythonTools {
            uv: Some(home.join(tools::UV)),
            python,
        })
    }

    /// Download `asset` from `url` into `staging`, refuse it unless it has
    /// the pinned SHA-256 (checked before anything is unpacked), then
    /// unpack it safely into `unpacked` and make `entry` executable. `id`
    /// names what is installed in errors (a server, a runtime).
    #[allow(clippy::too_many_arguments)]
    async fn download_unpack(
        &self,
        id: &str,
        asset: &registry::ArchiveAsset,
        url: &str,
        staging: &Path,
        unpacked: &Path,
        entry: &Path,
        step: &(dyn Fn(&str, Option<u32>) + Sync),
    ) -> Result<(), ErrorObject> {
        let expected = asset
            .sha256
            .clone()
            .ok_or_else(|| blocked(id, "no pinned checksum"))?
            .to_ascii_lowercase();
        let http = self
            .inner
            .http
            .as_ref()
            .map_err(|e| failed(id, "network", e.clone()))?;
        let file = staging.join("download");
        let cap = asset.size.unwrap_or(MAX_DOWNLOAD);
        step(&format!("Downloading {}", asset.asset), Some(0));
        let mut last = u32::MAX;
        let mut on_chunk = |written: u64, total: Option<u64>| {
            let total = total.or(asset.size).unwrap_or(0);
            if total == 0 {
                return;
            }
            let pc = ((written.min(total) * 90) / total) as u32;
            if pc != last {
                last = pc;
                step(&format!("Downloading {}", asset.asset), Some(pc));
            }
        };
        let (got, _) = http
            .download_with_progress(url, &file, cap, &asset.asset, &mut on_chunk)
            .await
            .map_err(|e| match e {
                coqo_updater::UpdateError::Mismatch { .. } => failed(
                    id,
                    "checksum",
                    format!(
                        "The download of {} is larger than the {cap} bytes Coqo pins; refused, nothing was installed.",
                        asset.asset
                    ),
                ),
                other => failed(
                    id,
                    "network",
                    format!("Couldn't download {}: {other}", asset.asset),
                ),
            })?;
        // Verified before anything is unpacked.
        if got != expected {
            return Err(failed(
                id,
                "checksum",
                format!(
                    "The download of {} does not match the checksum Coqo pins (sha256 {got}, expected {expected}); refused, nothing was installed.",
                    asset.asset
                ),
            ));
        }
        step("Unpacking", Some(92));
        let (format, into, entry) = (asset.format, unpacked.to_path_buf(), entry.to_path_buf());
        tokio::task::spawn_blocking(move || -> Result<(), unpack::UnpackError> {
            unpack::unpack(&file, format, &into, &entry)?;
            let _ = std::fs::remove_file(&file);
            make_executable(&into.join(&entry)).map_err(|e| unpack::UnpackError::Io(e.to_string()))
        })
        .await
        .map_err(|e| ErrorObject::internal(e.to_string()))?
        .map_err(|e| {
            let reason = match e {
                unpack::UnpackError::Unsafe(_) => "unsafe",
                unpack::UnpackError::Io(_) => "io",
            };
            failed(id, reason, format!("{e}; nothing was installed."))
        })
    }

    /// Run npm or Go, killed if the install is dropped (cancelled).
    async fn run_tool(
        &self,
        id: &str,
        tool: &str,
        mut cmd: tokio::process::Command,
    ) -> Result<(), ErrorObject> {
        let has_path = cmd.as_std().get_envs().any(|(k, _)| k == "PATH");
        if let Some(path) = &self.inner.config.env.path
            && !has_path
        {
            cmd.env("PATH", path);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| failed(id, "tool", format!("cannot run {tool}: {e}")))?;
        let out = tokio::time::timeout(TOOL_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| {
                failed(
                    id,
                    "tool",
                    format!("{tool} took too long; nothing was installed."),
                )
            })?
            .map_err(|e| failed(id, "tool", format!("{tool} failed: {e}")))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(4)..].join(" / ");
        Err(failed(
            id,
            "tool",
            format!(
                "{tool} failed ({}): {tail}; nothing was installed.",
                out.status
            ),
        ))
    }
}

/// `go install`'s "requires go >= 1.27.0 (running go 1.26.5; ...)" as the
/// one thing to do; any other error as it was.
fn go_too_old(mut e: ErrorObject, bin: &str, version: &str) -> ErrorObject {
    let word = |after: &str| {
        let at = e.message.find(after)? + after.len();
        let rest = &e.message[at..];
        let end = rest
            .find(|c: char| c.is_whitespace() || c == ';' || c == ')')
            .unwrap_or(rest.len());
        Some(rest[..end].to_owned()).filter(|w| !w.is_empty())
    };
    if let (Some(needs), Some(have)) = (word("requires go >= "), word("(running go ")) {
        e.message = format!(
            "{bin} {version} needs Go {needs} or newer to build; you have Go {have}. Update Go from go.dev, then Install again; nothing was installed."
        );
    }
    e
}

/// Keep the version in use and the newest other one; delete the rest.
fn prune(root: &Path, id: &str, current: &str) {
    let versions = managed::installed_versions(root, id);
    let mut keep = vec![current.to_owned()];
    keep.extend(
        versions
            .iter()
            .rev()
            .filter(|v| *v != current)
            .take(KEEP - 1)
            .cloned(),
    );
    for v in versions {
        if !keep.contains(&v) {
            let _ = std::fs::remove_dir_all(managed::server_dir(root, id).join(v));
        }
    }
}

/// Write `bin/<bin>` in install folder `root`: a launcher that runs
/// `<bin>` from the install's virtualenv `venv/`, wherever the folder is.
/// A script (`#!`) runs with the virtualenv's Python, as its own `#!` line
/// names the staging folder the virtualenv was made in; a binary (Ruff)
/// runs as it is. Nothing is written when the virtualenv has no `<bin>`.
fn pip_launcher(root: &Path, bin: &str) -> std::io::Result<()> {
    use std::io::Read as _;
    let program = root.join("venv").join("bin").join(bin);
    let mut head = [0u8; 2];
    let script = match std::fs::File::open(&program) {
        Ok(mut f) => f.read_exact(&mut head).is_ok() && head == *b"#!",
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let run = if script {
        format!("exec \"$venv/bin/python\" \"$venv/bin/{bin}\" \"$@\"")
    } else {
        format!("exec \"$venv/bin/{bin}\" \"$@\"")
    };
    let text = format!(
        "#!/bin/sh\n\
         # Coqo's launcher for {bin} in this install's virtualenv (ADR 0045).\n\
         venv=\"$(dirname -- \"$0\")/../venv\"\n\
         {run}\n"
    );
    let launcher = root.join("bin").join(bin);
    std::fs::create_dir_all(root.join("bin"))?;
    std::fs::write(&launcher, text)?;
    make_executable(&launcher)
}

fn make_executable(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::symlink_metadata(p)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    let mode = meta.permissions().mode();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode((mode | 0o755) & 0o755))
}

impl ServerInstaller for LangServers {
    fn can_install(&self, def: &ServerDef) -> bool {
        // A runtime that is missing fails the install with its message
        // (shown in the bolt), so only "is there a pinned way" counts here.
        // A `go install`'s offer asks the user's Go which version to build,
        // a blocking `go version`, and its answer doesn't change that: this
        // is called from async code, so it never asks.
        match &def.install {
            Some(InstallRecipe::GoInstall { .. }) => true,
            _ => self.offer(def).is_ok(),
        }
    }

    fn install(
        &self,
        def: Arc<ServerDef>,
        progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>> {
        let me = self.clone();
        Box::pin(async move { me.install_now(def, Some(progress)).await.map(|_| ()) })
    }
}

/// Register `langservers/*`.
pub fn register(router: Router, svc: LangServers) -> Router {
    let s = svc.clone();
    let r = router.method_with::<lsm::List, _, _>(Access::daemon(), move |_ctx, p| {
        let s = s.clone();
        async move { Ok(s.list(p.workspace.as_ref().map(|w| w.0.as_str())).await) }
    });
    let s = svc.clone();
    let r = r.method_with::<lsm::Install, _, _>(Access::daemon(), move |_ctx, p| {
        let s = s.clone();
        async move { s.start_install(&p.server).await }
    });
    let s = svc.clone();
    let r = r.method_with::<lsm::Cancel, _, _>(Access::daemon(), move |_ctx, p| {
        let s = s.clone();
        async move { s.cancel(&p.server).await }
    });
    let s = svc.clone();
    let r = r.method_with::<lsm::Remove, _, _>(Access::daemon(), move |_ctx, p| {
        let s = s.clone();
        async move { s.remove(&p.server).await }
    });
    let s = svc.clone();
    let r = r.method_with::<lsm::Rollback, _, _>(Access::daemon(), move |_ctx, p| {
        let s = s.clone();
        async move { s.rollback(&p.server).await }
    });
    let s = svc;
    r.topic_with::<lsm::Changes, _, _>(Access::daemon(), move |_ctx, _p, since| {
        let s = s.clone();
        async move { Arc::clone(&s.inner.changes).subscribe(since) }
    })
}
