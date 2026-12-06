// SPDX-License-Identifier: Apache-2.0

//! Language server definitions: which server serves which files, how to run
//! it, where its projects start, and how Coqo could install it.
//!
//! "Language server definitions are a contribution point" (PLAN §7.1.1):
//! for now the point is this plain registry ([`Registry::builtin`]), which
//! a language's issue extends with its server's details (#49, #81, #82,
//! #448, #449, #453). The user overrides a server's command with the
//! `lsp.<id>.command` setting ([`setting_key`]).
//!
//! **Command resolution** ([`resolve`]): the user's setting, then `PATH`
//! (and a server's probe command, `rustup which rust-analyzer`), then the
//! user's own installs in known places ([`ServerDef::locate`]: a VS Code
//! extension's folder), then the Coqo-managed install under
//! `<data>/language-servers/<id>/<version>/` (#452). A program the server's
//! check rejects ([`ServerDef::accept`]) is skipped, and so is a copy that
//! said its build has expired ([`ServerDef::expired`], #817: an old
//! kotlin-lsp on `PATH`), so Coqo's own runs instead; one the user's
//! setting names, or Coqo's own, is kept and said to have expired, never
//! run ([`Resolution::runs_expired`]). [`Resolution`] says
//! which won (`user`, `path`, `known`, `managed`) or what was tried when
//! none did: the "missing" state the bolt and the installer act on.
//!
//! **Per-language integrations** live in [`crate::lang`]: one module per
//! language (`lang::rust`) builds its [`ServerDef`]s with what is specific
//! to it: a root finder ([`ServerDef::root_finder`]), the options users set
//! (`lsp.<id>.<option>`, [`ServerOption`]), and a configure function that
//! turns them into the server's `initializationOptions` and settings for one
//! project root ([`ServerDef::configure`]).
//!
//! **A language's servers** come in two kinds (ADR 0049):
//!
//! - **Alternatives** do the same job, and one of them runs. A language with
//!   more than one declares their order ([`Registry::declare_alternatives`]):
//!   under *Automatic* the first one installed runs, and with none
//!   installed the first Coqo can install is offered. One marked
//!   [`ServerDef::only_when_picked`] (the IntelliJ server) runs only when
//!   the user picks it.
//! - **Additions** ([`ServerDef::companion_of`]) run beside whichever
//!   alternative runs, and start and stop with the language. One with a
//!   condition ([`ServerDef::only_with`]) runs only in a project that has
//!   one of its [`Marker`]s: a file, or a TOML table in a file.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coqo_protocol::methods::intellisense::Needs;
use coqo_protocol::methods::lsp::{CommandSource, InstallInfo};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde_json::Value;

/// The settings key of a server's command override.
pub fn setting_key(server: &str) -> String {
    format!("lsp.{server}.command")
}

/// The settings key of a server's option `option`: `lsp.<id>.<option>`.
pub fn option_key(server: &str, option: &str) -> String {
    format!("lsp.{server}.{option}")
}

/// The type and default of a [`ServerOption`].
#[derive(Clone, Debug, PartialEq)]
pub enum OptionKind {
    /// On or off.
    Boolean(bool),
    /// Text.
    String(String),
    /// One of `values`.
    Enum {
        /// The choices.
        values: Vec<String>,
        /// The default choice.
        default: String,
    },
    /// A list of strings, empty by default.
    StringList,
}

/// A setting a server definition declares, `lsp.<id>.<key>`: the settings
/// page shows it, and the server's [`ServerDef::configure`] reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerOption {
    /// Its key under `lsp.<id>.` (`check_command`).
    pub key: String,
    /// Its title on the settings page.
    pub title: String,
    /// What it does.
    pub description: String,
    /// Its type and default.
    pub kind: OptionKind,
    /// Only the user's settings may set it, not a repository's: anything
    /// that picks a path or a program.
    pub user_only: bool,
}

impl ServerOption {
    /// An option `key` of kind `kind`.
    pub fn new(key: &str, title: &str, kind: OptionKind, description: &str) -> Self {
        Self {
            key: key.to_owned(),
            title: title.to_owned(),
            description: description.to_owned(),
            kind,
            user_only: false,
        }
    }

    /// Only the user's settings may set it.
    pub fn user_only(mut self) -> Self {
        self.user_only = true;
        self
    }
}

/// What a server's configuration for one instance is computed from.
#[derive(Clone, Copy, Debug)]
pub struct ConfigContext<'a> {
    /// The instance's project root.
    pub root: &'a Path,
    /// Coqo's data folder, where a server may keep per-project state that
    /// does not belong in the repository (rust-analyzer's target dir).
    pub data_dir: Option<&'a Path>,
    /// The server's [`ServerOption`]s as set (the user's, or the
    /// workspace's for options a repository may set), by option key.
    /// Options not set are missing: their default applies.
    pub options: &'a BTreeMap<String, Value>,
}

impl ConfigContext<'_> {
    /// Option `key` as a string, if set to one.
    pub fn str(&self, key: &str) -> Option<&str> {
        self.options.get(key).and_then(Value::as_str)
    }

    /// Option `key` as a bool, if set to one.
    pub fn bool(&self, key: &str) -> Option<bool> {
        self.options.get(key).and_then(Value::as_bool)
    }

    /// Option `key` as a list of strings (empty if not set).
    pub fn strings(&self, key: &str) -> Vec<String> {
        self.options
            .get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// One instance's configuration: sent as `initializationOptions`, answered
/// to `workspace/configuration`, and pushed with
/// `workspace/didChangeConfiguration`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Configured {
    /// `initializationOptions`.
    pub init_options: Option<Value>,
    /// The settings, by section.
    pub settings: Value,
}

impl Configured {
    /// Its settings section `section` (`java.format`), or all of them.
    pub fn section(&self, section: Option<&str>) -> Value {
        settings_section(&self.settings, section)
    }
}

/// Computes a server's [`Configured`] for one instance.
pub type ConfigureFn = fn(&ServerDef, &ConfigContext<'_>) -> Configured;

/// How one instance of a server runs: its program, arguments and
/// environment, which may depend on its project root (JDT LS's `-data`
/// folder, #465) and on the program found (JDT LS runs as `java -jar` from
/// its install folder).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// The program.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<String>,
    /// Extra environment.
    pub env: Vec<(String, String)>,
}

