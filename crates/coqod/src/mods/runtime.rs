// SPDX-License-Identifier: Apache-2.0

//! What runs a mod's process: the [`ModRuntime`] the mod host
//! ([`Host`](super::Host), #926) implements. [`Mods`](super::Mods) decides
//! which mods run (on, a valid manifest, a grant for its current consent
//! hash) and tells the runtime to start and stop them; the runtime reports
//! how each one is doing.
//!
//! [`StubRuntime`] starts nothing: a mod that is on stays `starting`. Unit
//! tests of [`Mods`](super::Mods) use it.

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use coqo_mods::{Manifest, Permission};
use coqo_protocol::SeqLog;
use coqo_protocol::methods::mods::ModLogLine;
use coqo_protocol::modwire::SettingsChangedParams;
use futures_util::future::BoxFuture;

/// Lines kept in a mod's log (`mods/log`).
pub const LOG_LINES: usize = 2_000;

/// Everything a runtime needs to start a mod.
#[derive(Clone, Debug)]
pub struct ModLaunch {
    /// The mod's id.
    pub id: String,
    /// Its folder: the working directory, and where `run[0]` with a `/` is
    /// looked up (`COQO_MOD_DIR`).
    pub dir: PathBuf,
    /// Its own data folder, `<data>/mod-data/<id>/` (`COQO_MOD_DATA`). The
    /// runtime creates it.
    pub data_dir: PathBuf,
    /// Its checked manifest.
    pub manifest: Arc<Manifest>,
    /// The `coqo` permissions the user granted (the manifest's, as agreed).
    pub granted: Vec<Permission>,
    /// The consent hash the grant is for.
    pub consent_sha256: String,
    /// An agent started it (`mod_restart`), not the user: it gets no
    /// secrets, neither its secret settings nor its own keychain entries,
    /// until the user starts it (#1019).
    pub by_agent: bool,
}

impl ModLaunch {
    /// `settings` as this launch's process may have them: an agent-started
    /// process gets no secret setting, each listed in `missing` (#1019).
    pub fn visible_settings(&self, mut settings: SettingsChangedParams) -> SettingsChangedParams {
        if !self.by_agent {
            return settings;
        }
        for s in self.manifest.settings.iter().filter(|s| s.is_secret()) {
            settings.settings.0.remove(&s.key);
            if !settings.missing.contains(&s.key) {
                settings.missing.push(s.key.clone());
            }
        }
        settings
    }
}

/// How a started mod is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeState {
    /// Starting: launched, the handshake not done yet.
    Starting,
    /// Running.
    Running,
    /// Exited cleanly without being asked to.
    Stopped,
    /// Crashed too often in a row: the last stderr lines.
    Crashed(String),
    /// Couldn't start: why (a missing program, a failed handshake).
    Failed(String),
}

/// Runs mods' processes. Called by [`Mods`](super::Mods) only, one call at
/// a time.
pub trait ModRuntime: Send + Sync + fmt::Debug {
    /// Start a mod that isn't running. Returns at once; [`Self::state`]
    /// shows how it goes, and the runtime calls
    /// [`ModChanges::notify`](super::ModChanges::notify) when that changes.
    fn start(&self, launch: ModLaunch);

    /// Stop a mod, and resolve once its process is gone. Nothing when it
    /// isn't running.
    fn stop(&self, id: &str) -> BoxFuture<'static, ()>;

    /// How a started mod is doing; `None` when it wasn't started (or was
    /// stopped).
    fn state(&self, id: &str) -> Option<RuntimeState>;

    /// The mod's log: its last [`LOG_LINES`] lines, kept across restarts.
    /// A runtime that runs nothing has nothing to say.
    fn log(&self, _id: &str) -> Arc<SeqLog<ModLogLine>> {
        Arc::new(SeqLog::new(1))
    }

    /// Forget mod `id`'s log: another source takes its id, and the lines
    /// of the one before aren't its to read (#1018). The next lines start
    /// a new log.
    fn clear_log(&self, _id: &str) {}

    /// Mod `id`'s settings changed (#944): tell its running process with
    /// `settings/changed`, unless it has them already. A runtime that runs
    /// nothing has no one to tell.
    fn settings_changed(&self, _id: &str, _settings: SettingsChangedParams) {}
}

/// A runtime that remembers what it was asked to start, runs nothing, and
/// reports those mods as `starting`.
#[derive(Debug, Default)]
pub struct StubRuntime {
    started: Mutex<HashSet<String>>,
}

impl StubRuntime {
    fn started(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.started.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl ModRuntime for StubRuntime {
    fn start(&self, launch: ModLaunch) {
        tracing::debug!(target: "mod", id = %launch.id, "stub runtime: not started");
        self.started().insert(launch.id);
    }

    fn stop(&self, id: &str) -> BoxFuture<'static, ()> {
        self.started().remove(id);
        Box::pin(std::future::ready(()))
    }

    fn state(&self, id: &str) -> Option<RuntimeState> {
        self.started()
            .contains(id)
            .then_some(RuntimeState::Starting)
    }
}
