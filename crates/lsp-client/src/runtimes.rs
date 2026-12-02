// SPDX-License-Identifier: Apache-2.0

//! Managed runtimes (#687, ADR 0045): what a language server needs to run
//! or to import a project (a JDK, Maven; Node and Python come with #688),
//! installed by Coqo under its data folder when the user has no qualifying
//! copy, pinned and verified like the servers themselves.
//!
//! ```text
//! <data>/runtimes/
//!   <name>/                     `jdk`, `maven`
//!     <version>/                one finished install (`25`, `3.10.2`)
//!       .coqo-runtime           what it is: its release and its home
//!       …                       the upstream's unpacked archive
//!     .used-<version>           touched each time a server starts with it
//!     .staging-*                an install in progress, never used
//!     .trash-*                  a folder being removed
//! ```
//!
//! A **runtime** is a name and a version ([`RuntimeRecipe`]): the version
//! is what a server or a build asks for (a JDK's major, `25`), and the
//! recipe pins one upstream release of it per platform with its SHA-256.
//! Servers share them: JDT LS and kotlin-lsp use the same `jdk/17`.
//!
//! Language modules say what an instance needs ([`Requirement`], from a
//! [`ServerDef::prepare`](crate::ServerDef::prepare) function); the
//! daemon's installer provides it before the instance starts
//! ([`LspHost::provide`](crate::LspHost::provide)), and the language's
//! launch function finds it here ([`installed`], [`home`]). Adding a
//! runtime is adding its recipe to [`crate::lang::runtime_recipes`].

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::registry::ArchiveAsset;

/// The folder under Coqo's data folder with the managed runtimes.
pub const FOLDER: &str = "runtimes";
/// The file in a version folder that says what it is.
pub const MARKER: &str = ".coqo-runtime";
/// The file under `<data>/lsp-cache` listing checked official checksums.
const OFFICIAL_FILE: &str = "official-checksums";
/// A runtime no server has started with for this long is removed
/// ([`unused`]).
pub const UNUSED_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// One platform's download of a runtime, and where its home is once
/// unpacked.
#[derive(Clone, Debug)]
pub struct RuntimeAsset {
    /// The download: platform, file name, format, pinned SHA-256 and size.
    pub archive: ArchiveAsset,
    /// The runtime's home, relative to the unpacked archive
    /// (`jdk-25.0.5.1+2`, a macOS JDK's `jdk-25.0.5.1+2/Contents/Home`).
    pub home: String,
}

impl RuntimeAsset {
    /// `archive`, whose runtime is at `home` once unpacked.
    pub fn new(archive: ArchiveAsset, home: &str) -> Self {
        Self {
            archive,
            home: home.to_owned(),
        }
    }
}

/// A runtime Coqo can install: one pinned upstream release per platform.
#[derive(Clone, Debug)]
pub struct RuntimeRecipe {
    /// `jdk`, `maven`.
    pub name: String,
    /// What is asked for: a JDK's major (`25`), Maven's version.
    pub version: String,
    /// For people: `JDK 25`, `Maven 3.10.2`.
    pub label: String,
    /// The upstream release pinned (`25.0.5.1+2`).
    pub release: String,
    /// The download URL, with `{asset}`.
    pub url_template: String,
    /// Per platform ([`crate::registry::current_platform`]).
    pub assets: Vec<RuntimeAsset>,
    /// A program in its home that must be there once unpacked (`bin/java`).
    pub entry: String,
}

impl RuntimeRecipe {
    /// The download for `platform` (its own, else `any`) and its URL.
    pub fn asset_for(&self, platform: &str) -> Option<(&RuntimeAsset, String)> {
        let asset = self
            .assets
            .iter()
            .find(|a| a.archive.platform == platform)
            .or_else(|| self.assets.iter().find(|a| a.archive.platform == "any"))?;
        Some((
            asset,
            self.url_template.replace("{asset}", &asset.archive.asset),
        ))
    }
}

/// The recipe of runtime `name` at `version`, if Coqo has one.
pub fn recipe(name: &str, version: &str) -> Option<RuntimeRecipe> {
    crate::lang::runtime_recipes()
        .into_iter()
        .find(|r| r.name == name && r.version == version)
}

/// Whether Coqo can install runtime `name` at `version` on `platform`.
pub fn can_install(name: &str, version: &str, platform: &str) -> bool {
    recipe(name, version).is_some_and(|r| {
        r.asset_for(platform)
            .is_some_and(|(a, _)| a.archive.sha256.is_some())
    })
}