/// Computes how one instance runs from the program [`resolve`] found and
/// the instance's [`ConfigContext`]. Blocking (it may look at files). An
/// error says why the server cannot run (no Java runtime it can run on),
/// for people.
pub type LaunchFn = fn(&ServerDef, &Path, &ConfigContext<'_>) -> Result<Launch, String>;

/// A notification that says a server has finished loading its project:
/// `method` with the JSON value at `pointer` (RFC 6901) equal to one of
/// `values`. Until it arrives, an instance stays `Indexing` after
/// `initialize`, rather than going `Ready` once its work-done progress ends
/// (ADR 0042).
#[derive(Clone, Debug, PartialEq)]
pub struct ReadySignal {
    /// The notification (`language/status`).
    pub method: String,
    /// Where in its params to look (`/type`).
    pub pointer: String,
    /// What it may be there (`"ServiceReady"`).
    pub values: Vec<Value>,
}

/// A notification a server is sent once its documents have been quiet for
/// `delay` after a `didOpen` or `didChange`: `method` with
/// `{"textDocument": {"uri"}}` of the last one (JDT LS, #1043).
#[derive(Clone, Debug, PartialEq)]
pub struct AfterSync {
    /// The notification (`java/validateDocument`).
    pub method: String,
    /// How long after the last `didOpen` or `didChange`.
    pub delay: Duration,
}

impl ReadySignal {
    /// `method` with `pointer` equal to `value`.
    pub fn new(method: &str, pointer: &str, value: impl Into<Value>) -> Self {
        Self::any(method, pointer, vec![value.into()])
    }

    /// `method` with `pointer` equal to any of `values` (an import that
    /// finished, failed or was cancelled is over either way).
    pub fn any(method: &str, pointer: &str, values: Vec<Value>) -> Self {
        Self {
            method: method.to_owned(),
            pointer: pointer.to_owned(),
            values,
        }
    }

    /// Whether notification `method` with `params` is it.
    pub fn matches(&self, method: &str, params: &Value) -> bool {
        method == self.method
            && params
                .pointer(&self.pointer)
                .is_some_and(|v| self.values.contains(v))
    }
}

/// The user's own installs of a server in known places (a VS Code
/// extension's folder, a JetBrains Toolbox app), given the user's home
/// folder: candidate programs, best first. Blocking (it lists folders).
pub type LocateFn = fn(home: &Path) -> Vec<PathBuf>;

/// Whether a program found for a server is that server. `Err` says why not
/// (the free kotlin-lsp is also called `intellij-server`), and the program
/// is skipped. Blocking (it may read the install's files).
pub type AcceptFn = fn(program: &Path) -> Result<(), String>;

/// Whether a line a server wrote to stderr says its build has expired
/// (#817: the IntelliJ family's "This build of kotlin-server has
/// expired."). Such a copy never runs again: it is not restarted, and
/// [`resolve`] skips it for the next copy found.
pub type ExpiredFn = fn(line: &str) -> bool;

/// Something a running server says, for [`NoticeFn`].
#[derive(Clone, Copy, Debug)]
pub enum Said<'a> {
    /// A notification.
    Notification {
        /// Its method.
        method: &'a str,
        /// Its params.
        params: &'a Value,
    },
    /// A line it wrote to stderr.
    Stderr(&'a str),
}

/// Reads what a server says for a notice in its own words, for people
/// (ADR 0047): `Some(Some(text))` sets the instance's notice,
/// `Some(None)` clears it, `None` leaves it as it is.
pub type NoticeFn = fn(&Said<'_>) -> Option<Option<String>>;

/// What one instance needs before it starts that the user may not have
/// (#687, ADR 0045): a managed runtime, a file to check against its
/// upstream's checksum. Computed from the program found and the instance's
/// [`ConfigContext`]; only what is missing (a qualifying copy the user has
/// wins). Blocking (it may look at files). The daemon provides it
/// ([`LspHost::provide`](crate::LspHost::provide)) while the row says what
/// it installs.
pub type PrepareFn = fn(&ServerDef, &Path, &ConfigContext<'_>) -> Vec<crate::runtimes::Requirement>;

/// Reads what a server says for a question to the user, answered with one
/// click (#687: trust a Gradle wrapper): `Some(Some(ask))` sets the
/// instance's question, `Some(None)` clears it, `None` leaves it.
pub type AskFn = fn(&Said<'_>) -> Option<Option<coqo_protocol::methods::lsp::Ask>>;

/// Reads what a server says for something it lacks that Coqo can provide
/// (#687: a toolchain JDK a Gradle import asks for, Maven): the manager
/// provides it and restarts the server, once.
pub type RemedyFn = fn(&Said<'_>) -> Option<crate::runtimes::Requirement>;

/// Finds a file's project root within workspace root `top` when root
/// markers are not enough (a Cargo workspace). `None`: use the markers.
pub type RootFinder = fn(file: &Path, top: &Path) -> Option<PathBuf>;

fn settings_section(settings: &Value, section: Option<&str>) -> Value {
    let Some(section) = section.filter(|s| !s.is_empty()) else {
        return settings.clone();
    };
    let mut v = settings;
    for part in section.split('.') {
        match v.get(part) {
            Some(next) => v = next,
            None => return Value::Null,
        }
    }
    v.clone()
}

/// A formatter the project brings (Prettier), run instead of the server's
/// own formatting for the files it handles: `<bin> <args>` with the text on
/// stdin and the formatted text on stdout. It only runs for a file whose
/// server is running (the ⚡ bolt is on), and only from the project's own
/// install: the nearest `local_bin` at or above the file, within the
/// workspace root. Without one, the server formats.
#[derive(Clone, Debug)]
pub struct ExternalFormatter {
    /// Its name (`prettier`), reported as the result's `server`.
    pub name: String,
    /// The program, relative to a folder at or above the file
    /// (`node_modules/.bin/prettier`).
    pub local_bin: String,
    /// Its arguments; `{path}` is the file's path.
    pub args: Vec<String>,
    /// File-name globs it formats.
    pub patterns: Vec<String>,
    /// A boolean option of the server ([`ServerOption`]) that switches it
    /// off when `false`.
    pub option: Option<String>,
    globs: GlobSet,
}

impl ExternalFormatter {
    /// `name`, run as `local_bin args`, for files matching `patterns`.
    pub fn new(name: &str, local_bin: &str, args: &[&str], patterns: &[&str]) -> Self {
        let mut b = GlobSetBuilder::new();
        for p in patterns {
            if let Ok(g) = Glob::new(p) {
                b.add(g);
            }
        }
        Self {
            name: name.to_owned(),
            local_bin: local_bin.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            patterns: patterns.iter().map(|p| (*p).to_owned()).collect(),
            option: None,
            globs: b.build().unwrap_or_else(|_| GlobSet::empty()),
        }
    }

    /// Switched off by the server's boolean option `key`.
    pub fn option(mut self, key: &str) -> Self {
        self.option = Some(key.to_owned());
        self
    }

    /// Whether it formats `path`, with the server's options as set.
    pub fn handles(&self, path: &Path, options: &BTreeMap<String, Value>) -> bool {
        let on = self
            .option
            .as_ref()
            .is_none_or(|k| options.get(k).and_then(Value::as_bool) != Some(false));
        on && path.file_name().is_some_and(|n| self.globs.is_match(n))
    }

    /// The project's program for `file` in workspace root `top`: the nearest
    /// `local_bin` from the file's folder up to `top`. Blocking.
    pub fn find(&self, file: &Path, top: &Path) -> Option<PathBuf> {
        let mut dir = file.parent();
        while let Some(d) = dir {
            if !d.starts_with(top) {
                break;
            }
            let bin = d.join(&self.local_bin);
            if is_executable(&bin) {
                return Some(bin);
            }
            if d == top {
                break;
            }
            dir = d.parent();
        }
        None
    }

    /// Its arguments for `file`.
    pub fn args_for(&self, file: &Path) -> Vec<String> {
        let path = file.display().to_string();
        self.args
            .iter()
            .map(|a| a.replace("{path}", &path))
            .collect()
    }
}

/// Files a server serves, as one language id.
#[derive(Clone, Debug)]
pub struct DocumentFilter {
    /// The LSP language id it opens them as (`typescriptreact`).
    pub language_id: String,
    /// File-name globs (`*.tsx`).
    pub patterns: Vec<String>,
}

impl DocumentFilter {
    /// Files matching `patterns`, as `language_id`.
    pub fn new(language_id: &str, patterns: &[&str]) -> Self {
        Self {
            language_id: language_id.to_owned(),
            patterns: patterns.iter().map(|p| (*p).to_owned()).collect(),
        }
    }
}

/// Which directory with a root marker is a file's project root.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RootMode {
    /// The nearest one above the file.
    Nearest,
    /// The outermost one inside the workspace root (a multi-module build's
    /// top `pom.xml`, a Cargo workspace's `Cargo.toml`).
    #[default]
    Outermost,
}

/// An archive's format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    /// One gzipped file (rust-analyzer's releases).
    Gz,
    /// A gzipped tarball.
    TarGz,
    /// A zip file.
    Zip,
    /// The file itself (a `.phar`).
    Plain,
}

/// One platform's download of an [`InstallRecipe::Archive`].
#[derive(Clone, Debug)]
pub struct ArchiveAsset {
    /// `linux-x64`, `linux-arm64`, `darwin-x64`, `darwin-arm64`, or `any`
    /// ([`current_platform`]).
    pub platform: String,
    /// The file name, substituted for `{asset}` in the URL template.
    pub asset: String,
    /// How it is packed.
    pub format: ArchiveFormat,
    /// Its SHA-256, hex, pinned from the upstream's published checksum
    /// (ADR 0045). The installer refuses an asset without one.
    pub sha256: Option<String>,
    /// Its size in bytes: shown before the install, and the most the
    /// download may be.
    pub size: Option<u64>,
}

impl ArchiveAsset {
    /// A pinned asset.
    pub fn pinned(
        platform: &str,
        asset: &str,
        format: ArchiveFormat,
        sha256: &str,
        size: u64,
    ) -> Self {
        Self {
            platform: platform.to_owned(),
            asset: asset.to_owned(),
            format,
            sha256: Some(sha256.to_owned()),
            size: Some(size),
        }
    }
}

/// This machine's platform, as [`ArchiveAsset::platform`] spells it.
pub fn current_platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("macos", "aarch64") => "darwin-arm64",
        _ => "other",
    }
}

/// How Coqo can install a server it doesn't find (#452). Installs go to
/// `<data>/language-servers/<id>/<version>/`; [`InstallRecipe::entry`] is the
/// program inside that folder.
#[derive(Clone, Debug)]
pub enum InstallRecipe {
    /// `npm install <package>@<version>` into the folder.
    Npm {
        /// The package.
        package: String,
        /// The pinned version.
        version: String,
        /// Its binary (`node_modules/.bin/<bin>`).
        bin: String,
    },
    /// A release download, verified by its SHA-256 and unpacked.
    Archive {
        /// The URL, with `{version}` and `{asset}`.
        url_template: String,
        /// The pinned version.
        version: String,
        /// Per platform.
        assets: Vec<ArchiveAsset>,
        /// The program inside the unpacked folder.
        entry: String,
    },
    /// `GOBIN=<folder> go install <module>@<version>`.
    GoInstall {
        /// The module.
        module: String,
        /// The pinned version: the newest, for the newest Go.
        version: String,
        /// The binary it builds.
        bin: String,
        /// The version to install per Go toolchain, newest first, the first
        /// being `version`: the newest one the user's Go builds is
        /// installed ([`InstallRecipe::version_for_go`]), so Go never has to
        /// fetch a newer toolchain. Empty: `version`, whatever the Go.
        by_go: Vec<GoPin>,
    },
    /// Python packages, installed from wheels into a private virtualenv in
    /// the folder (`venv/`) with the user's uv, else with Python's own
    /// `venv` and pip (ADR 0045). Every package is pinned with the SHA-256
    /// of each wheel it may use (`--require-hashes`), its dependencies
    /// listed too (`--no-deps`), and only wheels install (`--only-binary
    /// :all:`), so no package's build code runs. The program is
    /// `bin/<bin>`, a launcher Coqo writes: the virtualenv's own scripts
    /// name the staging folder it was made in.
    Pip {
        /// The server's package first, then its dependencies.
        packages: Vec<PipPackage>,
        /// The program, a script or binary in the virtualenv's `bin/`.
        bin: String,
    },
}

/// One pinned package of an [`InstallRecipe::Pip`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipPackage {
    /// Its name on the package index (`basedpyright`).
    pub name: String,
    /// The pinned version.
    pub version: String,
    /// The SHA-256 of every wheel of it Coqo accepts (one per platform),
    /// copied from the index's published digests.
    pub sha256: Vec<String>,
}

