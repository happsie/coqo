// SPDX-License-Identifier: Apache-2.0

//! Rust: [rust-analyzer](https://rust-analyzer.github.io/) (MIT/Apache-2.0),
//! issue #453.
//!
//! - **Command.** The user's `lsp.rust-analyzer.command`, then
//!   `rust-analyzer` on `PATH` (but not rustup's proxy: `~/.cargo/bin/rust-analyzer`
//!   is a link to `rustup` that fails when the component is not installed),
//!   then `rustup which rust-analyzer` (the toolchain's component), then
//!   Coqo's managed copy of the official release (#452).
//! - **Project roots** follow Cargo: a file's package is the nearest
//!   `Cargo.toml` above it, and its workspace is the nearest manifest at or
//!   above that one with a `[workspace]` table, else the package itself. A
//!   nested Cargo workspace (a fixture inside a repository) is its own
//!   root, as Cargo sees it. A `rust-project.json` (a non-Cargo build) nearer
//!   than any manifest is a root too.
//! - **Options** (`lsp.rust-analyzer.*`): `check_command` (`check` or
//!   `clippy`, what flycheck runs on save), `features` and `all_features`,
//!   and `target_dir` (user-only).
//! - **Target dir.** By default rust-analyzer builds (build scripts, proc
//!   macros, flycheck) in `<data>/rust-analyzer-target/<project>-<hash>`, so
//!   it never waits on, or invalidates, the user's own `cargo build` and its
//!   `target/` lock. `target_dir = "shared"` uses the project's own target
//!   dir; any other value is a path.
//! - **Diagnostics.** rust-analyzer's own diagnostics and flycheck's
//!   (`cargo check`/`clippy` on save) both arrive as LSP diagnostics, so
//!   they count in the problems panel (#50).
//! - **Navigation** into std (`rust-src`) and dependencies (the cargo
//!   registry) gives `External` targets, opened read-only (#451). Std needs
//!   the `rust-src` component or `RUST_SRC_PATH`: when the project's
//!   toolchain has no `rust-src` and rustup manages it, Coqo adds it
//!   (`rustup component add rust-src`, run in the project so it is for the
//!   project's toolchain) before rust-analyzer starts, so std just works
//!   (#623).
//! - **Inlay hints** wait for the editor's inline virtual text (#133); the
//!   client does not ask for them until then.
//! - **Ready and healthy** (#522): Coqo asks for `experimental/serverStatus`.
//!   The instance is ready once it is `quiescent` (the project loaded), and
//!   a `warning` or `error` health becomes its notice, in rust-analyzer's
//!   words ("Failed to load workspaces: rustup could not choose a version
//!   of cargo…"), until an `ok` status. Without it, a project that failed
//!   to load showed "indexed" and every click found nothing.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::registry::{
    ArchiveAsset, ArchiveFormat, ConfigContext, Configured, DocumentFilter, InstallRecipe, Launch,
    OptionKind, RootMode, Said, ServerDef, ServerOption,
};

/// The server's id.
pub const ID: &str = "rust-analyzer";
/// The pinned release (a weekly tag of rust-lang/rust-analyzer).
pub const VERSION: &str = "2026-11-23";

/// `lsp.rust-analyzer.check_command`: `check` or `clippy`.
pub const CHECK_COMMAND: &str = "check_command";
/// `lsp.rust-analyzer.features`: Cargo features to enable.
pub const FEATURES: &str = "features";
/// `lsp.rust-analyzer.all_features`: enable every feature.
pub const ALL_FEATURES: &str = "all_features";
/// `lsp.rust-analyzer.target_dir`: empty (Coqo's own folder), `shared`, or
/// a path.
pub const TARGET_DIR: &str = "target_dir";

/// rust-analyzer's status notification (`experimental.serverStatusNotification`).
pub const SERVER_STATUS: &str = "experimental/serverStatus";

/// The folder under Coqo's data folder holding rust-analyzer's target dirs.
pub const TARGET_FOLDER: &str = "rust-analyzer-target";

