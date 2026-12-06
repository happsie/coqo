// SPDX-License-Identifier: Apache-2.0

//! What an agent provider needs when its ACP adapter is an npm package run
//! by Node.js: finding executables on `PATH`, the Node.js version (cached
//! per binary), the installed package's version, and the `npm install` run.
//!
//! The provider crate decides what to install and when (only when the user
//! asks); nothing here knows an agent.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use coqo_agents::ProviderError;
use tokio::io::AsyncReadExt as _;

/// The first executable `name` in the absolute directories of `path`.
pub fn find_on_path(name: &str, path: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Whether `path` is a file the user may execute.
#[cfg(unix)]
pub fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Whether `path` is a file.
#[cfg(not(unix))]
pub fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// A Node.js version: major, minor, patch.
pub type NodeVersion = (u32, u32, u32);

/// Node.js on `PATH`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Where `PATH` finds `node`.
    pub path: PathBuf,
    /// `node --version`, if it ran.
    pub version: Option<NodeVersion>,
}

impl Node {
    /// Whether its major version is `major` or newer.
    pub fn at_least(&self, major: u32) -> bool {
        self.version.is_some_and(|(found, _, _)| found >= major)
    }

    /// The version as `v24.18.0`, or "an unknown version".
    pub fn version_label(&self) -> String {
        self.version.map_or_else(
            || "an unknown version".into(),
            |(a, b, c)| format!("v{a}.{b}.{c}"),
        )
    }
}

/// `v24.18.0` → `(24, 18, 0)`.
pub fn parse_node_version(output: &str) -> Option<NodeVersion> {
    let v = output.trim().strip_prefix('v')?;
    let mut parts = v.splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts
        .next()?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((major, minor, patch))
}

type NodeKey = (PathBuf, Option<SystemTime>);

/// Finds `node` and `npm` on a `PATH`, caching `node --version` per binary
/// (by its resolved path and modification time), so a status check costs
/// file checks only.
#[derive(Debug)]
pub struct NodeFinder {
    path: Option<OsString>,
    versions: Mutex<Option<(NodeKey, Option<NodeVersion>)>>,
}

impl NodeFinder {
    /// Searches `path`; the daemon's `PATH` when `None`.
    pub fn new(path: Option<OsString>) -> Self {
        Self {
            path,
            versions: Mutex::new(None),
        }
    }

    /// The `PATH` searched.
    pub fn path(&self) -> OsString {
        self.path
            .clone()
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default()
    }

    /// The first executable `name` on the `PATH`.
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        find_on_path(name, &self.path())
    }

    /// `node`, with its version.
    pub fn node(&self) -> Option<Node> {
        let path = self.find("node")?;
        let version = self.node_version(&path);
        Some(Node { path, version })
    }

    /// `npm`.
    pub fn npm(&self) -> Option<PathBuf> {
        self.find("npm")
    }

    fn node_version(&self, node: &Path) -> Option<NodeVersion> {
        let real = std::fs::canonicalize(node).unwrap_or_else(|_| node.to_path_buf());
        let modified = std::fs::metadata(&real).and_then(|m| m.modified()).ok();
        let key = (real, modified);
        let mut cache = self.versions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((cached, version)) = cache.as_ref()
            && *cached == key
        {
            return *version;
        }
        let version = Command::new(node)
            .arg("--version")
            .env("PATH", self.path())
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| parse_node_version(&String::from_utf8_lossy(&o.stdout)));
        *cache = Some((key, version));
        version
    }
}

/// `<dir>/node_modules/.bin/<bin>`: where npm links a package's executable.
pub fn package_bin(dir: &Path, bin: &str) -> PathBuf {
    dir.join("node_modules").join(".bin").join(bin)
}

/// The version in the `package.json` of `package` (`@scope/name` or `name`)
/// installed under `dir`.
pub fn installed_version(dir: &Path, package: &str) -> Option<String> {
    let mut manifest = dir.join("node_modules");
    manifest.extend(package.split('/'));
    manifest.push("package.json");
    let text = std::fs::read_to_string(manifest).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    json.get("version")?.as_str().map(str::to_owned)
}

/// The arguments of an `npm install` of `spec` (`<package>@<version>`) into
/// `dir`, without optional dependencies: for the adapters Coqo installs,
/// those are the agent binaries the adapter would bundle, and Coqo runs the
/// user's own instead.
pub fn install_args(dir: &Path, spec: &str) -> Vec<OsString> {
    vec![
        "install".into(),
        "--prefix".into(),
        dir.into(),
        "--omit=optional".into(),
        "--save-exact".into(),
        "--no-fund".into(),
        "--no-audit".into(),
        "--loglevel=error".into(),
        spec.into(),
    ]
}

/// One `npm install`.
#[derive(Clone, Debug)]
pub struct NpmInstall {
    /// The `npm` to run.
    pub npm: PathBuf,
    /// Its arguments ([`install_args`]).
    pub args: Vec<OsString>,
    /// The directory to install into; created if missing.
    pub dir: PathBuf,
    /// The `PATH` npm runs with (it starts `node`).
    pub path: OsString,
    /// Variables of the daemon's environment not to pass on.
    pub env_remove: Vec<OsString>,
    /// How long it may take.
    pub timeout: Duration,
}

