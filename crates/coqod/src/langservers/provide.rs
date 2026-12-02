// SPDX-License-Identifier: Apache-2.0

//! Providing what a language server instance needs before it starts
//! (#687, ADR 0045): managed runtimes (a JDK, Maven), installed under
//! `<data>/runtimes/<name>/<version>/` the way servers are (pinned,
//! SHA-256 verified before anything is unpacked, staged and renamed), and
//! project files that run code (a Gradle wrapper) checked against their
//! upstream's published checksum.
//!
//! The manager asks through [`LspHost::provide`](coqo_lsp_client::LspHost::provide)
//! while the instance shows "Installing JDK 25 for JDT LS"; a failure
//! fails the instance with a sentence that says what went wrong. Runtimes
//! are shared between servers, installed once (one install per runtime
//! at a time), and removed when no server has started with one for
//! [`runtimes::UNUSED_AFTER`] ([`LangServers::sweep_runtimes`]).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use coqo_lsp_client::ProvideProgress;
use coqo_lsp_client::runtimes::{self, Marker, Requirement, RuntimeRecipe};
use coqo_protocol::methods::lsp::Progress;
use sha2::{Digest as _, Sha256};

use super::{LangServers, random_suffix, remove_all};

/// The most a published checksum file may be.
const CHECKSUM_LIMIT: usize = 4096;

impl LangServers {
    /// The pinned recipe of runtime `name` at `version`.
    pub(super) fn runtime_recipe(&self, name: &str, version: &str) -> Option<&RuntimeRecipe> {
        self.inner
            .config
            .runtimes
            .iter()
            .find(|r| r.name == name && r.version == version)
    }

    /// `<data>`: the folder above `<data>/language-servers`.
    pub(super) fn data_dir(&self) -> PathBuf {
        let root = self.root();
        root.parent().unwrap_or(root).to_path_buf()
    }

    /// Provide `needs` for a server, in order, reporting each step to
    /// `progress`. Stops at the first runtime that can't be installed,
    /// saying why; a file that can't be checked is left to the server.
    ///
    /// # Errors
    ///
    /// Why the server can't start, for people.
    pub async fn provide(
        &self,
        server: &str,
        needs: Vec<Requirement>,
        progress: ProvideProgress,
    ) -> Result<(), String> {
        for need in needs {
            match need {
                Requirement::Runtime {
                    name,
                    version,
                    purpose,
                } => {
                    self.ensure_runtime(&name, &version, &purpose, &progress)
                        .await?;
                }
                Requirement::OfficialFile { file, checksum_url } => {
                    if let Err(why) = self.check_official(&file, &checksum_url).await {
                        tracing::info!(server, file = %file.display(), why = %why, "a project file is not known as official");
                    }
                }
            }
        }
        Ok(())
    }