/// Release assets per platform with their SHA-256 and size, as GitHub
/// publishes them (ADR 0045).
const ASSETS: &[(&str, &str, &str, u64)] = &[
    (
        "linux-x64",
        "rust-analyzer-x86_64-unknown-linux-gnu.gz",
        "99748126069cc1360e2729e45ae7b563a2b885def41c0d600de8e5977a7adf13",
        15_737_791,
    ),
    (
        "linux-arm64",
        "rust-analyzer-aarch64-unknown-linux-gnu.gz",
        "cf7e9c2cd34540da92473d47f0866c9515425da01116e7aaca988c9b19408285",
        15_161_142,
    ),
    (
        "darwin-x64",
        "rust-analyzer-x86_64-apple-darwin.gz",
        "4673e51749f937567b77813ef12621b6e11e6ba9c1b591c58f8a98fbbc9f5bac",
        15_030_141,
    ),
    (
        "darwin-arm64",
        "rust-analyzer-aarch64-apple-darwin.gz",
        "9d996784c9bc811642edd9d993c8c85e12c7111463a8e426d5e74c27da1bc0a5",
        14_346_545,
    ),
];

/// rust-analyzer's definition.
pub fn server() -> ServerDef {
    ServerDef::new(
        ID,
        "Rust (rust-analyzer)",
        "rust-analyzer",
        vec![DocumentFilter::new("rust", &["*.rs"])],
    )
    // rustup's proxies link to `rustup`, or to `rustup-init` (Homebrew).
    .launchers(&["rustup", "rustup-init"])
    .probe(&["rustup", "which", "rust-analyzer"])
    .roots(RootMode::Outermost, &["Cargo.toml", "rust-project.json"])
    .root_finder(cargo_root)
    .version_args(&["--version"])
    .launch(launch)
    .ready_when(SERVER_STATUS, "/quiescent", true)
    .notice(notice)
    .options(options())
    .configure(configure)
    .install(
        InstallRecipe::Archive {
            url_template:
                "https://github.com/rust-lang/rust-analyzer/releases/download/{version}/{asset}"
                    .into(),
            version: VERSION.into(),
            assets: ASSETS
                .iter()
                .map(|(platform, asset, sha256, size)| {
                    ArchiveAsset::pinned(platform, asset, ArchiveFormat::Gz, sha256, *size)
                })
                .collect(),
            entry: "rust-analyzer".into(),
        },
        None,
    )
}

fn options() -> Vec<ServerOption> {
    vec![
        ServerOption::new(
            CHECK_COMMAND,
            "Check on save",
            OptionKind::Enum {
                values: vec!["check".into(), "clippy".into()],
                default: "check".into(),
            },
            "What rust-analyzer runs when you save: cargo check, or cargo clippy for its \
             lints too. Its errors and warnings count as problems.",
        ),
        ServerOption::new(
            FEATURES,
            "Cargo features",
            OptionKind::StringList,
            "Features to enable, besides the defaults.",
        ),
        ServerOption::new(
            ALL_FEATURES,
            "All Cargo features",
            OptionKind::Boolean(false),
            "Enable every feature of every package.",
        ),
        ServerOption::new(
            TARGET_DIR,
            "Target dir",
            OptionKind::String(String::new()),
            "Where rust-analyzer builds. Empty: a folder of Coqo's own, so it never waits for \
             your cargo build. \"shared\": the project's target dir. Or a path.",
        )
        .user_only(),
    ]
}

/// Whether `manifest` is a `Cargo.toml` with a `[workspace]` table.
fn is_workspace_manifest(manifest: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(manifest) else {
        return false;
    };
    text.lines().any(|l| {
        l.trim_start()
            .strip_prefix("[workspace")
            .is_some_and(|rest| rest.starts_with(']') || rest.starts_with('.'))
    })
}

