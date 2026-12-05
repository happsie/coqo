// SPDX-License-Identifier: Apache-2.0

//! `lsp/*` as the daemon wires them (issue #47): the scripted language
//! server (`coqod-fake-lsp-server`) behind the routes, fed by the buffers,
//! writing through them. No network.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use coqo_kernel::supervisor::{Backoff, RestartMode, RestartPolicy};
use coqo_lsp_client::registry::{DocumentFilter, RootMode};
use coqo_lsp_client::{ManagerConfig, Registry, ServerDef};
use coqo_protocol::methods::buffer::{
    self as bufm, BufferId, EditParams, OpenResult, ReplicaId, TextEdit,
};
use coqo_protocol::methods::lsp::{
    self as lspm, AtParams, CommandSource, DocParams, LspEvent, Pos, RenameParams, ServerParams,
    ServerState, Target,
};
use coqo_protocol::methods::workspace::{
    AddRootParams, OpenParams, RemoveRootParams, RootId, WorkspaceId, WorkspaceParams,
};
use coqo_protocol::server::{Server, ServerConfig};
use coqo_protocol::{Client, ClientConfig, Router};
use coqo_storage::DataDirs;
use coqod::buffers::{BufferConfig, BufferService};
use coqod::lsp::{self, LspService};
use coqod::workspace::WorkspaceService;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const FAKE: &str = env!("CARGO_BIN_EXE_coqod-fake-lsp-server");
const TIMEOUT: Duration = Duration::from_secs(20);

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    root_id: RootId,
    workspace: WorkspaceId,
    buffers: Arc<BufferService>,
    workspaces: Arc<WorkspaceService>,
    lsp: Arc<LspService>,
    client: Client,
    shutdown: CancellationToken,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn mock_def() -> ServerDef {
    ServerDef::new(
        "mock",
        "Mock",
        "coqod-fake-lsp-server",
        vec![DocumentFilter::new("mock", &["*.ma"])],
    )
    .args(&["--name", "mock", "--folder-changes"])
    .roots(RootMode::Nearest, &["mock.root"])
}

