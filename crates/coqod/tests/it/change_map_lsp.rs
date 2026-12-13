// SPDX-License-Identifier: Apache-2.0

//! The code graph with a language server (#1264): `symbols/namedMap` asks a
//! ready server (the scripted `coqod-fake-lsp-server`) for the calls of
//! the symbols at its centre and merges them over the index's map. A server
//! that is off or still loading is not asked; a slow one is cut off at the
//! map's deadline.
//!
//! The tests wait on the signals themselves: the index's ready signal and
//! the server's state events (`lsp/events`). A *loading* server is waited
//! for as `Indexing`, not as `Readiness::Loading`: that also covers
//! `Starting`, before the process has answered `initialize` and before the
//! manager has a server to read its log from (#1295).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_kernel::Registries;
use coqo_kernel::supervisor::{Backoff, RestartMode, RestartPolicy};
use coqo_lsp_client::registry::{DocumentFilter, RootMode};
use coqo_lsp_client::{ManagerConfig, Readiness, Registry, ServerDef};
use coqo_protocol::methods::lsp::{self as lspm, LspEvent, ServerParams, ServerState};
use coqo_protocol::methods::symbols::{
    self as sm, ChangeMapResult, LanguageSource, LinksFrom, NamedMapParams, ServerReadiness,
    SymbolName,
};
use coqo_protocol::methods::workspace::{OpenParams, RootId, WorkspaceId};
use coqo_protocol::server::{Server, ServerConfig};
use coqo_protocol::{Client, ClientConfig, Router};
use coqo_storage::DataDirs;
use coqod::buffers::{BufferConfig, BufferService};
use coqod::change_map::{self, ChangeMaps};
use coqod::git::GitService;
use coqod::lsp::{self, LspService};
use coqod::symbols::SymbolService;
use coqod::workspace::WorkspaceService;
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

const FAKE: &str = env!("CARGO_BIN_EXE_coqod-fake-lsp-server");
const TIMEOUT: Duration = Duration::from_secs(20);

/// `route` is defined twice: only a server that knows `r`'s type can tell
/// which one `r.route()` calls. `serve` calls `helper` plainly in its own
/// file (certain by the index), and `tally` calls `util::count` (likely).
const ROUTER: &str = "\
pub struct Router;
impl Router {
    pub fn route(&self) -> u32 { 1 }
}
";
const OTHER: &str = "\
pub struct Other;
impl Other {
    pub fn route(&self) -> u32 { 2 }
}
";
const APP: &str = "\
use crate::router::Router;
pub fn serve(r: &Router) -> u32 {
    r.route() + helper()
}
pub fn helper() -> u32 { 3 }
pub fn tally() -> u32 { util::count() }
";
const UTIL: &str = "\
pub fn count() -> u32 { 0 }
";

/// The server's call graph: `serve` calls `Router::route`, and nothing
/// else (so it contradicts the index on `helper` and `count`).
const CALLS: &str =
    r#"[{"from": ["src/app.rs", 1, 7, "serve"], "to": ["src/router.rs", 2, 11, "route"]}]"#;

