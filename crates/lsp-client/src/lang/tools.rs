// SPDX-License-Identifier: Apache-2.0

//! Node.js, uv and Go: the runtimes Coqo installs for servers that aren't
//! JVM servers (#688, ADR 0045), so that turning a language on in the bolt
//! is all the user does.
//!
//! - **Node.js** ([`NODE`]): the npm servers (vtsls, ESLint, the vscode
//!   HTML, CSS and JSON servers, Emmet, pyright) are installed with it and
//!   run on it when there is no Node.js 18 or newer on `PATH`. Their
//!   `node_modules/.bin/<bin>` shims start through `#!/usr/bin/env node`,
//!   so its `bin/` goes first on the server's `PATH`
//!   ([`Runtime::on_path`](crate::registry::Runtime::on_path)).
//! - **uv** ([`UV`]): the Python servers' installs use it when there is
//!   neither the user's uv nor a Python 3 whose `venv` module works; uv
//!   then fetches a Python ([`PYTHON`]) when there is none, into
//!   [`python_dir`]. Nothing runs on uv afterwards.
//! - **Go** ([`GO`]): gopls is built with it and loads packages with it
//!   when there is no `go` on `PATH` at all. A Go that is too old to build
//!   gopls is still the user's to update: the project needs it (#536).
//!
//! A qualifying copy the user has always wins ([`user_has`]). Each runtime
//! is one upstream release per platform, pinned with the SHA-256 its
//! upstream publishes (Node's `SHASUMS256.txt`, uv's `.sha256` release
//! files, go.dev's download list).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::registry::{ArchiveAsset, ArchiveFormat, Launch, ServerDef};
use crate::runtimes::{self, Requirement, RuntimeAsset, RuntimeRecipe};

/// The managed Node.js's name.
pub const NODE: &str = "node";
/// The Node.js major Coqo installs: the current LTS line.
pub const NODE_MAJOR: &str = "26";
/// Its pinned release.
pub const NODE_RELEASE: &str = "26.14.0";
/// The managed uv's name.
pub const UV: &str = "uv";
/// The uv release Coqo installs.
pub const UV_VERSION: &str = "0.13.12";
/// The Python uv fetches for a server's virtualenv when there is none.
pub const PYTHON: &str = "3.13";
/// The managed Go's name.
pub const GO: &str = "go";
/// The Go Coqo installs: the newest, which builds the newest gopls pinned.
pub const GO_VERSION: &str = "1.27.4";