    /// Runtime `name` at `version` installed, its home: there already, or
    /// installed now from its pinned download.
    ///
    /// # Errors
    ///
    /// Why it couldn't be installed, for people: no download for this
    /// platform, the network, a checksum that doesn't match.
    pub async fn ensure_runtime(
        &self,
        name: &str,
        version: &str,
        purpose: &str,
        progress: &ProvideProgress,
    ) -> Result<PathBuf, String> {
        let data = self.data_dir();
        let installed = {
            let (d, n, v) = (data.clone(), name.to_owned(), version.to_owned());
            move || {
                let home = runtimes::home(&d, &n, &v);
                if home.is_some() {
                    runtimes::mark_used(&d, &n, &v);
                }
                home
            }
        };
        if let Some(home) = tokio::task::spawn_blocking(installed.clone())
            .await
            .ok()
            .flatten()
        {
            return Ok(home);
        }
        let recipe = self
            .runtime_recipe(name, version)
            .cloned()
            .ok_or_else(|| format!("Coqo has no {name} {version} to install."))?;
        let label = recipe.label.clone();
        let platform = self.inner.config.platform.clone();
        let (asset, url) = recipe.asset_for(&platform).ok_or_else(|| {
            format!("Coqo has no {label} download for this platform ({platform}).")
        })?;
        // One install of a runtime at a time; the next one finds it there.
        let lock = self.lock_for(&format!("runtime:{name}/{version}"));
        let _guard = lock.lock().await;
        if let Some(home) = tokio::task::spawn_blocking(installed).await.ok().flatten() {
            return Ok(home);
        }
        let title = format!("Installing {label} {purpose}");
        let step = |message: &str, percentage: Option<u32>| {
            progress(Progress {
                token: String::new(),
                title: title.clone(),
                message: Some(message.to_owned()),
                percentage,
            });
        };
        step("Starting", Some(0));
        let dir = runtimes::name_dir(&data, name);
        tokio::fs::create_dir_all(&dir).await.map_err(|e| {
            format!(
                "Couldn't install {label}: cannot create {}: {e}",
                dir.display()
            )
        })?;
        // An interrupted install of this version is in the way.
        if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
            let leftover = [format!(".staging-{version}-"), format!(".trash-{version}-")];
            while let Ok(Some(e)) = rd.next_entry().await {
                let n = e.file_name().to_string_lossy().into_owned();
                if leftover.iter().any(|p| n.starts_with(p)) {
                    remove_all(e.path()).await;
                }
            }
        }
        let staging = dir.join(format!(".staging-{version}-{}", random_suffix()));
        let unpacked = staging.join("root");
        tokio::fs::create_dir_all(&unpacked)
            .await
            .map_err(|e| format!("Couldn't install {label}: {e}"))?;
        let entry = Path::new(&asset.home).join(&recipe.entry);
        let fetched = self
            .download_unpack(
                &format!("{name}-{version}"),
                &asset.archive,
                &url,
                &staging,
                &unpacked,
                &entry,
                &step,
            )
            .await;
        if let Err(e) = fetched {
            remove_all(staging).await;
            return Err(format!("Couldn't install {label} {purpose}: {}", e.message));
        }
        step("Finishing", Some(99));
        let marker = Marker {
            release: recipe.release.clone(),
            home: asset.home.clone(),
        };
        let (d, n, v) = (data.clone(), name.to_owned(), version.to_owned());
        let done = tokio::task::spawn_blocking(move || -> std::io::Result<PathBuf> {
            runtimes::write_marker(&unpacked, &marker)?;
            let final_dir = runtimes::name_dir(&d, &n).join(&v);
            if final_dir.exists() {
                // A broken install of this version: out of the way.
                let trash =
                    runtimes::name_dir(&d, &n).join(format!(".trash-{v}-{}", random_suffix()));
                std::fs::rename(&final_dir, &trash)?;
                let _ = std::fs::remove_dir_all(&trash);
            }
            std::fs::rename(&unpacked, &final_dir)?;
            let _ = std::fs::remove_dir_all(&staging);
            runtimes::mark_used(&d, &n, &v);
            runtimes::home(&d, &n, &v).ok_or_else(|| std::io::Error::other("its home is missing"))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r.map_err(|e| e.to_string()));
        match done {
            Ok(home) => {
                tracing::info!(runtime = %name, version, release = %recipe.release, "installed a runtime");
                Ok(home)
            }
            Err(e) => Err(format!("Couldn't finish installing {label}: {e}")),
        }
    }

    /// Check `file` against the SHA-256 published at `url`, and record it
    /// as official when they match ([`runtimes::official`]).
    ///
    /// # Errors
    ///
    /// Why it isn't known as official: it doesn't match, or the checksum
    /// couldn't be fetched.
    pub async fn check_official(&self, file: &Path, url: &str) -> Result<(), String> {
        let data = self.data_dir();
        let f = file.to_path_buf();
        let sum = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
            let mut h = Sha256::new();
            let mut r = std::fs::File::open(&f)?;
            std::io::copy(&mut r, &mut h)?;
            Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let known = {
            let d = data.clone();
            tokio::task::spawn_blocking(move || runtimes::official(&d))
                .await
                .unwrap_or_default()
        };
        if known.contains(&sum) {
            return Ok(());
        }
        let http = self.inner.http.as_ref().map_err(Clone::clone)?;
        let fetched = http
            .get(url, None, CHECKSUM_LIMIT, "a published checksum")
            .await
            .map_err(|e| format!("couldn't fetch {url}: {e}"))?;
        let text = String::from_utf8_lossy(&fetched.body);
        let published = text
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !runtimes::is_sha256(&published) {
            return Err(format!("{url} has no SHA-256"));
        }
        if published != sum {
            return Err(format!("its SHA-256 {sum} is not the one {url} publishes"));
        }
        let source = url.to_owned();
        tokio::task::spawn_blocking(move || runtimes::record_official(&data, &sum, &source))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        tracing::info!(file = %file.display(), "a project file matches its upstream's published checksum");
        Ok(())
    }

    /// Remove the runtimes no server has started with for
    /// [`runtimes::UNUSED_AFTER`] (ADR 0045). The next server that needs
    /// one installs it again.
    pub async fn sweep_runtimes(&self) {
        let data = self.data_dir();
        let unused = {
            let d = data.clone();
            tokio::task::spawn_blocking(move || {
                runtimes::unused(&d, SystemTime::now(), runtimes::UNUSED_AFTER)
            })
            .await
            .unwrap_or_default()
        };
        for (name, version) in unused {
            let lock = self.lock_for(&format!("runtime:{name}/{version}"));
            let _guard = lock.lock().await;
            let dir = runtimes::name_dir(&data, &name);
            let trash = dir.join(format!(".trash-{version}-{}", random_suffix()));
            if tokio::fs::rename(dir.join(&version), &trash).await.is_ok() {
                remove_all(trash).await;
                let _ = tokio::fs::remove_file(dir.join(format!(".used-{version}"))).await;
                tracing::info!(runtime = %name, version = %version, "removed a runtime no server used for a while");
            }
        }
    }
}