struct Harness {
    client: Client,
    lsp: Arc<LspService>,
    symbols: Arc<SymbolService>,
    workspace: WorkspaceId,
    root: RootId,
    project: PathBuf,
    shutdown: CancellationToken,
    _dir: tempfile::TempDir,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// The project, a mock server for `.rs` files started with `args` (`ready`:
/// a ready signal it never sends on its own, so it stays loading), and the
/// change maps with `budget`.
async fn harness(args: &[&str], loading: bool, budget: Duration) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap().join("ws");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("mock.root"), "").unwrap();
    for (path, text) in [
        ("src/router.rs", ROUTER),
        ("src/other.rs", OTHER),
        ("src/app.rs", APP),
        ("src/util.rs", UTIL),
    ] {
        std::fs::write(root.join(path), text).unwrap();
    }
    let data = DataDirs::at(dir.path().join("data"));
    let workspaces = Arc::new(WorkspaceService::open(data.clone()).unwrap());
    let info = workspaces
        .open_workspace(OpenParams {
            path: Some(root.to_string_lossy().into_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let buffers = BufferService::new(
        Arc::clone(&workspaces),
        data.clone(),
        BufferConfig::default(),
    );
    let mut all = vec!["--name", "mock"];
    all.extend_from_slice(args);
    let mut def = ServerDef::new(
        "mock",
        "Mock",
        "coqod-fake-lsp-server",
        vec![DocumentFilter::new("rust", &["*.rs"])],
    )
    .args(&all)
    .roots(RootMode::Nearest, &["mock.root"]);
    if loading {
        def = def.ready_when("mock/importState", "/state", "FINISHED");
    }
    let mut registry = Registry::empty();
    registry.add(def);
    let config = ManagerConfig {
        registry,
        restart: RestartPolicy {
            mode: RestartMode::Never,
            backoff: Backoff {
                initial: Duration::from_millis(50),
                max: Duration::from_millis(400),
                multiplier: 2,
            },
            max_restarts: Some(0),
            reset_after: Duration::from_secs(30),
        },
        path_env: Some(Path::new(FAKE).parent().unwrap().as_os_str().to_owned()),
        probe: false,
        idle_after: None,
        // Far longer than any map's budget: a map that waited for a
        // hanging answer would take this long.
        request_timeout: Duration::from_secs(120),
        ..ManagerConfig::default()
    };
    let shutdown = CancellationToken::new();
    let lsp = LspService::new(
        config,
        Arc::clone(&buffers),
        Arc::clone(&workspaces),
        None,
        None,
        shutdown.clone(),
    );
    let symbols = SymbolService::new(
        Arc::clone(&workspaces),
        Arc::clone(&buffers),
        None,
        shutdown.clone(),
    );
    let mods = Registries::new();
    coqo_git::register(&mods, coqo_git::GitOptions::default()).unwrap();
    let git = GitService::new(Arc::clone(&workspaces), mods);
    let maps = ChangeMaps::with_budget(git, Arc::clone(&symbols), Some(Arc::clone(&lsp)), budget);
    let router = lsp::register(Router::new(), Arc::clone(&lsp));
    let router = change_map::register(router, maps);
    let server = Server::new(router, ServerConfig::new("coqod", "test"));
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let (client, _notes) = Client::connect(client_io, ClientConfig::new("test", "test"))
        .await
        .unwrap();
    Harness {
        client,
        lsp,
        symbols,
        workspace: info.id,
        root: info.roots[0].id,
        project: root,
        shutdown,
        _dir: dir,
    }
}

impl Harness {
    /// Switch the mock on and wait for its state event `want`: `Ready`, or
    /// `Indexing` (running, its ready signal not sent yet). Both come after
    /// it answered `initialize`, so it runs and has a log.
    async fn start(&self, want: ServerState) {
        let mut events = self
            .client
            .subscribe::<lspm::Events>(
                lspm::EventsParams {
                    workspace: self.workspace.clone(),
                },
                None,
            )
            .await
            .unwrap();
        self.client
            .request::<lspm::Start>(ServerParams {
                workspace: self.workspace.clone(),
                server: "mock".into(),
            })
            .await
            .unwrap();
        let mut seen = Vec::new();
        let reached = tokio::time::timeout(TIMEOUT, async {
            while let Some(ev) = events.next().await {
                if let LspEvent::State { state, .. } = ev.unwrap().event {
                    seen.push(state);
                    if state == want {
                        return true;
                    }
                }
            }
            false
        })
        .await;
        assert_eq!(reached, Ok(true), "the mock went {seen:?}, not to {want:?}");
    }

    /// The named map of `names` (`path`, `container`, `name`).
    async fn map(&self, names: &[(&str, &str, &str)]) -> ChangeMapResult {
        let symbols: Vec<SymbolName> = names
            .iter()
            .map(|(path, container, name)| SymbolName {
                root: self.root,
                path: (*path).into(),
                name: (*name).into(),
                container: if container.is_empty() {
                    Vec::new()
                } else {
                    vec![(*container).into()]
                },
                kinds: Vec::new(),
                line: None,
            })
            .collect();
        // A map made while the index is still being built may miss links.
        assert!(
            self.symbols.wait_ready(&self.workspace, TIMEOUT).await,
            "the index is still building"
        );
        let r = self
            .client
            .request::<sm::NamedMap>(NamedMapParams {
                workspace: self.workspace.clone(),
                symbols,
            })
            .await
            .unwrap();
        assert!(!r.map.indexing, "{:#?}", r.map);
        r.map
    }

    /// The methods the running mock received.
    async fn mock_log(&self) -> Vec<String> {
        let file = self.project.clone();
        let server = self
            .lsp
            .manager()
            .server_for(&self.workspace.0, "mock", &file)
            .expect("the mock runs");
        let state = server
            .request("mock/state", serde_json::json!({}))
            .await
            .unwrap();
        state["log"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|e| e["method"].as_str().map(str::to_owned))
            .collect()
    }
}

/// `from -> to confidence source [disputed]`, sorted.
fn links(m: &ChangeMapResult) -> Vec<String> {
    let mut out: Vec<String> = m
        .edges
        .iter()
        .map(|e| {
            let name = |i: u32| {
                let n = &m.nodes[i as usize];
                match n.container.last() {
                    Some(c) => format!("{c}::{}", n.name),
                    None => n.name.clone(),
                }
            };
            format!(
                "{} -> {} {:?} {:?}{}",
                name(e.from),
                name(e.to),
                e.confidence,
                e.source,
                if e.disputed { " disputed" } else { "" }
            )
        })
        .collect();
    out.sort();
    out
}

const NAMES: &[(&str, &str, &str)] = &[
    ("src/router.rs", "Router", "route"),
    ("src/app.rs", "", "serve"),
    ("src/util.rs", "", "count"),
];

fn source(server: ServerReadiness, used: LinksFrom, partial: bool) -> Vec<LanguageSource> {
    vec![LanguageSource {
        language: "rust".into(),
        server,
        used,
        partial,
    }]
}

/// What the index alone finds for [`NAMES`].
const INDEX_ONLY: &[&str] = &[
    "serve -> Router Likely Index",
    "serve -> helper Certain Index",
    "tally -> count Likely Index",
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ready_server_adds_the_call_through_a_typed_receiver_and_corrects_the_index() {
    let h = harness(&["--calls", CALLS], false, change_map::BUDGET).await;
    h.start(ServerState::Ready).await;
    let m = h.map(NAMES).await;
    assert_eq!(
        links(&m),
        [
            // A type used in the body: no call, never compared.
            "serve -> Router Likely Index",
            // Missed by the index: through a typed receiver.
            "serve -> Router::route Certain Server",
            // Certain by the index, not listed by the server: flagged.
            "serve -> helper Certain Index disputed",
        ],
        "{m:#?}"
    );
    // `tally -> count` was likely and the server listed no caller: gone.
    assert_eq!(
        m.sources,
        source(ServerReadiness::Ready, LinksFrom::IndexAndServer, false)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn with_the_server_off_or_loading_the_map_is_the_indexs_and_says_why() {
    let h = harness(&["--calls", CALLS], true, change_map::BUDGET).await;
    // Off: never started.
    let m = h.map(NAMES).await;
    assert_eq!(links(&m), INDEX_ONLY, "{m:#?}");
    assert_eq!(
        m.sources,
        source(ServerReadiness::Off, LinksFrom::Index, false)
    );
    assert_eq!(
        h.lsp
            .manager()
            .readiness(&h.workspace.0, &h.project.join("src/app.rs")),
        Readiness::Off,
        "the map started no server"
    );
    // Loading (running, no ready signal yet): not asked.
    h.start(ServerState::Indexing).await;
    assert_eq!(
        h.lsp
            .manager()
            .readiness(&h.workspace.0, &h.project.join("src/app.rs")),
        Readiness::Loading
    );
    let m = h.map(NAMES).await;
    assert_eq!(links(&m), INDEX_ONLY, "{m:#?}");
    assert_eq!(
        m.sources,
        source(ServerReadiness::Loading, LinksFrom::Index, false)
    );
    let log = h.mock_log().await;
    assert!(
        !log.iter().any(|m| m.starts_with("callHierarchy/")
            || m == "textDocument/prepareCallHierarchy"
            || m == "textDocument/references"),
        "a loading server was asked: {log:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_without_call_hierarchy_gives_callers_by_references() {
    let h = harness(&["--no-call-hierarchy"], false, change_map::BUDGET).await;
    h.start(ServerState::Ready).await;
    let m = h.map(&[("src/util.rs", "", "count")]).await;
    // The mock's references are every other occurrence of the word: the
    // call in `tally`.
    assert_eq!(links(&m), ["tally -> count Certain Both"], "{m:#?}");
    assert_eq!(
        m.sources,
        source(ServerReadiness::Ready, LinksFrom::IndexAndServer, false)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_deadline_holds_with_a_server_that_never_answers() {
    let budget = Duration::from_secs(2);
    let h = harness(&["--calls-hang"], false, budget).await;
    h.start(ServerState::Ready).await;
    let started = Instant::now();
    let m = h.map(NAMES).await;
    let took = started.elapsed();
    // Far below the manager's 120 s request timeout: cut at the budget.
    assert!(took < Duration::from_secs(30), "the map took {took:?}");
    assert_eq!(links(&m), INDEX_ONLY, "{m:#?}");
    assert_eq!(
        m.sources,
        source(ServerReadiness::Ready, LinksFrom::Index, true)
    );
}
