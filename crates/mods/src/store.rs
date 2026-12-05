// SPDX-License-Identifier: Apache-2.0

//! The store: git mods fetched, pinned and exported (ADR 0055, "Where mods
//! live" and "Installing, pinning, checking and updating").
//!
//! ```text
//! <data>/mods/
//!   repos/<host>/<path>.git   bare clones Coqo fetches into; never run
//!   store/<id>/<commit>/      a pinned commit's mod folder (40 hex), read-only: what runs
//! ```
//!
//! - **Fetching** ([`Store::resolve`]) uses the user's own `git` through
//!   `coqo-git`'s [`Mirror`]: never prompting, output redacted, command
//!   transports refused (ADR 0034). It resolves a branch, a tag, a commit or
//!   the remote's default branch to a 40-digit commit, and reads
//!   `coqo-mod.toml` at that commit from the object store. Nothing is
//!   extracted or run.
//! - **Only the repository's own commits** (#1024). A commit given by its
//!   id must be on a branch or tag of the repository: hosts serve any
//!   commit of a fork network by its id (GitHub does), so the id alone
//!   could pin a fork's code under the repository's name.
//! - **Exporting** ([`Store::export`]) streams `git archive` of that commit
//!   through [`extract`], which keeps only folders and regular files with
//!   plain relative paths, within [`MAX_BYTES`] and [`MAX_FILES`]. The
//!   export goes to a staging folder, is made read-only, and is renamed into
//!   place: a half-done export is never used. A folder already in its place
//!   is never trusted: it is replaced.
//! - A repository's clone is used by one operation at a time.
//!
//! Every path below `<data>/mods/` is made from a valid mod id, a commit's
//! hex digits, or a [`RemoteKey`] whose parts are checked; anything else
//! gets a hashed folder name.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coqo_git::{Git, GitOptions, Mirror, redact};
use coqo_githost::remote::RemoteKey;
use sha2::{Digest as _, Sha256};

use crate::lock::GitPin;
use crate::manifest::{self, Checked, Problem};

/// Bare clones, under `<data>/mods/`.
pub const REPOS_DIR: &str = "repos";
/// Pinned mods' folders, under `<data>/mods/`.
pub const STORE_DIR: &str = "store";
/// The most a mod's folder may hold, in bytes (ADR 0033).
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// The most files (and, separately, folders) a mod's folder may hold.
pub const MAX_FILES: usize = 20_000;

/// Why a git source can't be fetched or exported.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StoreError {
    /// The URL, ref or folder is not valid, or names nothing in the
    /// repository.
    #[error("{0}")]
    Invalid(String),
    /// `git` couldn't fetch (sign-in, network, a server error); redacted.
    #[error("{0}")]
    Fetch(String),
    /// The export broke a rule: a symlink, `..`, a size or file cap.
    #[error("{0}")]
    Unsafe(String),
    /// Reading or writing the store failed.
    #[error("{0}")]
    Io(String),
}

/// A git source as the user gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitSpec {
    /// The repository's URL.
    pub url: String,
    /// A branch, a tag or a commit; the default branch when none.
    pub reference: Option<String>,
    /// The mod's folder in the repository.
    pub subdir: Option<String>,
}

/// A git source resolved to a commit, with its manifest.
#[derive(Clone, Debug)]
pub struct Resolved {
    /// The repository's URL, as given.
    pub url: String,
    /// The branch or tag it follows: the one given, else the default
    /// branch (also when a commit was given).
    pub track: String,
    /// The mod's folder, normalised (no leading or trailing `/`).
    pub subdir: Option<String>,
    /// The commit, 40 hex digits.
    pub commit: String,
    /// When it was committed (RFC 3339, UTC).
    pub committed_at: String,
    /// Its message's first line.
    pub subject: String,
    /// `coqo-mod.toml` at that commit, checked, with what would stop the
    /// export (a symlink, the caps) as errors.
    pub checked: Checked,
}

/// What an export wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extracted {
    /// Regular files.
    pub files: usize,
    /// Their bytes.
    pub bytes: u64,
}

/// The caps of [`extract`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most bytes of all files together.
    pub max_bytes: u64,
    /// The most files, and separately the most folders.
    pub max_files: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_BYTES,
            max_files: MAX_FILES,
        }
    }
}