/// Cargo's rule for `file`'s project root within `top` (see the module
/// docs). `None` when the file is in no package: the markers decide.
pub fn cargo_root(file: &Path, top: &Path) -> Option<PathBuf> {
    let mut package: Option<PathBuf> = None;
    let mut dir = file.parent();
    while let Some(d) = dir {
        if !d.starts_with(top) {
            break;
        }
        if package.is_none() {
            if d.join("rust-project.json").is_file() {
                return Some(d.to_path_buf());
            }
            if d.join("Cargo.toml").is_file() {
                package = Some(d.to_path_buf());
            }
        }
        if package.is_some() && is_workspace_manifest(&d.join("Cargo.toml")) {
            return Some(d.to_path_buf());
        }
        if d == top {
            break;
        }
        dir = d.parent();
    }
    package
}

/// How long adding `rust-src` may take (a download of a few megabytes)
/// before rust-analyzer starts without it.
const RUST_SRC_WAIT: Duration = Duration::from_secs(180);

/// What [`ensure_rust_src`] found or did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RustSrc {
    /// The toolchain has the sources.
    There,
    /// rustup added the component.
    Added,
    /// They are missing, and Coqo could not add them: why.
    Missing(String),
}

/// The standard library's sources in `sysroot` (the `rust-src` component).
fn sysroot_src(sysroot: &Path) -> PathBuf {
    sysroot.join("lib/rustlib/src/rust/library")
}

/// Make sure the toolchain of the project at `root` has `rust-src`, which
/// rust-analyzer needs to navigate into std: when it is missing, add it
/// with `rustup component add rust-src`, run in `root` so it is for the
/// project's toolchain (its `rust-toolchain.toml`). `rustc` and `rustup`
/// are the programs to run. Blocking. A toolchain rustup doesn't manage (a
/// distro's Rust) is left as it is.
pub fn ensure_rust_src(root: &Path, rustc: &Path, rustup: &Path) -> RustSrc {
    let sysroot = || {
        Command::new(rustc)
            .args(["--print", "sysroot"])
            .current_dir(root)
            // A toolchain the project pins and the user lacks is installed
            // by cargo, as rust-analyzer loads the project, showing its
            // progress: not here, before it starts.
            .env("RUSTUP_AUTO_INSTALL", "0")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()))
            .filter(|s| !s.as_os_str().is_empty())
    };
    let Some(sys) = sysroot() else {
        return RustSrc::Missing(format!("{} does not run here", rustc.display()));
    };
    if sysroot_src(&sys).is_dir() {
        return RustSrc::There;
    }
    let child = Command::new(rustup)
        .args(["component", "add", "rust-src"])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return RustSrc::Missing(format!(
                "the toolchain at {} has no rust-src, and rustup does not run here ({e})",
                sys.display()
            ));
        }
    };
    // Read as it comes, so a full pipe never holds rustup up.
    let stderr = child.stderr.take().map(|mut e| {
        std::thread::spawn(move || {
            let mut err = String::new();
            let _ = std::io::Read::read_to_string(&mut e, &mut err);
            err
        })
    });
    // A download: bounded, so a network that hangs can't keep the server
    // from starting.
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if t0.elapsed() < RUST_SRC_WAIT => {
                std::thread::sleep(Duration::from_millis(100));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let err = stderr.and_then(|t| t.join().ok()).unwrap_or_default();
    match status {
        Some(s) if s.success() && sysroot().is_some_and(|s| sysroot_src(&s).is_dir()) => {
            RustSrc::Added
        }
        Some(_) => RustSrc::Missing(format!(
            "rustup component add rust-src failed: {}",
            err.trim()
        )),
        None => RustSrc::Missing(format!(
            "rustup component add rust-src took over {}s",
            RUST_SRC_WAIT.as_secs()
        )),
    }
}