impl Env {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap().join("ws");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("mock.root"), "").unwrap();
        std::fs::write(root.join("src/a.ma"), "fn greet\ngreet here\n").unwrap();
        std::fs::write(root.join("src/b.ma"), "call greet\n").unwrap();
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
            BufferConfig {
                unload_after: Duration::from_millis(100),
                ..BufferConfig::default()
            },
        );
        let mut registry = Registry::empty();
        registry.add(mock_def());
        let config = ManagerConfig {
            registry,
            restart: RestartPolicy {
                mode: RestartMode::Always,
                backoff: Backoff {
                    initial: Duration::from_millis(50),
                    max: Duration::from_millis(400),
                    multiplier: 2,
                },
                max_restarts: Some(5),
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
        let router = lsp::register(Router::new(), Arc::clone(&lsp));
        let router = coqod::buffers::register(router, Arc::clone(&buffers));
        // No authenticator: the daemon token's scope.
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move { server.serve(server_io).await });
        let (client, _notes) = Client::connect(client_io, ClientConfig::new("test", "test"))
            .await
            .unwrap();
        Self {
            _dir: dir,
            root,
            root_id,
            workspace,
            buffers,
            workspaces,
            lsp,
            client,
            shutdown,
        }
    }

    async fn open(&self, path: &str) -> OpenResult {
        self.client
            .request::<bufm::Open>(bufm::OpenParams {
                workspace: self.workspace.clone(),
                root: self.root_id,
                path: path.into(),
                replica: None,
            })
            .await
            .unwrap()
    }

    fn at(&self, path: &str, line: u32, col: u32, rev: Option<u64>) -> AtParams {
        AtParams {
            workspace: self.workspace.clone(),
            root: self.root_id,
            path: path.into(),
            at: Pos::new(line, col),
            rev,
        }
    }

    async fn mock(&self, method: &str, params: Value) -> Value {
        let server = self
            .lsp
            .manager()
            .server_for(&self.workspace.0, "mock", &self.root)
            .expect("the server is up");
        server.request(method, params).await.unwrap()
    }

    async fn mock_text(&self, path: &str) -> Value {
        let uri = url::Url::from_file_path(self.root.join(path))
            .unwrap()
            .to_string();
        self.mock("mock/documentText", json!({"uri": uri})).await["text"].clone()
    }

    /// Wait until the mock's log has a notification `method` about `path`.
    async fn wait_for(&self, method: &str, path: &str) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let state = self.mock("mock/state", Value::Null).await;
            let seen = state["log"].as_array().unwrap().iter().any(|m| {
                m["method"] == method
                    && m["params"]["textDocument"]["uri"]
                        .as_str()
                        .is_some_and(|u| u.ends_with(path))
            });
            if seen {
                return;
            }
            assert!(Instant::now() < deadline, "no {method} for {path}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn insert(
    buffer: BufferId,
    replica: &ReplicaId,
    base_rev: u64,
    seq: u64,
    at: usize,
    text: &str,
) -> EditParams {
    EditParams {
        buffer,
        replica: replica.clone(),
        base_rev,
        client_seq: seq,
        edits: vec![TextEdit::insert(at, text)],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_routes_follow_the_buffers_and_write_through_them() {
    let env = Env::new().await;
    let ws = env.workspace.clone();

    let servers = env
        .client
        .request::<lspm::Servers>(lspm::ServersParams {
            workspace: ws.clone(),
        })
        .await
        .unwrap();
    assert_eq!(servers.servers.len(), 1);
    assert_eq!(servers.servers[0].command.source, Some(CommandSource::Path));
    assert!(!servers.servers[0].enabled);

    // Nothing runs until it is started: the caller learns which could.
    let a = env.open("src/a.ma").await;
    // Watching its changes keeps it loaded, as the UI does.
    let mut watching = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: a.buffer }, None)
        .await
        .unwrap();
    let e = env
        .client
        .request::<lspm::Definition>(env.at("src/a.ma", 1, 1, None))
        .await
        .unwrap_err();
    assert_eq!(
        e.rpc().unwrap().code,
        coqo_protocol::methods::codes::LSP_NOT_RUNNING
    );

    let mut events = env
        .client
        .subscribe::<lspm::Events>(
            lspm::EventsParams {
                workspace: ws.clone(),
            },
            None,
        )
        .await
        .unwrap();
    env.client
        .request::<lspm::Start>(ServerParams {
            workspace: ws.clone(),
            server: "mock".into(),
        })
        .await
        .unwrap();
    tokio::time::timeout(TIMEOUT, async {
        while let Some(ev) = events.next().await {
            if let LspEvent::State {
                state: ServerState::Ready,
                ..
            } = ev.unwrap().event
            {
                return;
            }
        }
    })
    .await
    .expect("ready");

    // The snapshot to resume the log from: the state events are behind it.
    let problems = env
        .client
        .request::<lspm::Problems>(lspm::ServersParams {
            workspace: ws.clone(),
        })
        .await
        .unwrap();
    assert!(
        problems.seq > 0,
        "a snapshot is at a seq the log can resume"
    );
    assert!(
        env.client
            .subscribe::<lspm::Events>(
                lspm::EventsParams {
                    workspace: ws.clone(),
                },
                Some(problems.seq),
            )
            .await
            .is_ok()
    );

    // The open buffer was given to it; edits follow, unsaved.
    env.wait_for("textDocument/didOpen", "src/a.ma").await;
    let mut rev = a.rev;
    for (i, piece) in ["é", "x", "\n"].into_iter().enumerate() {
        env.client
            .notify::<bufm::Edit>(insert(a.buffer, &a.replica, rev, i as u64 + 1, 0, piece))
            .await
            .unwrap();
        rev += 1;
        // Acknowledged before the next, as a replica does.
        let ack = tokio::time::timeout(TIMEOUT, watching.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(ack.event.rev, rev);
    }
    // A request at the new revision waits for the mirror to reach it.
    let def = env
        .client
        .request::<lspm::Definition>(env.at("src/a.ma", 2, 1, Some(rev)))
        .await
        .unwrap();
    assert_eq!(
        env.mock_text("src/a.ma").await,
        "\nxéfn greet\ngreet here\n"
    );
    assert_eq!(def.rev, rev);
    assert_eq!(
        def.locations[0].target,
        Target::Workspace {
            root: env.root_id,
            path: "src/a.ma".into()
        }
    );
    // After `xé`: UTF-8 columns, though the server speaks UTF-16.
    assert_eq!(def.locations[0].range.start, Pos::new(1, 6));

    // Rename: the open buffer gets one change, the other file is written.
    let renamed = env
        .client
        .request::<lspm::Rename>(RenameParams {
            workspace: ws.clone(),
            root: env.root_id,
            path: "src/a.ma".into(),
            at: Pos::new(2, 1),
            rev: Some(rev),
            new_name: "welcome".into(),
            apply: true,
        })
        .await
        .unwrap();
    let applied = renamed.applied.unwrap();
    assert_eq!((applied.buffers, applied.files), (1, 1), "{applied:?}");
    assert!(applied.failed.is_empty());
    assert_eq!(
        env.buffers.text(a.buffer).unwrap(),
        "\nxéfn welcome\nwelcome here\n"
    );
    assert_eq!(
        std::fs::read_to_string(env.root.join("src/b.ma")).unwrap(),
        "call welcome\n"
    );
    let head = env.buffers.rev(a.buffer).unwrap();
    assert_eq!(head, rev + 1, "one change");
    // And the server's mirror follows the buffer's own change.
    let deadline = Instant::now() + TIMEOUT;
    while env.mock_text("src/a.ma").await != "\nxéfn welcome\nwelcome here\n" {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Symbols and diagnostics through the routes.
    let doc = DocParams {
        workspace: ws.clone(),
        root: env.root_id,
        path: "src/a.ma".into(),
        rev: None,
    };
    let syms = env
        .client
        .request::<lspm::DocumentSymbols>(doc.clone())
        .await
        .unwrap();
    assert_eq!(syms.symbols[0].name, "welcome");

    // Save → didSave.
    env.client
        .request::<bufm::Save>(bufm::SaveParams {
            buffer: a.buffer,
            force: false,
        })
        .await
        .unwrap();
    env.wait_for("textDocument/didSave", "src/a.ma").await;

    // The overhead of the routes and the manager over the server itself.
    let uri = url::Url::from_file_path(env.root.join("src/a.ma"))
        .unwrap()
        .to_string();
    let raw_params = json!({"textDocument": {"uri": uri}, "position": {"line": 2, "character": 1}});
    let server = env
        .lsp
        .manager()
        .server_for(&ws.0, "mock", &env.root)
        .unwrap();
    let n = 100;
    let (mut raw, mut full) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 0..n + 10 {
        let t = Instant::now();
        server
            .request("textDocument/definition", raw_params.clone())
            .await
            .unwrap();
        let r = t.elapsed();
        let t = Instant::now();
        env.client
            .request::<lspm::Definition>(env.at("src/a.ma", 2, 1, None))
            .await
            .unwrap();
        if i >= 10 {
            raw.push(r);
            full.push(t.elapsed());
        }
    }
    raw.sort();
    full.sort();
    let overhead = full[n / 2].saturating_sub(raw[n / 2]);
    println!(
        "lsp/definition over the protocol: server p50 {:?}, route p50 {:?} p95 {:?}, overhead p50 {overhead:?}",
        raw[n / 2],
        full[n / 2],
        full[n * 95 / 100]
    );
    assert!(overhead < Duration::from_millis(5), "{overhead:?}");

    // Closing the buffer closes the document (after the unload grace).
    drop(watching);
    env.client
        .request::<bufm::Close>(bufm::CloseParams {
            buffer: a.buffer,
            replica: a.replica.clone(),
        })
        .await
        .unwrap();
    env.wait_for("textDocument/didClose", "src/a.ma").await;
}

impl Env {
    /// Start `mock` and wait until it is ready.
    async fn start_mock(&self) {
        let ws = self.workspace.clone();
        let mut events = self
            .client
            .subscribe::<lspm::Events>(
                lspm::EventsParams {
                    workspace: ws.clone(),
                },
                None,
            )
            .await
            .unwrap();
        self.client
            .request::<lspm::Start>(ServerParams {
                workspace: ws,
                server: "mock".into(),
            })
            .await
            .unwrap();
        tokio::time::timeout(TIMEOUT, async {
            while let Some(ev) = events.next().await {
                if let LspEvent::State {
                    state: ServerState::Ready,
                    ..
                } = ev.unwrap().event
                {
                    return;
                }
            }
        })
        .await
        .expect("ready");
    }
}

/// #477: a hierarchy handle outlives neither the process nor the stop that
/// ended it; the new server gets no dead items.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hierarchy_handle_is_stale_after_stop_and_start() {
    let env = Env::new().await;
    let ws = env.workspace.clone();
    let a = env.open("src/a.ma").await;
    let _watching = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: a.buffer }, None)
        .await
        .unwrap();
    env.start_mock().await;
    env.wait_for("textDocument/didOpen", "src/a.ma").await;

    let prepared = env
        .client
        .request::<lspm::PrepareTypeHierarchy>(env.at("src/a.ma", 0, 4, None))
        .await
        .unwrap();
    let handle = prepared.items[0].handle.clone();
    let expand = |item: String| {
        let client = env.client.clone();
        let workspace = ws.clone();
        async move {
            client
                .request::<lspm::Supertypes>(lspm::HierarchyParams { workspace, item })
                .await
        }
    };
    expand(handle.clone()).await.unwrap();

    env.client
        .request::<lspm::Stop>(ServerParams {
            workspace: ws.clone(),
            server: "mock".into(),
        })
        .await
        .unwrap();
    env.start_mock().await;

    let e = expand(handle).await.unwrap_err();
    assert_eq!(
        e.rpc().unwrap().code,
        coqo_protocol::methods::codes::LSP_STALE_HANDLE
    );
}

