// SPDX-License-Identifier: Apache-2.0

//! `intellisense/*`: the ⚡ bolt (PLAN §7.1.1, issue #48), the
//! `coqo.intellisense@1` service.
//!
//! Language servers cost memory (the IntelliJ server takes two gigabytes),
//! so they run only when wanted. This service decides, per workspace
//! and language, and starts and stops servers through [`LspService`] (the
//! manager of #47). Syntax highlighting does not depend on it.
//!
//! - **Languages.** One per server Coqo knows, keyed by its first language
//!   id ([`languages`]), or one per language a
//!   [`per_language`](ServerDef::per_language) server serves. Java and
//!   Kotlin are two, each with its own switch. The bolt lists those with
//!   files in the workspace (by extension, from the file index), and any
//!   that is on or awake.
//! - **Alternatives** (ADR 0049). A language several servers serve (Java,
//!   Kotlin, PHP) runs one of them, in the order the registry declares
//!   ([`Registry::alternatives`]). With `intellisense.<language>.server` on
//!   *Automatic* ([`AUTOMATIC`], or unset), the first one installed runs,
//!   and with none installed the row offers the first one Coqo can install
//!   ([`pick_server`], [`offered_server`]). A server the user picks runs
//!   alone: it never falls back to another, and a missing pick's row says
//!   so (#515). A server marked
//!   [`only_when_picked`](ServerDef::only_when_picked) (JetBrains' IntelliJ
//!   server) runs only when picked, never under *Automatic*. When Java and
//!   Kotlin both pick it, they share its one process per project root,
//!   which stays up while either is on, and both rows show it.
//! - **Servers the user brings** ([`ServerDef::needs`]: the IntelliJ
//!   server, under the user's own license) are never installed: a missing
//!   one's row says what it needs and links its docs.
//! - **Additions** (companions). A server that is a companion of languages
//!   ([`ServerDef::companion_of`]: ESLint, Emmet and the HTML/CSS/JSON
//!   servers of TypeScript) has no switch: it starts when one of them is on
//!   (if it is installed) and stops when none is. Switching the language on
//!   (or `intellisense/install`) installs its missing companions too, after
//!   its own server, through the same installer, and each starts as soon
//!   as it is installed; a failed one shows in the row's message and does
//!   not fail the language. A conditional one
//!   ([`ServerDef::only_with`]) runs only in projects with one of its
//!   markers, and is installed only when the workspace has one
//!   ([`LspManager::runs_in`](coqo_lsp_client::LspManager::runs_in)).
//! - **On or off.** The bolt's switch for the workspace (kept in the
//!   workspace's state, so it survives restarts), else
//!   `intellisense.<language>.enabled` in the workspace's `.coqo/settings.toml`,
//!   else in the user's settings, else off. The first `intellisense/list`
//!   for a workspace starts what should be on (again after the workspace
//!   closed, which stops its servers); a settings change applies at once.
//! - **Off** stops the server cleanly (`shutdown`, `exit`), freeing its
//!   memory. Servers keep their own index caches on disk (their cache
//!   folders, never removed here), so turning a language on again is
//!   faster.
//! - **Agents** ([`IntellisenseService::agent_access`]): an agent's language
//!   tool (#451) asks before it uses a server. A language that is on is
//!   served. One that is off is started for the agent when the user lets
//!   agents wake servers (`intellisense.agents_wake`, on by default), and
//!   stops again after `intellisense.agent_idle_minutes` without an agent
//!   call; otherwise the tool gets "intellisense is off for <language>".
//! - **Installing** a missing server goes through [`ServerInstaller`] (#452):
//!   Coqo's pinned, verified install under the data directory, from the
//!   bolt's Install, `intellisense/install`, or switching the language on.
//!   The bolt row says what Install fetches (the `langservers/list` confirm
//!   line), or why Coqo can't install it here. [`NoInstaller`] is the
//!   installer of a daemon built without one: it refuses with
//!   `UNSUPPORTED`.
//! - **An expired copy** (#817): when the copy of a server found first
//!   says its build has expired (an old kotlin-lsp on `PATH`), the manager
//!   skips it; if nothing else is found, its instance is `Missing` and the
//!   server is installed here as for a language switched on, then started.
//!   The row's tooltip says which copy runs and why ([`LanguageInfo::note`]);
//!   one the user's setting names, or Coqo's own, isn't replaced: the row
//!   says "expired" ([`LanguageInfo::expired`]) and what to do.
//! - **What a server needs** before it starts (#687: a JDK, Maven) is
//!   installed as the instance starts; meanwhile the row is *Installing*
//!   and says what ("Installing JDK 17 for this Gradle build"), and a
//!   failure stops it with the reason.
//! - **Questions** (#687): a server's one-click question
//!   ([`LanguageInfo::ask`], "Trust this Gradle wrapper") is answered with
//!   `intellisense/answer`: its value goes into the user's list option the
//!   question names, and the language's server restarts.
//!
//! **Access:** daemon token only.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use coqo_lsp_client::{BoxFuture, Registry, ServerDef};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::intellisense::{
    self as ism, LanguageInfo, LanguageState, LanguagesChanged, ListResult, OnSource,
};
use coqo_protocol::methods::lsp::{InstanceInfo, LspEvent, Progress, ServerInfo, ServerState};
use coqo_protocol::methods::settings::SetParams as SettingsSetParams;
use coqo_protocol::methods::workspace::{SetStateParams, WorkspaceId, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, Router, SeqLog};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use crate::lsp::LspService;
use crate::settings::SettingsService;
use crate::workspace::WorkspaceService;

/// `intellisense.agents_wake`: agents' language tools may start a sleeping
/// server.
pub const AGENTS_WAKE: &str = "intellisense.agents_wake";
/// `intellisense.agent_idle_minutes`: how long an agent-woken server stays
/// up after the agents' last call.
pub const AGENT_IDLE_MINUTES: &str = "intellisense.agent_idle_minutes";
/// The value of `intellisense.<language>.server` that runs the first
/// alternative installed ([`server_setting`]), as an unset one does.
pub const AUTOMATIC: &str = "automatic";

/// The default of [`AGENT_IDLE_MINUTES`].
pub const DEFAULT_AGENT_IDLE_MINUTES: u32 = 10;

/// `intellisense.<language>.enabled`: the language is on (user or
/// repository settings). Beside [`server_setting`] in the language's table.
pub fn language_setting(language: &str) -> String {
    format!("intellisense.{language}.enabled")
}

/// The switch's key before #556, `intellisense.<language>`: it made the
/// language's table a value, so its server could not be chosen. Still
/// read; the next write moves it to [`language_setting`].
pub fn former_language_setting(language: &str) -> String {
    format!("intellisense.{language}")
}

/// `intellisense.<language>.server`: which of a language's servers runs,
/// for a language with several (PHP: `phpactor` or `intelephense`), or
/// [`AUTOMATIC`], the default. User only: it picks a program to run.
pub fn server_setting(language: &str) -> String {
    format!("intellisense.{language}.server")
}

/// The workspace-state key of the bolt's switches.
const SWITCHES_KEY: &str = "intellisense.switches";
/// The workspace-state key of the most memory each language took.
const PEAKS_KEY: &str = "intellisense.peaks";
/// How long the extension counts of a workspace are reused.
const COUNTS_FOR: Duration = Duration::from_secs(10);
/// Change events kept per workspace.
const CHANGE_LOG: usize = 64;

/// A language of the bolt: the servers that serve it.
#[derive(Clone, Debug)]
pub struct Language {
    /// Its key: the first server's first language id (`kotlin`).
    pub id: String,
    /// Its name (`Kotlin`).
    pub name: String,
    /// Its file extensions, lowercase, without the dot.
    pub extensions: Vec<String>,
    /// Its alternatives, in order: the registry's declared order
    /// ([`Registry::alternatives`]), then the others in registry order.
    pub servers: Vec<Arc<ServerDef>>,
    /// Servers that run alongside whichever of `servers` runs: its
    /// additions.
    pub companions: Vec<Arc<ServerDef>>,
}

impl Language {
    fn serves(&self, server: &str) -> bool {
        self.servers.iter().any(|s| s.id == server)
    }

    fn server(&self, id: &str) -> Option<&Arc<ServerDef>> {
        self.servers.iter().find(|s| s.id == id)
    }

    /// The alternatives that may run under *Automatic*, in order.
    fn automatic(&self) -> impl Iterator<Item = &Arc<ServerDef>> {
        self.servers.iter().filter(|s| !s.only_when_picked)
    }
}

