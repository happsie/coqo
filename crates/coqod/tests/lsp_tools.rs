// SPDX-License-Identifier: Apache-2.0

//! The `lsp_*` agent tools (issue #451) over the scripted language server
//! (`coqod-fake-lsp-server`). No network.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use coqo_kernel::supervisor::{Backoff, RestartMode, RestartPolicy};
use coqo_lsp_client::registry::{DocumentFilter, RootMode};
use coqo_lsp_client::{ManagerConfig, Registry, ServerDef};
use coqo_protocol::methods::buffer::{self as bufm, OpenResult};
use coqo_protocol::methods::lsp::{self as lspm, ServerParams, ServerState};
use coqo_protocol::methods::workspace::{OpenParams, RootId, WorkspaceId};
use coqo_protocol::server::{Server, ServerConfig};
use coqo_protocol::{Client, ClientConfig, Router};
use coqo_storage::DataDirs;
use coqod::buffers::{BufferConfig, BufferService};
use coqod::lsp::{self, LspService};
use coqod::lsp_tools;
use coqod::mcp_tools::DaemonTool;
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
    lsp: Arc<LspService>,
    workspaces: Arc<WorkspaceService>,
    tools: Vec<Arc<dyn DaemonTool>>,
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
    .args(&["--name", "mock"])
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
            tools: lsp_tools::tools(
                Arc::clone(&lsp),
                Arc::clone(&workspaces),
                Arc::new(lsp_tools::AllowAll),
            ),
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

    /// Call tool `name` for the workspace.
    async fn call(&self, name: &str, args: Value) -> (String, Option<Value>) {
        let tool = self
            .tools
            .iter()
            .find(|t| t.info().name == name)
            .unwrap_or_else(|| panic!("no tool {name}"));
        let Value::Object(args) = args else {
            panic!("arguments are an object")
        };
        let info = tool.info();
        coqo_mcp::schema::validate_arguments(&info.input_schema, &args).unwrap();
        tool.call(self.workspace.0.clone(), "session".into(), args)
            .await
            .unwrap()
    }

    /// Open `path` and keep it loaded, as the UI does.
    async fn watch(&self, path: &str) -> tokio::task::JoinHandle<()> {
        let b = self.open(path).await;
        let mut changes = self
            .client
            .subscribe::<bufm::Changes>(bufm::ChangesParams { buffer: b.buffer }, None)
            .await
            .unwrap();
        tokio::spawn(async move { while changes.next().await.is_some() {} })
    }

    async fn start(&self) {
        self.client
            .request::<lspm::Start>(ServerParams {
                workspace: self.workspace.clone(),
                server: "mock".into(),
            })
            .await
            .unwrap();
        // Wait until it answers (capabilities known).
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            let servers = self.lsp.manager().servers(&self.workspace.0).await;
            if servers
                .iter()
                .flat_map(|s| &s.instances)
                .any(|i| i.state == ServerState::Ready)
            {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the server never got ready"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn abs(&self, rel: &str) -> String {
        self.root.join(rel).to_string_lossy().into_owned()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_running_server_the_tools_say_intellisense_is_off() {
    let env = Env::new().await;
    let _watch = env.watch("src/a.ma").await;
    for (name, args) in [
        (
            "lsp_definition",
            json!({"path": "src/a.ma", "line": 1, "column": 5}),
        ),
        (
            "lsp_references",
            json!({"path": "src/a.ma", "line": 1, "column": 5}),
        ),
        (
            "lsp_implementations",
            json!({"path": "src/a.ma", "line": 1, "column": 5}),
        ),
        (
            "lsp_type_hierarchy",
            json!({"path": "src/a.ma", "line": 1, "column": 5}),
        ),
        (
            "lsp_call_hierarchy",
            json!({"path": "src/a.ma", "line": 1, "column": 5}),
        ),
        ("lsp_workspace_symbols", json!({"query": "greet"})),
    ] {
        let (text, structured) = env.call(name, args).await;
        assert!(
            text.starts_with("Intellisense is off for "),
            "{name}: {text}"
        );
        assert!(text.contains("⚡ bolt"), "{text}");
        assert_eq!(structured.unwrap()["intellisense"], "off");
    }
    // Asking never starts a server.
    let servers = env.lsp.manager().servers(&env.workspace.0).await;
    assert!(servers.iter().all(|s| !s.enabled), "{servers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_navigation_tools_answer_with_file_line_and_the_line() {
    let env = Env::new().await;
    let _a = env.watch("src/a.ma").await;
    let _b = env.watch("src/b.ma").await;
    env.start().await;
    let a = env.abs("src/a.ma");
    let b = env.abs("src/b.ma");

    // `greet` in b.ma (line 1, column 6), defined where it first occurs.
    let (text, structured) = env
        .call(
            "lsp_definition",
            json!({"path": "src/b.ma", "line": 1, "column": 6}),
        )
        .await;
    assert!(
        text == format!("{a}:1  fn greet") || text == format!("{b}:1  call greet"),
        "{text}"
    );
    let first = &structured.unwrap()["items"][0];
    assert_eq!(first["line"], 1);
    assert!(first["preview"].as_str().unwrap().contains("greet"));

    // An absolute path works too; references: every occurrence.
    let (text, structured) = env
        .call("lsp_references", json!({"path": a, "line": 1, "column": 4}))
        .await;
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [format!("{a}:2  greet here"), format!("{b}:1  call greet"),]
    );
    assert_eq!(structured.unwrap()["itemsTotal"], 2);

    // Implementations: a class in a jar, and the second occurrence.
    let (text, _) = env
        .call(
            "lsp_implementations",
            json!({"path": "src/a.ma", "line": 1, "column": 4}),
        )
        .await;
    assert!(text.contains(" (from "), "{text}");
    assert!(text.contains(".ma:"), "{text}");

    let (text, structured) = env
        .call(
            "lsp_type_hierarchy",
            json!({"path": "src/a.ma", "line": 1, "column": 4}),
        )
        .await;
    assert!(text.contains("supertypes:"), "{text}");
    assert!(text.contains("subtypes:"), "{text}");
    assert!(text.contains("[Base]") || text.contains("Base"), "{text}");
    let structured = structured.unwrap();
    assert_eq!(structured["supertypes"][0]["name"], "Base");
    assert_eq!(structured["subtypes"][0]["name"], "Child");
    let (text, _) = env
        .call(
            "lsp_type_hierarchy",
            json!({"path": "src/a.ma", "line": 1, "column": 4, "direction": "subtypes"}),
        )
        .await;
    assert!(!text.contains("supertypes:"), "{text}");

    let (text, structured) = env
        .call(
            "lsp_call_hierarchy",
            json!({"path": "src/a.ma", "line": 1, "column": 4}),
        )
        .await;
    assert!(text.starts_with("callers:"), "{text}");
    assert_eq!(structured.unwrap()["callers"][0]["name"], "caller");
    let (_, structured) = env
        .call(
            "lsp_call_hierarchy",
            json!({"path": "src/a.ma", "line": 1, "column": 4, "direction": "outgoing"}),
        )
        .await;
    assert_eq!(structured.unwrap()["callees"][0]["name"], "callee");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_symbols_come_from_class_and_fn_lines() {
    let env = Env::new().await;
    let _a = env.watch("src/a.ma").await;
    env.start().await;
    let (text, structured) = env
        .call("lsp_workspace_symbols", json!({"query": "greet"}))
        .await;
    let a = env.abs("src/a.ma");
    assert!(text.contains(&format!("{a}:1  fn greet")), "{text}");
    assert_eq!(structured.unwrap()["items"][0]["name"], "greet");
    let (text, _) = env
        .call("lsp_workspace_symbols", json!({"query": "zzzz"}))
        .await;
    assert_eq!(text, "No symbols found.");
}

#[derive(Debug)]
struct Deny;

impl lsp_tools::AgentPolicy for Deny {
    fn check<'a>(
        &'a self,
        _: &'a coqo_protocol::methods::workspace::WorkspaceId,
        path: Option<&'a Path>,
    ) -> lsp_tools::PolicyCheck<'a> {
        let message = format!("agents may not use intellisense ({path:?})");
        Box::pin(async move { Err(message) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_agent_policy_can_refuse_before_any_request() {
    let mut env = Env::new().await;
    let _a = env.watch("src/a.ma").await;
    env.start().await;
    env.tools = lsp_tools::tools(
        Arc::clone(&env.lsp),
        Arc::clone(&env.workspaces),
        Arc::new(Deny),
    );
    let (text, _) = env
        .call(
            "lsp_definition",
            json!({"path": "src/a.ma", "line": 1, "column": 5}),
        )
        .await;
    assert!(
        text.starts_with("agents may not use intellisense"),
        "{text}"
    );
    assert!(text.contains("src/a.ma"), "{text}");
    let (text, _) = env
        .call("lsp_workspace_symbols", json!({"query": "g"}))
        .await;
    assert!(text.contains("None"), "{text}");
}

/// The bolt's policy (#48): a file no server serves is refused as text; a
/// sleeping language is woken for the agent (agents may wake by default)
/// and answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_bolt_policy_wakes_a_sleeping_language_and_refuses_others() {
    let mut env = Env::new().await;
    std::fs::write(env.root.join("notes.txt"), "greet\n").unwrap();
    let bolt = coqod::intellisense::IntellisenseService::new(
        Arc::clone(&env.lsp),
        Arc::clone(&env.workspaces),
        None,
        Arc::new(coqod::intellisense::NoInstaller),
        coqod::intellisense::IntellisenseConfig::default(),
        env.shutdown.clone(),
    );
    env.tools = lsp_tools::tools(
        Arc::clone(&env.lsp),
        Arc::clone(&env.workspaces),
        Arc::new(lsp_tools::BoltPolicy(bolt)),
    );
    let (text, structured) = env
        .call(
            "lsp_definition",
            json!({"path": "notes.txt", "line": 1, "column": 1}),
        )
        .await;
    assert!(text.starts_with("no language server serves"), "{text}");
    assert_eq!(structured.unwrap()["intellisense"], "off");
    let _a = env.watch("src/a.ma").await;
    let (text, _) = env
        .call(
            "lsp_definition",
            json!({"path": "src/b.ma", "line": 1, "column": 7}),
        )
        .await;
    assert!(text.contains("src/a.ma:1"), "{text}");
}
