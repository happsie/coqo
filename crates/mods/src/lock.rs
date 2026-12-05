// SPDX-License-Identifier: Apache-2.0

//! The lock, `<data>/mods/installed.toml` (ADR 0055, "Where mods live").
//!
//! The one record of what is installed, from where, at which commit, and
//! what the user agreed to. It is not a settings file: only coqod writes
//! it, always whole and atomically ([`Lock::save`]: a temporary file, then
//! a rename). Keys this version doesn't know, at any level, are kept on
//! write, so a newer Coqo's additions survive an older one.
//!
//! A lock that doesn't parse is an error ([`Lock::load`]): coqod starts no
//! mod until it does, and reports the problem.
//!
//! ```toml
//! # Written by Coqo. Don't edit by hand.
//! version = 1
//!
//! [[mod]]
//! id = "acme.deploys"
//! enabled = true
//!
//! [mod.source]                         # exactly one of `git` or `local`
//! git = "https://github.com/acme/coqo-deploys.git"
//! track = "main"
//! subdir = "mod"
//! commit = "<40 hex>"
//! committed_at = "2026-11-30T10:12:00Z"
//! repository_id = 123456789
//!
//! [mod.previous]
//! commit = "<40 hex>"
//! consent_sha256 = "<hex>"
//! committed_at = "2026-11-28T09:00:00Z"   # optional (#933)
//! track = "main"                          # optional (#933)
//!
//! [mod.grant]
//! consent_sha256 = "<hex>"
//! coqo = ["workspace.read", "git.read"]
//! granted_at = "2026-12-05T09:00:00Z"
//!
//! [[kept]]                               # data a removed mod left (#1018)
//! id = "acme.jira"
//! secret_settings = ["token"]
//! own_secrets = ["session"]
//! [kept.source]                          # exactly one of `remote` or `local`
//! remote = "github.com/acme/coqo-jira"   # the RemoteKey; the URL without one
//! repository_id = 123456789
//! ```
//!
//! A mod's data (its settings, both keychain namespaces, `mod-data`) is
//! keyed by its id, so data kept on Remove records where it came from
//! ([`Kept`]): only the same source gets it back ([`KeptSource::same`]).

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use coqo_githost::remote::RemoteKey;
use toml::{Table, Value};

use crate::manifest;

/// The lock's folder under the daemon's data directory.
pub const DIR: &str = "mods";
/// The lock's file name in [`DIR`].
pub const FILE_NAME: &str = "installed.toml";
/// The lock format this Coqo writes and reads.
pub const VERSION: i64 = 1;

const HEADER: &str = "# Written by Coqo. Don't edit by hand.\n";

/// Why the lock can't be used.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// It couldn't be read.
    #[error("Can't read {path}: {source}", path = path.display())]
    Read {
        /// The lock's path.
        path: PathBuf,
        /// Why.
        source: io::Error,
    },
    /// It doesn't parse, or breaks a rule; the message names the place.
    #[error("{FILE_NAME} is not valid: {0}")]
    Invalid(String),
}

/// At most this many of a mod's own keychain names are recorded
/// ([`LockedMod::own_secrets`]); `mod/secretSet` of another one is refused.
pub const MAX_OWN_SECRETS: usize = 256;

/// The installed mods.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lock {
    /// Every installed mod, in install order. Ids are unique.
    pub mods: Vec<LockedMod>,
    /// Data removed mods left, at most one record per id (#1018).
    pub kept: Vec<Kept>,
    extra: Table,
}

/// The data a mod removed with `keepData` left, and where it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    /// The removed mod's id, which its data is keyed by.
    pub id: String,
    /// The source it was installed from.
    pub source: KeptSource,
    /// The keys of its secret settings that may be in the keychain
    /// (`mod-setting.<id>:<key>`).
    pub secret_settings: Vec<String>,
    /// The names of its own keychain entries (`mod.<id>:<name>`).
    pub own_secrets: Vec<String>,
    extra: Table,
    source_extra: Table,
}

impl Kept {
    /// A record of what mod `id` from `source` left.
    pub fn new(
        id: impl Into<String>,
        source: KeptSource,
        secret_settings: Vec<String>,
        own_secrets: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            source,
            secret_settings,
            own_secrets,
            extra: Table::new(),
            source_extra: Table::new(),
        }
    }
}