/// What an instance of a server needs before it starts, provided by the
/// daemon (ADR 0045). A language's
/// [`prepare`](crate::ServerDef::prepare) function lists only what is
/// missing: a qualifying copy the user has always wins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Requirement {
    /// A managed runtime: installed under `<data>/runtimes/<name>/<version>`
    /// unless it is there. `purpose` is for people ("for JDT LS", "for
    /// this Gradle build").
    Runtime {
        /// `jdk`.
        name: String,
        /// `17`.
        version: String,
        /// Why, for the row while it installs.
        purpose: String,
    },
    /// A file of the project that runs code (a Gradle wrapper's jar),
    /// checked against the SHA-256 its upstream publishes at
    /// `checksum_url`: one that matches is recorded as official
    /// ([`official`]), so the server trusts it without asking. One that
    /// doesn't is left to the server and the user.
    OfficialFile {
        /// The file.
        file: PathBuf,
        /// Where its upstream publishes its SHA-256 (`https` only).
        checksum_url: String,
    },
}

impl Requirement {
    /// A runtime requirement.
    pub fn runtime(name: &str, version: &str, purpose: &str) -> Self {
        Self::Runtime {
            name: name.to_owned(),
            version: version.to_owned(),
            purpose: purpose.to_owned(),
        }
    }
}

/// What a finished install says about itself ([`MARKER`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    /// The upstream release.
    pub release: String,
    /// Its home, relative to the version folder.
    pub home: String,
}

/// `<data>/runtimes`.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

/// `<data>/runtimes/<name>`.
pub fn name_dir(data_dir: &Path, name: &str) -> PathBuf {
    root(data_dir).join(name)
}

/// The home of runtime `name` at `version`, when it is installed. Blocking.
pub fn home(data_dir: &Path, name: &str, version: &str) -> Option<PathBuf> {
    if !crate::managed::is_version_name(version) {
        return None;
    }
    let dir = name_dir(data_dir, name).join(version);
    let marker = read_marker(&dir)?;
    let home = dir.join(&marker.home);
    // Never outside its folder.
    (marker.home.split('/').all(|c| c != ".." && !c.is_empty()) && home.is_dir()).then_some(home)
}

/// Every installed version of runtime `name`, with its home. Blocking.
pub fn installed(data_dir: &Path, name: &str) -> Vec<(String, PathBuf)> {
    crate::managed::installed_versions(&root(data_dir), name)
        .into_iter()
        .filter_map(|v| {
            let h = home(data_dir, name, &v)?;
            Some((v, h))
        })
        .collect()
}