/// The server of `lang` that runs (ADR 0049): the user's explicit pick
/// (`preferred`), installed or not, since a pick never falls back to
/// another server (#515: its row shows it missing); else, under
/// *Automatic*, the first of the `installed` ones that runs without a pick;
/// else none.
fn pick_server(
    lang: &Language,
    installed: &[&str],
    preferred: Option<&str>,
) -> Option<Arc<ServerDef>> {
    if let Some(chosen) = preferred.and_then(|p| lang.server(p)) {
        return Some(Arc::clone(chosen));
    }
    lang.automatic()
        .find(|s| installed.contains(&s.id.as_str()))
        .cloned()
}

/// The server `lang`'s row offers when none of its servers is installed
/// (ADR 0049): the user's pick; else, under *Automatic*, the first one Coqo
/// can install, else the first that runs without a pick. `None` when only
/// servers that must be picked are left.
fn offered_server(lang: &Language, preferred: Option<&str>) -> Option<Arc<ServerDef>> {
    if let Some(chosen) = preferred.and_then(|p| lang.server(p)) {
        return Some(Arc::clone(chosen));
    }
    lang.automatic()
        .find(|s| s.install.is_some())
        .or_else(|| lang.automatic().next())
        .cloned()
}

/// The server whose language row `event` changes, if any. `states` keeps
/// each instance's last state: a `Ready` server's work-done progress is
/// background work its row does not show (#520), and the IntelliJ family
/// reports it hundreds of times a second.
fn changed_server(
    states: &mut HashMap<(String, String), ServerState>,
    event: LspEvent,
) -> Option<String> {
    match event {
        LspEvent::State {
            server,
            root,
            state,
            ..
        } => {
            states.insert((server.clone(), root), state);
            Some(server)
        }
        LspEvent::Progress { server, root, .. } => {
            let key = (server, root);
            (states.get(&key) != Some(&ServerState::Ready)).then_some(key.0)
        }
        _ => None,
    }
}

/// The bolt's languages for `registry`'s servers, in its order.
pub fn languages(registry: &Registry) -> Vec<Language> {
    let mut out: Vec<Language> = Vec::new();
    let extensions = |patterns: &mut dyn Iterator<Item = &String>| -> Vec<String> {
        patterns
            .filter_map(|p| p.strip_prefix("*."))
            .map(str::to_ascii_lowercase)
            .collect()
    };
    for def in registry.all().iter().filter(|d| d.companion_of.is_empty()) {
        if def.per_language {
            // One row per language, all run by its one process.
            for d in &def.documents {
                let ext = extensions(&mut d.patterns.iter());
                add_row(&mut out, &d.language_id, def, ext);
            }
            continue;
        }
        let Some(first) = def.languages().into_iter().next() else {
            continue;
        };
        let ext = extensions(&mut def.documents.iter().flat_map(|d| d.patterns.iter()));
        add_row(&mut out, &first, def, ext);
    }
    for def in registry.all().iter().filter(|d| !d.companion_of.is_empty()) {
        for lang in out.iter_mut().filter(|l| def.companion_of.contains(&l.id)) {
            lang.companions.push(Arc::clone(def));
        }
    }
    // The declared order of each language's alternatives, not the
    // registry's (ADR 0049); a stable sort keeps the others after them.
    for lang in &mut out {
        if let Some(order) = registry.alternatives(&lang.id) {
            lang.servers
                .sort_by_key(|s| order.iter().position(|o| *o == s.id).unwrap_or(order.len()));
        }
    }
    out
}

/// Add `def` to language `id`'s row (made if new), with `extensions`.
fn add_row(out: &mut Vec<Language>, id: &str, def: &Arc<ServerDef>, extensions: Vec<String>) {
    match out.iter_mut().find(|l| l.id == id) {
        Some(lang) => {
            for e in extensions {
                if !lang.extensions.contains(&e) {
                    lang.extensions.push(e);
                }
            }
            if !lang.serves(&def.id) {
                lang.servers.push(Arc::clone(def));
            }
        }
        None => out.push(Language {
            name: language_name(id, &def.name),
            id: id.to_owned(),
            extensions,
            servers: vec![Arc::clone(def)],
            companions: Vec::new(),
        }),
    }
}

fn language_name(id: &str, server_name: &str) -> String {
    match id {
        "typescript" => "TypeScript".into(),
        "javascript" => "JavaScript".into(),
        "java" => "Java".into(),
        "kotlin" => "Kotlin".into(),
        "php" => "PHP".into(),
        "go" => "Go".into(),
        "python" => "Python".into(),
        "rust" => "Rust".into(),
        _ => server_name.to_owned(),
    }
}

/// About how much memory a server takes on a mid-sized project, for "~1.1
/// GB when on" before it has run in the workspace.
fn typical_bytes(server: &str) -> Option<u64> {
    const MB: u64 = 1024 * 1024;
    Some(match server {
        "intellij-server" => 2000 * MB,
        "jdtls" => 1100 * MB,
        "kotlin-lsp" => 1400 * MB,
        "vtsls" => 400 * MB,
        "rust-analyzer" => 1000 * MB,
        "gopls" => 300 * MB,
        "phpactor" => 150 * MB,
        "intelephense" => 250 * MB,
        "basedpyright" => 400 * MB,
        "pyright" => 400 * MB,
        "ruff" => 50 * MB,
        _ => return None,
    })
}

// ---- the install seam (#452) ---------------------------------------------------

/// Reports an install's progress, shown in the bolt ("Installing… 40%").
pub type InstallProgress = Arc<dyn Fn(Progress) + Send + Sync>;

/// Installs missing language servers under the daemon's data directory
/// (`<data>/language-servers/<id>/<version>/`, where the manager looks;
/// #452). The bolt's "Install", and switching a missing language on, go
/// through it.
pub trait ServerInstaller: Send + Sync + std::fmt::Debug {
    /// Whether it can install `def` here (a recipe, the runtime it needs).
    fn can_install(&self, def: &ServerDef) -> bool;

    /// Install `def`, reporting progress. When it resolves `Ok`, the
    /// server's command must be found.
    fn install(
        &self,
        def: Arc<ServerDef>,
        progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>>;
}

/// No installs: every install fails with `UNSUPPORTED`. For a daemon
/// built without an installer (and tests).
#[derive(Debug, Default)]
pub struct NoInstaller;

impl ServerInstaller for NoInstaller {
    fn can_install(&self, _def: &ServerDef) -> bool {
        false
    }

    fn install(
        &self,
        def: Arc<ServerDef>,
        _progress: InstallProgress,
    ) -> BoxFuture<Result<(), ErrorObject>> {
        Box::pin(async move { Err(cannot_install(&def)) })
    }
}

fn cannot_install(def: &ServerDef) -> ErrorObject {
    if let Some(needs) = &def.needs {
        // The user's own install and license: never Coqo's to fetch.
        return ErrorObject::new(
            codes::UNSUPPORTED,
            format!(
                "{}. Coqo doesn't install it: set it up with JetBrains' own instructions ({}), \
                 or set its command in Settings, Language servers.",
                needs.label, needs.url
            ),
        );
    }
    let command = def.commands.first().map_or(def.id.as_str(), String::as_str);
    ErrorObject::new(
        codes::UNSUPPORTED,
        format!(
            "Coqo can't install {} yet. Install `{command}` so it is on your PATH, or set its \
             command in Settings, Language servers.",
            def.name
        ),
    )
}

// ---- the agent policy ------------------------------------------------------------

/// What an agent's language tool may use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentAccess {
    /// The language is on: its server runs (or is starting).
    On {
        /// The language.
        language: String,
        /// Its server.
        server: String,
    },
    /// It was asleep, and was started for the agent; it sleeps again after
    /// the agents' idle time.
    Woken {
        /// The language.
        language: String,
        /// Its server.
        server: String,
    },
}

impl AgentAccess {
    /// The server to ask.
    pub fn server(&self) -> &str {
        match self {
            Self::On { server, .. } | Self::Woken { server, .. } => server,
        }
    }
}

/// Why an agent's language tool may not use a server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalReason {
    /// The language is off, and agents may not wake servers.
    Off,
    /// Its server is not installed.
    NotInstalled,
    /// No language server serves the file.
    NoLanguage,
}

/// A refused agent call: the tool returns [`message`](Self::message) as its
/// result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentRefusal {
    /// Why.
    pub reason: RefusalReason,
    /// The language, when there is one.
    pub language: Option<String>,
    /// What the agent reads: "intellisense is off for Kotlin …".
    pub message: String,
}

// ---- the service -----------------------------------------------------------------