/// The store under `<data>/mods/`.
#[derive(Debug)]
pub struct Store {
    root: PathBuf,
    git: Git,
    limits: Limits,
    /// One lock per bare clone.
    repos: Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>,
}

impl Store {
    /// The store of the daemon data directory `data`, running `git` as
    /// `git` says.
    pub fn new(data: &Path, git: GitOptions) -> Self {
        Self {
            root: data.join(crate::lock::DIR),
            git: Git::new(git),
            limits: Limits::default(),
            repos: Mutex::new(HashMap::new()),
        }
    }

    /// The same store with other caps (tests).
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// `store/<id>/`: every pinned folder of the mod `id`.
    pub fn mod_root(&self, id: &str) -> PathBuf {
        self.root.join(STORE_DIR).join(id)
    }

    /// `store/<id>/<commit>/`: the folder a git mod runs from, named by
    /// the full commit.
    pub fn mod_dir(&self, id: &str, commit: &str) -> PathBuf {
        self.mod_root(id).join(commit)
    }

    /// `repos/<host>/<path>.git`, the bare clone of `url`. Local paths,
    /// `file://` URLs and anything [`RemoteKey`] can't name safely get a
    /// hashed name (`repos/local/<hash>.git`).
    pub fn repo_dir(&self, url: &str) -> PathBuf {
        let repos = self.root.join(REPOS_DIR);
        if let Some(key) = RemoteKey::parse(url) {
            let parts: Vec<&str> = std::iter::once(key.host.as_str())
                .chain(key.path.split('/'))
                .collect();
            if parts.iter().all(|p| is_plain_name(p)) {
                let mut dir = repos;
                let (last, folders) = parts.split_last().expect("a host and a path");
                for part in folders {
                    dir.push(part);
                }
                dir.push(format!("{last}.git"));
                return dir;
            }
        }
        let hash = Sha256::digest(url.trim().as_bytes());
        let hex: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
        repos.join("local").join(format!("{hex}.git"))
    }

    fn repo_lock(&self, dir: &Path) -> Arc<Mutex<()>> {
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(repos.entry(dir.to_owned()).or_default())
    }