/// The marker of version folder `dir`.
pub fn read_marker(dir: &Path) -> Option<Marker> {
    let text = std::fs::read_to_string(dir.join(MARKER)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Write `marker` into version folder `dir` (staging, before its rename).
///
/// # Errors
///
/// When it cannot be written.
pub fn write_marker(dir: &Path, marker: &Marker) -> std::io::Result<()> {
    let text = serde_json::to_string(marker).map_err(std::io::Error::other)?;
    std::fs::write(dir.join(MARKER), text)
}

/// Note that a server starts with runtime `name` at `version` now: the
/// runtime is in use ([`unused`]). Blocking; failures are ignored.
pub fn mark_used(data_dir: &Path, name: &str, version: &str) {
    if !crate::managed::is_version_name(version) {
        return;
    }
    let file = name_dir(data_dir, name).join(format!(".used-{version}"));
    // A write updates the time even where `touch` semantics are missing.
    let _ = std::fs::write(&file, b"");
}

/// The installed runtimes no server has started with since `now -
/// after`, as `(name, version)`: what the daemon removes (ADR 0045). One
/// never marked counts from its install. Blocking.
pub fn unused(data_dir: &Path, now: SystemTime, after: Duration) -> Vec<(String, String)> {
    let Ok(names) = std::fs::read_dir(root(data_dir)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for n in names.flatten() {
        let Ok(name) = n.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || !n.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = n.path();
        for version in crate::managed::installed_versions(&root(data_dir), &name) {
            let used = std::fs::metadata(dir.join(format!(".used-{version}")))
                .or_else(|_| std::fs::metadata(dir.join(&version)))
                .and_then(|m| m.modified())
                .ok();
            let old = used.is_some_and(|t| now.duration_since(t).is_ok_and(|age| age > after));
            if old {
                out.push((name.clone(), version));
            }
        }
    }
    out.sort();
    out
}

fn official_file(data_dir: &Path) -> PathBuf {
    data_dir
        .join(crate::lang::java::CACHE_FOLDER)
        .join(OFFICIAL_FILE)
}

/// The SHA-256 checksums Coqo checked against their upstream's published
/// ones ([`Requirement::OfficialFile`]), lowercase. Blocking.
pub fn official(data_dir: &Path) -> Vec<String> {
    std::fs::read_to_string(official_file(data_dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|s| is_sha256(s))
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Record `sha256` as official, checked against `source`. Blocking.
///
/// # Errors
///
/// When the list cannot be written.
pub fn record_official(data_dir: &Path, sha256: &str, source: &str) -> std::io::Result<()> {
    let sha = sha256.to_ascii_lowercase();
    if !is_sha256(&sha) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a SHA-256",
        ));
    }
    if official(data_dir).contains(&sha) {
        return Ok(());
    }
    let file = official_file(data_dir);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut text = std::fs::read_to_string(&file).unwrap_or_default();
    // One line each, the source after it; no newline in the source.
    text.push_str(&format!("{sha} {}\n", source.replace(['\n', '\r'], " ")));
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(tmp, file)
}

/// Whether `s` is a hex SHA-256.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::ArchiveFormat;

    fn install(data: &Path, name: &str, version: &str, home: &str) {
        let dir = name_dir(data, name).join(version);
        std::fs::create_dir_all(dir.join(home)).unwrap();
        write_marker(
            &dir,
            &Marker {
                release: format!("{version}.0"),
                home: home.to_owned(),
            },
        )
        .unwrap();
    }

    #[test]
    fn installed_runtimes_are_found_by_their_marker() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path();
        assert!(installed(data, "jdk").is_empty());
        install(data, "jdk", "25", "jdk-25.0.5.1+2");
        install(data, "jdk", "17", "jdk-17/Contents/Home");
        // A staging folder, and a folder without a marker, are not.
        std::fs::create_dir_all(name_dir(data, "jdk").join(".staging-21-x/root")).unwrap();
        std::fs::create_dir_all(name_dir(data, "jdk").join("11")).unwrap();
        let got: Vec<String> = installed(data, "jdk").into_iter().map(|(v, _)| v).collect();
        assert_eq!(got, ["17", "25"]);
        assert_eq!(
            home(data, "jdk", "17").unwrap(),
            name_dir(data, "jdk").join("17/jdk-17/Contents/Home")
        );
        // A marker naming a way out is not a home.
        let dir = name_dir(data, "jdk").join("8");
        std::fs::create_dir_all(&dir).unwrap();
        write_marker(
            &dir,
            &Marker {
                release: "8".into(),
                home: "../25".into(),
            },
        )
        .unwrap();
        assert_eq!(home(data, "jdk", "8"), None);
        assert_eq!(home(data, "jdk", "../jdk/25"), None);
    }

    #[test]
    fn runtimes_unused_for_long_are_listed() {
        let d = tempfile::tempdir().unwrap();
        let data = d.path();
        install(data, "jdk", "25", "h");
        install(data, "maven", "3.10.2", "h");
        let now = SystemTime::now();
        let day = Duration::from_secs(24 * 3600);
        assert!(unused(data, now, day).is_empty(), "just installed");
        let later = now + 2 * day;
        assert_eq!(
            unused(data, later, day),
            [
                ("jdk".to_owned(), "25".to_owned()),
                ("maven".to_owned(), "3.10.2".to_owned())
            ]
        );
        mark_used(data, "jdk", "25");
        // Marked now: in use until `now + day`.
        let soon = SystemTime::now() + day / 2;
        assert!(unused(data, soon, day).is_empty());
    }

    #[test]
    fn official_checksums_are_kept_once() {
        let d = tempfile::tempdir().unwrap();
        let sum = "621008afc4f5d59357fcf06ffa644dd5aade5e091bdc363742710445f73cdaf8";
        assert!(official(d.path()).is_empty());
        record_official(d.path(), &sum.to_uppercase(), "https://x/y.sha256").unwrap();
        record_official(d.path(), sum, "again").unwrap();
        assert_eq!(official(d.path()), [sum]);
        assert!(record_official(d.path(), "nope", "x").is_err());
    }

    /// Every pinned runtime has a checksum and a size for each platform it
    /// lists, and the platforms Coqo ships on (ADR 0045).
    #[test]
    fn every_runtime_is_pinned() {
        let recipes = crate::lang::runtime_recipes();
        assert!(!recipes.is_empty());
        for r in &recipes {
            assert!(crate::managed::is_version_name(&r.version), "{}", r.label);
            assert!(r.url_template.starts_with("https://"), "{}", r.label);
            for a in &r.assets {
                let sha = a.archive.sha256.as_deref().unwrap_or("");
                assert!(is_sha256(sha), "{} {}", r.label, a.archive.platform);
                assert!(a.archive.size.is_some_and(|s| s > 0), "{}", r.label);
                assert!(!a.home.contains(".."), "{}", r.label);
                assert_eq!(a.archive.format, ArchiveFormat::TarGz, "{}", r.label);
            }
        }
        for major in ["8", "11", "17", "21", "25"] {
            let r = recipe("jdk", major).unwrap();
            for p in ["linux-x64", "linux-arm64", "darwin-x64"] {
                assert!(r.asset_for(p).is_some(), "jdk {major} {p}");
            }
        }
        for major in ["11", "17", "21", "25"] {
            assert!(can_install("jdk", major, "darwin-arm64"), "jdk {major}");
        }
        // Temurin 8 has no Apple silicon build.
        assert!(!can_install("jdk", "8", "darwin-arm64"));
        assert!(!can_install("jdk", "23", "linux-x64"));
        assert!(can_install(
            "maven",
            crate::lang::jdk::MAVEN_VERSION,
            "darwin-arm64"
        ));
    }
}