/// Which source a mod's data belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptSource {
    /// A git repository: its [`RemoteKey`] (the URL, trimmed, when it has
    /// none: `file://` and local paths), and its github.com id when known.
    Git {
        /// The repository, `github.com/acme/coqo-jira`.
        remote: String,
        /// Its numeric id on github.com.
        repository_id: Option<u64>,
    },
    /// A local folder, canonical.
    Local(PathBuf),
}

impl KeptSource {
    /// The identity of `source`. A git source's repository id is the one
    /// the lock recorded at install.
    pub fn of(source: &LockSource) -> Self {
        match source {
            LockSource::Git(pin) => Self::git(&pin.url, pin.repository_id),
            LockSource::Local(path) => Self::Local(path.clone()),
        }
    }

    /// The identity of the git repository at `url`, with its github.com id
    /// when known.
    pub fn git(url: &str, repository_id: Option<u64>) -> Self {
        let remote = RemoteKey::parse(url).map_or_else(
            || url.trim().trim_end_matches('/').to_owned(),
            |k| k.to_string(),
        );
        Self::Git {
            remote,
            repository_id,
        }
    }

    /// Whether `self` and `other` are the same source: the same canonical
    /// folder, or the same repository. Two repository ids are compared
    /// when both are known (a repository renamed and its name taken by
    /// another is a different one); without both, the repository's
    /// [`RemoteKey`] decides, as an update's repository check does when
    /// GitHub doesn't answer.
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => a == b,
            (
                Self::Git {
                    remote: a,
                    repository_id: ia,
                },
                Self::Git {
                    remote: b,
                    repository_id: ib,
                },
            ) => a == b && !matches!((ia, ib), (Some(x), Some(y)) if x != y),
            _ => false,
        }
    }

    /// How it is shown: the repository or the folder.
    pub fn describe(&self) -> String {
        match self {
            Self::Git { remote, .. } => remote.clone(),
            Self::Local(path) => path.to_string_lossy().into_owned(),
        }
    }
}

/// One installed mod.
#[derive(Clone, Debug, PartialEq)]
pub struct LockedMod {
    /// Its manifest's id.
    pub id: String,
    /// Whether the user turned it on.
    pub enabled: bool,
    /// Where it comes from.
    pub source: LockSource,
    /// The pin before the last update, for roll back (git only).
    pub previous: Option<Previous>,
    /// What the user agreed to, when they did.
    pub grant: Option<Grant>,
    /// The keys of the secret settings ever set for it, so removing it can
    /// delete their keychain entries even when its manifest no longer
    /// declares them (ADR 0055, "Mod settings"). Names only, never values.
    pub secret_settings: Vec<String>,
    /// The names of the mod's own keychain entries (`mod.<id>:<name>`,
    /// its `mod/secretSet` calls), so removing it can delete them (#1018).
    /// Names only, never values; at most [`MAX_OWN_SECRETS`].
    pub own_secrets: Vec<String>,
    extra: Table,
    source_extra: Table,
}

impl LockedMod {
    /// A mod from `source`, off, without a grant.
    pub fn new(id: impl Into<String>, source: LockSource) -> Self {
        Self {
            id: id.into(),
            enabled: false,
            source,
            previous: None,
            grant: None,
            secret_settings: Vec::new(),
            own_secrets: Vec::new(),
            extra: Table::new(),
            source_extra: Table::new(),
        }
    }
}

/// Where an installed mod comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockSource {
    /// A git repository, pinned to a commit.
    Git(GitPin),
    /// A local folder, run in place and unpinned (development).
    Local(PathBuf),
}

/// A git source and its pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitPin {
    /// The repository's URL.
    pub url: String,
    /// The branch or tag it follows; the default branch when none was given.
    pub track: String,
    /// The mod's folder in the repository, when not its root.
    pub subdir: Option<String>,
    /// The pinned commit, 40 hex digits.
    pub commit: String,
    /// When that commit was made (RFC 3339).
    pub committed_at: String,
    /// The repository's numeric id on github.com, when the API answered.
    pub repository_id: Option<u64>,
}