/// How long a version probe may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Coqo's Node.js, uv and Go recipes.
pub fn runtime_recipes() -> Vec<RuntimeRecipe> {
    let node = |platform: &str, sha256: &str, size: u64| {
        let dir = format!("node-v{NODE_RELEASE}-{platform}");
        RuntimeAsset::new(
            ArchiveAsset::pinned(
                platform,
                &format!("{dir}.tar.gz"),
                ArchiveFormat::TarGz,
                sha256,
                size,
            ),
            &dir,
        )
    };
    let uv = |platform: &str, target: &str, sha256: &str, size: u64| {
        let dir = format!("uv-{target}");
        RuntimeAsset::new(
            ArchiveAsset::pinned(
                platform,
                &format!("{dir}.tar.gz"),
                ArchiveFormat::TarGz,
                sha256,
                size,
            ),
            &dir,
        )
    };
    let go = |platform: &str, arch: &str, sha256: &str, size: u64| {
        RuntimeAsset::new(
            ArchiveAsset::pinned(
                platform,
                &format!("go{GO_VERSION}.{arch}.tar.gz"),
                ArchiveFormat::TarGz,
                sha256,
                size,
            ),
            "go",
        )
    };
    vec![
        // https://nodejs.org/dist/v26.14.0/SHASUMS256.txt
        RuntimeRecipe {
            name: NODE.to_owned(),
            version: NODE_MAJOR.to_owned(),
            label: format!("Node.js {NODE_MAJOR}"),
            release: NODE_RELEASE.to_owned(),
            url_template: format!("https://nodejs.org/dist/v{NODE_RELEASE}/{{asset}}"),
            assets: vec![
                node(
                    "linux-x64",
                    "a7fa9204c3f21869de0e3e6658ad8fbd119ade99de373d5791c3b72a7f34341c",
                    63_855_950,
                ),
                node(
                    "linux-arm64",
                    "206121672327663b8b41d73a3a72bd412f4e5d336aad55cbdb3abe4af06787c7",
                    63_136_600,
                ),
                node(
                    "darwin-x64",
                    "beb83702da2b17cef03a9b714ece776ccdc4cc424c21d6403e4f5d12d9a74ce8",
                    59_814_130,
                ),
                node(
                    "darwin-arm64",
                    "1c65aaa7d4f1a86e3448f09c536ea45f6e23e2ef472390eee080e9a8deb9a1fe",
                    58_318_372,
                ),
            ],
            entry: "bin/node".to_owned(),
        },
        // https://github.com/astral-sh/uv/releases/tag/0.13.12, each
        // asset's `.sha256`.
        RuntimeRecipe {
            name: UV.to_owned(),
            version: UV_VERSION.to_owned(),
            label: format!("uv {UV_VERSION}"),
            release: UV_VERSION.to_owned(),
            url_template: format!(
                "https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/{{asset}}"
            ),
            assets: vec![
                uv(
                    "linux-x64",
                    "x86_64-unknown-linux-gnu",
                    "0bc2e0afabc7791518b20545e54bc5dec8c401b4063ce4b5060133a73210f8ee",
                    17_324_785,
                ),
                uv(
                    "linux-arm64",
                    "aarch64-unknown-linux-gnu",
                    "33566e9a9736a658745e843cae59e9d749c46b370ec1a96394a1bbae4cfc64bc",
                    16_358_414,
                ),
                uv(
                    "darwin-x64",
                    "x86_64-apple-darwin",
                    "ed4e96c5b2c69dc1d3f0866ad5e3b659eeb6bd3e0f2dcf60b7c7d8fa39e77e72",
                    17_673_278,
                ),
                uv(
                    "darwin-arm64",
                    "aarch64-apple-darwin",
                    "d905e1a64548255c3ed1235fc933e5f7d0d5b7351d2b458c715d47577fe1412c",
                    14_648_604,
                ),
            ],
            entry: "uv".to_owned(),
        },
        // https://go.dev/dl/?mode=json
        RuntimeRecipe {
            name: GO.to_owned(),
            version: GO_VERSION.to_owned(),
            label: format!("Go {GO_VERSION}"),
            release: GO_VERSION.to_owned(),
            url_template: "https://go.dev/dl/{asset}".to_owned(),
            assets: vec![
                go(
                    "linux-x64",
                    "linux-amd64",
                    "7226736c2339719cda28fbf3a54d71aa63bcefe376e98cef00034268dab24840",
                    70_680_823,
                ),
                go(
                    "linux-arm64",
                    "linux-arm64",
                    "3392582988a273a87ab5043ee1b2c9c17a2c3c00580bf9326c47a2e0aaaeac92",
                    67_129_258,
                ),
                go(
                    "darwin-x64",
                    "darwin-amd64",
                    "2b799377704ef12db39bd254995d5c348c9cc8d86562ca817724390e56c38f43",
                    71_756_705,
                ),
                go(
                    "darwin-arm64",
                    "darwin-arm64",
                    "91a44a2b8a716600ad94a4f143e156116620db8828086a6e3602291be9bd0bb4",
                    68_231_011,
                ),
            ],
            entry: "bin/go".to_owned(),
        },
    ]
}

/// Where uv puts the Pythons it fetches for servers' virtualenvs:
/// `<data>/runtimes/.uv-python`. Outside the swept runtimes, because a
/// server's virtualenv runs on it for as long as the server is installed.
pub fn python_dir(data_dir: &Path) -> PathBuf {
    runtimes::root(data_dir).join(".uv-python")
}

