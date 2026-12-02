// SPDX-License-Identifier: Apache-2.0

//! What the real-server tests share (`rust_analyzer.rs`, `web.rs`): a
//! manager over a scratch copy of a fixture, with the servers under test,
//! and helpers to wait for a server's answers.
//!
//! A real-server test finds its server like Coqo does, or at a
//! `COQO_TEST_<SERVER>` path, and **skips** (passes, saying so) when it is
//! missing: CI has no language servers.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_lsp_client::registry::{Lookup, resolve};
use coqo_lsp_client::{DiskHost, DocRef, LspManager, ManagerConfig, Registry, ServerDef};
use coqo_protocol::methods::lsp::{Location, Pos, ServerInfo, ServerState, Target};
use coqo_protocol::methods::workspace::RootId;

pub const WS: &str = "ws";

/// The server's program: `$<env>`, else found like Coqo finds it. A
/// program found on its own that does not answer its version flag (a
/// proxy for a component that is not installed) is not the server.
pub fn find(def: &ServerDef, env: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(env) {
        return Some(PathBuf::from(p));
    }
    let lookup = Lookup {
        probe: true,
        ..Lookup::default()
    };
    let program = resolve(def, &lookup).program?;
    if let Some(args) = &def.version_args {
        let ok = std::process::Command::new(&program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok {
            eprintln!("{} does not run: not used", program.display());
            return None;
        }
    }
    Some(program)
}

pub struct Session {
    pub load: Duration,
    pub root: PathBuf,
    pub host: Arc<DiskHost>,
    pub mgr: Arc<LspManager>,
    started: Instant,
}

impl Session {
    /// A manager with `servers` (each run as its program), over workspace
    /// `root`, keeping per-project state in `data`. Asserts that nothing
    /// runs yet.
    pub async fn start(
        servers: Vec<(ServerDef, PathBuf)>,
        root: PathBuf,
        data: PathBuf,
        load: Duration,
    ) -> Self {
        let mut registry = Registry::empty();
        let host = DiskHost::new();
        for (def, program) in servers {
            host.set_override(&def.id, &program.display().to_string());
            registry.add(def);
        }
        let mgr = LspManager::new(
            ManagerConfig {
                registry,
                data_dir: Some(data),
                request_timeout: Duration::from_secs(120),
                start_timeout: load,
                idle_after: None,
                ..ManagerConfig::default()
            },
            Arc::clone(&host),
        );
        mgr.set_workspace(WS, vec![(RootId(0), root.clone())]);
        let s = Self {
            load,
            root,
            host,
            mgr,
            started: Instant::now(),
        };
        // Nothing runs until the bolt starts it.
        for info in s.mgr.servers(WS).await {
            assert!(!info.enabled && info.instances.is_empty(), "{info:?}");
        }
        s
    }

    pub async fn info(&self, server: &str) -> ServerInfo {
        self.mgr
            .servers(WS)
            .await
            .into_iter()
            .find(|s| s.id == server)
            .unwrap()
    }

    pub fn doc(&self, rel: &str) -> DocRef {
        DocRef {
            workspace: WS.into(),
            path: self.root.join(rel),
            rev: None,
        }
    }

    /// Open `rel` with its text on disk, and return it.
    pub fn open(&self, rel: &str) -> String {
        let text = std::fs::read_to_string(self.root.join(rel)).unwrap();
        self.mgr.open_doc(WS, &self.root.join(rel), &text, 0);
        text
    }

    /// Start `server` (what the bolt does) and wait until it is ready.
    pub async fn enable(&self, server: &str) {
        self.mgr.start(WS, server).await.unwrap();
        let deadline = Instant::now() + self.load;
        loop {
            let info = self.info(server).await;
            if info.instances.iter().any(|i| i.state == ServerState::Ready) {
                break;
            }
            assert!(
                !info
                    .instances
                    .iter()
                    .any(|i| matches!(i.state, ServerState::Failed | ServerState::Missing)),
                "{info:?}"
            );
            assert!(Instant::now() < deadline, "never ready: {info:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        self.log(&format!(
            "{server} ready: {:?}",
            self.info(server).await.command.version
        ));
    }

    pub fn log(&self, what: &str) {
        eprintln!("[{:>6.1}s] {what}", self.started.elapsed().as_secs_f64());
    }

    /// Ask `f` until `ok` holds of its answer (servers answer empty while
    /// they are still loading a project).
    pub async fn until<T: std::fmt::Debug, F, Fut>(
        &self,
        what: &str,
        f: F,
        ok: impl Fn(&T) -> bool,
    ) -> T
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let deadline = Instant::now() + self.load;
        let t0 = Instant::now();
        loop {
            let v = f().await;
            if ok(&v) {
                self.log(&format!("{what}: ok in {:.0} ms", t0.elapsed().as_millis()));
                return v;
            }
            assert!(
                Instant::now() < deadline,
                "{what}: never got it, last {v:?}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

/// The position of the `nth` (0-based) `needle` in `text`, `skip` bytes in.
pub fn at(text: &str, needle: &str, nth: usize, skip: usize) -> Pos {
    let off = text
        .match_indices(needle)
        .nth(nth)
        .unwrap_or_else(|| panic!("no {needle:?} #{nth}"))
        .0
        + skip;
    let line = text[..off].matches('\n').count();
    let col = off - text[..off].rfind('\n').map_or(0, |i| i + 1);
    Pos::new(u32::try_from(line).unwrap(), u32::try_from(col).unwrap())
}

/// Whether a location is in workspace file `rel`.
pub fn in_file(locs: &[Location], rel: &str) -> bool {
    locs.iter()
        .any(|l| matches!(&l.target, Target::Workspace { path, .. } if path == rel))
}

/// Copy a fixture, without build output or installed packages.
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            if !matches!(
                e.file_name().to_str(),
                Some("target" | "node_modules" | ".venv" | "__pycache__")
            ) {
                copy_dir(&e.path(), &dest);
            }
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

/// A fresh folder under Cargo's test scratch folder (`target/tmp`), never
/// the system's temp folder: servers build there.
pub fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(dir).unwrap()
}

/// A fixture under `fixtures/`.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}