/// Wait until `check` holds.
async fn wait_until(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !check() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A root added after the servers began serving the workspace: its files
/// get a server too (the manager learns the root).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_root_added_later_gets_its_servers() {
    let env = Env::new().await;
    let ws = env.workspace.clone();
    let a = env.open("src/a.ma").await;
    let _watching = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: a.buffer }, None)
        .await
        .unwrap();
    env.start_mock().await;
    env.wait_for("textDocument/didOpen", "src/a.ma").await;

    let other = env.root.parent().unwrap().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("mock.root"), "").unwrap();
    std::fs::write(other.join("c.ma"), "fn other\n").unwrap();
    let info = env
        .workspaces
        .add_root(AddRootParams {
            id: ws.clone(),
            path: other.to_string_lossy().into_owned(),
            name: None,
        })
        .await
        .unwrap();
    let other_id = info
        .roots
        .iter()
        .find(|r| Path::new(&r.path) == other)
        .unwrap()
        .id;
    let c = env
        .client
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: ws.clone(),
            root: other_id,
            path: "c.ma".into(),
            replica: None,
        })
        .await
        .unwrap();
    let _watching_c = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: c.buffer }, None)
        .await
        .unwrap();
    wait_until("the new root's file got no server", || {
        env.lsp.manager().pid_of(&ws.0, "mock", &other).is_some()
    })
    .await;
}