/// Tuning, for tests.
#[derive(Clone, Debug)]
pub struct IntellisenseConfig {
    /// How often agent-woken servers are checked for idleness.
    pub sweep_every: Duration,
    /// Overrides [`AGENT_IDLE_MINUTES`].
    pub agent_idle: Option<Duration>,
}

impl Default for IntellisenseConfig {
    fn default() -> Self {
        Self {
            sweep_every: Duration::from_secs(30),
            agent_idle: None,
        }
    }
}

/// One workspace's bolt.
#[derive(Debug)]
struct Ws {
    /// Its switches and peaks were loaded, and what should run was started.
    /// Cleared when the workspace closes (its servers stopped).
    applied: bool,
    /// Its servers' events are followed (once: the manager keeps them
    /// across a close).
    followed: bool,
    /// The bolt's switches (persisted).
    switches: BTreeMap<String, bool>,
    /// The most memory each language took (persisted).
    peaks: BTreeMap<String, u64>,
    /// Languages agents woke, with the agents' last call.
    woken: HashMap<String, Instant>,
    /// Languages being installed, with the install's progress.
    installing: HashMap<String, Option<Progress>>,
    /// Languages whose companion servers are being installed (their own
    /// server runs meanwhile).
    companions_installing: HashSet<String>,
    /// The last install or start error of a language.
    errors: HashMap<String, String>,
    /// Extension counts, when they were taken, and whether complete.
    counts: Option<(Instant, HashMap<String, u64>, bool)>,
    changes: Arc<SeqLog<LanguagesChanged>>,
}

impl Default for Ws {
    fn default() -> Self {
        Self {
            applied: false,
            followed: false,
            switches: BTreeMap::new(),
            peaks: BTreeMap::new(),
            woken: HashMap::new(),
            installing: HashMap::new(),
            companions_installing: HashSet::new(),
            errors: HashMap::new(),
            counts: None,
            changes: Arc::new(SeqLog::new(CHANGE_LOG)),
        }
    }
}

/// The daemon's ⚡ bolt.
#[derive(Debug)]
pub struct IntellisenseService {
    lsp: Arc<LspService>,
    workspaces: Arc<WorkspaceService>,
    settings: Option<Arc<SettingsService>>,
    installer: Arc<dyn ServerInstaller>,
    /// Every language, with its servers.
    all: Vec<Language>,
    config: IntellisenseConfig,
    state: Mutex<HashMap<WorkspaceId, Ws>>,
    /// Serializes the decisions to start and stop servers.
    apply: tokio::sync::Mutex<()>,
    shutdown: CancellationToken,
}

impl IntellisenseService {
    /// The bolt over `lsp`'s servers. Follows settings changes and sweeps
    /// agent-woken servers until `shutdown` (when the language servers stop
    /// cleanly too). Must be called inside a Tokio runtime.
    pub fn new(
        lsp: Arc<LspService>,
        workspaces: Arc<WorkspaceService>,
        settings: Option<Arc<SettingsService>>,
        installer: Arc<dyn ServerInstaller>,
        config: IntellisenseConfig,
        shutdown: CancellationToken,
    ) -> Arc<Self> {
        let all = languages(lsp.manager().registry());
        let svc = Arc::new(Self {
            lsp,
            workspaces,
            settings,
            installer,
            all,
            config,
            state: Mutex::default(),
            apply: tokio::sync::Mutex::new(()),
            shutdown,
        });
        svc.follow_settings();
        svc.follow_closings();
        svc.sweep();
        svc
    }

