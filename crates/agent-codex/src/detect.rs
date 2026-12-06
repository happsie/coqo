// SPDX-License-Identifier: Apache-2.0

//! What is installed: the user's `codex`, Node.js and npm on `PATH`, and
//! the adapter in Coqo's data directory. Cheap enough to run for every
//! `agents/providers` (file checks; `node --version` is cached per binary).
//! Nothing here runs `codex` or reads its files.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use coqo_acp_host::npm::{self, Node, NodeFinder};

use crate::{ADAPTER_BIN, ADAPTER_PACKAGE, ADAPTER_VERSION, MIN_NODE_MAJOR};

/// The user's Codex CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Codex {
    /// Where it was found: on `PATH`, or the `codex.command` setting (for
    /// the terminal the user signs in in).
    pub on_path: PathBuf,
    /// The executable itself, symlinks resolved: `CODEX_PATH`.
    pub real: PathBuf,
}

/// Everything the provider needs, found at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detection {
    /// `codex`, if found.
    pub codex: Option<Codex>,
    /// The `codex.command` setting, when it names no executable.
    pub bad_command: Option<PathBuf>,
    /// `node`, if found.
    pub node: Option<Node>,
    /// `npm`, if found.
    pub npm: Option<PathBuf>,
    /// The adapter's install directory (`<data dir>/codex-acp`).
    pub adapter_dir: PathBuf,
    /// The installed adapter's version, if any.
    pub adapter_version: Option<String>,
}

impl Detection {
    /// Whether Node.js can run the adapter.
    pub fn node_ok(&self) -> bool {
        self.node
            .as_ref()
            .is_some_and(|n| n.at_least(MIN_NODE_MAJOR))
    }

    /// Whether the pinned adapter version is installed.
    pub fn adapter_ok(&self) -> bool {
        self.adapter_version.as_deref() == Some(ADAPTER_VERSION)
            && adapter_bin(&self.adapter_dir).is_file()
    }

    /// Whether a session can start.
    pub fn ready(&self) -> bool {
        self.codex.is_some() && self.node_ok() && self.adapter_ok()
    }
}

/// `<dir>/node_modules/.bin/codex-acp`.
pub fn adapter_bin(dir: &Path) -> PathBuf {
    npm::package_bin(dir, ADAPTER_BIN)
}

/// Finds things, caching `node --version` per binary.
#[derive(Debug)]
pub struct Detector {
    node: NodeFinder,
    command: Option<PathBuf>,
    adapter_dir: PathBuf,
}

impl Detector {
    /// Searches `path` (the daemon's `PATH` when `None`) for `codex`,
    /// unless `command` (the `codex.command` setting) names it, with the
    /// adapter in `adapter_dir`.
    pub fn new(path: Option<OsString>, command: Option<PathBuf>, adapter_dir: PathBuf) -> Self {
        Self {
            node: NodeFinder::new(path),
            command,
            adapter_dir,
        }
    }

    /// The adapter's install directory.
    pub fn adapter_dir(&self) -> &Path {
        &self.adapter_dir
    }

    /// The `PATH` searched.
    pub fn path(&self) -> OsString {
        self.node.path()
    }

    /// What is installed now.
    pub fn detect(&self) -> Detection {
        let found = match &self.command {
            // An absolute path only: a relative one would depend on where
            // the daemon happened to start.
            Some(command) => {
                Some(command.clone()).filter(|c| c.is_absolute() && npm::is_executable(c))
            }
            None => self.node.find("codex"),
        };
        let codex = found.and_then(|on_path| {
            let real = std::fs::canonicalize(&on_path).ok()?;
            Some(Codex { on_path, real })
        });
        Detection {
            bad_command: self.command.clone().filter(|_| codex.is_none()),
            codex,
            node: self.node.node(),
            npm: self.node.npm(),
            adapter_dir: self.adapter_dir.clone(),
            adapter_version: npm::installed_version(&self.adapter_dir, ADAPTER_PACKAGE),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;

    /// Writes an executable script through a child process, so this
    /// process never holds it open for writing: a test that forks meanwhile
    /// would inherit the descriptor, and running the script would fail with
    /// ETXTBSY.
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
    fn finds_codex_on_path_resolved_and_the_pinned_adapter() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (bin, lib) = (root.join("bin"), root.join("lib"));
        for d in [&bin, &lib] {
            std::fs::create_dir(d).unwrap();
        }
        let real = lib.join("codex-0.174.0");
        script(&real, "#!/bin/sh\n", 0o755);
        std::os::unix::fs::symlink(&real, bin.join("codex")).unwrap();
        script(&bin.join("node"), "#!/bin/sh\necho v18.2.0\n", 0o755);

        let adapter = root.join("codex-acp");
        let path = std::env::join_paths([bin.clone()]).unwrap();
        let found = Detector::new(Some(path.clone()), None, adapter.clone()).detect();
        assert_eq!(
            found.codex,
            Some(Codex {
                on_path: bin.join("codex"),
                real: real.clone()
            })
        );
        assert_eq!(found.bad_command, None);
        assert!(!found.node_ok(), "{:?}", found.node);
        assert_eq!(found.npm, None);
        assert!(!found.ready());

        // The adapter counts only at the pinned version, with its bin.
        let package = adapter.join("node_modules/@agentclientprotocol/codex-acp");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("package.json"), r#"{"version":"0.1.0"}"#).unwrap();
        let detector = Detector::new(Some(path), None, adapter.clone());
        assert!(!detector.detect().adapter_ok());
        std::fs::write(
            package.join("package.json"),
            format!(r#"{{"version":"{ADAPTER_VERSION}"}}"#),
        )
        .unwrap();
        assert!(!detector.detect().adapter_ok(), "no bin yet");
        std::fs::create_dir_all(adapter.join("node_modules/.bin")).unwrap();
        std::fs::write(adapter_bin(&adapter), "").unwrap();
        assert!(detector.detect().adapter_ok());
        // Node is too old, so still not ready.
        assert!(!detector.detect().ready());
        script(&bin.join("node"), "#!/bin/sh\necho v20.0.0\n", 0o755);
        let fresh = Detector::new(Some(std::env::join_paths([bin]).unwrap()), None, adapter);
        assert!(fresh.detect().ready());
    }

    #[test]
    fn the_command_setting_names_codex_instead_of_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let on_path = root.join("codex");
        script(&on_path, "#!/bin/sh\n", 0o755);
        let mine = root.join("my-codex");
        script(&mine, "#!/bin/sh\n", 0o755);
        let path = std::env::join_paths([root.clone()]).unwrap();
        let adapter = root.join("codex-acp");

        let found = Detector::new(Some(path.clone()), Some(mine.clone()), adapter.clone()).detect();
        assert_eq!(found.codex.unwrap().real, mine);

        // A setting that names nothing runnable is reported, and PATH is
        // not used behind the user's back.
        for bad in [root.join("missing"), PathBuf::from("codex")] {
            let found =
                Detector::new(Some(path.clone()), Some(bad.clone()), adapter.clone()).detect();
            assert_eq!(found.codex, None);
            assert_eq!(found.bad_command, Some(bad));
        }
    }
}
