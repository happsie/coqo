// SPDX-License-Identifier: Apache-2.0

//! The update check and the download: [`Updater`].
//!
//! [`Updater::check`] finds the release to offer on github.com, without
//! the REST API (whose unauthenticated limit of 60 requests an hour per IP
//! runs out behind a shared office IP): on the stable channel, the tag
//! that `releases/latest/download/manifest.json` redirects to; on the pre
//! channel, the newest version tag in the releases Atom feed.
//! [`Updater::prepare`] downloads that tag's `manifest.json` and
//! signature, verifies the signature against the release key, takes the
//! version and this target's archive from the now trusted manifest,
//! downloads the archive and its signature, checks the archive's sha256
//! and size against the manifest and its signature against the key, and
//! unpacks it beside the install. Anything that fails is refused with the
//! reason, and nothing is swapped in. [`Updater::install`] swaps it in.
//!
//! A `403` or `429` from GitHub is [`UpdateError::RateLimited`]: not a
//! failure, a time to ask again.

use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use semver::Version;

use crate::http::Http;
use crate::install::{self, Install};
use crate::manifest::{MAX_MANIFEST_BYTES, Manifest, archive_name};
use crate::records::{Pending, UpdateDir};
use crate::release::{self, Channel, MAX_FEED_BYTES, Release};
use crate::verify;
use crate::{REPOSITORY, TARGET, TrustedKey, UpdateError};

/// The largest `.minisig` the updater reads.
const MAX_SIGNATURE_BYTES: usize = 4 * 1024;
/// How the requests are named in errors ("couldn't reach github.com").
const GITHUB: &str = "github.com";
/// How long to wait after a `403` or `429` that does not say.
const DEFAULT_BACK_OFF: Duration = Duration::from_secs(60 * 60);
/// The shortest back-off taken from a server's headers.
const MIN_BACK_OFF: Duration = Duration::from_secs(60);
/// The longest back-off taken from a server's headers.
const MAX_BACK_OFF: Duration = Duration::from_secs(24 * 60 * 60);

/// What the updater works with.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    /// The running version.
    pub current: Version,
    /// The data directory: downloads go to `<data>/updates/<version>/`.
    pub data_dir: std::path::PathBuf,
    /// Where Coqo is installed.
    pub install: Install,
}

/// A release worth offering, before it is downloaded.
#[derive(Debug, Clone)]
pub struct Offer {
    /// Its version (the tag's; the signed manifest must agree).
    pub version: Version,
    /// What GitHub says about it.
    pub release: Release,
}

/// A downloaded, verified release unpacked beside the install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// Its version, from the signed manifest.
    pub version: Version,
    /// The release notes.
    pub notes: String,
    /// The release's page.
    pub url: Option<String>,
    /// When it was published.
    pub published_at: Option<String>,
}

/// The last releases feed, for `If-None-Match`.
#[derive(Debug)]
struct FeedCache {
    etag: String,
    releases: Vec<Release>,
}

/// Checks for, downloads, verifies and installs updates. See the module
/// docs.
#[derive(Debug)]
pub struct Updater {
    http: Http,
    key: TrustedKey,
    current: Version,
    target: &'static str,
    install: Install,
    dir: UpdateDir,
    /// The repository on github.com: `https://github.com/<repo>`.
    site: String,
    /// Its release downloads: `<site>/releases/download/`.
    downloads: String,
    feed_cache: Mutex<Option<FeedCache>>,
}

/// When to ask again after a `403` or `429` whose server said `retry_at`
/// (or nothing): that time, kept between a minute and a day from `now`;
/// an hour from `now` when the server did not say.
pub fn back_off_until(retry_at: Option<SystemTime>, now: SystemTime) -> SystemTime {
    let wait = retry_at
        .map(|at| at.duration_since(now).unwrap_or(Duration::ZERO))
        .unwrap_or(DEFAULT_BACK_OFF);
    now + wait.clamp(MIN_BACK_OFF, MAX_BACK_OFF)
}

