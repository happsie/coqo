// SPDX-License-Identifier: Apache-2.0

//! `symbols/search` with a language server running (issue #301): the
//! scripted server (`coqod-fake-lsp-server`) answers `workspace/symbol`
//! through the LSP framework (#47), and its symbols merge into the index's
//! results as `source: "lsp"`. With no server running (every bolt off), the
//! index answers alone.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_kernel::supervisor::{Backoff, RestartMode, RestartPolicy};
use coqo_lsp_client::registry::{DocumentFilter, RootMode};
use coqo_lsp_client::{ManagerConfig, Registry, ServerDef};
use coqo_protocol::methods::buffer::{self as bufm, ChangesParams};
use coqo_protocol::methods::editor::Position;
use coqo_protocol::methods::lsp::{self as lspm, ServerParams};
use coqo_protocol::methods::symbols::{self as sm, SearchParams, SearchResult, SymbolSource};
use coqo_protocol::methods::syntax::SymbolKind;
use coqo_protocol::methods::workspace::OpenParams;
use coqo_protocol::server::{Server, ServerConfig};
use coqo_protocol::{Client, ClientConfig, Router};
use coqo_storage::DataDirs;
use coqod::buffers::{BufferConfig, BufferService};
use coqod::lsp::{self, LspService};
use coqod::symbols::{self, LspSymbols, SymbolService};
use coqod::workspace::WorkspaceService;
use tokio_util::sync::CancellationToken;

const FAKE: &str = env!("CARGO_BIN_EXE_coqod-fake-lsp-server");
const TIMEOUT: Duration = Duration::from_secs(20);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_servers_symbols_merge_into_the_search() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap().join("ws");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("mock.root"), "").unwrap();
    // A file only the server knows (`.ma` has no grammar), with a
    // two-byte character before the name: columns are characters.
    std::fs::write(root.join("src/a.ma"), "é fn greetMock\n").unwrap();
    // And one the index knows.
    std::fs::write(root.join("src/b.ts"), "export function greetIndex() {}\n").unwrap();
    let data = DataDirs::at(dir.path().join("data"));
    let workspaces = Arc::new(WorkspaceService::open(data.clone()).unwrap());
    let info = workspaces
        .open_workspace(OpenParams {
            path: Some(root.to_string_lossy().into_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let (workspace, root_id) = (info.id, info.roots[0].id);
    let buffers = BufferService::new(
        Arc::clone(&workspaces),
        data.clone(),
        BufferConfig::default(),
    );
    let mut registry = Registry::empty();
    registry.add(
        ServerDef::new(
            "mock",
            "Mock",
            "coqod-fake-lsp-server",
            vec![DocumentFilter::new("mock", &["*.ma"])],
        )
        .args(&["--name", "mock"])
        .roots(RootMode::Nearest, &["mock.root"]),
    );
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
    let index = SymbolService::new(
        Arc::clone(&workspaces),
        Arc::clone(&buffers),
        None,
        shutdown.clone(),
    );
    index.add_provider(Arc::new(LspSymbols::new(
        Arc::clone(lsp.manager()),
        Arc::clone(&workspaces),
        Arc::clone(&buffers),
    )));
    let router = lsp::register(Router::new(), Arc::clone(&lsp));
    let router = symbols::register(router, index);
    let router = coqod::buffers::register(router, Arc::clone(&buffers));
    let server = Server::new(router, ServerConfig::new("coqod", "test"));
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let (client, _notes) = Client::connect(client_io, ClientConfig::new("test", "test"))
        .await
        .unwrap();

    let search = |query: &str| {
        let params = SearchParams {
            workspace: workspace.clone(),
            query: query.into(),
            kinds: None,
            path: None,
            limit: None,
        };
        let client = client.clone();
        async move { client.request::<sm::Search>(params).await.unwrap() }
    };
    let names = |r: &SearchResult| -> Vec<(String, SymbolSource)> {
        r.symbols
            .iter()
            .map(|s| (s.name.clone(), s.source))
            .collect()
    };
    let wait = |query: &'static str, expected: Vec<(String, SymbolSource)>| {
        let search = &search;
        async move {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let r = search(query).await;
                if !r.indexing && names(&r) == expected {
                    return r;
                }
                assert!(Instant::now() < deadline, "{query}: {:?}", names(&r));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };

    // The bolt off: no server runs, the index answers alone.
    wait("greet", vec![("greetIndex".into(), SymbolSource::Index)]).await;

    // The bolt on: the server starts and sees the open file.
    let a = client
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: workspace.clone(),
            root: root_id,
            path: "src/a.ma".into(),
            replica: None,
        })
        .await
        .unwrap();
    let _watching = client
        .subscribe::<bufm::Changes>(ChangesParams { buffer: a.buffer }, None)
        .await
        .unwrap();
    client
        .request::<lspm::Start>(ServerParams {
            workspace: workspace.clone(),
            server: "mock".into(),
        })
        .await
        .unwrap();
    let r = wait(
        "greet",
        vec![
            ("greetMock".into(), SymbolSource::Lsp),
            ("greetIndex".into(), SymbolSource::Index),
        ],
    )
    .await;
    let s = &r.symbols[0];
    assert_eq!((s.root, s.path.as_str()), (root_id, "src/a.ma"));
    assert_eq!(s.kind, SymbolKind::Function);
    assert_eq!(s.range.start, Position::new(0, 5), "characters, not bytes");
    assert_eq!(s.positions, [0, 1, 2, 3, 4], "ranked by the same matcher");
    shutdown.cancel();
}