/// The pin before the last update.
#[derive(Clone, Debug, PartialEq)]
pub struct Previous {
    /// Its commit.
    pub commit: String,
    /// Its manifest's consent hash.
    pub consent_sha256: String,
    /// When its commit was made (RFC 3339); written since #933.
    pub committed_at: Option<String>,
    /// The branch or tag the mod tracked at that pin (an update to a newer
    /// tag changes it); written since #933.
    pub track: Option<String>,
    extra: Table,
}

impl Previous {
    /// A previous pin.
    pub fn new(commit: impl Into<String>, consent_sha256: impl Into<String>) -> Self {
        Self {
            commit: commit.into(),
            consent_sha256: consent_sha256.into(),
            committed_at: None,
            track: None,
            extra: Table::new(),
        }
    }

    /// The pin `pin` was, with its manifest's consent hash, to keep for roll
    /// back.
    pub fn of(pin: &GitPin, consent_sha256: impl Into<String>) -> Self {
        Self {
            committed_at: Some(pin.committed_at.clone()),
            track: Some(pin.track.clone()),
            ..Self::new(pin.commit.clone(), consent_sha256)
        }
    }
}

/// What the user agreed to.
#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    /// The consent hash the user saw ([`consent_sha256`](crate::consent_sha256)).
    pub consent_sha256: String,
    /// The `coqo` permissions granted, as ids.
    pub coqo: Vec<String>,
    /// When (RFC 3339).
    pub granted_at: String,
    extra: Table,
}

impl Grant {
    /// A grant.
    pub fn new(
        consent_sha256: impl Into<String>,
        coqo: Vec<String>,
        granted_at: impl Into<String>,
    ) -> Self {
        Self {
            consent_sha256: consent_sha256.into(),
            coqo,
            granted_at: granted_at.into(),
            extra: Table::new(),
        }
    }
}

impl Lock {
    /// The lock's path under the daemon's data directory `data`.
    pub fn path_in(data: &Path) -> PathBuf {
        data.join(DIR).join(FILE_NAME)
    }