    /// Fetch `spec` into its bare clone, resolve it to a commit and read
    /// its manifest there. With `pin`, that commit (40 hex digits) is used
    /// instead of the ref's head; it must be in the clone after the fetch.
    /// A commit given by its id (the pin, or a ref of hex digits) must be
    /// on a branch or tag of the repository. Nothing is extracted or run.
    pub fn resolve(&self, spec: &GitSpec, pin: Option<&str>) -> Result<Resolved, StoreError> {
        let url = spec.url.trim();
        coqo_git::check_remote_url(url).map_err(|e| StoreError::Invalid(e.message))?;
        if has_credentials(url) {
            return Err(StoreError::Invalid(format!(
                "{} has a sign-in in it. Coqo keeps the URL in its list of mods, so set up a credential helper or SSH key instead",
                redact(url)
            )));
        }
        let reference = spec
            .reference
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(check_ref)
            .transpose()?;
        let subdir = spec
            .subdir
            .as_deref()
            .map(check_subdir)
            .transpose()?
            .flatten();
        if let Some(pin) = pin
            && !is_full_commit(pin)
        {
            return Err(StoreError::Invalid(format!(
                "`{pin}` is not a full commit id"
            )));
        }
        let name = display_name(url);
        let dir = self.repo_dir(url);
        let lock = self.repo_lock(&dir);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mirror = self
            .git
            .mirror(&dir)
            .map_err(|e| StoreError::Io(e.message))?;
        let fetch_err = |e: coqo_git::GitError| StoreError::Fetch(e.message);

        let patterns: Vec<String> = reference
            .iter()
            .flat_map(|r| [format!("refs/heads/{r}"), format!("refs/tags/{r}")])
            .collect();
        let remote = mirror.ls_remote(url, &patterns, &name).map_err(fetch_err)?;
        let has = |full: &str| remote.refs.iter().any(|(n, _)| n == full);
        let default = || {
            remote.default_branch.clone().ok_or_else(|| {
                StoreError::Invalid(format!(
                    "{name} has no default branch; give a branch or tag"
                ))
            })
        };
        // What it tracks, what to fetch, and the revision to resolve.
        let (track, refspec, rev) = match &reference {
            Some(r) if has(&format!("refs/heads/{r}")) => (
                r.clone(),
                format!("+refs/heads/{r}:refs/heads/{r}"),
                format!("refs/heads/{r}"),
            ),
            Some(r) if has(&format!("refs/tags/{r}")) => (
                r.clone(),
                format!("+refs/tags/{r}:refs/tags/{r}"),
                format!("refs/tags/{r}"),
            ),
            Some(r) if is_commitish(r) => {
                let d = default()?;
                (
                    d.clone(),
                    format!("+refs/heads/{d}:refs/heads/{d}"),
                    r.clone(),
                )
            }
            Some(r) => {
                return Err(StoreError::Invalid(format!(
                    "{name} has no branch or tag `{r}`"
                )));
            }
            None => {
                let d = default()?;
                (
                    d.clone(),
                    format!("+refs/heads/{d}:refs/heads/{d}"),
                    format!("refs/heads/{d}"),
                )
            }
        };
        mirror.fetch(url, &[refspec], &name).map_err(fetch_err)?;
        if let Some(d) = &remote.default_branch {
            mirror.set_head(d).map_err(|e| StoreError::Io(e.message))?;
        }
        // A commit given by its id, rather than a branch's or tag's head.
        let by_id = pin.is_some() || !rev.starts_with("refs/");
        let rev = pin.map_or(rev, str::to_owned);
        let mut commit = mirror
            .commit_of(&rev)
            .map_err(|e| StoreError::Io(e.message))?;
        if commit.is_none() && is_full_commit(&rev) {
            // A commit no fetched branch contains: ask for it by id (hosts
            // allow that for commits they still have).
            if mirror.fetch(url, std::slice::from_ref(&rev), &name).is_ok() {
                commit = mirror
                    .commit_of(&rev)
                    .map_err(|e| StoreError::Io(e.message))?;
            }
        }
        let commit = commit.ok_or_else(|| {
            StoreError::Invalid(format!(
                "{name} has no commit `{}`",
                rev.trim_start_matches("refs/heads/")
                    .trim_start_matches("refs/tags/")
            ))
        })?;
        if by_id {
            require_on_a_branch_or_tag(&mirror, url, &name, &commit)?;
        }
        read_resolved(&mirror, url, track, subdir, commit, self.limits)
    }

    /// `commit` of `spec` (its `reference` is what it tracks) from the
    /// clone, with its manifest, without fetching: `None` when there is no
    /// clone or it hasn't that commit. Whether the repository has it is
    /// not checked; see [`Self::on_a_branch_or_tag`].
    pub fn read_local(&self, spec: &GitSpec, commit: &str) -> Result<Option<Resolved>, StoreError> {
        if !is_full_commit(commit) {
            return Err(StoreError::Invalid("not a full commit id".into()));
        }
        let url = spec.url.trim();
        let track = spec
            .reference
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(check_ref)
            .transpose()?
            .unwrap_or_default();
        let subdir = spec
            .subdir
            .as_deref()
            .map(check_subdir)
            .transpose()?
            .flatten();
        let dir = self.repo_dir(url);
        let lock = self.repo_lock(&dir);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !dir.join("HEAD").is_file() {
            return Ok(None);
        }
        let mirror = self
            .git
            .mirror(&dir)
            .map_err(|e| StoreError::Io(e.message))?;
        if mirror
            .commit_of(commit)
            .map_err(|e| StoreError::Io(e.message))?
            .as_deref()
            != Some(commit)
        {
            return Ok(None);
        }
        read_resolved(&mirror, url, track, subdir, commit.to_owned(), self.limits).map(Some)
    }