/// Map what GitHub answered to what the user is told: a `403` or `429` is
/// a back-off ([`back_off_until`]), and a failed request "couldn't reach
/// github.com".
fn from_github(e: UpdateError) -> UpdateError {
    match e {
        UpdateError::Status {
            status: 403 | 429,
            retry_at,
            ..
        } => UpdateError::RateLimited {
            retry_at: back_off_until(retry_at, SystemTime::now()),
        },
        UpdateError::Network { message, .. } => UpdateError::Network {
            what: GITHUB.into(),
            message,
        },
        other => other,
    }
}

impl Updater {
    /// An updater for the installed Coqo, with the release key compiled in
    /// and GitHub as the source. Refused for a development build, a build
    /// without a release key, and a target with no releases.
    pub fn new(config: UpdaterConfig) -> Result<Self, UpdateError> {
        if config.install.is_dev() {
            return Err(UpdateError::DevBuild);
        }
        let key = TrustedKey::release()?;
        let target = TARGET.ok_or_else(|| {
            UpdateError::Format("there are no Coqo releases for this platform".into())
        })?;
        let http = Http::new(&config.current.to_string())?;
        Ok(Self::with(
            config,
            http,
            key,
            target,
            format!("https://github.com/{REPOSITORY}"),
        ))
    }

    /// An updater against a test release server, with a test key.
    #[cfg(test)]
    pub(crate) fn for_tests(
        config: UpdaterConfig,
        key: TrustedKey,
        target: &'static str,
        server: &str,
    ) -> Self {
        let http = Http::for_tests(&config.current.to_string());
        Self::with(config, http, key, target, format!("{server}/{REPOSITORY}"))
    }

    fn with(
        config: UpdaterConfig,
        http: Http,
        key: TrustedKey,
        target: &'static str,
        site: String,
    ) -> Self {
        Self {
            http,
            key,
            target,
            current: config.current,
            dir: UpdateDir::new(&config.data_dir),
            install: config.install,
            downloads: format!("{site}/releases/download/"),
            site,
            feed_cache: Mutex::new(None),
        }
    }

    /// The running version.
    pub fn current(&self) -> &Version {
        &self.current
    }

    /// The install it updates.
    pub fn install_location(&self) -> &Install {
        &self.install
    }

    /// `<data>/updates`.
    pub fn dir(&self) -> &UpdateDir {
        &self.dir
    }

    /// The release to offer on `channel`, if there is a newer one.
    pub async fn check(&self, channel: Channel) -> Result<Option<Offer>, UpdateError> {
        let release = match channel {
            Channel::Stable => self.latest().await?,
            Channel::Pre => release::pick(self.feed().await?, &self.current, channel),
        };
        let Some(release) = release else {
            return Ok(None);
        };
        let version = release::tag_version(&release.tag).ok_or_else(|| {
            UpdateError::Format(format!(
                "the latest release's tag {:?} is not a version",
                release.tag
            ))
        })?;
        Ok(release::is_update(&version, &self.current, channel)
            .then_some(Offer { version, release }))
    }

    /// The latest release: the tag `releases/latest/download/manifest.json`
    /// redirects to (`<downloads><tag>/manifest.json`). One request, and no
    /// body is read. `None` when there is no release (a `404`).
    async fn latest(&self) -> Result<Option<Release>, UpdateError> {
        let url = format!("{}/releases/latest/download/manifest.json", self.site);
        let location = match self.http.redirect(&url, GITHUB).await {
            Ok(location) => location,
            Err(UpdateError::Status { status: 404, .. }) => return Ok(None),
            Err(e) => return Err(from_github(e)),
        };
        let tag = location
            .strip_prefix(&self.downloads)
            .and_then(|rest| rest.strip_suffix("/manifest.json"))
            .filter(|tag| !tag.is_empty() && !tag.contains('/'))
            .ok_or_else(|| {
                UpdateError::Format(format!(
                    "github.com sent the latest release to {location}, not to a {REPOSITORY} release download"
                ))
            })?;
        Ok(Some(Release {
            tag: tag.to_owned(),
            notes: None,
            published_at: None,
        }))
    }