    /// A workspace closed and its servers stopped ([`LspService`]): what
    /// it runs is decided again when it is next used, and agents' wakes
    /// in it are over.
    fn follow_closings(self: &Arc<Self>) {
        let mut closed = self.lsp.closed_workspaces();
        let me = Arc::downgrade(self);
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            loop {
                let item = tokio::select! {
                    () = shutdown.cancelled() => return,
                    item = closed.recv() => item,
                };
                let Some(svc) = me.upgrade() else { return };
                let gone: Vec<WorkspaceId> = match item {
                    Ok(ws) => vec![ws],
                    // Missed some: decide again everywhere (it is the same
                    // for a workspace still open).
                    Err(RecvError::Lagged(_)) => svc.state().keys().cloned().collect(),
                    Err(RecvError::Closed) => return,
                };
                for ws in gone {
                    {
                        let _apply = svc.apply.lock().await;
                        if let Some(w) = svc.state().get_mut(&ws) {
                            w.applied = false;
                            w.woken.clear();
                            w.counts = None;
                        }
                    }
                    svc.changed(&ws, None);
                }
            }
        });
    }

    fn state(&self) -> MutexGuard<'_, HashMap<WorkspaceId, Ws>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The language `id`.
    fn language(&self, id: &str) -> Result<Language, ErrorObject> {
        self.all
            .iter()
            .find(|l| l.id == id)
            .cloned()
            .ok_or_else(|| {
                ErrorObject::new(
                    codes::LSP_NO_SERVER,
                    format!("no language server for `{id}`"),
                )
            })
    }

    fn changes(&self, workspace: &WorkspaceId) -> Arc<SeqLog<LanguagesChanged>> {
        Arc::clone(&self.state().entry(workspace.clone()).or_default().changes)
    }

    fn changed(&self, workspace: &WorkspaceId, language: Option<&str>) {
        self.changes(workspace).publish(LanguagesChanged {
            language: language.map(str::to_owned),
        });
    }

    // ---- settings ----------------------------------------------------------------

    fn setting(&self, workspace: Option<&WorkspaceId>, key: &str) -> Option<Value> {
        self.settings
            .as_ref()?
            .set_value(workspace.map(|w| w.0.as_str()), key)
    }

    /// Agents may wake sleeping servers.
    pub fn agents_wake(&self) -> bool {
        self.setting(None, AGENTS_WAKE)
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }

    fn agent_idle_minutes(&self) -> u32 {
        self.setting(None, AGENT_IDLE_MINUTES)
            .and_then(|v| v.as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(DEFAULT_AGENT_IDLE_MINUTES)
    }

    fn agent_idle(&self) -> Duration {
        self.config
            .agent_idle
            .unwrap_or_else(|| Duration::from_secs(u64::from(self.agent_idle_minutes()) * 60))
    }

    /// Whether `language` is on in `workspace`, and why.
    fn wanted(&self, workspace: &WorkspaceId, language: &str) -> (bool, OnSource) {
        let switch = self
            .state()
            .get(workspace)
            .and_then(|w| w.switches.get(language).copied());
        if let Some(on) = switch {
            return (on, OnSource::Workspace);
        }
        let key = language_setting(language);
        let Some(settings) = &self.settings else {
            return (false, OnSource::Default);
        };
        let Some(value) = settings.set_value(Some(&workspace.0), &key) else {
            return (false, OnSource::Default);
        };
        let user = settings.set_value(None, &key);
        let on = value.as_bool().unwrap_or(false);
        // The workspace's file set it if its value differs from the user's
        // file, or the user's sets nothing.
        let source = if user.as_ref() == Some(&value) {
            OnSource::User
        } else {
            OnSource::Repository
        };
        (on, source)
    }

    fn follow_settings(self: &Arc<Self>) {
        let Some(settings) = &self.settings else {
            return;
        };
        let Ok(feed) = settings.follow() else { return };
        let me = Arc::downgrade(self);
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            let mut events = feed.events;
            loop {
                let item = tokio::select! {
                    () = shutdown.cancelled() => return,
                    item = events.next() => item,
                };
                if item.is_none() {
                    return;
                }
                let Some(svc) = me.upgrade() else { return };
                let applied: Vec<WorkspaceId> = svc
                    .state()
                    .iter()
                    .filter(|(_, w)| w.applied)
                    .map(|(id, _)| id.clone())
                    .collect();
                for ws in applied {
                    svc.apply_all(&ws).await;
                    svc.changed(&ws, None);
                }
            }
        });
    }

    // ---- applying ----------------------------------------------------------------

    /// Load `workspace`'s switches, follow its servers' events, and start
    /// what should be on, once (again after it closed).
    async fn ensure(self: &Arc<Self>, workspace: &WorkspaceId) -> Result<(), ErrorObject> {
        if self.state().get(workspace).is_some_and(|w| w.applied) {
            return Ok(());
        }
        self.lsp.ensure_workspace(workspace).await?;
        let session = self.lsp.manager().session(&workspace.0);
        let saved = self
            .workspaces
            .get_state(WorkspaceParams {
                id: workspace.clone(),
            })
            .await?;
        if let Some(settings) = &self.settings {
            settings.follow_workspace(workspace).await;
        }
        let switches: BTreeMap<String, bool> = saved
            .entries
            .get(SWITCHES_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let peaks: BTreeMap<String, u64> = saved
            .entries
            .get(PEAKS_KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let follow = {
            // Under the lock its closing is followed in (#867): one that
            // closed since the manager learnt of it is not marked applied,
            // or it would stay so, its servers never started again.
            let _apply = self.apply.lock().await;
            if session.is_none() || self.lsp.manager().session(&workspace.0) != session {
                return Ok(());
            }
            let mut st = self.state();
            let ws = st.entry(workspace.clone()).or_default();
            if ws.applied {
                return Ok(());
            }
            ws.applied = true;
            ws.switches = switches;
            ws.peaks = peaks;
            !std::mem::replace(&mut ws.followed, true)
        };
        if follow {
            self.follow_servers(workspace.clone());
        }
        self.apply_all(workspace).await;
        Ok(())
    }

    /// Re-publish the servers' state and progress as changes of their
    /// languages.
    fn follow_servers(self: &Arc<Self>, workspace: WorkspaceId) {
        let Ok(feed) = self.lsp.manager().events(&workspace.0).subscribe(None) else {
            return;
        };
        let me = Arc::downgrade(self);
        let shutdown = self.shutdown.clone();
        tokio::spawn(async move {
            let mut events = feed.events;
            let mut states: HashMap<(String, String), ServerState> = HashMap::new();
            loop {
                let item = tokio::select! {
                    () = shutdown.cancelled() => return,
                    item = events.next() => item,
                };
                let Some(item) = item else { return };
                let Some(svc) = me.upgrade() else { return };
                let server = match item {
                    Ok(e) => {
                        // A running server's program is gone: an expired
                        // copy was skipped and nothing else is found
                        // (#817). Install Coqo's, as for a missing server.
                        if let LspEvent::State {
                            server,
                            state: ServerState::Missing,
                            ..
                        } = &e.event
                        {
                            let (svc, ws, server) =
                                (Arc::clone(&svc), workspace.clone(), server.clone());
                            tokio::spawn(async move { svc.install_gone(&ws, &server).await });
                        }
                        changed_server(&mut states, e.event)
                    }
                    // Lagged: something changed.
                    Err(_) => {
                        svc.changed(&workspace, None);
                        None
                    }
                };
                if let Some(server) = server
                    && let Some(lang) = svc.all.iter().find(|l| l.serves(&server))
                {
                    svc.changed(&workspace, Some(&lang.id));
                }
            }
        });
    }

    /// `server` was running in `workspace` and its program is gone (#817:
    /// the copy found has expired, and no other is): install it in the
    /// background as switching its language on does, if its language is on
    /// or awake, runs it, and Coqo can install it. It starts once
    /// installed.
    async fn install_gone(self: &Arc<Self>, workspace: &WorkspaceId, server: &str) {
        let Some(lang) = self.all.iter().find(|l| l.serves(server)).cloned() else {
            return;
        };
        let (on, _) = self.wanted(workspace, &lang.id);
        let awake = self
            .state()
            .get(workspace)
            .is_some_and(|w| w.woken.contains_key(&lang.id));
        let Some(def) = lang.servers.iter().find(|s| s.id == server).cloned() else {
            return;
        };
        if !(on || awake) || !self.installer.can_install(&def) {
            return;
        }
        if self.pick(workspace, &lang).await.map(|s| s.id.clone()) != Some(def.id.clone()) {
            return;
        }
        tracing::info!(workspace = %workspace.0, server, "a running language server's program is gone; installing Coqo's");
        self.spawn_install(workspace.clone(), lang.id.clone(), Some(def), Vec::new());
        self.changed(workspace, Some(&lang.id));
    }

    /// Start or stop every language's server as it should be.
    async fn apply_all(&self, workspace: &WorkspaceId) {
        let ids: Vec<String> = self.all.iter().map(|l| l.id.clone()).collect();
        for id in ids {
            self.apply(workspace, &id).await;
        }
    }

    /// Start `language`'s server if it is on or awake, else stop its
    /// servers.
    async fn apply(&self, workspace: &WorkspaceId, language: &str) {
        let Ok(lang) = self.language(language) else {
            return;
        };
        let _guard = self.apply.lock().await;
        let (on, _) = self.wanted(workspace, language);
        let awake = self
            .state()
            .get(workspace)
            .is_some_and(|w| w.woken.contains_key(language));
        let manager = self.lsp.manager();
        self.apply_companions(workspace, &lang, on || awake).await;
        let every = &lang.servers;
        if on || awake {
            let Some(server) = self.pick(workspace, &lang).await else {
                return;
            };
            // The other servers of the language stay off, unless another
            // language runs one.
            for s in every {
                if s.id != server.id
                    && manager.is_enabled(&workspace.0, &s.id)
                    && !self.held_by_other(workspace, language, &s.id).await
                {
                    let _ = manager.stop(&workspace.0, &s.id).await;
                }
            }
            if manager.is_enabled(&workspace.0, &server.id) {
                return;
            }
            let result = manager.start(&workspace.0, &server.id).await;
            let mut st = self.state();
            let ws = st.entry(workspace.clone()).or_default();
            match result {
                Ok(_) => {
                    ws.errors.remove(language);
                }
                // Shown as "Not installed".
                Err(e) if e.code == codes::LSP_SERVER_MISSING => {}
                // The workspace closed meanwhile (#867): nothing started,
                // and what runs is decided again when it is next used.
                Err(e) if e.code == codes::UNKNOWN_WORKSPACE => {}
                Err(e) => {
                    tracing::warn!(workspace = %workspace.0, language, error = %e.message, "a language server did not start");
                    ws.errors.insert(language.to_owned(), e.message);
                }
            }
        } else {
            for s in every {
                // A server Java and Kotlin share stays up while either is on.
                if manager.is_enabled(&workspace.0, &s.id)
                    && !self.held_by_other(workspace, language, &s.id).await
                    && let Err(e) = manager.stop(&workspace.0, &s.id).await
                {
                    tracing::warn!(workspace = %workspace.0, server = %s.id, error = %e.message, "a language server did not stop");
                }
            }
        }
    }

    /// Start `lang`'s companions that are installed (`on`), or stop those no
    /// other language that is on or awake needs.
    async fn apply_companions(&self, workspace: &WorkspaceId, lang: &Language, on: bool) {
        let manager = self.lsp.manager();
        for c in &lang.companions {
            let enabled = manager.is_enabled(&workspace.0, &c.id);
            // A conditional addition starts with its language too: its
            // instances run only where its markers are (ADR 0049).
            if on && !enabled {
                match manager.start(&workspace.0, &c.id).await {
                    // Not installed: the language runs without it.
                    Ok(_) => {}
                    Err(e) if e.code == codes::LSP_SERVER_MISSING => {}
                    Err(e) => {
                        tracing::warn!(workspace = %workspace.0, server = %c.id, error = %e.message, "a companion server did not start");
                    }
                }
            } else if !on && enabled {
                let needed = c.companion_of.iter().any(|other| {
                    other != &lang.id && {
                        let (wanted, _) = self.wanted(workspace, other);
                        wanted
                            || self
                                .state()
                                .get(workspace)
                                .is_some_and(|w| w.woken.contains_key(other.as_str()))
                    }
                });
                if !needed && let Err(e) = manager.stop(&workspace.0, &c.id).await {
                    tracing::warn!(workspace = %workspace.0, server = %c.id, error = %e.message, "a companion server did not stop");
                }
            }
        }
    }

    /// Whether a language other than `language` that is on or awake in
    /// `workspace` runs `server`.
    async fn held_by_other(&self, workspace: &WorkspaceId, language: &str, server: &str) -> bool {
        for other in &self.all {
            if other.id == language || !other.serves(server) {
                continue;
            }
            let (on, _) = self.wanted(workspace, &other.id);
            let awake = self
                .state()
                .get(workspace)
                .is_some_and(|w| w.woken.contains_key(&other.id));
            if (on || awake)
                && self
                    .pick(workspace, other)
                    .await
                    .is_some_and(|s| s.id == server)
            {
                return true;
            }
        }
        false
    }

    /// The server `lang` runs (ADR 0049): the user's pick, installed or
    /// not; else, under *Automatic*, the first installed alternative that
    /// runs without a pick, else the one its row offers to install, so a
    /// server that appeared since it was last looked for still starts.
    /// `None` when nothing may run without a pick. A server Java and Kotlin
    /// share (the IntelliJ server) runs for a row only when the row picks
    /// it: one already running for the other row is not reused otherwise.
    async fn pick(&self, workspace: &WorkspaceId, lang: &Language) -> Option<Arc<ServerDef>> {
        let preferred = self.preferred(lang);
        if preferred.is_none()
            && let [only] = lang.servers.as_slice()
        {
            return (!only.only_when_picked).then(|| Arc::clone(only));
        }
        let infos = self.lsp.manager().servers(&workspace.0).await;
        pick_server(lang, &installed(&infos), preferred.as_deref())
            .or_else(|| offered_server(lang, preferred.as_deref()))
    }

    /// The server the user picked for `lang` (`intellisense.<language>.server`);
    /// `None` under *Automatic*.
    fn preferred(&self, lang: &Language) -> Option<String> {
        self.setting(None, &server_setting(&lang.id))
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|id| lang.serves(id))
    }

    /// The server `lang`'s row names: the pick; else, under *Automatic*,
    /// the one that runs, else the one that would, else the one it offers
    /// to install.
    fn shown_server(&self, lang: &Language, infos: &[ServerInfo]) -> Arc<ServerDef> {
        let preferred = self.preferred(lang);
        if let Some(chosen) = preferred.as_deref().and_then(|p| lang.server(p)) {
            return Arc::clone(chosen);
        }
        let running = lang
            .automatic()
            .find(|s| infos.iter().any(|i| i.id == s.id && i.enabled))
            .cloned();
        running
            .or_else(|| pick_server(lang, &installed(infos), None))
            .or_else(|| offered_server(lang, None))
            .unwrap_or_else(|| Arc::clone(&lang.servers[0]))
    }

    // ---- reading -------------------------------------------------------------------

    async fn counts(
        &self,
        workspace: &WorkspaceId,
    ) -> Result<(HashMap<String, u64>, bool), ErrorObject> {
        let cached = self
            .state()
            .get(workspace)
            .and_then(|w| w.counts.clone())
            .filter(|(at, _, ready)| *ready && at.elapsed() < COUNTS_FOR);
        if let Some((_, counts, ready)) = cached {
            return Ok((counts, ready));
        }
        let (counts, ready) = self.workspaces.extension_counts(workspace.clone()).await?;
        self.state().entry(workspace.clone()).or_default().counts =
            Some((Instant::now(), counts.clone(), ready));
        Ok((counts, ready))
    }

    /// `intellisense/list`.
    pub async fn list(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
    ) -> Result<ListResult, ErrorObject> {
        self.ensure(workspace).await?;
        let (counts, ready) = self.counts(workspace).await?;
        let infos = self.lsp.manager().servers(&workspace.0).await;
        let mut languages = Vec::new();
        for lang in &self.all {
            let files: u64 = lang.extensions.iter().filter_map(|e| counts.get(e)).sum();
            let info = self.row(workspace, lang, &infos, files).await;
            if files > 0 || info.on || info.woken_by_agent || info.state != LanguageState::Sleeping
            {
                languages.push(info);
            }
        }
        self.keep_peaks(workspace, &languages).await;
        Ok(ListResult {
            languages,
            agents_wake: self.agents_wake(),
            agent_idle_minutes: self.agent_idle_minutes(),
            indexing: !ready,
        })
    }

    /// Remember the most memory each language took.
    async fn keep_peaks(&self, workspace: &WorkspaceId, rows: &[LanguageInfo]) {
        let peaks = {
            let mut st = self.state();
            let ws = st.entry(workspace.clone()).or_default();
            let mut grew = false;
            for row in rows {
                let Some(rss) = row.rss_bytes else { continue };
                let old = ws.peaks.get(&row.id).copied().unwrap_or(0);
                // Only a real change is written.
                if rss > old + old / 10 {
                    ws.peaks.insert(row.id.clone(), rss);
                    grew = true;
                }
            }
            grew.then(|| ws.peaks.clone())
        };
        if let Some(peaks) = peaks {
            let _ = self
                .workspaces
                .set_state(SetStateParams {
                    id: workspace.clone(),
                    key: PEAKS_KEY.into(),
                    value: json!(peaks),
                })
                .await;
        }
    }

    async fn row(
        &self,
        workspace: &WorkspaceId,
        lang: &Language,
        infos: &[ServerInfo],
        files: u64,
    ) -> LanguageInfo {
        let (on, source) = self.wanted(workspace, &lang.id);
        let (woken, installing, error, peak) = {
            let st = self.state();
            let ws = st.get(workspace);
            (
                ws.is_some_and(|w| w.woken.contains_key(&lang.id)),
                ws.and_then(|w| w.installing.get(&lang.id).cloned()),
                ws.and_then(|w| w.errors.get(&lang.id).cloned()),
                ws.and_then(|w| w.peaks.get(&lang.id).copied()),
            )
        };
        let server = self.shown_server(lang, infos);
        let picked = self.preferred(lang).is_some();
        let info = infos.iter().find(|i| i.id == server.id);
        let missing = info.is_some_and(|i| i.command.source.is_none());
        let instances = info.map(|i| i.instances.as_slice()).unwrap_or_default();
        let enabled = info.is_some_and(|i| i.enabled);
        // What it needs before it starts, installing (#687).
        let providing = instances.iter().find_map(|i| {
            i.progress
                .iter()
                .find(|p| p.token == coqo_lsp_client::PROVIDE_TOKEN)
                .cloned()
        });
        let state = if installing.is_some() || providing.is_some() {
            LanguageState::Installing
        } else if missing {
            LanguageState::Missing
        } else if !enabled {
            LanguageState::Sleeping
        } else {
            let has = |s: ServerState| instances.iter().any(|i| i.state == s);
            if has(ServerState::Failed) {
                LanguageState::Failed
            } else if has(ServerState::Missing) {
                LanguageState::Missing
            } else if has(ServerState::Starting) || has(ServerState::Restarting) {
                LanguageState::Starting
            } else if has(ServerState::Indexing) {
                LanguageState::Indexing
            } else if has(ServerState::Ready) {
                LanguageState::Ready
            } else {
                LanguageState::Sleeping
            }
        };
        let rss: Option<u64> = instances
            .iter()
            .filter_map(|i| i.rss_bytes)
            .reduce(|a, b| a + b);
        let progress = installing
            .flatten()
            .or_else(|| providing.clone())
            .or_else(|| instances.iter().find_map(|i| i.progress.first().cloned()));
        let stall = stall_message(&lang.name, state, instances);
        let stalled = stall.is_some();
        // What went wrong: a start error, a server that says nothing, what
        // the server itself says (an IntelliJ server without a license),
        // else why it stopped.
        let ask = instances.iter().find_map(|i| i.ask.clone());
        let message = error
            .or(stall)
            .or_else(|| providing.map(|p| format!("{}…", p.title)))
            .or_else(|| instances.iter().find_map(|i| i.notice.clone()))
            .or_else(|| ask.as_ref().map(|a| a.text.clone()))
            .or_else(|| {
                instances
                    .iter()
                    .find(|i| i.state == ServerState::Failed)
                    .and_then(|i| i.message.clone())
            })
            // A server that exited and is starting again says why it did
            // (#818); else the row said only "starting" until it gave up.
            .or_else(|| {
                (state == LanguageState::Starting)
                    .then(|| {
                        instances
                            .iter()
                            .filter(|i| {
                                matches!(i.state, ServerState::Starting | ServerState::Restarting)
                            })
                            .find_map(|i| i.message.clone())
                    })
                    .flatten()
            })
            // A pick being installed is on its way, not missing (#658).
            .or_else(|| {
                (picked && missing && state != LanguageState::Installing)
                    .then(|| missing_pick(lang, &server))
            });
        // Its copies that expired (#817): the one in use can't run, and the
        // row says so; one skipped for another is a note for the tooltip.
        let expired_note = info.and_then(|i| {
            let expired: Vec<std::path::PathBuf> = i
                .command
                .expired
                .iter()
                .map(std::path::PathBuf::from)
                .collect();
            coqo_lsp_client::registry::expired_note(
                &server.id,
                &expired,
                i.command.path.as_deref().map(Path::new),
                i.command.source,
            )
        });
        let (message, note, expired) = match expired_note {
            Some((text, true)) => (message.or(Some(text)), None, true),
            Some((text, false)) => (message, Some(text), false),
            None => (message, None, false),
        };
        LanguageInfo {
            id: lang.id.clone(),
            name: lang.name.clone(),
            extensions: lang.extensions.clone(),
            server: server.id.clone(),
            server_label: server.id.clone(),
            on,
            source,
            woken_by_agent: woken,
            state,
            rss_bytes: rss,
            estimate_bytes: peak.or_else(|| typical_bytes(&server.id)),
            files,
            progress,
            message,
            install: if missing {
                info.and_then(|i| i.install.clone())
            } else {
                None
            },
            needs: if missing { server.needs.clone() } else { None },
            stalled,
            log: instances.iter().find_map(|i| i.log.clone()),
            ask,
            note,
            expired,
        }
    }

    async fn one(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        language: &str,
    ) -> Result<LanguageInfo, ErrorObject> {
        let lang = self.language(language)?;
        let (counts, _) = self.counts(workspace).await?;
        let files = lang.extensions.iter().filter_map(|e| counts.get(e)).sum();
        let infos = self.lsp.manager().servers(&workspace.0).await;
        Ok(self.row(workspace, &lang, &infos, files).await)
    }

    // ---- writing -------------------------------------------------------------------

    /// `intellisense/set`.
    pub async fn set(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        language: &str,
        on: bool,
    ) -> Result<LanguageInfo, ErrorObject> {
        let lang = self.language(language)?;
        self.ensure(workspace).await?;
        let switches = {
            let mut st = self.state();
            let ws = st.entry(workspace.clone()).or_default();
            ws.switches.insert(lang.id.clone(), on);
            // The user decided: an agent's wake is over either way.
            ws.woken.remove(&lang.id);
            ws.errors.remove(&lang.id);
            ws.switches.clone()
        };
        self.workspaces
            .set_state(SetStateParams {
                id: workspace.clone(),
                key: SWITCHES_KEY.into(),
                value: json!(switches),
            })
            .await?;
        self.apply(workspace, &lang.id).await;
        // On, but not installed: install it if Coqo can (#452), and its
        // missing companions with it.
        if on {
            let row = self.one(workspace, &lang.id).await?;
            let main = if row.state == LanguageState::Missing {
                lang.servers
                    .iter()
                    .find(|s| s.id == row.server)
                    .filter(|s| self.installer.can_install(s))
                    .cloned()
            } else {
                None
            };
            let companions = self.missing_companions(workspace, &lang).await;
            if main.is_some() || !companions.is_empty() {
                self.spawn_install(workspace.clone(), lang.id.clone(), main, companions);
            }
        }
        self.changed(workspace, Some(&lang.id));
        self.one(workspace, &lang.id).await
    }

    /// `intellisense/install`.
    pub async fn install(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        language: &str,
    ) -> Result<LanguageInfo, ErrorObject> {
        self.ensure(workspace).await?;
        let row = self.one(workspace, language).await?;
        let server = self
            .language(language)?
            .servers
            .iter()
            .find(|s| s.id == row.server)
            .cloned()
            .ok_or_else(|| ErrorObject::internal("the language has no server"))?;
        if !self.installer.can_install(&server) {
            return Err(cannot_install(&server));
        }
        let lang = self.language(language)?;
        let companions = self.missing_companions(workspace, &lang).await;
        self.spawn_install(
            workspace.clone(),
            language.to_owned(),
            Some(server),
            companions,
        );
        self.changed(workspace, Some(language));
        self.one(workspace, language).await
    }

    /// `intellisense/answer`: answer the question `language`'s row asks
    /// (#687). The row must still ask it with `value`. Only a list option
    /// the server declares as user-only can be answered into, in the
    /// user's settings; then the server restarts with it.
    pub async fn answer(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        language: &str,
        value: &str,
    ) -> Result<LanguageInfo, ErrorObject> {
        use coqo_lsp_client::registry::{OptionKind, option_key};
        self.ensure(workspace).await?;
        let row = self.one(workspace, language).await?;
        let invalid =
            |m: &str| ErrorObject::new(coqo_protocol::message::codes::INVALID_PARAMS, m.to_owned());
        let ask = row
            .ask
            .clone()
            .filter(|a| a.value == value)
            .ok_or_else(|| invalid("the row doesn't ask that (any more)"))?;
        let lang = self.language(language)?;
        let server = lang
            .servers
            .iter()
            .find(|s| s.id == row.server)
            .cloned()
            .ok_or_else(|| ErrorObject::internal("the language has no server"))?;
        let option = server
            .options
            .iter()
            .find(|o| o.key == ask.option && o.user_only && o.kind == OptionKind::StringList)
            .ok_or_else(|| invalid("the question names no list option of its server"))?;
        let settings = self
            .settings
            .as_ref()
            .ok_or_else(|| ErrorObject::internal("no settings to write"))?;
        let key = option_key(&server.id, &option.key);
        let mut list: Vec<Value> = settings
            .set_value(None, &key)
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        if !list.iter().any(|v| v.as_str() == Some(value)) {
            list.push(json!(value));
        }
        settings
            .set(SettingsSetParams {
                key,
                value: Some(Value::Array(list)),
                workspace: None,
            })
            .await?;
        tracing::info!(workspace = %workspace.0, server = %server.id, option = %option.key, "answered a server's question");
        // Restart it with the answer.
        let manager = self.lsp.manager();
        if manager.is_enabled(&workspace.0, &server.id) {
            let _ = manager.stop(&workspace.0, &server.id).await;
            if let Err(e) = manager.start(&workspace.0, &server.id).await {
                tracing::warn!(workspace = %workspace.0, server = %server.id, error = %e.message, "a language server did not restart");
            }
        }
        self.changed(workspace, Some(language));
        self.one(workspace, language).await
    }

    /// `lang`'s companions that are not installed and that Coqo can install.
    async fn missing_companions(
        &self,
        workspace: &WorkspaceId,
        lang: &Language,
    ) -> Vec<Arc<ServerDef>> {
        let manager = self.lsp.manager();
        let infos = manager.servers(&workspace.0).await;
        let missing: Vec<Arc<ServerDef>> = lang
            .companions
            .iter()
            .filter(|c| {
                infos
                    .iter()
                    .any(|i| i.id == c.id && i.command.source.is_none())
            })
            .filter(|c| self.installer.can_install(c))
            .cloned()
            .collect();
        // A conditional addition only where the workspace uses it.
        let (m, ws) = (Arc::clone(manager), workspace.0.clone());
        tokio::task::spawn_blocking(move || {
            missing
                .into_iter()
                .filter(|c| m.runs_in(&ws, &c.id))
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    /// Install `main` (the language's own server, if missing) in the
    /// background, showing its progress, then start the language if it is
    /// on; then `companions`, which never fail the language: a failed one
    /// shows in the row's message.
    fn spawn_install(
        self: &Arc<Self>,
        workspace: WorkspaceId,
        language: String,
        main: Option<Arc<ServerDef>>,
        companions: Vec<Arc<ServerDef>>,
    ) {
        // What is being installed already is not installed twice; the rest
        // is: the language's own server may go missing (an expired copy,
        // #817) while its companions install.
        let (main, companions) = {
            let mut st = self.state();
            let ws = st.entry(workspace.clone()).or_default();
            let main = main.filter(|_| !ws.installing.contains_key(&language));
            let companions = if ws.companions_installing.contains(&language) {
                Vec::new()
            } else {
                companions
            };
            if main.is_none() && companions.is_empty() {
                return;
            }
            if main.is_some() {
                ws.installing.insert(language.clone(), None);
            }
            if !companions.is_empty() {
                ws.companions_installing.insert(language.clone());
            }
            ws.errors.remove(&language);
            (main, companions)
        };
        let installs_companions = !companions.is_empty();
        let me = Arc::downgrade(self);
        let (w, l) = (workspace.clone(), language.clone());
        let progress: InstallProgress = Arc::new(move |p: Progress| {
            let Some(svc) = me.upgrade() else { return };
            if let Some(ws) = svc.state().get_mut(&w) {
                ws.installing.insert(l.clone(), Some(p));
            }
            svc.changed(&w, Some(&l));
        });
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            let mut main_ok = true;
            if let Some(server) = main {
                let id = server.id.clone();
                let result = svc.installer.install(server, progress).await;
                {
                    let mut st = svc.state();
                    let ws = st.entry(workspace.clone()).or_default();
                    ws.installing.remove(&language);
                    if let Err(e) = &result {
                        ws.errors.insert(language.clone(), e.message.clone());
                    }
                }
                main_ok = result.is_ok();
                if main_ok {
                    // Already on, its instances found nothing to run (an
                    // expired copy skipped, #817): they start afresh.
                    let manager = svc.lsp.manager();
                    if manager.is_enabled(&workspace.0, &id)
                        && let Err(e) = manager.start(&workspace.0, &id).await
                    {
                        tracing::warn!(workspace = %workspace.0, server = %id, error = %e.message, "a language server did not start after its install");
                    }
                    svc.apply(&workspace, &language).await;
                }
                svc.changed(&workspace, Some(&language));
            }
            let mut failed = Vec::new();
            if main_ok {
                for c in companions {
                    // Their progress is not the language's.
                    let result = svc
                        .installer
                        .install(Arc::clone(&c), Arc::new(|_| {}))
                        .await;
                    match result {
                        // It starts now, not after the others' installs
                        // (ESLint waited a minute for HTML, CSS, JSON and
                        // Emmet, #625).
                        Ok(()) => svc.apply(&workspace, &language).await,
                        Err(e) => {
                            tracing::warn!(workspace = %workspace.0, server = %c.id, error = %e.message, "a companion server did not install");
                            failed.push(format!("{}: {}", c.name, e.message));
                        }
                    }
                }
            }
            {
                let mut st = svc.state();
                let ws = st.entry(workspace.clone()).or_default();
                if installs_companions {
                    ws.companions_installing.remove(&language);
                }
                if !failed.is_empty() {
                    ws.errors.insert(language.clone(), failed.join(" "));
                }
            }
            if main_ok {
                // Start the ones that arrived.
                svc.apply(&workspace, &language).await;
            }
            svc.changed(&workspace, Some(&language));
        });
    }

    // ---- agents --------------------------------------------------------------------

    /// The agent policy for a language tool's call on `path` (absolute) in
    /// `workspace`. See the module docs. Every allowed call counts as the
    /// agents' last use, for the idle time of a server they woke.
    pub async fn agent_access(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        path: &Path,
    ) -> Result<AgentAccess, AgentRefusal> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let lang = ext.and_then(|e| {
            self.all
                .iter()
                .find(|l| l.extensions.contains(&e))
                .map(|l| l.id.clone())
        });
        let Some(lang) = lang else {
            return Err(AgentRefusal {
                reason: RefusalReason::NoLanguage,
                language: None,
                message: format!("no language server serves {}", path.display()),
            });
        };
        self.agent_access_language(workspace, &lang).await
    }

    /// The agent policy for a language tool's call about `language` (a
    /// workspace-wide query, such as symbols of one language).
    pub async fn agent_access_language(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
        language: &str,
    ) -> Result<AgentAccess, AgentRefusal> {
        let Ok(lang) = self.language(language) else {
            return Err(AgentRefusal {
                reason: RefusalReason::NoLanguage,
                language: Some(language.to_owned()),
                message: format!("no language server serves {language}"),
            });
        };
        let failed = |message: String| AgentRefusal {
            reason: RefusalReason::NoLanguage,
            language: Some(lang.id.clone()),
            message,
        };
        self.ensure(workspace)
            .await
            .map_err(|e| failed(e.message))?;
        let (on, _) = self.wanted(workspace, &lang.id);
        let awake = {
            let mut st = self.state();
            let ws = st.entry(workspace.clone()).or_default();
            match ws.woken.get_mut(&lang.id) {
                Some(last) => {
                    *last = Instant::now();
                    true
                }
                None => false,
            }
        };
        if !on && !awake {
            if !self.agents_wake() {
                return Err(AgentRefusal {
                    reason: RefusalReason::Off,
                    language: Some(lang.id.clone()),
                    message: format!(
                        "intellisense is off for {} in this workspace. The user can switch it \
                         on with the ⚡ bolt, or let agents wake language servers in Settings.",
                        lang.name
                    ),
                });
            }
            self.state()
                .entry(workspace.clone())
                .or_default()
                .woken
                .insert(lang.id.clone(), Instant::now());
        }
        self.apply(workspace, &lang.id).await;
        let row = self
            .one(workspace, &lang.id)
            .await
            .map_err(|e| failed(e.message))?;
        if row.state == LanguageState::Missing || row.state == LanguageState::Installing {
            if !on {
                self.state()
                    .entry(workspace.clone())
                    .or_default()
                    .woken
                    .remove(&lang.id);
                // The wake started its companions: asleep again, they stop.
                self.apply(workspace, &lang.id).await;
            }
            return Err(AgentRefusal {
                reason: RefusalReason::NotInstalled,
                language: Some(lang.id.clone()),
                message: format!(
                    "the {} language server ({}) is not installed",
                    lang.name, row.server_label
                ),
            });
        }
        if !on && !awake {
            self.changed(workspace, Some(&lang.id));
        }
        Ok(if on {
            AgentAccess::On {
                language: lang.id,
                server: row.server,
            }
        } else {
            AgentAccess::Woken {
                language: lang.id,
                server: row.server,
            }
        })
    }

    /// Put to sleep, every [`IntellisenseConfig::sweep_every`], the servers
    /// agents woke and stopped using.
    fn sweep(self: &Arc<Self>) {
        let me = Arc::downgrade(self);
        let shutdown = self.shutdown.clone();
        let every = self.config.sweep_every;
        tokio::spawn(async move {
            // The first sweep is one period in, not at once.
            let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    _ = tick.tick() => {}
                }
                let Some(svc) = me.upgrade() else { return };
                svc.sweep_once().await;
            }
        });
    }

    /// One sweep; see [`Self::sweep`].
    pub async fn sweep_once(&self) {
        let idle = self.agent_idle();
        let expired: Vec<(WorkspaceId, String)> = {
            let mut st = self.state();
            let mut out = Vec::new();
            for (id, ws) in st.iter_mut() {
                let gone: Vec<String> = ws
                    .woken
                    .iter()
                    .filter(|(_, last)| last.elapsed() >= idle)
                    .map(|(l, _)| l.clone())
                    .collect();
                for l in gone {
                    ws.woken.remove(&l);
                    out.push((id.clone(), l));
                }
            }
            out
        };
        for (ws, lang) in expired {
            tracing::debug!(workspace = %ws.0, language = %lang, "an agent-woken language server sleeps again");
            self.apply(&ws, &lang).await;
            self.changed(&ws, Some(&lang));
        }
    }
}