    /// Whether a branch or tag the clone of `url` has fetched contains
    /// `commit`, without fetching.
    pub fn on_a_branch_or_tag(&self, url: &str, commit: &str) -> Result<bool, StoreError> {
        if !is_full_commit(commit) {
            return Err(StoreError::Invalid("not a full commit id".into()));
        }
        let dir = self.repo_dir(url.trim());
        let lock = self.repo_lock(&dir);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !dir.join("HEAD").is_file() {
            return Ok(false);
        }
        let mirror = self
            .git
            .mirror(&dir)
            .map_err(|e| StoreError::Io(e.message))?;
        let io = |e: coqo_git::GitError| StoreError::Io(e.message);
        if mirror.commit_of(commit).map_err(io)?.is_none() {
            return Ok(false);
        }
        Ok(mirror.ref_containing(commit).map_err(io)?.is_some())
    }

    /// Export the resolved commit's mod folder into
    /// `store/<id>/<commit>/`, read-only; that folder. Whatever is there
    /// already is replaced, never reused: nothing tells a finished export
    /// from a folder something else wrote or changed (#1024).
    pub fn export(&self, id: &str, resolved: &Resolved) -> Result<PathBuf, StoreError> {
        if !manifest::is_valid_id(id) || !is_full_commit(&resolved.commit) {
            return Err(StoreError::Invalid(format!("can't store `{id}`")));
        }
        let dest = self.mod_dir(id, &resolved.commit);
        let parent = self.mod_root(id);
        fs::create_dir_all(&parent).map_err(io_error(&parent))?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let staging = parent.join(format!(
            ".staging-{}-{}-{nanos}",
            &resolved.commit[..12],
            std::process::id()
        ));
        fs::create_dir(&staging).map_err(io_error(&staging))?;
        let written = (|| {
            let dir = self.repo_dir(&resolved.url);
            let lock = self.repo_lock(&dir);
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            let mirror = self
                .git
                .mirror(&dir)
                .map_err(|e| StoreError::Io(e.message))?;
            let treeish = match &resolved.subdir {
                Some(s) => format!("{}:{s}", resolved.commit),
                None => resolved.commit.clone(),
            };
            let limits = self.limits;
            mirror
                .archive(&treeish, |r| extract(r, &staging, limits))
                .map_err(|e| StoreError::Io(e.message))??;
            make_read_only(&staging).map_err(io_error(&staging))?;
            replace(&staging, &dest, &parent, &resolved.commit)
        })();
        let _ = remove_tree(&staging);
        written.map(|()| dest)
    }

    /// Delete every pinned folder of the mod `id` (they are read-only).
    pub fn remove_mod(&self, id: &str) -> io::Result<()> {
        if !manifest::is_valid_id(id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a mod id"));
        }
        remove_tree(&self.mod_root(id))
    }