impl PipPackage {
    /// `name==version`, accepting wheels with these SHA-256s.
    pub fn pinned(name: &str, version: &str, sha256: &[&str]) -> Self {
        Self {
            name: name.to_owned(),
            version: version.to_owned(),
            sha256: sha256.iter().map(|h| (*h).to_owned()).collect(),
        }
    }

    /// Its line in a pip requirements file:
    /// `name==version --hash=sha256:<hex> ...`.
    pub fn requirement(&self) -> String {
        let mut line = format!("{}=={}", self.name, self.version);
        for h in &self.sha256 {
            line.push_str(" --hash=sha256:");
            line.push_str(h);
        }
        line
    }
}

/// A `go install` version and the oldest Go that builds it (the `go` line
/// of its `go.mod`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoPin {
    /// The oldest Go toolchain that builds it: `1.26.0`.
    pub go: String,
    /// The module version: `v0.23.0`.
    pub version: String,
}

impl GoPin {
    /// `version`, built by Go `go` and newer.
    pub fn new(go: &str, version: &str) -> Self {
        Self {
            go: go.to_owned(),
            version: version.to_owned(),
        }
    }
}

/// A Go toolchain's version in `go version` or `go env GOVERSION` output:
/// `go1.26.5-X:nodwarf5` is `(1, 26, 5)` and `1.25` is `(1, 25, 0)`. A
/// pre-release (`go1.27rc1`) comes before its release, after every
/// `1.26.x`.
pub fn parse_go_version(text: &str) -> Option<(u32, u32, u32)> {
    let word = text.split_whitespace().find_map(|w| {
        let w = w.strip_prefix("go").unwrap_or(w);
        w.starts_with(|c: char| c.is_ascii_digit()).then_some(w)
    })?;
    fn number(rest: &mut &str) -> Option<u32> {
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let n = rest[..end].parse().ok()?;
        *rest = &rest[end..];
        Some(n)
    }
    let mut rest = word;
    let major = number(&mut rest)?;
    let (mut minor, mut patch, mut pre) = (0, 0, false);
    if let Some(r) = rest.strip_prefix('.') {
        rest = r;
        minor = number(&mut rest)?;
        if let Some(r) = rest.strip_prefix('.') {
            rest = r;
            patch = number(&mut rest)?;
        } else {
            pre = rest.starts_with("rc") || rest.starts_with("beta");
        }
    }
    Some(match minor.checked_sub(1) {
        Some(before) if pre => (major, before, u32::MAX),
        _ => (major, minor, patch),
    })
}

impl InstallRecipe {
    /// The pinned version: an [`InstallRecipe::Pip`]'s is its first
    /// package's.
    pub fn version(&self) -> &str {
        match self {
            Self::Npm { version, .. }
            | Self::Archive { version, .. }
            | Self::GoInstall { version, .. } => version,
            Self::Pip { packages, .. } => packages.first().map_or("", |p| p.version.as_str()),
        }
    }

    /// The program, relative to the install folder.
    pub fn entry(&self) -> PathBuf {
        match self {
            Self::Npm { bin, .. } => Path::new("node_modules").join(".bin").join(bin),
            Self::Archive { entry, .. } => PathBuf::from(entry),
            Self::GoInstall { bin, .. } => PathBuf::from(bin),
            Self::Pip { bin, .. } => Path::new("bin").join(bin),
        }
    }

    /// An [`InstallRecipe::Pip`]'s requirements file: every package, pinned
    /// to its version and hashes, one per line.
    pub fn requirements(&self) -> Option<String> {
        let Self::Pip { packages, .. } = self else {
            return None;
        };
        Some(packages.iter().map(|p| p.requirement() + "\n").collect())
    }

    /// The download of an [`InstallRecipe::Archive`] for `platform`: its
    /// asset (the platform's own, else `any`) and URL.
    pub fn archive_for(&self, platform: &str) -> Option<(&ArchiveAsset, String)> {
        let Self::Archive {
            url_template,
            version,
            assets,
            ..
        } = self
        else {
            return None;
        };
        let asset = assets
            .iter()
            .find(|a| a.platform == platform)
            .or_else(|| assets.iter().find(|a| a.platform == "any"))?;
        let url = url_template
            .replace("{version}", version)
            .replace("{asset}", &asset.asset);
        Some((asset, url))
    }

    /// The version to install with Go `go` ([`parse_go_version`]'s): the
    /// newest of an [`InstallRecipe::GoInstall`]'s `by_go` that it builds.
    /// `Err` with the oldest Go any of them needs when `go` is older than
    /// that; the pinned version when `go` is unknown or the recipe has no
    /// per-Go versions.
    pub fn version_for_go(&self, go: Option<(u32, u32, u32)>) -> Result<&str, &str> {
        let (Self::GoInstall { by_go, .. }, Some(have)) = (self, go) else {
            return Ok(self.version());
        };
        let Some(oldest) = by_go.last() else {
            return Ok(self.version());
        };
        by_go
            .iter()
            .find(|p| parse_go_version(&p.go).is_some_and(|needs| needs <= have))
            .map(|p| p.version.as_str())
            .ok_or(oldest.go.as_str())
    }

    fn summary(&self, runtime: Option<&Runtime>) -> InstallInfo {
        let (method, package) = match self {
            Self::Npm { package, .. } => ("npm", package.clone()),
            Self::Archive { url_template, .. } => ("archive", url_template.clone()),
            Self::GoInstall { module, .. } => ("goInstall", module.clone()),
            Self::Pip { packages, .. } => (
                "pip",
                packages.first().map(|p| p.name.clone()).unwrap_or_default(),
            ),
        };
        InstallInfo {
            method: method.to_owned(),
            package,
            version: self.version().to_owned(),
            runtime: runtime.map(Runtime::describe),
        }
    }
}

/// What a server needs to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    /// `node`, `java`, `go`, `php`.
    pub name: String,
    /// The lowest major version it works with.
    pub min_major: Option<u32>,
    /// The managed runtime (`jdk`, `25`) Coqo installs when the user has
    /// none that qualifies (#687): a missing one then blocks nothing.
    pub provided_by: Option<(String, String)>,
    /// The server runs on it from its `PATH` (`#!/usr/bin/env node`, gopls
    /// calling `go`): when the user has none that qualifies, Coqo's goes
    /// first on the server's `PATH`, and is installed before the server
    /// starts (#688, [`crate::lang::tools`]).
    pub on_path: bool,
}

impl Runtime {
    /// `name`, at least major version `min_major`.
    pub fn new(name: &str, min_major: Option<u32>) -> Self {
        Self {
            name: name.to_owned(),
            min_major,
            provided_by: None,
            on_path: false,
        }
    }

    /// Coqo installs managed runtime `name` at `version` for it when the
    /// user has none ([`crate::runtimes`]).
    pub fn provided_by(mut self, name: &str, version: &str) -> Self {
        self.provided_by = Some((name.to_owned(), version.to_owned()));
        self
    }

    /// Coqo installs managed runtime `name` at `version` when the user has
    /// none that qualifies, and the server runs with its `bin/` first on
    /// its `PATH` ([`Runtime::on_path`]).
    pub fn provided_on_path(mut self, name: &str, version: &str) -> Self {
        self.on_path = true;
        self.provided_by(name, version)
    }

    /// `java >= 25`.
    pub fn describe(&self) -> String {
        match self.min_major {
            Some(m) => format!("{} >= {m}", self.name),
            None => self.name.clone(),
        }
    }
}

/// What a conditional addition looks for in a project
/// ([`ServerDef::only_with`]): a file (`ruff.toml`), or a TOML table in a
/// file (`pyproject.toml#tool.ruff`: the file has a `[tool.ruff]` table).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    /// The file, relative to a project folder.
    pub file: String,
    /// The table's dotted path in it (`tool.ruff`); `None`: the file is
    /// enough.
    pub table: Option<String>,
}

impl Marker {
    /// `file`, or `file#dotted.table`.
    pub fn parse(spec: &str) -> Self {
        let (file, table) = match spec.split_once('#') {
            Some((file, table)) => (file, Some(table).filter(|t| !t.is_empty())),
            None => (spec, None),
        };
        Self {
            file: file.to_owned(),
            table: table.map(str::to_owned),
        }
    }

    /// Whether folder `dir` has it: the file, and its table when there is
    /// one. A file that isn't valid TOML has no table. Blocking (it reads
    /// the file).
    pub fn found_in(&self, dir: &Path) -> bool {
        let path = dir.join(&self.file);
        let Some(table) = &self.table else {
            return path.exists();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        let Ok(doc) = text.parse::<toml::Table>() else {
            return false;
        };
        let mut at = &doc;
        for part in table.split('.') {
            match at.get(part).and_then(toml::Value::as_table) {
                Some(next) => at = next,
                None => return false,
            }
        }
        true
    }
}

impl std::fmt::Display for Marker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.table {
            Some(table) => write!(f, "[{table}] in {}", self.file),
            None => f.write_str(&self.file),
        }
    }
}