    /// The releases in the Atom feed (`releases.atom`), polled with the
    /// last `ETag` so an unchanged feed costs a `304`.
    async fn feed(&self) -> Result<Vec<Release>, UpdateError> {
        let url = format!("{}/releases.atom", self.site);
        let etag = self.lock_feed().as_ref().map(|c| c.etag.clone());
        let fetched = self
            .http
            .get(&url, etag.as_deref(), MAX_FEED_BYTES, GITHUB)
            .await
            .map_err(from_github)?;
        if fetched.status == http::StatusCode::NOT_MODIFIED {
            return match self.lock_feed().as_ref() {
                Some(cache) => Ok(cache.releases.clone()),
                None => Err(UpdateError::Format(
                    "GitHub answered 304 to a first request".into(),
                )),
            };
        }
        let releases = release::parse_feed(&fetched.body)?;
        *self.lock_feed() = fetched.etag.map(|etag| FeedCache {
            etag,
            releases: releases.clone(),
        });
        Ok(releases)
    }

    fn lock_feed(&self) -> std::sync::MutexGuard<'_, Option<FeedCache>> {
        self.feed_cache.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The download URL of `name` in the release tagged `tag` (a checked
    /// version tag, so the URL stays this repository's release download).
    fn asset_url(&self, tag: &str, name: &str) -> String {
        format!("{}{tag}/{name}", self.downloads)
    }

    async fn small(&self, url: &str, limit: usize, what: &str) -> Result<Vec<u8>, UpdateError> {
        Ok(self
            .http
            .get(url, None, limit, what)
            .await
            .map_err(from_github)?
            .body)
    }

    /// The notes of `release` and when it was published, from the feed when
    /// the check did not read them. Best effort: the page link stands in.
    async fn notes(&self, release: &Release) -> (Option<String>, Option<String>) {
        if release.notes.is_some() {
            return (release.notes.clone(), release.published_at.clone());
        }
        match self.feed().await {
            Ok(releases) => releases
                .into_iter()
                .find(|r| r.tag == release.tag)
                .map_or((None, None), |r| (r.notes, r.published_at)),
            Err(e) => {
                tracing::debug!(error = %e, "no release notes from the feed");
                (None, None)
            }
        }
    }

    /// Download, verify and unpack `offer` beside the install. See the
    /// module docs for the checks.
    pub async fn prepare(&self, offer: &Offer) -> Result<Prepared, UpdateError> {
        if !release::is_update(&offer.version, &self.current, Channel::Pre) {
            return Err(UpdateError::NotNewer {
                offered: offer.version.to_string(),
                current: self.current.to_string(),
            });
        }
        // The tag goes into the URLs: it must be exactly the version's.
        let tag = &offer.release.tag;
        if release::tag_version(tag).as_ref() != Some(&offer.version) {
            return Err(UpdateError::Format(format!(
                "the release tag {tag:?} is not v{}",
                offer.version
            )));
        }
        // The manifest, trusted once its signature verifies.
        let manifest_bytes = self
            .small(
                &self.asset_url(tag, "manifest.json"),
                MAX_MANIFEST_BYTES,
                "manifest.json",
            )
            .await?;
        let manifest_sig = self
            .small(
                &self.asset_url(tag, "manifest.json.minisig"),
                MAX_SIGNATURE_BYTES,
                "manifest.json.minisig",
            )
            .await?;
        let manifest_sig =
            String::from_utf8(manifest_sig).map_err(|_| UpdateError::BadSignature {
                what: "manifest.json".into(),
            })?;
        verify::signature(&self.key, &manifest_bytes, &manifest_sig, "manifest.json")?;
        let manifest = Manifest::parse(&manifest_bytes)?;
        let version = manifest.version(&offer.version)?;
        if !release::is_update(&version, &self.current, Channel::Pre) {
            return Err(UpdateError::NotNewer {
                offered: version.to_string(),
                current: self.current.to_string(),
            });
        }
        let asset = manifest.asset(&version, self.target)?.clone();

        let dir = self.dir.version_dir(&version);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(UpdateError::io(format!("cannot create {}", dir.display())))?;
        let _ = tokio::fs::write(dir.join("manifest.json"), &manifest_bytes).await;
        let _ = tokio::fs::write(dir.join("manifest.json.minisig"), &manifest_sig).await;

        // The archive: its sha256 and size from the manifest, its own
        // signature from the key.
        let name = archive_name(&version, self.target);
        let archive_url = self.asset_url(tag, &name);
        let sig_name = format!("{name}.minisig");
        let sig_url = self.asset_url(tag, &sig_name);
        let archive = dir.join(&name);
        let have = {
            let archive = archive.clone();
            tokio::task::spawn_blocking(move || verify::sha256_file(&archive).ok())
                .await
                .ok()
                .flatten()
        };
        if have.as_ref() != Some(&(asset.sha256.clone(), asset.size)) {
            let (sha, size) = self
                .http
                .download(&archive_url, &archive, asset.size, &name)
                .await
                .map_err(from_github)?;
            let mismatch = if size != asset.size {
                Some(format!("{size} bytes, the manifest says {}", asset.size))
            } else if sha != asset.sha256 {
                Some(format!("sha256 {sha}, the manifest says {}", asset.sha256))
            } else {
                None
            };
            if let Some(detail) = mismatch {
                let _ = tokio::fs::remove_file(&archive).await;
                return Err(UpdateError::Mismatch { what: name, detail });
            }
        }
        let signature = self.small(&sig_url, MAX_SIGNATURE_BYTES, &sig_name).await?;
        let signature = String::from_utf8(signature)
            .map_err(|_| UpdateError::BadSignature { what: name.clone() })?;
        let key_check = {
            let archive = archive.clone();
            let name = name.clone();
            let key = TrustedKey(self.key.0.clone());
            tokio::task::spawn_blocking(move || {
                let data = std::fs::read(&archive).map_err(UpdateError::io(format!(
                    "cannot read {}",
                    archive.display()
                )))?;
                verify::signature(&key, &data, &signature, &name)
            })
        };
        if let Err(e) = key_check
            .await
            .map_err(|e| UpdateError::Format(format!("verification stopped: {e}")))?
        {
            let _ = tokio::fs::remove_file(&archive).await;
            return Err(e);
        }

        // Unpack beside the install.
        let install = self.install.clone();
        tokio::task::spawn_blocking(move || install::unpack(&install, &archive))
            .await
            .map_err(|e| UpdateError::Format(format!("unpacking stopped: {e}")))??;
        self.dir.prune(&version);
        tracing::info!(%version, target = self.target, "update downloaded and verified");
        let url = format!("https://github.com/{REPOSITORY}/releases/tag/{tag}");
        let (notes, published_at) = self.notes(&offer.release).await;
        Ok(Prepared {
            version,
            notes: notes.unwrap_or_else(|| format!("The release notes are at {url}")),
            url: Some(url),
            published_at,
        })
    }

    /// Swap `prepared` in and record it as pending, so the UI can roll
    /// back once if its daemon does not start.
    pub fn install(&self, prepared: &Prepared) -> Result<(), UpdateError> {
        let root = self.install.root().ok_or(UpdateError::DevBuild)?.to_owned();
        install::swap(&self.install)?;
        self.dir
            .set_pending(&Pending {
                from: self.current.to_string(),
                to: prepared.version.to_string(),
                install: root,
            })
            .map_err(UpdateError::io("cannot record the update"))?;
        self.dir.clear_rolled_back();
        Ok(())
    }
}