    /// Delete the pinned folders of the mod `id` other than those of the
    /// commits in `keep` (an update keeps the current pin and the previous
    /// one), and any staging folder an export left. Returns how many it
    /// deleted. Run it only while no export of `id` is under way.
    pub fn prune_mod(&self, id: &str, keep: &[&str]) -> io::Result<usize> {
        if !manifest::is_valid_id(id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a mod id"));
        }
        let keep: Vec<PathBuf> = keep.iter().map(|c| self.mod_dir(id, c)).collect();
        let entries = match fs::read_dir(self.mod_root(id)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut deleted = 0;
        for entry in entries {
            let path = entry?.path();
            if !keep.contains(&path) {
                remove_tree(&path)?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    /// When `commit` was made (RFC 3339) and its subject, from the clone of
    /// `url`, without fetching.
    pub fn describe(&self, url: &str, commit: &str) -> Result<(String, String), StoreError> {
        if !is_full_commit(commit) {
            return Err(StoreError::Invalid("not a full commit id".into()));
        }
        let dir = self.repo_dir(url.trim());
        let lock = self.repo_lock(&dir);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mirror = self
            .git
            .mirror(&dir)
            .map_err(|e| StoreError::Io(e.message))?;
        let info = mirror
            .commit_info(commit)
            .map_err(|e| StoreError::Io(e.message))?;
        Ok((
            crate::rfc3339(UNIX_EPOCH + Duration::from_secs(info.committed.max(0).unsigned_abs())),
            info.subject,
        ))
    }

    /// The commits from `from` to `to` in the clone of `url` (in `subdir`
    /// when given), when `to` contains `from`; `None` when it doesn't (a
    /// step back, or history rewritten).
    pub fn commits_between(
        &self,
        url: &str,
        from: &str,
        to: &str,
        subdir: Option<&str>,
    ) -> Result<Option<u32>, StoreError> {
        if !is_full_commit(from) || !is_full_commit(to) {
            return Err(StoreError::Invalid("not a full commit id".into()));
        }
        let subdir = subdir.map(check_subdir).transpose()?.flatten();
        let dir = self.repo_dir(url.trim());
        let lock = self.repo_lock(&dir);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mirror = self
            .git
            .mirror(&dir)
            .map_err(|e| StoreError::Io(e.message))?;
        let io = |e: coqo_git::GitError| StoreError::Io(e.message);
        if !mirror.is_ancestor(from, to).map_err(io)? {
            return Ok(None);
        }
        mirror
            .count_commits(from, to, subdir.as_deref())
            .map(Some)
            .map_err(io)
    }

    /// Bring the folders of mod `id` from before #1024, named by a commit's
    /// first 12 hex digits, to the full commit names. The folder of `pin`
    /// is exported again from the clone, without fetching (the old one is
    /// never reused), then every old folder is deleted; a roll back exports
    /// its commit again. Whether anything was done. On an error the old
    /// folders stay, for the next start to try again.
    pub fn upgrade_layout(&self, id: &str, pin: &GitPin) -> Result<bool, StoreError> {
        if !manifest::is_valid_id(id) {
            return Err(StoreError::Invalid(format!("can't store `{id}`")));
        }
        let entries = match fs::read_dir(self.mod_root(id)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io_error(&self.mod_root(id))(e)),
        };
        let mut old = Vec::new();
        for entry in entries {
            let entry = entry.map_err(io_error(&self.mod_root(id)))?;
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|n| n.len() == 12 && is_commitish(n))
            {
                old.push(entry.path());
            }
        }
        if old.is_empty() {
            return Ok(false);
        }
        if !self.mod_dir(id, &pin.commit).is_dir() {
            let spec = GitSpec {
                url: pin.url.clone(),
                reference: Some(pin.track.clone()),
                subdir: pin.subdir.clone(),
            };
            let resolved = self.read_local(&spec, &pin.commit)?.ok_or_else(|| {
                StoreError::Invalid(format!(
                    "The copy of {} Coqo keeps has no commit {}; remove the mod and install it again",
                    display_name(&pin.url),
                    &pin.commit[..pin.commit.len().min(7)]
                ))
            })?;
            self.export(id, &resolved)?;
        }
        for dir in old {
            remove_tree(&dir).map_err(io_error(&dir))?;
        }
        Ok(true)
    }

    /// Delete the bare clone of `url`.
    pub fn remove_repo(&self, url: &str) -> io::Result<()> {
        let dir = self.repo_dir(url);
        let lock = self.repo_lock(&dir);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        remove_tree(&dir)
    }
}

/// Refuse `commit` unless a branch or tag of the repository at `url`
/// contains it: those the clone has, else every one, fetched (#1024).
fn require_on_a_branch_or_tag(
    mirror: &Mirror,
    url: &str,
    name: &str,
    commit: &str,
) -> Result<(), StoreError> {
    let io = |e: coqo_git::GitError| StoreError::Io(e.message);
    if mirror.ref_containing(commit).map_err(io)?.is_some() {
        return Ok(());
    }
    let all = [
        "+refs/heads/*:refs/heads/*".to_owned(),
        "+refs/tags/*:refs/tags/*".to_owned(),
    ];
    mirror
        .fetch(url, &all, name)
        .map_err(|e| StoreError::Fetch(e.message))?;
    if mirror.ref_containing(commit).map_err(io)?.is_some() {
        return Ok(());
    }
    Err(StoreError::Invalid(format!(
        "{name} has no branch or tag that contains commit {}. A host serves a fork's commits by their id too, so Coqo installs only commits that are the repository's own",
        &commit[..7]
    )))
}

/// `commit`, which is in the clone, with its date, subject and manifest.
fn read_resolved(
    mirror: &Mirror,
    url: &str,
    track: String,
    subdir: Option<String>,
    commit: String,
    limits: Limits,
) -> Result<Resolved, StoreError> {
    let info = mirror
        .commit_info(&commit)
        .map_err(|e| StoreError::Io(e.message))?;
    let checked = read_at(mirror, &commit, subdir.as_deref(), limits)?;
    Ok(Resolved {
        url: url.to_owned(),
        track,
        subdir,
        committed_at: crate::rfc3339(
            UNIX_EPOCH + Duration::from_secs(info.committed.max(0).unsigned_abs()),
        ),
        subject: info.subject,
        commit,
        checked,
    })
}

/// Put the finished export `staging` at `dest`, replacing whatever is
/// there (a folder, a file or a link, which is never followed). Both are
/// in `parent`.
fn replace(staging: &Path, dest: &Path, parent: &Path, commit: &str) -> Result<(), StoreError> {
    if fs::symlink_metadata(dest).is_ok() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let aside = parent.join(format!(
            ".replaced-{}-{}-{nanos}",
            &commit[..12],
            std::process::id()
        ));
        fs::rename(dest, &aside).map_err(io_error(dest))?;
        // Left behind, `prune_mod` takes it later.
        let _ = remove_tree(&aside);
    }
    fs::rename(staging, dest).map_err(io_error(dest))
}

/// The repository as messages name it: `github.com/acme/m`, else the URL
/// without any userinfo.
pub fn display_name(url: &str) -> String {
    RemoteKey::parse(url).map_or_else(|| redact(url.trim()), |k| k.to_string())
}

/// Whether `url` carries a secret: any userinfo in an `http(s)` URL (a
/// token as the user name, say), or a password in any other.
fn has_credentials(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((userinfo, _)) = authority.rsplit_once('@') else {
        return false;
    };
    matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") || userinfo.contains(':')
}

/// A folder name made from a host or path part: not empty, not `.` or
/// `..`, not hidden, only `[a-z0-9._~-]`.
fn is_plain_name(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part.len() <= 100
        && part
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._~-".contains(&b))
}

fn is_full_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Could name a commit: 7 to 40 lowercase hex digits.
fn is_commitish(s: &str) -> bool {
    (7..=40).contains(&s.len()) && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A branch, tag or commit as given: git's ref-name rules, a little
/// stricter.
fn check_ref(r: &str) -> Result<String, StoreError> {
    let bad = r.is_empty()
        || r.len() > 255
        || r.starts_with(['-', '/', '.'])
        || r.ends_with(['/', '.'])
        || r.ends_with(".lock")
        || r.contains("..")
        || r.contains("//")
        || r.contains("@{")
        || r.contains("/.")
        || !r
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/+-".contains(&b));
    if bad {
        return Err(StoreError::Invalid(format!(
            "`{r}` is not a branch, tag or commit name"
        )));
    }
    Ok(r.to_owned())
}

/// The mod's folder: relative, plain parts only; `None` for the root.
pub fn check_subdir(s: &str) -> Result<Option<String>, StoreError> {
    let t = s.trim().trim_matches('/');
    if t.is_empty() {
        return Ok(None);
    }
    let ok = t.split('/').all(|p| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p != ".git"
            && !p.starts_with('-')
            && !p.chars().any(|c| c.is_control() || c == '\\' || c == ':')
    });
    if !ok || t.len() > 255 {
        return Err(StoreError::Invalid(format!(
            "`{s}` is not a folder of the repository"
        )));
    }
    Ok(Some(t.to_owned()))
}

/// The manifest at `commit` (in `subdir`), checked, plus what would stop
/// the export, as errors.
fn read_at(
    mirror: &Mirror,
    commit: &str,
    subdir: Option<&str>,
    limits: Limits,
) -> Result<Checked, StoreError> {
    let short = &commit[..7];
    let io = |e: coqo_git::GitError| StoreError::Io(e.message);
    if let Some(s) = subdir
        && !mirror.is_tree(commit, s).map_err(io)?
    {
        return Ok(Checked::failed(Problem::error(
            "",
            format!("There is no folder `{s}` at commit {short}"),
        )));
    }
    let entries = mirror.tree(commit, subdir.unwrap_or("")).map_err(io)?;
    let place = subdir.map_or_else(|| "the repository's root".to_owned(), |s| format!("`{s}`"));
    let mut checked = match entries.iter().find(|e| e.path == manifest::FILE_NAME) {
        None => Checked::failed(Problem::error(
            "",
            format!(
                "There is no {} in {place} at commit {short}",
                manifest::FILE_NAME
            ),
        )),
        Some(e) if !e.is_file() => Checked::failed(Problem::error(
            "",
            format!("{} is not a regular file", manifest::FILE_NAME),
        )),
        Some(e) if e.size.unwrap_or(u64::MAX) > manifest::MAX_BYTES => {
            Checked::failed(Problem::error(
                "",
                format!(
                    "{} is larger than {} KiB",
                    manifest::FILE_NAME,
                    manifest::MAX_BYTES / 1024
                ),
            ))
        }
        Some(e) => match String::from_utf8(mirror.blob(&e.oid).map_err(io)?) {
            Ok(text) => manifest::parse(&text),
            Err(_) => Checked::failed(Problem::error(
                "",
                format!("{} is not UTF-8", manifest::FILE_NAME),
            )),
        },
    };
    // What the extractor would refuse, said before anyone agrees to it.
    let mut problems = Vec::new();
    let links: Vec<&str> = entries
        .iter()
        .filter(|e| e.mode == "120000")
        .map(|e| e.path.as_str())
        .collect();
    if let Some(first) = links.first() {
        problems.push(Problem::error(
            "",
            match links.len() {
                1 => format!("`{first}` is a symlink; mods can't contain symlinks"),
                n => format!(
                    "`{first}` and {} more are symlinks; mods can't contain symlinks",
                    n - 1
                ),
            },
        ));
    }
    if let Some(module) = entries.iter().find(|e| e.mode == "160000") {
        problems.push(Problem::warning(
            "",
            format!(
                "`{}` is a submodule; submodules are not installed",
                module.path
            ),
        ));
    }
    let files = entries.iter().filter(|e| e.is_file()).count();
    if files > limits.max_files {
        problems.push(Problem::error(
            "",
            format!("It has {files} files; a mod may have {}", limits.max_files),
        ));
    }
    let bytes: u64 = entries.iter().filter_map(|e| e.size).sum();
    if bytes > limits.max_bytes {
        problems.push(Problem::error(
            "",
            format!(
                "Its files take {} MiB; a mod may take {} MiB",
                bytes.div_ceil(1024 * 1024),
                limits.max_bytes / (1024 * 1024)
            ),
        ));
    }
    if problems.iter().any(Problem::is_error) {
        checked.manifest = None;
    }
    checked.problems.extend(problems);
    Ok(checked)
}

fn io_error(path: &Path) -> impl Fn(io::Error) -> StoreError + '_ {
    move |e| StoreError::Io(format!("{}: {e}", path.display()))
}

