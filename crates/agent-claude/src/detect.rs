// SPDX-License-Identifier: Apache-2.0

//! What is installed: the user's `claude`, Node.js and npm on `PATH`, and
//! the adapter in Coqo's data directory. Cheap enough to run for every
//! `agents/providers` (file checks; `node --version` is cached per binary).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use coqo_acp_host::npm::{self, NodeFinder};

pub use coqo_acp_host::npm::Node;

use crate::{ADAPTER_BIN, ADAPTER_PACKAGE, ADAPTER_VERSION, MIN_NODE_MAJOR};

/// The user's Claude Code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claude {
    /// Where `PATH` finds `claude` (for the terminal the user signs in in).
    pub on_path: PathBuf,
    /// The binary itself, symlinks resolved: `CLAUDE_CODE_EXECUTABLE`.
    pub real: PathBuf,
}

/// Everything the provider needs, found at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detection {
    /// `claude`, if found.
    pub claude: Option<Claude>,
    /// `node`, if found.
    pub node: Option<Node>,
    /// `npm`, if found.
    pub npm: Option<PathBuf>,
    /// The adapter's install directory (`<data dir>/claude-acp`).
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
        self.claude.is_some() && self.node_ok() && self.adapter_ok()
    }
}

/// `<dir>/node_modules/.bin/claude-agent-acp`.
pub fn adapter_bin(dir: &Path) -> PathBuf {
    npm::package_bin(dir, ADAPTER_BIN)
}

/// The installed adapter's `package.json` version.
pub fn installed_version(dir: &Path) -> Option<String> {
    npm::installed_version(dir, ADAPTER_PACKAGE)
}

/// Finds things, caching `node --version` per binary.
#[derive(Debug)]
pub struct Detector {
    node: NodeFinder,
    adapter_dir: PathBuf,
}

impl Detector {
    /// Searches `path` (the daemon's `PATH` when `None`), with the adapter
    /// in `adapter_dir`.
    pub fn new(path: Option<OsString>, adapter_dir: PathBuf) -> Self {
        Self {
            node: NodeFinder::new(path),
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
        let claude = self.node.find("claude").and_then(|on_path| {
            let real = std::fs::canonicalize(&on_path).ok()?;
            Some(Claude { on_path, real })
        });
        Detection {
            claude,
            node: self.node.node(),
            npm: self.node.npm(),
            adapter_dir: self.adapter_dir.clone(),
            adapter_version: installed_version(&self.adapter_dir),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn finds_executables_on_path_and_resolves_claude() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (a, b, versions) = (root.join("a"), root.join("b"), root.join("versions"));
        for d in [&a, &b, &versions] {
            std::fs::create_dir(d).unwrap();
        }
        let script = |p: &Path, body: &str, mode: u32| {
            std::fs::write(p, body).unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        // Not executable: skipped.
        script(&a.join("claude"), "", 0o644);
        let real = versions.join("2.1.0");
        script(&real, "#!/bin/sh\n", 0o755);
        std::os::unix::fs::symlink(&real, b.join("claude")).unwrap();
        script(&b.join("node"), "#!/bin/sh\necho v20.11.1\n", 0o755);

        let path = std::env::join_paths(["relative".into(), a.clone(), b.clone()]).unwrap();
        let adapter = root.join("claude-acp");
        let found = Detector::new(Some(path), adapter.clone()).detect();
        assert_eq!(
            found.claude,
            Some(Claude {
                on_path: b.join("claude"),
                real
            })
        );
        let node = found.node.clone().unwrap();
        assert_eq!(node.version, Some((20, 11, 1)));
        assert!(!node.at_least(MIN_NODE_MAJOR));
        assert_eq!(found.npm, None);
        assert_eq!(found.adapter_version, None);
        assert!(!found.ready());

        // The adapter counts only at the pinned version, with its bin.
        let package = adapter.join("node_modules/@agentclientprotocol/claude-agent-acp");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("package.json"), r#"{"version":"0.1.0"}"#).unwrap();
        assert_eq!(installed_version(&adapter).as_deref(), Some("0.1.0"));
        let found = Detector::new(Some(OsString::new()), adapter.clone()).detect();
        assert!(!found.adapter_ok());
        std::fs::write(
            package.join("package.json"),
            format!(r#"{{"version":"{ADAPTER_VERSION}"}}"#),
        )
        .unwrap();
        let found = Detector::new(Some(OsString::new()), adapter.clone()).detect();
        assert!(!found.adapter_ok(), "no bin yet");
        std::fs::create_dir_all(adapter.join("node_modules/.bin")).unwrap();
        std::fs::write(adapter_bin(&adapter), "").unwrap();
        let found = Detector::new(Some(OsString::new()), adapter).detect();
        assert!(found.adapter_ok());
        assert!(found.claude.is_none() && found.node.is_none());
    }
}