/// A language server Coqo knows how to run.
#[derive(Clone, Debug)]
pub struct ServerDef {
    /// Its id (`jdtls`).
    pub id: String,
    /// Its name (`Eclipse JDT Language Server`).
    pub name: String,
    /// Program names to look for on `PATH`, in order.
    pub commands: Vec<String>,
    /// The project's own copies, relative to a project folder
    /// (`node_modules/.bin/vtsls`, `vendor/bin/phpactor`), tried after the
    /// user's setting and before `PATH` (#487).
    pub project_bins: Vec<String>,
    /// A command that prints the program's path (`rustup which
    /// rust-analyzer`), tried after `PATH`.
    pub probe: Option<Vec<String>>,
    /// Arguments.
    pub args: Vec<String>,
    /// Extra environment.
    pub env: Vec<(String, String)>,
    /// The files it serves.
    pub documents: Vec<DocumentFilter>,
    /// Files or folders marking a project root (`pom.xml`).
    pub root_markers: Vec<String>,
    /// Which marked folder is the root.
    pub root_mode: RootMode,
    /// `initializationOptions`.
    pub init_options: Option<Value>,
    /// Its settings: answered to `workspace/configuration` (by section) and
    /// sent with `workspace/didChangeConfiguration` after `initialized`.
    pub settings: Value,
    /// URI schemes of its virtual documents (`jdt`).
    pub virtual_schemes: Vec<String>,
    /// Its own request for a virtual document's text (JDT LS's
    /// `java/classFileContents`); without one, LSP 3.18's
    /// `workspace/textDocumentContent` is tried.
    pub content_request: Option<String>,
    /// Arguments that make it print its version.
    pub version_args: Option<Vec<String>>,
    /// How Coqo could install it.
    pub install: Option<InstallRecipe>,
    /// What it needs to run.
    pub runtime: Option<Runtime>,
    /// How long `initialize` may take (JDT LS imports a Maven build first).
    pub init_timeout: Duration,
    /// Launchers that are not the server: a `PATH` hit that is one of these
    /// programs (followed through symlinks) is skipped. rustup's proxy
    /// `~/.cargo/bin/rust-analyzer` is a link to `rustup` and fails when the
    /// component is not installed; the probe asks rustup instead.
    pub launchers: Vec<String>,
    /// Its own project-root rule, tried before the markers.
    pub root_finder: Option<RootFinder>,
    /// Settings it declares (`lsp.<id>.<key>`).
    pub options: Vec<ServerOption>,
    /// Computes an instance's configuration from its root and options;
    /// without one, [`ServerDef::init_options`] and [`ServerDef::settings`]
    /// are used as they are.
    pub configure: Option<ConfigureFn>,
    /// A formatter the project brings, preferred to the server's own.
    pub formatter: Option<ExternalFormatter>,
    /// How an instance runs; without one, the program found with
    /// [`ServerDef::args`] and [`ServerDef::env`].
    pub launch: Option<LaunchFn>,
    /// The notification that says it has loaded its project.
    pub ready: Option<ReadySignal>,
    /// A notification it is sent after its documents change.
    pub after_sync: Option<AfterSync>,
    /// The ⚡ bolt languages (`typescript`) it runs alongside, as an
    /// addition (a companion): it has no switch of its own, and starts and
    /// stops with those languages' servers (ESLint, Emmet, the HTML/CSS/JSON
    /// servers). Empty: one of a language's alternatives.
    pub companion_of: Vec<String>,
    /// Runs only in a project with one of these (ADR 0049): an instance
    /// starts for a project root only when the root, or a folder above it
    /// within the workspace root, has one ([`ServerDef::runs_at`]). Empty:
    /// in every project.
    pub only_with: Vec<Marker>,
    /// One of a language's alternatives that runs only when the user picks
    /// it (`intellisense.<language>.server`), never under *Automatic*: the
    /// IntelliJ server (ADR 0049).
    pub only_when_picked: bool,
    /// Fixed answers to the server's own requests (`eslint/openDoc`), by
    /// method.
    pub replies: Vec<(String, Value)>,
    /// Where the user's own installs may be, besides `PATH`.
    pub locate: Option<LocateFn>,
    /// Where [`locate`](Self::locate) looks, in words, for the list of
    /// places a missing server was looked for (#515).
    pub known_places: Vec<String>,
    /// Checks that a program found is this server.
    pub accept: Option<AcceptFn>,
    /// Reads its stderr for a build that has expired (#817).
    pub expired: Option<ExpiredFn>,
    /// Turns what it says into a notice for the user.
    pub notice: Option<NoticeFn>,
    /// Turns what it says into a one-click question for the user.
    pub ask: Option<AskFn>,
    /// What an instance needs before it starts (#687).
    pub prepare: Option<PrepareFn>,
    /// What it says it lacks, for Coqo to provide (#687).
    pub remedy: Option<RemedyFn>,
    /// Its first notice stays until [`notice`](Self::notice) clears it or
    /// the server restarts: a later summary ("Gradle sync failed") does not
    /// replace the cause it said first ("needs a JDK 17"). Without it, the
    /// latest notice wins.
    pub notice_keeps_cause: bool,
    /// What the user must bring: Coqo never installs it (its licence is
    /// the user's), and the bolt says this and links its docs instead.
    pub needs: Option<Needs>,
    /// The bolt shows each of its languages as its own row (Java and
    /// Kotlin), all run by its one process per project root; without it, a
    /// server is one row under its first language (TypeScript with
    /// JavaScript).
    pub per_language: bool,
    globs: Arc<Vec<(String, GlobSet)>>,
}

impl ServerDef {
    /// A server `id` named `name`, run as `command`, serving `documents`.
    pub fn new(id: &str, name: &str, command: &str, documents: Vec<DocumentFilter>) -> Self {
        let mut def = Self {
            id: id.to_owned(),
            name: name.to_owned(),
            commands: vec![command.to_owned()],
            project_bins: Vec::new(),
            probe: None,
            args: Vec::new(),
            env: Vec::new(),
            documents,
            root_markers: Vec::new(),
            root_mode: RootMode::Outermost,
            init_options: None,
            settings: Value::Null,
            virtual_schemes: Vec::new(),
            content_request: None,
            version_args: None,
            install: None,
            runtime: None,
            init_timeout: Duration::from_secs(120),
            launchers: Vec::new(),
            root_finder: None,
            options: Vec::new(),
            configure: None,
            formatter: None,
            launch: None,
            ready: None,
            after_sync: None,
            companion_of: Vec::new(),
            only_with: Vec::new(),
            only_when_picked: false,
            replies: Vec::new(),
            locate: None,
            known_places: Vec::new(),
            accept: None,
            expired: None,
            notice: None,
            notice_keeps_cause: false,
            ask: None,
            prepare: None,
            remedy: None,
            needs: None,
            per_language: false,
            globs: Arc::default(),
        };
        def.compile();
        def
    }

    fn compile(&mut self) {
        let globs = self
            .documents
            .iter()
            .map(|d| {
                let mut b = GlobSetBuilder::new();
                for p in &d.patterns {
                    match Glob::new(p) {
                        Ok(g) => {
                            b.add(g);
                        }
                        Err(e) => tracing::warn!(server = %self.id, pattern = %p, error = %e, "a bad file pattern"),
                    }
                }
                (d.language_id.clone(), b.build().unwrap_or_else(|_| GlobSet::empty()))
            })
            .collect();
        self.globs = Arc::new(globs);
    }

    /// With `args`.
    pub fn args(mut self, args: &[&str]) -> Self {
        self.args = args.iter().map(|a| (*a).to_owned()).collect();
        self
    }

    /// Also look for these program names.
    pub fn also(mut self, commands: &[&str]) -> Self {
        self.commands
            .extend(commands.iter().map(|c| (*c).to_owned()));
        self
    }

    /// With root markers.
    pub fn roots(mut self, mode: RootMode, markers: &[&str]) -> Self {
        self.root_mode = mode;
        self.root_markers = markers.iter().map(|m| (*m).to_owned()).collect();
        self
    }

    /// With `initializationOptions`.
    pub fn init_options(mut self, options: Value) -> Self {
        self.init_options = Some(options);
        self
    }

    /// With settings.
    pub fn settings(mut self, settings: Value) -> Self {
        self.settings = settings;
        self
    }