/// Closing the workspace stops its servers; opened again, the buffers
/// still open are mirrored again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closing_the_workspace_stops_its_servers() {
    let env = Env::new().await;
    let ws = env.workspace.clone();
    let a = env.open("src/a.ma").await;
    let _watching = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: a.buffer }, None)
        .await
        .unwrap();
    env.start_mock().await;
    env.wait_for("textDocument/didOpen", "src/a.ma").await;

    env.workspaces
        .close(WorkspaceParams { id: ws.clone() })
        .await
        .unwrap();
    wait_until("the server still runs", || {
        !env.lsp.manager().is_enabled(&ws.0, "mock")
            && env.lsp.manager().pid_of(&ws.0, "mock", &env.root).is_none()
    })
    .await;

    env.workspaces
        .open_workspace(OpenParams {
            id: Some(ws.clone()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    env.start_mock().await;
    env.wait_for("textDocument/didOpen", "src/a.ma").await;
}

impl Env {
    /// Add a second root, `other` next to the first, with a project of
    /// the mock's and a file in it.
    async fn add_other_root(&self) -> (PathBuf, RootId) {
        let other = self.root.parent().unwrap().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("mock.root"), "").unwrap();
        std::fs::write(other.join("c.ma"), "fn other\n").unwrap();
        let info = self
            .workspaces
            .add_root(AddRootParams {
                id: self.workspace.clone(),
                path: other.to_string_lossy().into_owned(),
                name: None,
            })
            .await
            .unwrap();
        let id = info
            .roots
            .iter()
            .find(|r| Path::new(&r.path) == other)
            .unwrap()
            .id;
        (other, id)
    }

    /// The `workspace/didChangeWorkspaceFolders` events the server of the
    /// first root got.
    async fn folder_changes(&self) -> Vec<Value> {
        let state = self.mock("mock/state", Value::Null).await;
        state["log"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["method"] == "workspace/didChangeWorkspaceFolders")
            .map(|m| m["params"]["event"].clone())
            .collect()
    }
}

/// #867: a root added to the workspace, and removed again, is told to the
/// server already running (it takes folder changes).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_server_hears_of_roots_added_and_removed() {
    let env = Env::new().await;
    let a = env.open("src/a.ma").await;
    let _watching = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: a.buffer }, None)
        .await
        .unwrap();
    env.start_mock().await;
    env.wait_for("textDocument/didOpen", "src/a.ma").await;

    let (other, other_id) = env.add_other_root().await;
    let uri = url::Url::from_file_path(&other).unwrap().to_string();
    let deadline = Instant::now() + TIMEOUT;
    while env.folder_changes().await.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the server never heard of the root"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        env.folder_changes().await[0]["added"][0]["uri"],
        json!(uri.clone())
    );

    env.workspaces
        .remove_root(RemoveRootParams {
            id: env.workspace.clone(),
            root: other_id,
        })
        .await
        .unwrap();
    while env.folder_changes().await.len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the server never heard the root go"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let changes = env.folder_changes().await;
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[1]["removed"][0]["uri"], json!(uri));
    assert_eq!(changes[1]["added"], json!([]));
}