    /// Read the lock at `path`. No file is an empty lock.
    pub fn load(path: &Path) -> Result<Self, LockError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(LockError::Read {
                path: path.to_owned(),
                source,
            }),
        }
    }

    /// Parse a lock's text.
    pub fn parse(text: &str) -> Result<Self, LockError> {
        let mut root: Table = text
            .parse()
            .map_err(|e: toml::de::Error| LockError::Invalid(e.message().trim_end().to_owned()))?;
        match root.remove("version") {
            Some(Value::Integer(VERSION)) => {}
            Some(Value::Integer(n)) if n > VERSION => {
                return Err(invalid(
                    "version",
                    format!("{n} was written by a newer Coqo; this one reads {VERSION}"),
                ));
            }
            Some(other) => {
                return Err(invalid(
                    "version",
                    format!("must be {VERSION}, not {other}"),
                ));
            }
            None => return Err(invalid("version", "is missing")),
        }
        let mods = match root.remove("mod") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .into_iter()
                .enumerate()
                .map(|(i, item)| match item {
                    Value::Table(t) => parse_mod(&format!("mod[{i}]"), t),
                    _ => Err(invalid(&format!("mod[{i}]"), "must be a table")),
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(invalid("mod", "must be an array of tables ([[mod]])")),
        };
        for (i, m) in mods.iter().enumerate() {
            if mods[..i].iter().any(|other| other.id == m.id) {
                return Err(invalid(
                    &format!("mod[{i}].id"),
                    format!("`{}` is listed twice", m.id),
                ));
            }
        }
        let kept = match root.remove("kept") {
            None => Vec::new(),
            Some(Value::Array(items)) => items
                .into_iter()
                .enumerate()
                .map(|(i, item)| match item {
                    Value::Table(t) => parse_kept(&format!("kept[{i}]"), t),
                    _ => Err(invalid(&format!("kept[{i}]"), "must be a table")),
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => return Err(invalid("kept", "must be an array of tables ([[kept]])")),
        };
        for (i, k) in kept.iter().enumerate() {
            if kept[..i].iter().any(|other| other.id == k.id) {
                return Err(invalid(
                    &format!("kept[{i}].id"),
                    format!("`{}` is listed twice", k.id),
                ));
            }
        }
        Ok(Self {
            mods,
            kept,
            extra: root,
        })
    }

    /// The lock as TOML, with the "don't edit" header.
    pub fn to_toml(&self) -> String {
        let mut root = self.extra.clone();
        root.insert("version".into(), Value::Integer(VERSION));
        if !self.mods.is_empty() {
            root.insert(
                "mod".into(),
                Value::Array(
                    self.mods
                        .iter()
                        .map(|m| Value::Table(mod_table(m)))
                        .collect(),
                ),
            );
        }
        if !self.kept.is_empty() {
            root.insert(
                "kept".into(),
                Value::Array(
                    self.kept
                        .iter()
                        .map(|k| Value::Table(kept_table(k)))
                        .collect(),
                ),
            );
        }
        let body = toml::to_string(&root).expect("a TOML table always serialises");
        format!("{HEADER}{body}")
    }

    /// Write the lock to `path` atomically: a temporary file beside it,
    /// synced, then renamed over it. Creates the folder.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the lock has no folder"))?;
        fs::create_dir_all(dir)?;
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the lock has no name"))?;
        let mut tmp_name = std::ffi::OsString::from(".");
        tmp_name.push(name);
        tmp_name.push(".tmp");
        let tmp = dir.join(tmp_name);
        let written = (|| {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(self.to_toml().as_bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        written?;
        // The rename itself is durable once the folder is synced.
        if let Ok(d) = fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }

    /// The mod with this id.
    pub fn get(&self, id: &str) -> Option<&LockedMod> {
        self.mods.iter().find(|m| m.id == id)
    }

    /// The mod with this id, to change.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut LockedMod> {
        self.mods.iter_mut().find(|m| m.id == id)
    }

    /// Remove the mod with this id; it, if there was one.
    pub fn remove(&mut self, id: &str) -> Option<LockedMod> {
        let i = self.mods.iter().position(|m| m.id == id)?;
        Some(self.mods.remove(i))
    }

    /// The record of the data mod `id` left when it was removed.
    pub fn kept(&self, id: &str) -> Option<&Kept> {
        self.kept.iter().find(|k| k.id == id)
    }

    /// Record what a removed mod left, replacing an older record of its id.
    pub fn keep(&mut self, kept: Kept) {
        self.kept.retain(|k| k.id != kept.id);
        self.kept.push(kept);
    }

    /// Drop the record of what mod `id` left: it was taken back or deleted.
    pub fn unkeep(&mut self, id: &str) {
        self.kept.retain(|k| k.id != id);
    }
}

fn invalid(field: &str, message: impl std::fmt::Display) -> LockError {
    LockError::Invalid(format!("{field} {message}"))
}

fn take_string(t: &mut Table, key: &str, path: &str) -> Result<Option<String>, LockError> {
    match t.remove(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        // Hand-written timestamps may be bare TOML datetimes.
        Some(Value::Datetime(d)) => Ok(Some(d.to_string())),
        Some(_) => Err(invalid(&format!("{path}.{key}"), "must be a string")),
    }
}

fn required_string(t: &mut Table, key: &str, path: &str) -> Result<String, LockError> {
    take_string(t, key, path)?.ok_or_else(|| invalid(&format!("{path}.{key}"), "is missing"))
}

fn take_table(t: &mut Table, key: &str, path: &str) -> Result<Option<Table>, LockError> {
    match t.remove(key) {
        None => Ok(None),
        Some(Value::Table(table)) => Ok(Some(table)),
        Some(_) => Err(invalid(&format!("{path}.{key}"), "must be a table")),
    }
}

fn commit(t: &mut Table, path: &str) -> Result<String, LockError> {
    let commit = required_string(t, "commit", path)?;
    if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(&format!("{path}.commit"), "must be 40 hex digits"));
    }
    Ok(commit)
}

fn parse_mod(path: &str, mut t: Table) -> Result<LockedMod, LockError> {
    let id = required_string(&mut t, "id", path)?;
    if !manifest::is_valid_id(&id) {
        return Err(invalid(
            &format!("{path}.id"),
            format!("`{id}` is not a valid mod id"),
        ));
    }
    let enabled = match t.remove("enabled") {
        None => false,
        Some(Value::Boolean(b)) => b,
        Some(_) => return Err(invalid(&format!("{path}.enabled"), "must be true or false")),
    };
    let source_path = format!("{path}.source");
    let mut s =
        take_table(&mut t, "source", path)?.ok_or_else(|| invalid(&source_path, "is missing"))?;
    let git = take_string(&mut s, "git", &source_path)?;
    let local = take_string(&mut s, "local", &source_path)?;
    let source = match (git, local) {
        (Some(url), None) => LockSource::Git(GitPin {
            url,
            track: required_string(&mut s, "track", &source_path)?,
            subdir: take_string(&mut s, "subdir", &source_path)?,
            commit: commit(&mut s, &source_path)?,
            committed_at: required_string(&mut s, "committed_at", &source_path)?,
            repository_id: match s.remove("repository_id") {
                None => None,
                Some(Value::Integer(n)) if n >= 0 => Some(n.unsigned_abs()),
                Some(_) => {
                    return Err(invalid(
                        &format!("{source_path}.repository_id"),
                        "must be a positive integer",
                    ));
                }
            },
        }),
        (None, Some(local)) => {
            let local = PathBuf::from(local);
            if !local.is_absolute() {
                return Err(invalid(
                    &format!("{source_path}.local"),
                    "must be an absolute path",
                ));
            }
            LockSource::Local(local)
        }
        _ => {
            return Err(invalid(
                &source_path,
                "needs exactly one of `git` or `local`",
            ));
        }
    };
    let previous = match take_table(&mut t, "previous", path)? {
        None => None,
        Some(mut p) => {
            let pp = format!("{path}.previous");
            Some(Previous {
                commit: commit(&mut p, &pp)?,
                consent_sha256: required_string(&mut p, "consent_sha256", &pp)?,
                committed_at: take_string(&mut p, "committed_at", &pp)?,
                track: take_string(&mut p, "track", &pp)?,
                extra: p,
            })
        }
    };
    let grant = match take_table(&mut t, "grant", path)? {
        None => None,
        Some(mut g) => {
            let gp = format!("{path}.grant");
            let consent_sha256 = required_string(&mut g, "consent_sha256", &gp)?;
            let coqo = match g.remove("coqo") {
                None => Vec::new(),
                Some(Value::Array(items)) => items
                    .into_iter()
                    .map(|item| match item {
                        Value::String(s) => Ok(s),
                        _ => Err(invalid(&format!("{gp}.coqo"), "must be a list of strings")),
                    })
                    .collect::<Result<_, _>>()?,
                Some(_) => return Err(invalid(&format!("{gp}.coqo"), "must be a list of strings")),
            };
            Some(Grant {
                consent_sha256,
                coqo,
                granted_at: required_string(&mut g, "granted_at", &gp)?,
                extra: g,
            })
        }
    };
    let secret_settings = names(&mut t, "secret_settings", path)?;
    let own_secrets = names(&mut t, "own_secrets", path)?;
    Ok(LockedMod {
        id,
        enabled,
        source,
        previous,
        grant,
        secret_settings,
        own_secrets,
        extra: t,
        source_extra: s,
    })
}

/// A list of names (`secret_settings`, `own_secrets`); none is empty.
fn names(t: &mut Table, key: &str, path: &str) -> Result<Vec<String>, LockError> {
    let wrong = || invalid(&format!("{path}.{key}"), "must be a list of strings");
    match t.remove(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .into_iter()
            .map(|item| match item {
                Value::String(s) => Ok(s),
                _ => Err(wrong()),
            })
            .collect(),
        Some(_) => Err(wrong()),
    }
}

fn insert_names(t: &mut Table, key: &str, names: &[String]) {
    if !names.is_empty() {
        t.insert(
            key.into(),
            Value::Array(names.iter().cloned().map(Value::from).collect()),
        );
    }
}

fn parse_kept(path: &str, mut t: Table) -> Result<Kept, LockError> {
    let id = required_string(&mut t, "id", path)?;
    if !manifest::is_valid_id(&id) {
        return Err(invalid(
            &format!("{path}.id"),
            format!("`{id}` is not a valid mod id"),
        ));
    }
    let source_path = format!("{path}.source");
    let mut s =
        take_table(&mut t, "source", path)?.ok_or_else(|| invalid(&source_path, "is missing"))?;
    let remote = take_string(&mut s, "remote", &source_path)?;
    let local = take_string(&mut s, "local", &source_path)?;
    let source = match (remote, local) {
        (Some(remote), None) => KeptSource::Git {
            remote,
            repository_id: match s.remove("repository_id") {
                None => None,
                Some(Value::Integer(n)) if n >= 0 => Some(n.unsigned_abs()),
                Some(_) => {
                    return Err(invalid(
                        &format!("{source_path}.repository_id"),
                        "must be a positive integer",
                    ));
                }
            },
        },
        (None, Some(local)) => KeptSource::Local(PathBuf::from(local)),
        _ => {
            return Err(invalid(
                &source_path,
                "needs exactly one of `remote` or `local`",
            ));
        }
    };
    let secret_settings = names(&mut t, "secret_settings", path)?;
    let own_secrets = names(&mut t, "own_secrets", path)?;
    Ok(Kept {
        id,
        source,
        secret_settings,
        own_secrets,
        extra: t,
        source_extra: s,
    })
}

fn kept_table(k: &Kept) -> Table {
    let mut t = k.extra.clone();
    t.insert("id".into(), k.id.clone().into());
    insert_names(&mut t, "secret_settings", &k.secret_settings);
    insert_names(&mut t, "own_secrets", &k.own_secrets);
    let mut s = k.source_extra.clone();
    match &k.source {
        KeptSource::Git {
            remote,
            repository_id,
        } => {
            s.insert("remote".into(), remote.clone().into());
            if let Some(id) = repository_id {
                s.insert(
                    "repository_id".into(),
                    Value::Integer(i64::try_from(*id).unwrap_or(i64::MAX)),
                );
            }
        }
        KeptSource::Local(path) => {
            s.insert("local".into(), path.to_string_lossy().into_owned().into());
        }
    }
    t.insert("source".into(), Value::Table(s));
    t
}

fn mod_table(m: &LockedMod) -> Table {
    let mut t = m.extra.clone();
    t.insert("id".into(), m.id.clone().into());
    t.insert("enabled".into(), m.enabled.into());
    insert_names(&mut t, "secret_settings", &m.secret_settings);
    insert_names(&mut t, "own_secrets", &m.own_secrets);
    let mut s = m.source_extra.clone();
    match &m.source {
        LockSource::Git(pin) => {
            s.insert("git".into(), pin.url.clone().into());
            s.insert("track".into(), pin.track.clone().into());
            if let Some(subdir) = &pin.subdir {
                s.insert("subdir".into(), subdir.clone().into());
            }
            s.insert("commit".into(), pin.commit.clone().into());
            s.insert("committed_at".into(), pin.committed_at.clone().into());
            if let Some(id) = pin.repository_id {
                // Ids past i64 don't exist; keep the file valid if one did.
                s.insert(
                    "repository_id".into(),
                    Value::Integer(i64::try_from(id).unwrap_or(i64::MAX)),
                );
            }
        }
        LockSource::Local(path) => {
            s.insert("local".into(), path.to_string_lossy().into_owned().into());
        }
    }
    t.insert("source".into(), Value::Table(s));
    if let Some(p) = &m.previous {
        let mut pt = p.extra.clone();
        pt.insert("commit".into(), p.commit.clone().into());
        pt.insert("consent_sha256".into(), p.consent_sha256.clone().into());
        if let Some(at) = &p.committed_at {
            pt.insert("committed_at".into(), at.clone().into());
        }
        if let Some(track) = &p.track {
            pt.insert("track".into(), track.clone().into());
        }
        t.insert("previous".into(), Value::Table(pt));
    }
    if let Some(g) = &m.grant {
        let mut gt = g.extra.clone();
        gt.insert("consent_sha256".into(), g.consent_sha256.clone().into());
        gt.insert(
            "coqo".into(),
            Value::Array(g.coqo.iter().cloned().map(Value::from).collect()),
        );
        gt.insert("granted_at".into(), g.granted_at.clone().into());
        t.insert("grant".into(), Value::Table(gt));
    }
    t
}

#[cfg(test)]
mod tests;