/// Register `intellisense/*` on `router`. All take the daemon token.
pub fn register(router: Router, svc: Arc<IntellisenseService>) -> Router {
    let s = Arc::clone(&svc);
    let r = router.method_with::<ism::List, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move { s.list(&p.workspace).await }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<ism::Set, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move { s.set(&p.workspace, &p.language, p.on).await }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<ism::Install, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move { s.install(&p.workspace, &p.language).await }
    });
    let s = Arc::clone(&svc);
    let r = r.method_with::<ism::Answer, _, _>(Access::daemon(), move |_ctx, p| {
        let s = Arc::clone(&s);
        async move { s.answer(&p.workspace, &p.language, &p.value).await }
    });
    let s = Arc::clone(&svc);
    r.topic_with::<ism::Changes, _, _>(Access::daemon(), move |_ctx, p, since| {
        let s = Arc::clone(&s);
        async move { s.changes(&p.workspace).subscribe(since) }
    })
}

/// The ids of the servers in `infos` whose command is found.
fn installed(infos: &[ServerInfo]) -> Vec<&str> {
    infos
        .iter()
        .filter(|i| i.command.source.is_some())
        .map(|i| i.id.as_str())
        .collect()
}

/// What `lang`'s row says when the server the user picked isn't installed:
/// nothing runs in its place (#515).
fn missing_pick(lang: &Language, server: &ServerDef) -> String {
    format!(
        "{} is picked for {} in Settings and isn't installed. Nothing else runs in its \
         place: install it, or set {}'s server to automatic.",
        server.id, lang.name, lang.name
    )
}