/// The relative, plain path of an archive entry: no root, no drive, no
/// `..`; `.` parts are dropped.
fn plain_path(path: &Path) -> Result<PathBuf, StoreError> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            _ => {
                return Err(StoreError::Unsafe(format!(
                    "`{}` points outside the mod's folder",
                    path.display()
                )));
            }
        }
    }
    Ok(out)
}

/// Unpack the tar stream `archive` into the empty folder `into` (ADR 0033's
/// extractor rules): folders and regular files only, with plain relative
/// paths, nothing written twice, within `limits`. Files are `0755` when
/// executable in the archive and `0644` otherwise; nothing else of the
/// archive's modes is kept. Symlinks, hard links, devices, FIFOs and
/// anything else are refused, and so is the whole export.
pub fn extract(
    archive: &mut dyn Read,
    into: &Path,
    limits: Limits,
) -> Result<Extracted, StoreError> {
    let bad = |e: io::Error| StoreError::Unsafe(format!("The archive can't be read: {e}"));
    let mut tar = tar::Archive::new(archive);
    let mut done = Extracted::default();
    let mut folders = 0usize;
    for entry in tar.entries().map_err(bad)? {
        let mut entry = entry.map_err(bad)?;
        let kind = entry.header().entry_type();
        if matches!(
            kind,
            tar::EntryType::XGlobalHeader | tar::EntryType::XHeader
        ) {
            continue;
        }
        let raw = entry.path().map_err(bad)?.into_owned();
        let path = plain_path(&raw)?;
        if path.as_os_str().is_empty() {
            continue;
        }
        let dest = into.join(&path);
        if kind.is_dir() {
            folders += 1;
            if folders > limits.max_files {
                return Err(StoreError::Unsafe(format!(
                    "It has more than {} folders",
                    limits.max_files
                )));
            }
            fs::create_dir_all(&dest).map_err(io_error(&dest))?;
            continue;
        }
        if !kind.is_file() {
            let what = match kind {
                tar::EntryType::Symlink => "a symlink",
                tar::EntryType::Link => "a hard link",
                tar::EntryType::Char | tar::EntryType::Block => "a device",
                tar::EntryType::Fifo => "a pipe",
                _ => "not a regular file",
            };
            return Err(StoreError::Unsafe(format!(
                "`{}` is {what}; mods can only contain files and folders",
                path.display()
            )));
        }
        done.files += 1;
        if done.files > limits.max_files {
            return Err(StoreError::Unsafe(format!(
                "It has more than {} files",
                limits.max_files
            )));
        }
        let too_big = || {
            StoreError::Unsafe(format!(
                "It takes more than {} MiB",
                limits.max_bytes / (1024 * 1024)
            ))
        };
        let size = entry.header().size().map_err(bad)?;
        if done.bytes.saturating_add(size) > limits.max_bytes {
            return Err(too_big());
        }
        let executable = entry.header().mode().map_err(bad)? & 0o111 != 0;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        let mut out = create_new(&dest, executable).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                StoreError::Unsafe(format!("`{}` is in the archive twice", path.display()))
            } else {
                io_error(&dest)(e)
            }
        })?;
        let room = limits.max_bytes - done.bytes;
        let mut buf = vec![0; 64 * 1024];
        let mut source = (&mut entry).take(room + 1);
        loop {
            let n = source.read(&mut buf).map_err(bad)?;
            if n == 0 {
                break;
            }
            done.bytes += n as u64;
            if done.bytes > limits.max_bytes {
                return Err(too_big());
            }
            out.write_all(&buf[..n]).map_err(io_error(&dest))?;
        }
        out.sync_all().map_err(io_error(&dest))?;
    }
    Ok(done)
}