    /// With an environment variable.
    pub fn env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }

    /// With virtual document schemes, fetched with `request` (or LSP's
    /// generic one when `None`).
    pub fn virtual_docs(mut self, schemes: &[&str], request: Option<&str>) -> Self {
        self.virtual_schemes = schemes.iter().map(|s| (*s).to_owned()).collect();
        self.content_request = request.map(str::to_owned);
        self
    }

    /// With a version flag.
    pub fn version_args(mut self, args: &[&str]) -> Self {
        self.version_args = Some(args.iter().map(|a| (*a).to_owned()).collect());
        self
    }

    /// With a probe command.
    pub fn probe(mut self, command: &[&str]) -> Self {
        self.probe = Some(command.iter().map(|a| (*a).to_owned()).collect());
        self
    }

    /// With an install recipe and the runtime it needs.
    pub fn install(mut self, recipe: InstallRecipe, runtime: Option<Runtime>) -> Self {
        self.install = Some(recipe);
        self.runtime = runtime;
        self
    }

    /// The project's own copies of it, relative to a project folder.
    pub fn project_bins(mut self, bins: &[&str]) -> Self {
        self.project_bins = bins.iter().map(|b| (*b).to_owned()).collect();
        self
    }

    /// `PATH` hits that are one of `launchers` are not the server.
    pub fn launchers(mut self, launchers: &[&str]) -> Self {
        self.launchers = launchers.iter().map(|l| (*l).to_owned()).collect();
        self
    }

    /// With its own project-root rule.
    pub fn root_finder(mut self, finder: RootFinder) -> Self {
        self.root_finder = Some(finder);
        self
    }

    /// With options users set.
    pub fn options(mut self, options: Vec<ServerOption>) -> Self {
        self.options = options;
        self
    }

    /// An addition (a companion) of the bolt languages `languages`.
    pub fn companion_of(mut self, languages: &[&str]) -> Self {
        self.companion_of = languages.iter().map(|l| (*l).to_owned()).collect();
        self
    }

    /// Runs only in a project with one of `markers` ([`Marker::parse`]:
    /// `ruff.toml`, `pyproject.toml#tool.ruff`).
    pub fn only_with(mut self, markers: &[&str]) -> Self {
        self.only_with = markers.iter().map(|m| Marker::parse(m)).collect();
        self
    }

    /// Runs only when the user picks it, never under *Automatic*.
    pub fn only_when_picked(mut self) -> Self {
        self.only_when_picked = true;
        self
    }

    /// Answer the server's request `method` with `result`.
    pub fn reply(mut self, method: &str, result: Value) -> Self {
        self.replies.push((method.to_owned(), result));
        self
    }

    /// With a formatter the project brings.
    pub fn formatter(mut self, formatter: ExternalFormatter) -> Self {
        self.formatter = Some(formatter);
        self
    }

    /// With a configure function.
    pub fn configure(mut self, configure: ConfigureFn) -> Self {
        self.configure = Some(configure);
        self
    }

    /// With a launch function.
    pub fn launch(mut self, launch: LaunchFn) -> Self {
        self.launch = Some(launch);
        self
    }

    /// Ready once `method` arrives with `pointer` equal to `value`.
    pub fn ready_when(mut self, method: &str, pointer: &str, value: impl Into<Value>) -> Self {
        self.ready = Some(ReadySignal::new(method, pointer, value));
        self
    }

    /// `method` is sent `delay` after the last `didOpen` or `didChange`.
    pub fn after_sync(mut self, method: &str, delay: Duration) -> Self {
        self.after_sync = Some(AfterSync {
            method: method.to_owned(),
            delay,
        });
        self
    }

    /// Ready once `method` arrives with `pointer` equal to any of `values`.
    pub fn ready_when_any(mut self, method: &str, pointer: &str, values: &[&str]) -> Self {
        let values = values.iter().map(|v| Value::from(*v)).collect();
        self.ready = Some(ReadySignal::any(method, pointer, values));
        self
    }

    /// Where [`locate`](Self::locate) looks, said in words, for the list of
    /// places a missing server was looked for.
    pub fn known_places(mut self, places: &[&str]) -> Self {
        self.known_places = places.iter().map(|p| (*p).to_owned()).collect();
        self
    }

    /// Also look in the user's known install places.
    pub fn locate(mut self, locate: LocateFn) -> Self {
        self.locate = Some(locate);
        self
    }

    /// Skip programs `accept` rejects.
    pub fn accept(mut self, accept: AcceptFn) -> Self {
        self.accept = Some(accept);
        self
    }

    /// A copy that says on stderr that it has expired ([`ExpiredFn`]) is
    /// unusable: not restarted, and skipped when Coqo looks for the server
    /// again (#817).
    pub fn expires(mut self, expired: ExpiredFn) -> Self {
        self.expired = Some(expired);
        self
    }

    /// With notices in its own words.
    pub fn notice(mut self, notice: NoticeFn) -> Self {
        self.notice = Some(notice);
        self
    }

    /// Its first notice stays until it clears it
    /// ([`notice_keeps_cause`](Self::notice_keeps_cause)).
    pub fn keep_first_notice(mut self) -> Self {
        self.notice_keeps_cause = true;
        self
    }

    /// With one-click questions read from what it says.
    pub fn ask(mut self, ask: AskFn) -> Self {
        self.ask = Some(ask);
        self
    }

    /// With what an instance needs before it starts.
    pub fn prepare(mut self, prepare: PrepareFn) -> Self {
        self.prepare = Some(prepare);
        self
    }

    /// With what it lacks read from what it says, for Coqo to provide.
    pub fn remedy(mut self, remedy: RemedyFn) -> Self {
        self.remedy = Some(remedy);
        self
    }

    /// What an instance running `program` needs before it starts
    /// ([`ServerDef::prepare`]); nothing without a prepare function.
    /// Blocking.
    pub fn requirements(
        &self,
        program: &Path,
        cx: &ConfigContext<'_>,
    ) -> Vec<crate::runtimes::Requirement> {
        let mut out: Vec<crate::runtimes::Requirement> = self
            .prepare
            .map(|f| f(self, program, cx))
            .unwrap_or_default();
        let path = std::env::var_os("PATH");
        out.extend(crate::lang::tools::requirements(self, path.as_deref()));
        out
    }

    /// Whether an instance may need something provided before it starts:
    /// a [`ServerDef::prepare`] function, or a runtime Coqo puts on its
    /// `PATH` ([`Runtime::on_path`]).
    pub fn may_need(&self) -> bool {
        self.prepare.is_some() || self.runtime.as_ref().is_some_and(|r| r.on_path)
    }

    /// The user brings it: `label`, and its docs at `url`.
    pub fn needs(mut self, label: &str, url: &str) -> Self {
        self.needs = Some(Needs {
            label: label.to_owned(),
            url: url.to_owned(),
        });
        self
    }

    /// One bolt row per language it serves.
    pub fn per_language(mut self) -> Self {
        self.per_language = true;
        self
    }

    /// How an instance runs `program` ([`ServerDef::launch`]'s answer, else
    /// the program with the static arguments). Blocking.
    ///
    /// # Errors
    ///
    /// Why the server cannot run, from its launch function.
    pub fn launched(&self, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
        let launch = match self.launch {
            Some(f) => f(self, program, cx)?,
            None => Launch {
                program: program.to_path_buf(),
                args: self.args.clone(),
                env: self.env.clone(),
            },
        };
        // Coqo's Node.js or Go, when the server runs on it (#688).
        if self.runtime.as_ref().is_some_and(|r| r.on_path) {
            let path = std::env::var_os("PATH");
            return Ok(crate::lang::tools::with_runtime_path(
                self,
                launch,
                cx.data_dir,
                path.as_deref(),
            ));
        }
        Ok(launch)
    }

    /// Its configuration for one instance: [`ServerDef::configure`]'s, else
    /// the static options and settings.
    pub fn configured(&self, cx: &ConfigContext<'_>) -> Configured {
        match self.configure {
            Some(f) => f(self, cx),
            None => Configured {
                init_options: self.init_options.clone(),
                settings: self.settings.clone(),
            },
        }
    }

    /// The language id of `path` if this server serves it.
    pub fn language_of(&self, path: &Path) -> Option<&str> {
        let name = path.file_name()?;
        self.globs
            .iter()
            .find(|(_, set)| set.is_match(name))
            .map(|(lang, _)| lang.as_str())
    }

    /// Every language id it serves.
    pub fn languages(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .documents
            .iter()
            .map(|d| d.language_id.clone())
            .collect();
        out.dedup();
        out
    }

    /// What [`InstallInfo`] the protocol shows.
    pub fn install_info(&self) -> Option<InstallInfo> {
        self.install
            .as_ref()
            .map(|r| r.summary(self.runtime.as_ref()))
    }

    /// The project root of `file` in workspace root `top`: the nearest or
    /// outermost folder from the file's up to `top` holding a root marker,
    /// else `top`.
    pub fn project_root(&self, file: &Path, top: &Path) -> PathBuf {
        if let Some(root) = self.root_finder.and_then(|f| f(file, top)) {
            return root;
        }
        let mut found = None;
        let mut dir = file.parent();
        while let Some(d) = dir {
            if !d.starts_with(top) {
                break;
            }
            if self.root_markers.iter().any(|m| d.join(m).exists()) {
                found = Some(d.to_path_buf());
                if self.root_mode == RootMode::Nearest {
                    break;
                }
            }
            if d == top {
                break;
            }
            dir = d.parent();
        }
        found.unwrap_or_else(|| top.to_path_buf())
    }

    /// Its settings section `section` (`java.format`), or all of them.
    pub fn setting(&self, section: Option<&str>) -> Value {
        settings_section(&self.settings, section)
    }

    /// Whether it runs in the project at `root`, in workspace root `top`:
    /// always, unless it has [`only_with`](Self::only_with) markers; then
    /// when `root`, or a folder above it up to `top`, has one. Blocking (it
    /// may read files).
    pub fn runs_at(&self, root: &Path, top: &Path) -> bool {
        if self.only_with.is_empty() {
            return true;
        }
        let mut dir = Some(root);
        while let Some(d) = dir {
            if self.only_with.iter().any(|m| m.found_in(d)) {
                return true;
            }
            if d == top || !d.starts_with(top) {
                break;
            }
            dir = d.parent();
        }
        false
    }
}