impl NpmInstall {
    /// Runs it. On failure the error carries the last lines npm wrote.
    pub async fn run(self) -> Result<(), ProviderError> {
        let dir = &self.dir;
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| ProviderError::Failed(format!("cannot create {}: {e}", dir.display())))?;
        let mut command = tokio::process::Command::new(&self.npm);
        command
            .args(&self.args)
            .current_dir(dir)
            .env("PATH", &self.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in &self.env_remove {
            command.env_remove(key);
        }
        let mut child = command
            .spawn()
            .map_err(|e| ProviderError::Failed(format!("cannot run npm: {e}")))?;
        let mut stderr = child.stderr.take();
        let run = async {
            let mut err = Vec::new();
            if let Some(s) = stderr.as_mut() {
                let _ = s.read_to_end(&mut err).await;
            }
            (child.wait().await, err)
        };
        let (status, err) = tokio::time::timeout(self.timeout, run)
            .await
            .map_err(|_| ProviderError::Failed("npm install timed out".into()))?;
        let status = status.map_err(|e| ProviderError::Failed(format!("npm: {e}")))?;
        if status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&err);
        let mut tail: Vec<&str> = err.lines().rev().take(6).collect();
        tail.reverse();
        tracing::warn!(%status, "npm install failed: {}", tail.join(" | "));
        Err(ProviderError::Failed(format!(
            "npm install failed ({status}): {}",
            tail.join("\n")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes an executable script through a child process, so this
    /// process never holds it open for writing: a test that forks meanwhile
    /// would inherit the descriptor, and running the script would fail with
    /// ETXTBSY.
    #[cfg(unix)]
    fn script(path: &Path, body: &str, mode: u32) {
        use std::io::Write as _;
        let mut sh = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod \"$2\" \"$1\"", "sh"])
            .arg(path)
            .arg(format!("{mode:o}"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
        assert!(sh.wait().unwrap().success());
    }

    #[test]
    fn node_versions_parse() {
        assert_eq!(parse_node_version("v24.18.0\n"), Some((24, 18, 0)));
        assert_eq!(parse_node_version("v22.0.1-nightly"), Some((22, 0, 1)));
        assert_eq!(parse_node_version("24.1.0"), None);
        assert_eq!(parse_node_version("vx"), None);
    }

    #[test]
    fn install_args_pin_the_package_and_skip_optional_dependencies() {
        let args = install_args(Path::new("/data/x-acp"), "@scope/x-acp@1.2.3");
        let args: Vec<_> = args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(&args[..3], ["install", "--prefix", "/data/x-acp"]);
        assert!(args.contains(&"--omit=optional"));
        assert!(args.contains(&"--save-exact"));
        assert_eq!(args.last().unwrap(), &"@scope/x-acp@1.2.3");
    }

    #[cfg(unix)]
    #[test]
    fn finds_executables_node_and_an_installed_package() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (a, b) = (root.join("a"), root.join("b"));
        for d in [&a, &b] {
            std::fs::create_dir(d).unwrap();
        }
        // Not executable: skipped. A relative directory: skipped.
        script(&a.join("node"), "", 0o644);
        script(&b.join("node"), "#!/bin/sh\necho v20.11.1\n", 0o755);
        let path = std::env::join_paths(["relative".into(), a, b.clone()]).unwrap();
        let finder = NodeFinder::new(Some(path));
        let node = finder.node().unwrap();
        assert_eq!(node.path, b.join("node"));
        assert_eq!(node.version, Some((20, 11, 1)));
        assert!(node.at_least(20) && !node.at_least(22));
        assert_eq!(node.version_label(), "v20.11.1");
        assert_eq!(finder.npm(), None);

        let install = root.join("x-acp");
        assert_eq!(installed_version(&install, "@scope/x-acp"), None);
        let package = install.join("node_modules/@scope/x-acp");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("package.json"), r#"{"version":"1.2.3"}"#).unwrap();
        assert_eq!(
            installed_version(&install, "@scope/x-acp").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            package_bin(&install, "x-acp"),
            install.join("node_modules/.bin/x-acp")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_install_reports_what_npm_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let npm = root.join("npm");
        script(
            &npm,
            "#!/bin/sh\necho 'E404 no such package' >&2\nexit 1\n",
            0o755,
        );
        let install = NpmInstall {
            npm: npm.clone(),
            args: install_args(&root.join("into"), "x@1"),
            dir: root.join("into"),
            path: std::env::var_os("PATH").unwrap_or_default(),
            env_remove: Vec::new(),
            timeout: Duration::from_secs(30),
        };
        let error = install.clone().run().await.unwrap_err().to_string();
        assert!(error.contains("E404 no such package"), "{error}");
        assert!(root.join("into").is_dir());

        script(&npm, "#!/bin/sh\nexit 0\n", 0o755);
        install.run().await.unwrap();
    }
}
