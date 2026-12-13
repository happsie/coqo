// SPDX-License-Identifier: Apache-2.0

//! Which shared run configuration files the user trusts (ADR 0066): SHA-256
//! hashes of their content, per project, in `<data dir>/run/trust.json`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The most hashes kept per project; the oldest go first.
const MAX_PER_PROJECT: usize = 64;

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    /// Project key (git common directory, or the root) → trusted hashes,
    /// oldest first.
    #[serde(default)]
    projects: BTreeMap<String, Vec<String>>,
}

/// The trusted hashes, kept in a file.
#[derive(Debug)]
pub struct TrustStore {
    path: PathBuf,
    file: Mutex<File>,
}

impl TrustStore {
    /// The store in `path`, read now (a missing or unreadable file trusts
    /// nothing).
    pub fn open(path: PathBuf) -> Self {
        let file = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            path,
            file: Mutex::new(file),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, File> {
        self.file.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_trusted(&self, project: &str, hash: &str) -> bool {
        self.lock()
            .projects
            .get(project)
            .is_some_and(|h| h.iter().any(|t| t == hash))
    }

    /// Trust `hash` for `project` and save.
    pub fn trust(&self, project: &str, hash: &str) -> std::io::Result<()> {
        let json = {
            let mut file = self.lock();
            let hashes = file.projects.entry(project.to_owned()).or_default();
            hashes.retain(|h| h != hash);
            hashes.push(hash.to_owned());
            let over = hashes.len().saturating_sub(MAX_PER_PROJECT);
            hashes.drain(..over);
            serde_json::to_vec_pretty(&*file).map_err(std::io::Error::other)?
        };
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let aside = self.path.with_extension("json.tmp");
        std::fs::write(&aside, json)?;
        std::fs::rename(&aside, &self.path)
    }
}