/// What the row says of a language whose server, starting or loading the
/// project, has said nothing for a while (#516).
fn stall_message(name: &str, state: LanguageState, instances: &[InstanceInfo]) -> Option<String> {
    let doing = match state {
        LanguageState::Starting => "as it starts",
        LanguageState::Indexing => "as it loads the project",
        _ => return None,
    };
    instances.iter().any(|i| i.stalled).then(|| {
        format!(
            "The {name} server isn't responding: it has said nothing for a while {doing}. \
             Restart it, or open its log."
        )
    })
}

#[cfg(test)]
mod tests {
    use coqo_lsp_client::registry::DocumentFilter;

    use super::*;

    /// A stalled server's row says so while it starts or loads; once
    /// ready it is not (#516).
    #[test]
    fn a_stalled_server_is_said_to_be_not_responding() {
        let inst = |stalled| InstanceInfo {
            root: "/w".into(),
            state: ServerState::Indexing,
            pid: None,
            rss_bytes: None,
            restarts: 0,
            message: None,
            notice: None,
            progress: Vec::new(),
            stalled,
            log: None,
            ask: None,
        };
        assert_eq!(
            stall_message("Kotlin", LanguageState::Indexing, &[inst(true)]).as_deref(),
            Some(
                "The Kotlin server isn't responding: it has said nothing for a while as it \
                 loads the project. Restart it, or open its log."
            )
        );
        assert!(
            stall_message("Kotlin", LanguageState::Starting, &[inst(true)])
                .unwrap()
                .contains("as it starts")
        );
        assert_eq!(
            stall_message("Kotlin", LanguageState::Indexing, &[inst(false)]),
            None
        );
        assert_eq!(
            stall_message("Kotlin", LanguageState::Ready, &[inst(true)]),
            None
        );
    }