#[cfg(unix)]
fn create_new(path: &Path, executable: bool) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(if executable { 0o755 } else { 0o644 })
        .open(path)
}

#[cfg(not(unix))]
fn create_new(path: &Path, _executable: bool) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Make `dir` and everything in it read-only: files `0444` (`0555` when
/// executable), folders `0555`.
pub fn make_read_only(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            make_read_only(&entry.path())?;
        } else if meta.is_file() {
            set_read_only(&entry.path(), &meta)?;
        }
    }
    set_read_only(dir, &fs::symlink_metadata(dir)?)
}

#[cfg(unix)]
fn set_read_only(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = meta.permissions().mode();
    let ro = if meta.is_dir() || mode & 0o111 != 0 {
        0o555
    } else {
        0o444
    };
    fs::set_permissions(path, fs::Permissions::from_mode(ro))
}

#[cfg(not(unix))]
fn set_read_only(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
    let mut p = meta.permissions();
    p.set_readonly(true);
    fs::set_permissions(path, p)
}

/// Delete `path` and everything in it, read-only folders too. Symlinks are
/// removed, never followed. A missing `path` is fine.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.is_dir() {
        make_writable(path)?;
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Give the owner write access to every folder under `dir`, so its
/// entries can be deleted.
fn make_writable(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::symlink_metadata(dir)?.permissions().mode();
        fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700))?;
    }
    #[cfg(not(unix))]
    {
        let mut p = fs::symlink_metadata(dir)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        fs::set_permissions(dir, p)?;
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            make_writable(&entry.path())?;
        } else if cfg!(not(unix)) && meta.permissions().readonly() {
            let mut p = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            fs::set_permissions(entry.path(), p)?;
        }
    }
    Ok(())
}

mod upstream;
pub use upstream::{TrackKind, Upstream};

#[cfg(test)]
mod tests;