/// One of rustup's programs: on `PATH`, else in Cargo's home
/// (`~/.cargo/bin`, where rustup puts them), as rust-analyzer finds them.
fn rustup_program(name: &str) -> PathBuf {
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    });
    on_path
        .or_else(|| {
            std::env::var_os("CARGO_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
                .map(|c| c.join("bin").join(name))
                .filter(|p| p.is_file())
        })
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Before rust-analyzer starts on a project, its toolchain gets `rust-src`
/// if it lacks it ([`ensure_rust_src`]); the server runs as is.
fn launch(def: &ServerDef, program: &Path, cx: &ConfigContext<'_>) -> Result<Launch, String> {
    if std::env::var_os("RUST_SRC_PATH").is_none() {
        match ensure_rust_src(cx.root, &rustup_program("rustc"), &rustup_program("rustup")) {
            RustSrc::There => {}
            RustSrc::Added => {
                tracing::info!(root = %cx.root.display(), "added rust-src, for navigation into std");
            }
            RustSrc::Missing(why) => {
                tracing::warn!(root = %cx.root.display(), why = %why, "no rust-src: navigation into std won't work");
            }
        }
    }
    Ok(Launch {
        program: program.to_path_buf(),
        args: def.args.clone(),
        env: def.env.clone(),
    })
}

/// rust-analyzer's target dir for project `root`, by default.
pub fn default_target_dir(data_dir: &Path, root: &Path) -> PathBuf {
    data_dir
        .join(TARGET_FOLDER)
        .join(super::project_folder(root))
}

/// rust-analyzer's configuration for one project root: sent as
/// `initializationOptions` and answered to `workspace/configuration`
/// (section `rust-analyzer`).
fn configure(_def: &ServerDef, cx: &ConfigContext<'_>) -> Configured {
    let check = match cx.str(CHECK_COMMAND) {
        Some("clippy") => "clippy",
        _ => "check",
    };
    let features = if cx.bool(ALL_FEATURES) == Some(true) {
        json!("all")
    } else {
        json!(cx.strings(FEATURES))
    };
    let mut cargo = json!({ "features": features });
    let target_dir = match cx.str(TARGET_DIR).map(str::trim).filter(|t| !t.is_empty()) {
        Some("shared") => None,
        Some(path) => Some(json!(path)),
        // Without a data folder (tests, tools): rust-analyzer's own
        // `target/rust-analyzer`, still apart from cargo's lock.
        None => Some(match cx.data_dir {
            Some(data) => json!(default_target_dir(data, cx.root).display().to_string()),
            None => Value::Bool(true),
        }),
    };
    if let Some(t) = target_dir {
        cargo["targetDir"] = t;
    }
    let config = json!({
        "cargo": cargo,
        "check": { "command": check },
        "checkOnSave": true,
    });
    Configured {
        init_options: Some(config.clone()),
        settings: json!({ "rust-analyzer": config }),
    }
}

/// What `experimental/serverStatus` says when the project did not load, and
/// nothing more: the reason is only in its log (`FetchWorkspaceError: …`).
const FAILED_TO_LOAD: &str = "Failed to load workspaces.";

/// The notice for a machine without Rust: rust-analyzer loads a project
/// with the project's own cargo and rustc, which Coqo doesn't install.
pub const NO_TOOLCHAIN: &str = "rust-analyzer: no Rust toolchain (cargo, rustc) found to load \
     the project with. Install Rust with rustup (https://rustup.rs), then turn Rust off and on \
     again.";

/// Whether rust-analyzer's `message` says there is no cargo or rustc to run.
fn no_toolchain(message: &str) -> bool {
    message.contains("could not execute process `rustc")
        || (message.contains("Failed to run `")
            && message.contains("\"metadata\"")
            && message.contains("No such file or directory"))
}

/// rust-analyzer's `message` as a notice, saying what to do where Coqo knows
/// better than its words: no toolchain at all, a toolchain without
/// `rust-src` that Coqo could not add it to, and the first line of cargo's
/// error for a project that does not load (a broken `Cargo.toml`).
fn explain(message: &str) -> String {
    let message = message.trim();
    if no_toolchain(message) {
        return NO_TOOLCHAIN.to_owned();
    }
    if let Some((_, rest)) = message.split_once("can't load standard library from sysroot") {
        let sysroot = rest
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("its sysroot");
        return format!(
            "rust-analyzer: the Rust toolchain at {sysroot} has no standard library sources \
             (rust-src), so go to definition can't reach std. It isn't rustup's, so Coqo can't \
             add them: install your system's rust-src package, or Rust from rustup \
             (https://rustup.rs)."
        );
    }
    if let Some((before, cargo)) = message.split_once("`cargo metadata` exited with an error:") {
        let error = cargo
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .trim_start_matches("error:")
            .trim();
        let manifest = before
            .split_once("Failed to load the project at ")
            .and_then(|(_, p)| p.split_once(": "))
            .map_or("the project", |(p, _)| p);
        return format!("rust-analyzer can't load {manifest}: cargo says \"{error}\"");
    }
    format!("rust-analyzer: {message}")
}

/// Its notice from `experimental/serverStatus`: a `warning` or `error`
/// health with its message, cleared by `ok`. When the project did not load
/// the status says only that, and why is on stderr (`FetchWorkspaceError`,
/// which rust-analyzer always logs): the notice is that line's, whichever
/// arrives first.
pub fn notice(said: &Said<'_>) -> Option<Option<String>> {
    let (method, params) = match *said {
        Said::Notification { method, params } => (method, params),
        Said::Stderr(line) => {
            let (_, why) = line.split_once("FetchWorkspaceError: ")?;
            return Some(Some(explain(why)));
        }
    };
    if method != SERVER_STATUS {
        return None;
    }
    match params.get("health").and_then(Value::as_str) {
        Some("warning" | "error") => {
            let message = params
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .unwrap_or("it reports a problem with the project");
            if message == FAILED_TO_LOAD {
                return None;
            }
            Some(Some(explain(message)))
        }
        Some(_) => Some(None),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// Ready once quiescent; its health becomes the notice (#522).
    #[test]
    fn server_status_decides_ready_and_health() {
        let def = server();
        let ready = def.ready.as_ref().unwrap();
        assert!(ready.matches(SERVER_STATUS, &json!({"health": "ok", "quiescent": true})));
        assert!(!ready.matches(SERVER_STATUS, &json!({"health": "ok", "quiescent": false})));
        let said = |params: Value| {
            notice(&Said::Notification {
                method: SERVER_STATUS,
                params: &params,
            })
        };
        let failed = said(json!({
            "health": "error",
            "quiescent": true,
            "message": "Failed to load workspaces: no cargo",
        }));
        assert_eq!(
            failed,
            Some(Some(
                "rust-analyzer: Failed to load workspaces: no cargo".into()
            ))
        );
        assert_eq!(
            said(json!({"health": "warning", "quiescent": true})),
            Some(Some(
                "rust-analyzer: it reports a problem with the project".into()
            ))
        );
        assert_eq!(said(json!({"health": "ok", "quiescent": true})), Some(None));
        let other = json!({"health": "error"});
        assert_eq!(
            notice(&Said::Notification {
                method: "window/logMessage",
                params: &other,
            }),
            None
        );
    }

    /// What rust-analyzer 2026-11-23 says when a project doesn't load, made
    /// into what to do (#623): the row said only "Failed to load
    /// workspaces." for a broken Cargo.toml and for a machine without Rust.
    #[test]
    fn a_project_that_does_not_load_says_why() {
        let status = |health: &str, message: &str| {
            notice(&Said::Notification {
                method: SERVER_STATUS,
                params: &json!({"health": health, "quiescent": true, "message": message}),
            })
        };
        // The status says nothing more: it leaves the notice to stderr's
        // line, which may come before or after it.
        assert_eq!(status("error", "Failed to load workspaces."), None);
        let broken = "2026-12-02T07:48:29.248786271+01:00 ERROR FetchWorkspaceError: rust-analyzer \
            failed to load workspace: Failed to load the project at /w/p/Cargo.toml: Failed to read \
            Cargo metadata from Cargo.toml file /w/p/Cargo.toml, Some(Version { major: 1, minor: \
            100, patch: 0 }): Failed to run `cd \"/w/p\" && RUSTUP_AUTO_INSTALL=\"0\" \
            \"/t/bin/cargo\" \"metadata\" \"--format-version\" \"1\"`: `cargo metadata` exited with \
            an error: error: missing comma between array elements, expected `,`";
        assert_eq!(
            notice(&Said::Stderr(broken)),
            Some(Some(
                "rust-analyzer can't load /w/p/Cargo.toml: cargo says \"missing comma between \
                 array elements, expected `,`\""
                    .into()
            ))
        );
        // No cargo, or no rustc: install Rust.
        let no_cargo = "ERROR FetchWorkspaceError: rust-analyzer failed to load workspace: Failed \
            to load the project at /w/p/Cargo.toml: Failed to read Cargo metadata from Cargo.toml \
            file /w/p/Cargo.toml, None: Failed to run `cd \"/w/p\" && RUSTUP_AUTO_INSTALL=\"0\" \
            \"cargo\" \"metadata\" \"--format-version\" \"1\"`: No such file or directory (os \
            error 2)";
        assert_eq!(
            notice(&Said::Stderr(no_cargo)),
            Some(Some(NO_TOOLCHAIN.into()))
        );
        let no_rustc = "Failed to read Cargo metadata with dependencies for `/w/p/Cargo.toml`: \
            `cargo metadata` exited with an error: error: could not execute process `rustc -vV` \
            (never executed)\n\nCaused by:\n  No such file or directory (os error 2)";
        assert_eq!(status("warning", no_rustc), Some(Some(NO_TOOLCHAIN.into())));
        // A Rust without rust-src that Coqo couldn't add it to.
        let Some(Some(src)) = status(
            "warning",
            "Workspace `/w/p/Cargo.toml` has sysroot errors: can't load standard library from \
             sysroot\n/usr/lib/rust\n(discovered via `rustc --print sysroot`)\ntry installing \
             `rust-src` the same way you installed `rustc`",
        ) else {
            panic!("a notice");
        };
        assert!(src.contains("/usr/lib/rust has no standard library sources (rust-src)"));
        assert!(
            src.contains("install your system's rust-src package"),
            "{src}"
        );
        // Other lines of its log are not notices.
        assert_eq!(notice(&Said::Stderr("INFO loaded 3 crates")), None);
    }

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn roots_follow_cargo_workspaces() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        // An outer workspace, with a nested workspace of its own (a fixture)
        // and a member crate.
        write(
            &top.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        );
        write(
            &top.join("crates/a/Cargo.toml"),
            "[package]\nname = \"a\"\n",
        );
        write(&top.join("crates/a/src/lib.rs"), "");
        write(
            &top.join("fixtures/ws/Cargo.toml"),
            "[workspace.package]\nversion = \"0.1.0\"\n",
        );
        write(
            &top.join("fixtures/ws/b/Cargo.toml"),
            "[package]\nname = \"b\"\n",
        );
        write(&top.join("fixtures/ws/b/src/main.rs"), "");
        // A lone package, in no workspace.
        write(&top.join("tools/x/Cargo.toml"), "[package]\nname = \"x\"\n");
        write(&top.join("tools/x/src/main.rs"), "");
        // A non-Cargo build.
        write(&top.join("gen/rust-project.json"), "{}");
        write(&top.join("gen/src/lib.rs"), "");

        let def = server();
        let root = |p: &str| def.project_root(&top.join(p), top);
        assert_eq!(root("crates/a/src/lib.rs"), top);
        assert_eq!(root("fixtures/ws/b/src/main.rs"), top.join("fixtures/ws"));
        // `tools/x` is in no workspace of its own; the outer one's
        // `[workspace]` sits above it, so Cargo would see it there too.
        assert_eq!(root("tools/x/src/main.rs"), top);
        assert_eq!(root("gen/src/lib.rs"), top.join("gen"));

        // Without an outer workspace, a lone package is its own root.
        write(&top.join("Cargo.toml"), "[package]\nname = \"top\"\n");
        assert_eq!(root("tools/x/src/main.rs"), top.join("tools/x"));
        assert_eq!(root("crates/a/src/lib.rs"), top.join("crates/a"));
    }

    #[test]
    fn configuration_passes_options_through() {
        let options = BTreeMap::new();
        let root = Path::new("/w/coqo");
        let data = Path::new("/data");
        let cx = ConfigContext {
            root,
            data_dir: Some(data),
            options: &options,
        };
        let c = server().configured(&cx);
        let init = c.init_options.clone().unwrap();
        assert_eq!(init["check"]["command"], "check");
        assert_eq!(init["cargo"]["features"], json!([]));
        let target = init["cargo"]["targetDir"].as_str().unwrap();
        assert!(
            target.starts_with("/data/rust-analyzer-target/coqo-"),
            "{target}"
        );
        assert_eq!(c.section(Some("rust-analyzer")), init);
        assert_eq!(c.section(Some("rust-analyzer.check.command")), "check");

        // Another root gets another folder; the same root the same one.
        let other = ConfigContext {
            root: Path::new("/w/other/coqo"),
            ..cx
        };
        let t2 = server().configured(&other).init_options.unwrap()["cargo"]["targetDir"].clone();
        assert_ne!(t2, init["cargo"]["targetDir"]);
        assert_eq!(server().configured(&cx), c);

        let options: BTreeMap<String, Value> = [
            (CHECK_COMMAND.to_owned(), json!("clippy")),
            (FEATURES.to_owned(), json!(["serde"])),
            (TARGET_DIR.to_owned(), json!("shared")),
        ]
        .into();
        let init = server()
            .configured(&ConfigContext {
                options: &options,
                ..cx
            })
            .init_options
            .unwrap();
        assert_eq!(init["check"]["command"], "clippy");
        assert_eq!(init["cargo"]["features"], json!(["serde"]));
        assert!(
            init["cargo"].get("targetDir").is_none(),
            "shared: cargo's own"
        );

        let options: BTreeMap<String, Value> = [
            (ALL_FEATURES.to_owned(), json!(true)),
            (CHECK_COMMAND.to_owned(), json!("rm -rf /")),
            (TARGET_DIR.to_owned(), json!("/fast/ra")),
        ]
        .into();
        let init = server()
            .configured(&ConfigContext {
                options: &options,
                data_dir: None,
                ..cx
            })
            .init_options
            .unwrap();
        assert_eq!(init["cargo"]["features"], "all");
        assert_eq!(init["check"]["command"], "check", "only check or clippy");
        assert_eq!(init["cargo"]["targetDir"], "/fast/ra");
        let init = server()
            .configured(&ConfigContext {
                options: &BTreeMap::new(),
                data_dir: None,
                ..cx
            })
            .init_options
            .unwrap();
        assert_eq!(
            init["cargo"]["targetDir"], true,
            "no data dir: target/rust-analyzer"
        );
    }

    #[test]
    fn the_rustup_proxy_is_not_rust_analyzer() {
        use std::os::unix::fs::PermissionsExt;

        use crate::registry::{Lookup, resolve};
        use coqo_protocol::methods::lsp::CommandSource;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let exe = |p: &Path| {
            write(p, "#!/bin/sh\n");
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        exe(&bin.join("rustup"));
        std::os::unix::fs::symlink("rustup", bin.join("rust-analyzer")).unwrap();
        // Homebrew's rustup links its proxies to `rustup-init`.
        let brew = dir.path().join("brew");
        exe(&brew.join("rustup-init"));
        std::os::unix::fs::symlink("rustup-init", brew.join("rust-analyzer")).unwrap();
        let r = resolve(
            &server(),
            &Lookup {
                user: None,
                path: Some(brew.into_os_string()),
                managed: None,
                probe: false,
                home: None,
                project: Vec::new(),
                expired: Vec::new(),
            },
        );
        assert!(r.is_missing(), "{r:?}");
        let managed = dir.path().join("language-servers");
        let lookup = Lookup {
            user: None,
            path: Some(bin.clone().into_os_string()),
            managed: Some(managed.clone()),
            probe: false,
            home: None,
            project: Vec::new(),
            expired: Vec::new(),
        };
        let def = server();
        let r = resolve(&def, &lookup);
        assert!(r.is_missing(), "{r:?}");
        assert!(
            r.tried.iter().any(|t| t.contains("rustup's proxy")),
            "{:?}",
            r.tried
        );

        // The managed copy is found past it.
        exe(&managed.join(ID).join(VERSION).join("rust-analyzer"));
        assert_eq!(resolve(&def, &lookup).source, Some(CommandSource::Managed));

        // A real binary on PATH wins.
        std::fs::remove_file(bin.join("rust-analyzer")).unwrap();
        exe(&bin.join("rust-analyzer"));
        assert_eq!(resolve(&def, &lookup).source, Some(CommandSource::Path));
    }

    /// A toolchain without `rust-src` gets it from rustup, run in the
    /// project (its `rust-toolchain.toml`); one with it is left alone, and
    /// one rustup doesn't manage says why (#623: navigation into std found
    /// nothing until the user added the component by hand).
    #[test]
    fn rust_src_is_added_when_missing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        let sysroot = dir.path().join("toolchain");
        std::fs::create_dir_all(&sysroot).unwrap();
        let script = |name: &str, body: &str| {
            let p = dir.path().join("bin").join(name);
            write(&p, &format!("#!/bin/sh\n{body}\n"));
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };
        let rustc = script(
            "rustc",
            &format!(
                "[ \"$*\" = \"--print sysroot\" ] || exit 2\necho '{}'",
                sysroot.display()
            ),
        );
        let calls = dir.path().join("rustup-calls");
        let rustup = script(
            "rustup",
            &format!(
                "echo \"$PWD $*\" >> '{}'\nmkdir -p '{}'",
                calls.display(),
                sysroot_src(&sysroot).display()
            ),
        );
        assert_eq!(ensure_rust_src(&root, &rustc, &rustup), RustSrc::Added);
        assert_eq!(
            std::fs::read_to_string(&calls).unwrap().trim(),
            // The shell's `$PWD` is the real path (macOS's temp folder is
            // behind `/var` → `/private/var`).
            format!(
                "{} component add rust-src",
                root.canonicalize().unwrap().display()
            )
        );
        // Now there: rustup isn't asked again.
        assert_eq!(ensure_rust_src(&root, &rustc, &rustup), RustSrc::There);
        assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);

        // Without rustup (a distro's Rust), or when it fails: why.
        std::fs::remove_dir_all(sysroot_src(&sysroot)).unwrap();
        let none = dir.path().join("bin/no-rustup");
        let RustSrc::Missing(why) = ensure_rust_src(&root, &rustc, &none) else {
            panic!("no rustup");
        };
        assert!(why.contains("has no rust-src"), "{why}");
        let failing = script(
            "rustup-offline",
            "echo 'error: could not download' >&2\nexit 1",
        );
        assert_eq!(
            ensure_rust_src(&root, &rustc, &failing),
            RustSrc::Missing(
                "rustup component add rust-src failed: error: could not download".into()
            )
        );
        // No toolchain at all: nothing to add to.
        let RustSrc::Missing(why) = ensure_rust_src(&root, &none, &rustup) else {
            panic!("no rustc");
        };
        assert!(why.contains("does not run"), "{why}");
    }

    #[test]
    fn the_install_recipe_is_pinned_and_verified() {
        let def = server();
        let Some(InstallRecipe::Archive {
            version, assets, ..
        }) = &def.install
        else {
            panic!("an archive recipe");
        };
        assert_eq!(version, VERSION);
        for platform in ["linux-x64", "linux-arm64", "darwin-x64", "darwin-arm64"] {
            let a = assets.iter().find(|a| a.platform == platform).unwrap();
            assert_eq!(a.sha256.as_deref().map(str::len), Some(64), "{platform}");
        }
    }
}
