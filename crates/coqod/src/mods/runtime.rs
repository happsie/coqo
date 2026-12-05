// SPDX-License-Identifier: Apache-2.0

//! What runs a mod's process: the [`ModRuntime`] the mod host (#926)
//! implements. [`Mods`](super::Mods) decides which mods run (on, a valid
//! manifest, a grant for its current consent hash) and tells the runtime to
//! start and stop them; the runtime reports how each one is doing.
//!
//! Until the host exists, [`StubRuntime`] starts nothing: a mod that is on
//! stays `starting`.

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use coqo_mods::{Manifest, Permission};
use futures_util::future::BoxFuture;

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
}

/// The runtime until the mod host (#926) exists: it remembers what it was
/// asked to start, runs nothing, and reports those mods as `starting`.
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
        tracing::debug!(target: "mod", id = %launch.id, "no mod host yet: not started");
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