/// The servers Coqo knows, in priority order: for single answers (hover,
/// formatting) the first that serves a file wins. A language with several
/// alternatives declares their order
/// ([`declare_alternatives`](Self::declare_alternatives)).
#[derive(Clone, Debug, Default)]
pub struct Registry {
    servers: Vec<Arc<ServerDef>>,
    /// Each language's alternatives, in order, by language.
    alternatives: Vec<(String, Vec<String>)>,
}

impl Registry {
    /// No servers.
    pub fn empty() -> Self {
        Self::default()
    }

    /// The built-in definitions, with their languages' alternatives.
    pub fn builtin() -> Self {
        let mut r = Self::empty();
        for def in builtin_defs() {
            r.add(def);
        }
        for (language, servers) in crate::lang::alternatives() {
            r.declare_alternatives(language, servers);
        }
        r
    }

    /// Add `def` (replacing a server with its id).
    pub fn add(&mut self, def: ServerDef) {
        let def = Arc::new(def);
        match self.servers.iter_mut().find(|d| d.id == def.id) {
            Some(slot) => *slot = def,
            None => self.servers.push(def),
        }
    }

    /// Declare `language`'s alternatives, in order: under *Automatic* the
    /// first one installed runs (ADR 0049). Replaces an earlier
    /// declaration.
    pub fn declare_alternatives(&mut self, language: &str, servers: &[&str]) {
        let servers: Vec<String> = servers.iter().map(|s| (*s).to_owned()).collect();
        match self.alternatives.iter_mut().find(|(l, _)| l == language) {
            Some(slot) => slot.1 = servers,
            None => self.alternatives.push((language.to_owned(), servers)),
        }
    }

    /// `language`'s declared alternatives, in order.
    pub fn alternatives(&self, language: &str) -> Option<&[String]> {
        self.alternatives
            .iter()
            .find(|(l, _)| l == language)
            .map(|(_, s)| s.as_slice())
    }

    /// Every server, in order.
    pub fn all(&self) -> &[Arc<ServerDef>] {
        &self.servers
    }

    /// The server `id`.
    pub fn get(&self, id: &str) -> Option<&Arc<ServerDef>> {
        self.servers.iter().find(|d| d.id == id)
    }

    /// The servers that serve `path`, with its language id for each.
    pub fn for_file(&self, path: &Path) -> Vec<(Arc<ServerDef>, String)> {
        self.servers
            .iter()
            .filter_map(|d| Some((Arc::clone(d), d.language_of(path)?.to_owned())))
            .collect()
    }
}

fn builtin_defs() -> Vec<ServerDef> {
    vec![
        crate::lang::web::vtsls(),
        crate::lang::web::eslint(),
        crate::lang::web::html(),
        crate::lang::web::css(),
        crate::lang::web::json(),
        crate::lang::web::emmet(),
        // The free JVM servers before the IntelliJ server, which runs only
        // when picked (ADR 0049): when both run, a Java file's single
        // answers come from JDT LS.
        crate::lang::java::server(),
        crate::lang::kotlin::server(),
        crate::lang::intellij::server(),
        crate::lang::php::phpactor(),
        crate::lang::php::intelephense(),
        crate::lang::go::server(),
        crate::lang::rust::server(),
        crate::lang::python::basedpyright(),
        crate::lang::python::pyright(),
        crate::lang::python::ruff(),
    ]
}

/// How a server's command resolved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolution {
    /// The program, if found.
    pub program: Option<PathBuf>,
    /// Where it was found.
    pub source: Option<CommandSource>,
    /// A managed install's version.
    pub version: Option<String>,
    /// What was tried, in order.
    pub tried: Vec<String>,
    /// Copies found that have expired ([`Lookup::expired`]), in the order
    /// found: skipped, unless one is the user's setting or Coqo's own
    /// install, which is then [`program`](Self::program) and must not run
    /// ([`runs_expired`](Self::runs_expired)).
    pub expired: Vec<PathBuf>,
}

impl Resolution {
    /// Whether nothing was found.
    pub fn is_missing(&self) -> bool {
        self.program.is_none()
    }

    /// Whether the program found has expired: the user's setting names it,
    /// so nothing replaces it silently, or it is Coqo's own install, which
    /// only a newer Coqo updates.
    pub fn runs_expired(&self) -> bool {
        self.program
            .as_ref()
            .is_some_and(|p| self.expired.contains(p))
    }

    /// What to say about its expired copies (#817), if any
    /// ([`expired_note`]).
    pub fn expired_note(&self, def: &ServerDef) -> Option<(String, bool)> {
        expired_note(&def.id, &self.expired, self.program.as_deref(), self.source)
    }
}

/// What a server's row says about its expired copies (#817), from the
/// copies found that expired, the program in use and where it was found:
/// `(text, in_use)`, `in_use` being whether the program in use is one of
/// them (then it can't run). `None` when none expired.
///
/// - Yours, named by the setting: "Your kotlin-lsp at <path> has expired:
///   update it, or clear lsp.kotlin-lsp.command."
/// - Coqo's own: "Coqo's kotlin-lsp has expired: update Coqo."
/// - Another runs instead: "Your kotlin-lsp at <path> has expired; using
///   Coqo's." (or "; using <path>.")
/// - None runs: "Your kotlin-lsp at <path> has expired."
pub fn expired_note(
    id: &str,
    expired: &[PathBuf],
    program: Option<&Path>,
    source: Option<CommandSource>,
) -> Option<(String, bool)> {
    let first = expired.first()?;
    if let Some(p) = program.filter(|p| expired.iter().any(|e| e == p)) {
        let text = match source {
            Some(CommandSource::User) => format!(
                "Your {id} at {} has expired: update it, or clear {}.",
                p.display(),
                setting_key(id)
            ),
            Some(CommandSource::Managed) => format!("Coqo's {id} has expired: update Coqo."),
            _ => format!("{id} at {} has expired: update it.", p.display()),
        };
        return Some((text, true));
    }
    let text = match (program, source) {
        (Some(_), Some(CommandSource::Managed)) => {
            format!(
                "Your {id} at {} has expired; using Coqo's.",
                first.display()
            )
        }
        (Some(p), _) => format!(
            "Your {id} at {} has expired; using {}.",
            first.display(),
            p.display()
        ),
        (None, _) => format!("Your {id} at {} has expired.", first.display()),
    };
    Some((text, false))
}

/// Where to look for a server's command.
#[derive(Clone, Debug, Default)]
pub struct Lookup {
    /// The user's `lsp.<id>.command`, if set.
    pub user: Option<String>,
    /// `PATH` to search (the daemon's when `None`).
    pub path: Option<OsString>,
    /// `<data>/language-servers`, where Coqo installs servers (#452).
    pub managed: Option<PathBuf>,
    /// Run the server's probe command (off in tests).
    pub probe: bool,
    /// The user's home folder, for [`ServerDef::locate`]; `None`: known
    /// places are not looked in (tests and tools).
    pub home: Option<PathBuf>,
    /// Project folders for [`ServerDef::project_bins`], nearest first: a
    /// server's root and the folders above it, up to the workspace root.
    pub project: Vec<PathBuf>,
    /// Programs that said their build has expired ([`ServerDef::expired`],
    /// #817), as they were found. A copy that is one of them (following
    /// symlinks) is skipped for the next, unless the user's setting names
    /// it or it is Coqo's own install ([`Resolution::expired`]).
    pub expired: Vec<PathBuf>,
}

impl Lookup {
    /// Whether `program` is one of the copies that expired, following
    /// symlinks: a Homebrew link and the file it points at are one copy.
    fn has_expired(&self, program: &Path) -> bool {
        if self.expired.is_empty() {
            return false;
        }
        let real = std::fs::canonicalize(program).ok();
        self.expired
            .iter()
            .any(|e| e == program || (real.is_some() && std::fs::canonicalize(e).ok() == real))
    }
}

/// Whether `program` has expired ([`Lookup::expired`]): then it is noted
/// in `r` and skipped.
fn skip_expired(lookup: &Lookup, program: &Path, r: &mut Resolution) -> bool {
    if !lookup.has_expired(program) {
        return false;
    }
    r.tried
        .push(format!("{}: skipped, it has expired", program.display()));
    r.expired.push(program.to_path_buf());
    true
}

/// The first of `def`'s project bins in `folders` (nearest first) that is
/// an executable file.
pub fn project_bin(def: &ServerDef, folders: &[PathBuf]) -> Option<PathBuf> {
    folders
        .iter()
        .flat_map(|f| def.project_bins.iter().map(move |b| f.join(b)))
        .find(|p| is_executable(p))
}

fn on_path(name: &str, path: Option<&OsString>) -> Option<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    match path {
        Some(p) => which::which_in(name, Some(p), cwd).ok(),
        None => which::which(name).ok(),
    }
}

/// Every `name` on `path`, in order.
fn on_path_all(name: &str, path: Option<&OsString>) -> Vec<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let found = match path {
        Some(p) => which::which_in_all(name, Some(p), cwd).map(Iterator::collect),
        None => which::which_all(name).map(Iterator::collect),
    };
    found.unwrap_or_default()
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Which of `def`'s launchers `program` is, following symlinks.
fn launcher_of<'a>(def: &'a ServerDef, program: &Path) -> Option<&'a str> {
    if def.launchers.is_empty() {
        return None;
    }
    let real = std::fs::canonicalize(program).ok()?;
    let name = real.file_name()?.to_str()?;
    def.launchers
        .iter()
        .find(|l| name == l.as_str())
        .map(String::as_str)
}