/// Run `program args` with `PATH` set to `path`, and return what it
/// printed, or `None` when it didn't finish in time. Blocking.
fn probe(program: &Path, args: &[&str], path: Option<&OsStr>) -> Option<String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        // The Go that is there, not one it would fetch (#536).
        .env("GOTOOLCHAIN", "local");
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The major version in `v26.14.0` (Node) or `go version go1.27.4 …` (Go).
fn major_of(name: &str, text: &str) -> Option<u32> {
    if name == GO {
        return crate::registry::parse_go_version(text).map(|(major, _, _)| major);
    }
    let start = text.find(|c: char| c.is_ascii_digit())?;
    text[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// Whether the user has runtime `name` (`node`, `go`) on `path`, at least
/// major `min_major`: then it is the one used, and Coqo installs nothing.
/// A program that doesn't say its version counts. Blocking.
pub fn user_has(name: &str, min_major: Option<u32>, path: Option<&OsStr>) -> bool {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let Ok(program) = which::which_in(name, path, cwd) else {
        return false;
    };
    let Some(min) = min_major else {
        return true;
    };
    let args: &[&str] = if name == GO {
        &["version"]
    } else {
        &["--version"]
    };
    probe(&program, args, path)
        .and_then(|t| major_of(name, &t))
        .is_none_or(|major| major >= min)
}

/// The managed runtime `def` runs with on its `PATH` ([`Runtime::on_path`](crate::registry::Runtime::on_path))
/// when the user has no qualifying one on `path`: `(name, version)`.
/// Blocking (it runs `node --version`).
fn wanted(def: &ServerDef, path: Option<&OsStr>) -> Option<(String, String)> {
    let r = def.runtime.as_ref().filter(|r| r.on_path)?;
    let provided = r.provided_by.clone()?;
    (!user_has(&r.name, r.min_major, path)).then_some(provided)
}

/// What `def` needs before it starts because of its runtime: Coqo's
/// Node.js or Go when the user has none that qualifies on `path`.
/// Blocking.
pub fn requirements(def: &ServerDef, path: Option<&OsStr>) -> Vec<Requirement> {
    wanted(def, path)
        .map(|(name, version)| Requirement::runtime(&name, &version, &format!("for {}", def.name)))
        .into_iter()
        .collect()
}

/// `dir` first, then the rest of `path`.
pub fn path_with(dir: &Path, path: Option<&OsStr>) -> Option<OsString> {
    let mut dirs = vec![dir.to_path_buf()];
    if let Some(path) = path {
        dirs.extend(std::env::split_paths(path));
    }
    std::env::join_paths(dirs).ok()
}

/// `launch` with Coqo's runtime's `bin/` first on its `PATH`, when `def`
/// runs on one ([`requirements`]) and it is installed. Blocking.
pub fn with_runtime_path(
    def: &ServerDef,
    mut launch: Launch,
    data_dir: Option<&Path>,
    path: Option<&OsStr>,
) -> Launch {
    let Some(data) = data_dir else {
        return launch;
    };
    let Some((name, version)) = wanted(def, path) else {
        return launch;
    };
    let Some(home) = runtimes::home(data, &name, &version) else {
        return launch;
    };
    // A `PATH` the launch sets itself comes after it.
    let set = launch
        .env
        .iter()
        .position(|(k, _)| k == "PATH")
        .map(|i| launch.env.remove(i).1);
    let rest = set
        .map(OsString::from)
        .or_else(|| path.map(OsStr::to_owned));
    if let Some(p) = path_with(&home.join("bin"), rest.as_deref()) {
        launch
            .env
            .push(("PATH".to_owned(), p.to_string_lossy().into_owned()));
    }
    launch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{DocumentFilter, InstallRecipe, Runtime};

    #[cfg(unix)]
    fn fake(dir: &Path, name: &str, says: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        let file = dir.join(name);
        std::fs::write(&file, format!("#!/bin/sh\necho '{says}'\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn npm_server() -> ServerDef {
        ServerDef::new(
            "vtsls",
            "TypeScript (vtsls)",
            "vtsls",
            vec![DocumentFilter::new("typescript", &["*.ts"])],
        )
        .install(
            InstallRecipe::Npm {
                package: "@vtsls/language-server".into(),
                version: "1.0.0".into(),
                bin: "vtsls".into(),
            },
            Some(Runtime::new(NODE, Some(18)).provided_on_path(NODE, NODE_MAJOR)),
        )
    }

    #[test]
    fn versions_parse() {
        assert_eq!(major_of(NODE, "v26.14.0\n"), Some(26));
        assert_eq!(major_of(GO, "go version go1.27.4 linux/amd64"), Some(1));
        assert_eq!(major_of(NODE, "nothing"), None);
    }

    /// The user's Node.js 18 or newer wins; an older one, or none, gets
    /// Coqo's, first on the server's `PATH` once installed.
    #[cfg(unix)]
    #[test]
    fn the_users_node_wins_else_coqos_goes_first_on_path() {
        let def = npm_server();
        let bin = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let path = bin.path().as_os_str();
        let launch = || Launch {
            program: "vtsls".into(),
            args: vec!["--stdio".into()],
            env: Vec::new(),
        };

        // None: Coqo's is required.
        assert_eq!(
            requirements(&def, Some(path)),
            [Requirement::runtime(
                NODE,
                NODE_MAJOR,
                "for TypeScript (vtsls)"
            )]
        );
        // Too old: the same.
        fake(bin.path(), "node", "v16.20.2");
        assert_eq!(requirements(&def, Some(path)).len(), 1);
        // Not installed yet: the launch is unchanged.
        assert!(
            with_runtime_path(&def, launch(), Some(data.path()), Some(path))
                .env
                .is_empty()
        );
        // Installed: its bin/ goes first.
        let dir = runtimes::name_dir(data.path(), NODE).join(NODE_MAJOR);
        std::fs::create_dir_all(dir.join("node-v26/bin")).unwrap();
        runtimes::write_marker(
            &dir,
            &runtimes::Marker {
                release: NODE_RELEASE.into(),
                home: "node-v26".into(),
            },
        )
        .unwrap();
        let got = with_runtime_path(&def, launch(), Some(data.path()), Some(path));
        let (k, v) = &got.env[0];
        assert_eq!(k, "PATH");
        let dirs: Vec<PathBuf> = std::env::split_paths(v).collect();
        assert_eq!(dirs, [dir.join("node-v26/bin"), bin.path().to_path_buf()]);

        // The user's Node.js 22: nothing is required, nothing changes.
        fake(bin.path(), "node", "v22.11.0");
        assert!(requirements(&def, Some(path)).is_empty());
        assert!(
            with_runtime_path(&def, launch(), Some(data.path()), Some(path))
                .env
                .is_empty()
        );
    }

    /// Go: any `go` on `PATH` is the user's; Coqo's only when there is none.
    #[cfg(unix)]
    #[test]
    fn any_go_on_path_wins() {
        let bin = tempfile::tempdir().unwrap();
        let path = Some(bin.path().as_os_str());
        assert!(!user_has(GO, Some(1), path));
        fake(bin.path(), "go", "go version go1.22.9 linux/amd64");
        assert!(user_has(GO, Some(1), path));
    }

    /// The managed Go builds the newest gopls pinned, so gopls never needs
    /// a Go Coqo doesn't have.
    #[test]
    fn coqos_go_builds_the_newest_gopls() {
        let def = crate::lang::go::server();
        let Some(recipe @ InstallRecipe::GoInstall { .. }) = &def.install else {
            panic!("gopls is a go install");
        };
        let have = crate::registry::parse_go_version(&format!("go{GO_VERSION}"));
        assert_eq!(recipe.version_for_go(have), Ok(recipe.version()));
        let r = def.runtime.as_ref().unwrap();
        assert!(r.on_path);
        assert_eq!(r.provided_by, Some((GO.to_owned(), GO_VERSION.to_owned())));
    }

    /// Every npm server runs on Coqo's Node.js when the user has none.
    #[test]
    fn every_npm_server_is_provided_node() {
        let registry = crate::Registry::builtin();
        let mut n = 0;
        for def in registry.all() {
            if matches!(def.install, Some(InstallRecipe::Npm { .. })) {
                let r = def.runtime.as_ref().expect("a runtime");
                assert_eq!(r.name, NODE, "{}", def.id);
                assert!(r.on_path, "{}", def.id);
                assert_eq!(
                    r.provided_by,
                    Some((NODE.to_owned(), NODE_MAJOR.to_owned())),
                    "{}",
                    def.id
                );
                n += 1;
            }
            if matches!(def.install, Some(InstallRecipe::Pip { .. })) {
                let r = def.runtime.as_ref().expect("a runtime");
                assert_eq!(
                    r.provided_by,
                    Some((UV.to_owned(), UV_VERSION.to_owned())),
                    "{}",
                    def.id
                );
                assert!(!r.on_path, "{}", def.id);
            }
        }
        assert!(n >= 6, "{n} npm servers");
    }
}