/// #867: removing a root stops the servers of its projects at once, while
/// the buffer open there stays open; the first root's server runs on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_a_root_stops_its_servers() {
    let env = Env::new().await;
    let ws = env.workspace.clone();
    let a = env.open("src/a.ma").await;
    let _watching = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: a.buffer }, None)
        .await
        .unwrap();
    env.start_mock().await;
    env.wait_for("textDocument/didOpen", "src/a.ma").await;
    let (other, other_id) = env.add_other_root().await;
    let c = env
        .client
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: ws.clone(),
            root: other_id,
            path: "c.ma".into(),
            replica: None,
        })
        .await
        .unwrap();
    let _watching_c = env
        .client
        .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: c.buffer }, None)
        .await
        .unwrap();
    wait_until("the new root's file got no server", || {
        env.lsp.manager().pid_of(&ws.0, "mock", &other).is_some()
    })
    .await;

    env.workspaces
        .remove_root(RemoveRootParams {
            id: ws.clone(),
            root: other_id,
        })
        .await
        .unwrap();
    wait_until("the removed root's server still runs", || {
        env.lsp.manager().pid_of(&ws.0, "mock", &other).is_none()
    })
    .await;
    assert!(env.lsp.manager().is_enabled(&ws.0, "mock"));
    assert!(env.lsp.manager().pid_of(&ws.0, "mock", &env.root).is_some());
}