/// Whether `def` takes `program`; a rejection is noted in `r.tried`.
fn accepted(def: &ServerDef, program: &Path, r: &mut Resolution) -> bool {
    match def.accept.map(|f| f(program)) {
        Some(Err(why)) => {
            r.tried
                .push(format!("{}: skipped, {why}", program.display()));
            false
        }
        _ => true,
    }
}

/// Resolve `def`'s command: the user's override, then the project's own
/// copy ([`ServerDef::project_bins`]), then `PATH` (and its probe), then the user's installs in known places, then the managed
/// install folder; a program [`ServerDef::accept`] rejects is skipped, and
/// so is one that has expired ([`Lookup::expired`]) unless the setting
/// names it or it is Coqo's own. Blocking (it may stat files and run the probe): call it off the async
/// workers.
pub fn resolve(def: &ServerDef, lookup: &Lookup) -> Resolution {
    let mut r = Resolution::default();
    if let Some(user) = lookup
        .user
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        let found = if user.contains('/') {
            let p = PathBuf::from(user);
            is_executable(&p).then_some(p)
        } else {
            on_path(user, lookup.path.as_ref())
        };
        r.tried
            .push(format!("setting {} = {user}", setting_key(&def.id)));
        if let Some(p) = found.filter(|p| accepted(def, p, &mut r)) {
            // Expired, it is still the user's pick: said, never replaced
            // behind their back.
            if lookup.has_expired(&p) {
                r.expired.push(p.clone());
            }
            r.program = Some(p);
            r.source = Some(CommandSource::User);
            return r;
        }
    }
    if !def.project_bins.is_empty() && !lookup.project.is_empty() {
        r.tried
            .push(format!("{} in the project", def.project_bins.join(", ")));
        for folder in &lookup.project {
            for bin in &def.project_bins {
                let p = folder.join(bin);
                if is_executable(&p)
                    && !skip_expired(lookup, &p, &mut r)
                    && accepted(def, &p, &mut r)
                {
                    r.program = Some(p);
                    r.source = Some(CommandSource::Project);
                    return r;
                }
            }
        }
    }
    for name in &def.commands {
        r.tried.push(format!("{name} on PATH"));
        for p in on_path_all(name, lookup.path.as_ref()) {
            if let Some(launcher) = launcher_of(def, &p) {
                r.tried
                    .push(format!("{} is {launcher}'s proxy: skipped", p.display()));
                break;
            }
            // A program it rejects, or one that expired, may be followed by
            // the right one.
            if skip_expired(lookup, &p, &mut r) || !accepted(def, &p, &mut r) {
                continue;
            }
            r.program = Some(p);
            r.source = Some(CommandSource::Path);
            return r;
        }
    }
    if lookup.probe
        && let Some(probe) = &def.probe
        && let Some((program, args)) = probe.split_first()
    {
        r.tried.push(probe.join(" "));
        let out = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        if let Ok(out) = out
            && out.status.success()
        {
            let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if is_executable(&p) && !skip_expired(lookup, &p, &mut r) {
                r.program = Some(p);
                r.source = Some(CommandSource::Path);
                return r;
            }
        }
    }
    if let (Some(home), Some(locate)) = (&lookup.home, def.locate) {
        if def.known_places.is_empty() {
            r.tried.push(format!("{}'s known install places", def.name));
        } else {
            r.tried.extend(def.known_places.iter().cloned());
        }
        for p in locate(home) {
            if is_executable(&p) && !skip_expired(lookup, &p, &mut r) && accepted(def, &p, &mut r) {
                r.program = Some(p);
                r.source = Some(CommandSource::Known);
                return r;
            }
        }
    }
    if let (Some(managed), Some(recipe)) = (&lookup.managed, &def.install) {
        let pinned = managed
            .join(&def.id)
            .join(recipe.version())
            .join(recipe.entry());
        r.tried.push(pinned.display().to_string());
        // The version in use (an update, or a rollback), else the pinned
        // one, else the newest still there; never a staging folder.
        let found = crate::managed::pick(managed, &def.id, recipe.version(), &recipe.entry());
        if let Some((version, p)) = found {
            // Expired, it is still Coqo's: installing again would fetch the
            // same build, so the row says to update Coqo instead.
            if lookup.has_expired(&p) {
                r.expired.push(p.clone());
            }
            r.program = Some(p);
            r.source = Some(CommandSource::Managed);
            r.version = Some(version);
            return r;
        }
    }
    r
}