    /// A `Ready` server's progress changes no row (#520); a loading one's
    /// does, and every state change does.
    #[test]
    fn a_ready_servers_progress_is_not_a_language_change() {
        let state = |s: ServerState| LspEvent::State {
            server: "kotlin-lsp".into(),
            root: "/w".into(),
            state: s,
            message: None,
            restarts: 0,
        };
        let progress = |root: &str| LspEvent::Progress {
            server: "kotlin-lsp".into(),
            root: root.into(),
            progress: Progress {
                token: "t".into(),
                title: "Indexing".into(),
                message: None,
                percentage: Some(0),
            },
            done: false,
        };
        let mut states = HashMap::new();
        // Nothing known yet: it may be loading.
        assert_eq!(
            changed_server(&mut states, progress("/w")).as_deref(),
            Some("kotlin-lsp")
        );
        assert!(changed_server(&mut states, state(ServerState::Indexing)).is_some());
        assert!(changed_server(&mut states, progress("/w")).is_some());
        assert!(changed_server(&mut states, state(ServerState::Ready)).is_some());
        assert_eq!(changed_server(&mut states, progress("/w")), None);
        // Another root of the same server is its own instance.
        assert!(changed_server(&mut states, progress("/other")).is_some());
    }

    #[test]
    fn builtin_languages_one_switch_each() {
        let langs = languages(&Registry::builtin());
        let ids: Vec<&str> = langs.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "typescript",
                "java",
                "kotlin",
                "php",
                "go",
                "rust",
                "python"
            ]
        );
        let php = langs.iter().find(|l| l.id == "php").unwrap();
        assert_eq!(php.servers.len(), 2, "phpactor and intelephense");
        let ts = langs.iter().find(|l| l.id == "typescript").unwrap();
        assert!(ts.extensions.iter().any(|e| e == "tsx"));
        assert!(ts.extensions.iter().any(|e| e == "js"));
        let kotlin = langs.iter().find(|l| l.id == "kotlin").unwrap();
        assert_eq!(kotlin.name, "Kotlin");
        assert_eq!(kotlin.extensions, ["kt", "kts"]);
        // The free servers first, with no setting; the IntelliJ server after
        // them, in both rows (one process when both pick it).
        let java = langs.iter().find(|l| l.id == "java").unwrap();
        assert_eq!(java.extensions, ["java"]);
        let ids = |l: &Language| l.servers.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(java), ["jdtls", "intellij-server"]);
        assert_eq!(ids(kotlin), ["kotlin-lsp", "intellij-server"]);
        assert_eq!(ids(php), ["phpactor", "intelephense"]);
        assert!(Arc::ptr_eq(&java.servers[1], &kotlin.servers[1]));
        // Python: basedpyright, then pyright; Ruff beside them (#628).
        let python = langs.iter().find(|l| l.id == "python").unwrap();
        assert_eq!(python.name, "Python");
        assert_eq!(ids(python), ["basedpyright", "pyright"]);
        let companions: Vec<&str> = python.companions.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(companions, ["ruff"]);
    }

    /// The declared order wins over the registry's (ADR 0049).
    #[test]
    fn alternatives_follow_the_declared_order() {
        let def = |id: &str| ServerDef::new(id, id, id, vec![DocumentFilter::new("x", &["*.x"])]);
        let mut r = Registry::empty();
        for id in ["b", "a", "c"] {
            r.add(def(id));
        }
        let ids = |r: &Registry| {
            languages(r)[0]
                .servers
                .iter()
                .map(|s| s.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&r), ["b", "a", "c"], "undeclared: the registry's");
        r.declare_alternatives("x", &["a", "b"]);
        assert_eq!(ids(&r), ["a", "b", "c"], "an undeclared one goes last");
    }

    /// A language whose only servers must be picked offers nothing under
    /// Automatic.
    #[test]
    fn only_picked_servers_offer_nothing_under_automatic() {
        let mut r = Registry::empty();
        r.add(
            ServerDef::new("p", "p", "p", vec![DocumentFilter::new("x", &["*.x"])])
                .only_when_picked(),
        );
        let lang = &languages(&r)[0];
        assert!(pick_server(lang, &["p"], None).is_none());
        assert!(offered_server(lang, None).is_none());
        assert!(pick_server(lang, &["p"], Some("p")).is_some());
    }

    /// The IntelliJ server runs only when picked: installed alone or with
    /// JDT LS, Automatic runs JDT LS or nothing, and with nothing installed
    /// the row offers JDT LS, which Coqo can install (ADR 0049).
    #[test]
    fn the_intellij_server_runs_only_when_picked_and_is_never_installed() {
        let langs = languages(&Registry::builtin());
        let java = langs.iter().find(|l| l.id == "java").unwrap();
        let kotlin = langs.iter().find(|l| l.id == "kotlin").unwrap();
        let id = |s: Option<Arc<ServerDef>>| s.map(|s| s.id.clone());
        let both = ["intellij-server", "jdtls"];
        assert_eq!(id(pick_server(java, &both, None)).as_deref(), Some("jdtls"));
        assert_eq!(
            id(pick_server(java, &["intellij-server"], None)),
            None,
            "the only one found, but not picked"
        );
        assert_eq!(
            id(pick_server(java, &both, Some("intellij-server"))).as_deref(),
            Some("intellij-server")
        );
        // An explicit pick never falls back, installed or not.
        assert_eq!(
            id(pick_server(java, &["jdtls"], Some("intellij-server"))).as_deref(),
            Some("intellij-server")
        );
        assert!(pick_server(java, &[], None).is_none());
        // Nothing installed: the free server, which Coqo installs.
        assert_eq!(id(offered_server(java, None)).as_deref(), Some("jdtls"));
        assert_eq!(
            id(offered_server(kotlin, None)).as_deref(),
            Some("kotlin-lsp")
        );
        assert_eq!(
            id(offered_server(java, Some("intellij-server"))).as_deref(),
            Some("intellij-server")
        );
        let e = cannot_install(java.server("intellij-server").unwrap());
        assert_eq!(e.code, codes::UNSUPPORTED);
        assert!(
            e.message
                .starts_with("Needs JetBrains' IntelliJ server (your license)"),
            "{}",
            e.message
        );
    }

    #[test]
    fn php_runs_phpactor_unless_the_user_picks_intelephense() {
        let langs = languages(&Registry::builtin());
        let php = langs.iter().find(|l| l.id == "php").unwrap();
        let id = |s: Option<Arc<ServerDef>>| s.map(|s| s.id.clone());
        let both = ["phpactor", "intelephense"];
        assert_eq!(
            id(pick_server(php, &both, None)).as_deref(),
            Some("phpactor")
        );
        assert_eq!(
            id(pick_server(php, &both, Some("intelephense"))).as_deref(),
            Some("intelephense")
        );
        // Picked, but not installed: it shows as missing, nothing else runs.
        assert_eq!(
            id(pick_server(php, &["phpactor"], Some("intelephense"))).as_deref(),
            Some("intelephense")
        );
        // No pick: only Intelephense is installed, so it runs.
        assert_eq!(
            id(pick_server(php, &["intelephense"], None)).as_deref(),
            Some("intelephense")
        );
        // A pick that is not one of the language's servers is ignored.
        assert_eq!(
            id(pick_server(php, &both, Some("gopls"))).as_deref(),
            Some("phpactor")
        );
        assert!(pick_server(php, &[], None).is_none());
        // Neither installed: Phpactor, the one Coqo installs, is offered;
        // Intelephense only when picked.
        assert_eq!(id(offered_server(php, None)).as_deref(), Some("phpactor"));
        assert_eq!(
            id(offered_server(php, Some("intelephense"))).as_deref(),
            Some("intelephense")
        );
        // Automatic is no pick.
        assert_eq!(
            id(pick_server(php, &["intelephense"], Some(AUTOMATIC))).as_deref(),
            Some("intelephense")
        );
    }

    #[tokio::test]
    async fn no_installer_refuses() {
        let def = Arc::new(ServerDef::new("x", "X server", "x-ls", Vec::new()));
        assert!(!NoInstaller.can_install(&def));
        let e = NoInstaller
            .install(def, Arc::new(|_| {}))
            .await
            .unwrap_err();
        assert_eq!(e.code, codes::UNSUPPORTED);
        assert!(e.message.contains("`x-ls`"), "{}", e.message);
    }
}