/// Run `program` with `def`'s version arguments and return the first line
/// it prints, waiting at most two seconds. Blocking.
pub fn probe_version(def: &ServerDef, program: &Path) -> Option<String> {
    let args = def.version_args.as_ref()?;
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// kotlin-lsp is loaded once its import is over, as the IntelliJ
    /// server; its endless background progress is not loading (#520).
    #[test]
    fn kotlin_lsp_is_ready_when_its_import_is_over() {
        let def = builtin_defs()
            .into_iter()
            .find(|d| d.id == "kotlin-lsp")
            .unwrap();
        let ready = def.ready.as_ref().expect("a ready signal");
        let state = crate::lang::intellij::IMPORT_STATE;
        for phase in ["FINISHED", "FAILED", "CANCELLED"] {
            assert!(ready.matches(state, &json!({ "phase": phase })), "{phase}");
        }
        assert!(!ready.matches(state, &json!({ "phase": "IN_PROGRESS" })));
    }

    #[test]
    fn files_route_to_their_servers() {
        let r = Registry::builtin();
        let ids = |p: &str| -> Vec<String> {
            r.for_file(Path::new(p))
                .into_iter()
                .map(|(d, lang)| format!("{}:{lang}", d.id))
                .collect()
        };
        assert_eq!(
            ids("/w/src/App.tsx"),
            [
                "vtsls:typescriptreact",
                "eslint:typescriptreact",
                "emmet:typescriptreact"
            ]
        );
        assert_eq!(
            ids("/w/src/Main.java"),
            ["jdtls:java", "intellij-server:java"]
        );
        assert_eq!(
            ids("/w/src/Main.kt"),
            ["kotlin-lsp:kotlin", "intellij-server:kotlin"]
        );
        assert_eq!(ids("/w/a.php"), ["phpactor:php", "intelephense:php"]);
        assert_eq!(ids("/w/main.go"), ["gopls:go"]);
        assert_eq!(ids("/w/src/lib.rs"), ["rust-analyzer:rust"]);
        assert!(ids("/w/README.md").is_empty());
    }

    #[test]
    fn project_roots_follow_markers() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        std::fs::create_dir_all(top.join("svc/src/main/java")).unwrap();
        std::fs::write(top.join("pom.xml"), "").unwrap();
        std::fs::write(top.join("svc/pom.xml"), "").unwrap();
        let file = top.join("svc/src/main/java/A.java");
        let jdt = Registry::builtin().get("jdtls").unwrap().as_ref().clone();
        assert_eq!(jdt.project_root(&file, top), top);
        let nearest = jdt.roots(RootMode::Nearest, &["pom.xml"]);
        assert_eq!(nearest.project_root(&file, top), top.join("svc"));
        let none = ServerDef::new("x", "x", "x", vec![]).roots(RootMode::Nearest, &["nope"]);
        assert_eq!(none.project_root(&file, top), top);
    }

    #[test]
    fn commands_resolve_user_then_path_then_managed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let managed = dir.path().join("language-servers");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = |p: &Path| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let def = Registry::builtin().get("gopls").unwrap().as_ref().clone();
        let mut lookup = Lookup {
            user: None,
            path: Some(bin.clone().into_os_string()),
            managed: Some(managed.clone()),
            probe: false,
            home: None,
            project: Vec::new(),
            expired: Vec::new(),
        };
        let r = resolve(&def, &lookup);
        assert!(r.is_missing());
        assert_eq!(r.tried.len(), 2, "{:?}", r.tried);

        exe(&managed.join("gopls/v0.24.0/gopls"));
        let r = resolve(&def, &lookup);
        assert_eq!(r.source, Some(CommandSource::Managed));
        assert_eq!(r.version.as_deref(), Some("v0.24.0"));

        exe(&bin.join("gopls"));
        assert_eq!(resolve(&def, &lookup).source, Some(CommandSource::Path));

        let mine = dir.path().join("my-gopls");
        exe(&mine);
        lookup.user = Some(mine.display().to_string());
        let r = resolve(&def, &lookup);
        assert_eq!(r.source, Some(CommandSource::User));
        assert_eq!(r.program.as_deref(), Some(mine.as_path()));

        // A user command that is not there falls through, and says so.
        lookup.user = Some("/nope/gopls".into());
        let r = resolve(&def, &lookup);
        assert_eq!(r.source, Some(CommandSource::Path));
        assert!(r.tried[0].contains("lsp.gopls.command"));
    }

    /// Alternatives are declared per language, in order, with the IntelliJ
    /// server last and only when picked (ADR 0049).
    #[test]
    fn languages_declare_their_alternatives() {
        let r = Registry::builtin();
        let alts = |l: &str| r.alternatives(l).map(<[String]>::to_vec);
        assert_eq!(
            alts("java").unwrap(),
            ["jdtls", "intellij-server"],
            "JDT LS by default"
        );
        assert_eq!(alts("kotlin").unwrap(), ["kotlin-lsp", "intellij-server"]);
        assert_eq!(alts("php").unwrap(), ["phpactor", "intelephense"]);
        assert_eq!(alts("go"), None, "one server: nothing to declare");
        for l in ["java", "kotlin", "php"] {
            for id in r.alternatives(l).unwrap() {
                assert!(r.get(id).is_some(), "{l}: {id} is registered");
            }
        }
        let picked_only: Vec<&str> = r
            .all()
            .iter()
            .filter(|d| d.only_when_picked)
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(picked_only, ["intellij-server"]);
        // The default of each language Coqo can install.
        for id in ["jdtls", "kotlin-lsp", "phpactor"] {
            assert!(r.get(id).unwrap().install.is_some(), "{id}");
        }
    }

    #[test]
    fn markers_are_files_or_toml_tables() {
        assert_eq!(
            Marker::parse("ruff.toml"),
            Marker {
                file: "ruff.toml".into(),
                table: None
            }
        );
        let table = Marker::parse("pyproject.toml#tool.ruff");
        assert_eq!(table.file, "pyproject.toml");
        assert_eq!(table.table.as_deref(), Some("tool.ruff"));
        assert_eq!(table.to_string(), "[tool.ruff] in pyproject.toml");
        assert_eq!(Marker::parse("a.toml#").table, None);

        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let file = Marker::parse("ruff.toml");
        assert!(!file.found_in(d) && !table.found_in(d));
        std::fs::write(d.join("ruff.toml"), "").unwrap();
        assert!(file.found_in(d));
        std::fs::write(d.join("pyproject.toml"), "[project]\nname = \"x\"\n").unwrap();
        assert!(!table.found_in(d), "no [tool.ruff]");
        std::fs::write(d.join("pyproject.toml"), "[tool]\nruff = 1\n").unwrap();
        assert!(!table.found_in(d), "a value, not a table");
        std::fs::write(d.join("pyproject.toml"), "[tool.ruff.lint]\nselect = []\n").unwrap();
        assert!(table.found_in(d), "a table under it makes it a table too");
        std::fs::write(d.join("pyproject.toml"), "[tool.ruff\n").unwrap();
        assert!(!table.found_in(d), "not TOML");
    }

    /// A conditional addition runs at a root with a marker, or under a
    /// folder with one, within the workspace root.
    #[test]
    fn a_conditional_addition_runs_only_where_a_marker_is() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("ws");
        let app = top.join("packages/app");
        std::fs::create_dir_all(&app).unwrap();
        let plain = ServerDef::new("x", "x", "x", vec![]);
        assert!(plain.runs_at(&app, &top), "no markers: everywhere");
        let def = plain.only_with(&["ruff.toml", "pyproject.toml#tool.ruff"]);
        assert!(!def.runs_at(&app, &top));
        // Above the workspace root does not count.
        std::fs::write(dir.path().join("ruff.toml"), "").unwrap();
        assert!(!def.runs_at(&app, &top));
        std::fs::write(app.join("pyproject.toml"), "[project]\n").unwrap();
        assert!(!def.runs_at(&app, &top));
        std::fs::write(top.join("pyproject.toml"), "[tool.ruff]\n").unwrap();
        assert!(def.runs_at(&app, &top), "from a folder above");
        assert!(def.runs_at(&top, &top));
        std::fs::remove_file(top.join("pyproject.toml")).unwrap();
        std::fs::write(app.join("ruff.toml"), "").unwrap();
        assert!(def.runs_at(&app, &top));
        assert!(!def.runs_at(&top, &top), "only the package has one");
    }

    #[test]
    fn settings_sections_resolve() {
        let def = ServerDef::new("x", "x", "x", vec![])
            .settings(json!({"java": {"format": {"on": true}}}));
        assert_eq!(def.setting(Some("java.format")), json!({"on": true}));
        assert_eq!(def.setting(Some("java.nope")), Value::Null);
        assert_eq!(def.setting(None), def.settings);
    }

    #[test]
    fn a_project_bin_wins_over_path_and_loses_to_the_setting() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = |p: &Path| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let bin = dir.path().join("bin");
        let repo = dir.path().join("repo");
        let app = repo.join("packages/app");
        for (id, name, local) in [
            ("vtsls", "vtsls", "node_modules/.bin/vtsls"),
            ("phpactor", "phpactor", "vendor/bin/phpactor"),
        ] {
            let def = Registry::builtin().get(id).unwrap().as_ref().clone();
            exe(&bin.join(name));
            let mut lookup = Lookup {
                path: Some(bin.clone().into_os_string()),
                project: vec![app.clone(), repo.join("packages"), repo.clone()],
                ..Lookup::default()
            };
            assert_eq!(resolve(&def, &lookup).source, Some(CommandSource::Path));
            // The repository's copy, found from a package below it.
            exe(&repo.join(local));
            let r = resolve(&def, &lookup);
            assert_eq!(r.source, Some(CommandSource::Project), "{id}");
            assert_eq!(r.program, Some(repo.join(local)));
            // The nearest one wins.
            exe(&app.join(local));
            assert_eq!(resolve(&def, &lookup).program, Some(app.join(local)));
            // The user's setting still comes first.
            lookup.user = Some(bin.join(name).display().to_string());
            assert_eq!(resolve(&def, &lookup).source, Some(CommandSource::User));
        }
    }

    /// An expired kotlin-lsp on `PATH` (#817), a Homebrew link to the file
    /// that said so, is skipped for the next copy and then Coqo's own; the
    /// user's setting and Coqo's own are kept and said to have expired.
    #[test]
    fn an_expired_copy_is_skipped_unless_it_is_the_setting_or_coqos() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = |p: &Path| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let def = Registry::builtin()
            .get("kotlin-lsp")
            .unwrap()
            .as_ref()
            .clone();
        let cellar = dir.path().join("Cellar/kotlin-lsp/262/kotlin-lsp.sh");
        exe(&cellar);
        let brew = dir.path().join("brew");
        std::fs::create_dir_all(&brew).unwrap();
        std::os::unix::fs::symlink(&cellar, brew.join("kotlin-lsp")).unwrap();
        let other = dir.path().join("other");
        exe(&other.join("kotlin-lsp"));
        let managed = dir.path().join("language-servers");
        let mut lookup = Lookup {
            path: Some(std::env::join_paths([&brew, &other]).unwrap()),
            managed: Some(managed.clone()),
            ..Lookup::default()
        };
        assert_eq!(
            resolve(&def, &lookup).program,
            Some(brew.join("kotlin-lsp"))
        );

        // The file the link leads to said it: the link is that copy.
        lookup.expired = vec![cellar.clone()];
        let r = resolve(&def, &lookup);
        assert_eq!(r.program, Some(other.join("kotlin-lsp")));
        assert_eq!(r.expired, [brew.join("kotlin-lsp")]);
        assert!(!r.runs_expired());
        assert!(
            r.tried
                .iter()
                .any(|t| t.ends_with("kotlin-lsp: skipped, it has expired")),
            "{:?}",
            r.tried
        );
        let (note, in_use) = r.expired_note(&def).unwrap();
        assert!(!in_use);
        assert_eq!(
            note,
            format!(
                "Your kotlin-lsp at {} has expired; using {}.",
                brew.join("kotlin-lsp").display(),
                other.join("kotlin-lsp").display()
            )
        );

        // Nothing else on PATH: Coqo's own, once installed.
        lookup.path = Some(brew.clone().into_os_string());
        let r = resolve(&def, &lookup);
        assert!(r.is_missing());
        assert_eq!(
            r.expired_note(&def).unwrap().0,
            format!(
                "Your kotlin-lsp at {} has expired.",
                brew.join("kotlin-lsp").display()
            )
        );
        let recipe = def.install.as_ref().unwrap();
        let ours = managed
            .join("kotlin-lsp")
            .join(recipe.version())
            .join(recipe.entry());
        exe(&ours);
        let r = resolve(&def, &lookup);
        assert_eq!(
            (r.program.as_deref(), r.source),
            (Some(ours.as_path()), Some(CommandSource::Managed))
        );
        assert_eq!(
            r.expired_note(&def).unwrap().0,
            format!(
                "Your kotlin-lsp at {} has expired; using Coqo's.",
                brew.join("kotlin-lsp").display()
            )
        );

        // Named by the setting, it stays: it doesn't run, and says why.
        lookup.user = Some(cellar.display().to_string());
        let r = resolve(&def, &lookup);
        assert_eq!(r.source, Some(CommandSource::User));
        assert!(r.runs_expired());
        let (note, in_use) = r.expired_note(&def).unwrap();
        assert!(in_use);
        assert!(
            note.contains("update it, or clear lsp.kotlin-lsp.command"),
            "{note}"
        );

        // Coqo's own expired too: installing it again would fetch the
        // same build, so it stays, and says to update Coqo.
        lookup.user = None;
        lookup.expired.push(ours.clone());
        let r = resolve(&def, &lookup);
        assert_eq!(r.source, Some(CommandSource::Managed));
        assert!(r.runs_expired());
        assert_eq!(
            r.expired_note(&def).unwrap().0,
            "Coqo's kotlin-lsp has expired: update Coqo."
        );

        // Nothing expired: nothing said.
        assert_eq!(resolve(&def, &Lookup::default()).expired_note(&def), None);
    }
}
