// SPDX-License-Identifier: Apache-2.0

//! End to end in-process: an agent session gets the `coqo-editor` server
//! spec with a one-time token off `argv`; the bridge launched from that spec
//! reaches its own workspace through the real router and route policy, and
//! nothing else; closing the session cuts the bridge off. The session shows
//! whether its bridge is attached (#201).

use std::ffi::OsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coqo_agents::model::{
    ContentBlock, CreateSessionParams, EditorTools, ProviderInfo, SessionId, SessionInfo,
};
use coqo_agents::testing::{Call, ScriptedProvider};
use coqo_agents::{
    AgentProvider, AgentUpdate, ManagerOptions, McpServer, McpServerSource, ProviderError,
    ProviderRegistry, SessionManager, SessionStore,
};
use coqo_client::{RUNTIME_DIR_ENV, SESSION_TOKEN_ENV};
use coqo_mcp::{BridgeError, BridgeOptions, Exit, ToolRegistry};
use coqo_protocol::methods::fs::{ReadFile, ReadParams};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo};
use coqo_protocol::{
    Client, ClientConfig, ProtocolError, Server, ServerConfig, SessionToken, codes,
};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{
    AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::task::JoinHandle;

use super::{EditorMcp, revoke_on_close, track_attachments};
use crate::auth::TICKET_TTL;
use crate::cli::{self, Mode};
use crate::daemon::DaemonContext;
use crate::routes;

const TIMEOUT: Duration = Duration::from_secs(10);
const PROGRAM: &str = "/opt/coqo/bin/coqod";

struct Fake(ScriptedProvider);

impl ProviderRegistry for Fake {
    fn providers(&self) -> Vec<ProviderInfo> {
        Vec::new()
    }

    fn provider(&self, id: &str) -> Option<Arc<dyn AgentProvider>> {
        (id == "fake").then(|| Arc::new(self.0.clone()) as Arc<dyn AgentProvider>)
    }
}

/// The daemon's real router and authentication in-process, and a session
/// manager whose MCP server source records what it hands out.
struct Harness {
    _dir: TempDir,
    ctx: DaemonContext,
    server: Server,
    manager: Option<SessionManager>,
    specs: Arc<Mutex<Vec<McpServer>>>,
}

impl Harness {
    fn start() -> Self {
        Self::open(
            SessionStore::open_in_memory().unwrap(),
            ScriptedProvider::new(),
        )
    }

    fn open(store: SessionStore, provider: ScriptedProvider) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ctx = routes::tests::context(dir.path());
        let router = routes::router(&ctx).unwrap();
        let mut config = ServerConfig::new("coqod", "test");
        config.authenticator = Some(Arc::new(ctx.auth.clone()));
        let server = Server::new(router, config);
        let specs: Arc<Mutex<Vec<McpServer>>> = Arc::default();
        let mut h = Self {
            _dir: dir,
            ctx,
            server,
            manager: None,
            specs,
        };
        h.manager = Some(h.manager_on(store, provider));
        h
    }

    /// A session manager on `store` with `provider` as `fake`, as after a
    /// daemon restart, whose MCP server source records what it hands out.
    fn manager_on(&self, store: SessionStore, provider: ScriptedProvider) -> SessionManager {
        let editor = EditorMcp {
            program: PROGRAM.into(),
            paths: self.ctx.paths.clone(),
            auth: self.ctx.auth.clone(),
            ttl: TICKET_TTL,
        };
        let recorded = Arc::clone(&self.specs);
        let source: McpServerSource = Arc::new(move |info| {
            let servers = editor.servers(info);
            recorded.lock().unwrap().extend(servers.clone());
            servers
        });
        let manager = SessionManager::open(
            store,
            Arc::new(Fake(provider)),
            ManagerOptions {
                keep_alive: None,
                effort_default: None,
                mcp_servers: Some(source),
                observer: None,
                skeleton_default: None,
                walkthrough_default: None,
            },
        )
        .unwrap();
        revoke_on_close(&manager, self.ctx.auth.clone(), self.ctx.shutdown.clone());
        track_attachments(&manager, &self.ctx.auth, self.ctx.shutdown.clone());
        manager
    }

    fn manager(&self) -> &SessionManager {
        self.manager.as_ref().unwrap()
    }

    async fn connect(&self, token: SessionToken) -> Result<Client, ProtocolError> {
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        let server = self.server.clone();
        tokio::spawn(async move { server.serve(server_io).await });
        let mut config = ClientConfig::new("test", "test");
        config.token = Some(token);
        Client::connect(client_io, config).await.map(|(c, _)| c)
    }

    fn last_spec(&self) -> McpServer {
        self.specs
            .lock()
            .unwrap()
            .last()
            .cloned()
            .expect("a server spec")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.ctx.shutdown.cancel();
    }
}

/// A folder with one file, opened as a workspace with the daemon token.
async fn workspace(admin: &Client, file: &str) -> (TempDir, WorkspaceInfo) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(file), "text\n").unwrap();
    let info = admin
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    (dir, info)
}

fn env<'a>(spec: &'a McpServer, name: &str) -> &'a str {
    spec.env
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
        .unwrap_or_else(|| panic!("{name} in {spec:?}"))
}

/// What an agent does with a server spec, minus the process: parse its
/// argv as `coqod mcp` would, connect with the token from its environment,
/// and serve MCP on a pipe.
struct Bridge {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    stdin: WriteHalf<DuplexStream>,
    next_id: u64,
    task: JoinHandle<Result<Exit, BridgeError>>,
    /// The bridge's own daemon connection.
    daemon: Client,
}

impl Bridge {
    async fn launch(h: &Harness, spec: &McpServer, token: Option<&str>) -> Self {
        let args = cli::parse(spec.args.iter().map(OsString::from)).unwrap();
        assert_eq!(args.mode, Mode::Mcp);
        let mcp = args.mcp.unwrap();
        let token = token.unwrap_or_else(|| env(spec, SESSION_TOKEN_ENV));
        let daemon = h.connect(SessionToken::new(token)).await.unwrap();
        let options = BridgeOptions {
            workspace: mcp.workspace.as_str().into(),
            session: mcp.session,
            build: "test".into(),
        };
        let registry = ToolRegistry::new();
        coqo_mcp::tools::core(&registry);
        let (agent_io, bridge_io) = tokio::io::duplex(1 << 16);
        let (read, write) = tokio::io::split(bridge_io);
        let client = daemon.clone();
        let task =
            tokio::spawn(
                async move { coqo_mcp::serve(client, &options, registry, read, write).await },
            );
        let (read, stdin) = tokio::io::split(agent_io);
        let mut bridge = Self {
            lines: BufReader::new(read).lines(),
            stdin,
            next_id: 1,
            task,
            daemon,
        };
        let init = bridge
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "test-agent", "version": "0" },
                }),
            )
            .await;
        assert_eq!(
            init["result"]["serverInfo"]["name"], "coqo-editor",
            "{init}"
        );
        bridge
            .send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        bridge
    }

    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        loop {
            let line = tokio::time::timeout(TIMEOUT, self.lines.next_line())
                .await
                .expect("an answer in time")
                .unwrap()
                .expect("stdout open");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == json!(id) {
                return message;
            }
        }
    }

    /// A tool's result: (is_error, text, structured content).
    async fn call(&mut self, name: &str, arguments: Value) -> (bool, String, Value) {
        let r = self
            .request(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await;
        let result = &r["result"];
        assert!(result.is_object(), "{r}");
        (
            result["isError"] == true,
            result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            result["structuredContent"].clone(),
        )
    }

    /// The agent stops the server: it closes stdin, and the bridge exits
    /// and drops its daemon connection.
    async fn quit(self) -> Exit {
        let Self {
            lines,
            stdin,
            task,
            daemon,
            ..
        } = self;
        // Both halves of the pipe: then the bridge reads end of file.
        drop((lines, stdin, daemon));
        tokio::time::timeout(TIMEOUT, task)
            .await
            .expect("the bridge exits")
            .unwrap()
            .unwrap()
    }

    async fn exit(self) -> Exit {
        tokio::time::timeout(TIMEOUT, self.task)
            .await
            .expect("the bridge exits")
            .unwrap()
            .unwrap()
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, ProtocolError>) -> i64 {
    result
        .unwrap_err()
        .rpc()
        .map(|e| e.code)
        .unwrap_or_default()
}

fn unauthorized(result: Result<Client, ProtocolError>) -> bool {
    matches!(result, Err(ProtocolError::Unauthorized(_)))
}

#[tokio::test]
async fn a_session_bridge_reaches_its_own_workspace_until_the_session_closes() {
    let h = Harness::start();
    let daemon_token = h.ctx.auth.daemon_token();
    let admin = h.connect(daemon_token.clone()).await.unwrap();
    let (a_dir, a) = workspace(&admin, "a.txt").await;
    let (b_dir, b) = workspace(&admin, "b.txt").await;

    let session = h
        .manager()
        .create(CreateSessionParams {
            provider: "fake".into(),
            cwd: a_dir.path().to_str().unwrap().to_owned(),
            workspace: Some(a.id.0.clone()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap();

    // The spec: our own binary in `mcp` mode, routing ids on argv, the
    // one-time token and runtime directory in the environment.
    let spec = h.last_spec();
    assert_eq!(spec.name, "coqo-editor");
    assert_eq!(spec.command.to_str(), Some(PROGRAM));
    assert_eq!(
        spec.args,
        ["mcp", "--workspace", &a.id.0, "--session", &session.id.0]
    );
    let token = env(&spec, SESSION_TOKEN_ENV).to_owned();
    assert_eq!(token.len(), 64);
    assert_eq!(
        env(&spec, RUNTIME_DIR_ENV),
        h.ctx.paths.runtime_dir().to_str().unwrap()
    );
    for arg in &spec.args {
        assert!(!arg.contains(&token), "token on argv: {arg}");
        assert!(
            !arg.contains(daemon_token.expose()),
            "daemon token on argv: {arg}"
        );
    }

    let mut bridge = Bridge::launch(&h, &spec, None).await;
    // Held by the bridge: nobody else gets in with it.
    let reused = h.connect(SessionToken::new(token.clone())).await;
    assert!(unauthorized(reused));

    let list = bridge.request("tools/list", json!({})).await;
    let names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    for name in ["editor_context", "editor_reveal", "ask_question"] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }

    let (is_error, _, context) = bridge.call("editor_context", json!({})).await;
    assert!(!is_error, "{context}");
    let info = &context["workspace"];
    assert_eq!(info["id"], a.id.0);
    assert_eq!(info["session"], session.id.0);
    assert_eq!(info["roots"][0]["path"], a.roots[0].path);

    // No UI here, so nobody sees a reveal, but the path is the workspace's.
    let (is_error, text, _) = bridge
        .call("editor_reveal", json!({ "path": "a.txt" }))
        .await;
    assert!(!is_error, "{text}");
    let absolute = format!("{}/a.txt", a.roots[0].path);
    let (is_error, text, _) = bridge
        .call("editor_reveal", json!({ "path": absolute }))
        .await;
    assert!(!is_error, "{text}");

    // Outside the workspace: refused by the tool, the daemon's path checks,
    // and the route policy.
    let other = format!("{}/b.txt", b.roots[0].path);
    let (is_error, text, _) = bridge.call("editor_reveal", json!({ "path": other })).await;
    assert!(is_error && text.contains("outside"), "{text}");
    let (is_error, text, _) = bridge
        .call("editor_reveal", json!({ "path": "../b.txt" }))
        .await;
    assert!(is_error, "{text}");
    let read_b = bridge
        .daemon
        .request::<ReadFile>(ReadParams {
            workspace: b.id.clone(),
            root: b.roots[0].id,
            path: "b.txt".into(),
            max_bytes: None,
        })
        .await;
    assert_eq!(code(read_b), codes::FORBIDDEN);
    let status = bridge
        .daemon
        .request::<coqo_protocol::daemon::Status>(())
        .await;
    assert_eq!(code(status), codes::FORBIDDEN);

    // argv only routes: a bridge told it works in B, with a token for A,
    // still reaches only A.
    let ticket = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.id.0.clone(), TICKET_TTL)
        .unwrap();
    let mut lying = spec.clone();
    lying.args[2] = b.id.0.clone();
    let mut misrouted = Bridge::launch(&h, &lying, Some(ticket.expose())).await;
    let (is_error, text, _) = misrouted.call("editor_context", json!({})).await;
    assert!(is_error, "{text}");
    assert!(text.contains("outside this connection's scope"), "{text}");

    // Closing the session revokes its scope: unused tokens stop working and
    // both bridges are cut off and exit.
    let unused = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.id.0.clone(), TICKET_TTL)
        .unwrap();
    assert!(h.manager().close(&session.id).await.unwrap());
    assert_eq!(bridge.exit().await, Exit::DaemonGone);
    assert_eq!(misrouted.exit().await, Exit::DaemonGone);
    assert!(unauthorized(h.connect(unused).await));
    // The daemon token is not affected.
    admin.request::<wsm::List>(()).await.unwrap();
    drop((a_dir, b_dir));
}

#[tokio::test]
async fn sessions_without_a_workspace_get_no_server() {
    let h = Harness::start();
    let dir = tempfile::tempdir().unwrap();
    h.manager()
        .create(CreateSessionParams {
            provider: "fake".into(),
            cwd: dir.path().to_str().unwrap().to_owned(),
            workspace: None,
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap();
    assert!(h.specs.lock().unwrap().is_empty());
}

/// What the provider was handed for each start and resume.
fn editor_specs(provider: &ScriptedProvider) -> Vec<McpServer> {
    provider
        .contexts()
        .into_iter()
        .map(|cx| {
            assert_eq!(cx.mcp_servers.len(), 1, "{cx:?}");
            cx.mcp_servers.into_iter().next().unwrap()
        })
        .collect()
}

#[tokio::test]
async fn every_start_and_resume_gets_the_server_with_its_own_single_use_token() {
    let db_dir = tempfile::tempdir().unwrap();
    let db = db_dir.path().join("coqo.db");
    let first = ScriptedProvider::new();
    let mut h = Harness::open(SessionStore::open(&db).unwrap(), first.clone());
    let admin = h.connect(h.ctx.auth.daemon_token()).await.unwrap();
    let (dir, ws) = workspace(&admin, "a.txt").await;
    let session = h
        .manager()
        .create(CreateSessionParams {
            provider: "fake".into(),
            cwd: dir.path().to_str().unwrap().to_owned(),
            workspace: Some(ws.id.0.clone()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap();
    assert_eq!(first.calls().len(), 1, "{:?}", first.calls());

    // A daemon restart: the next prompt resumes the provider session.
    let resumed = ScriptedProvider::new();
    h.manager().shutdown().await;
    h.manager = Some(h.manager_on(SessionStore::open(&db).unwrap(), resumed.clone()));
    h.manager()
        .prompt(&session.id, vec![ContentBlock::text("hi")])
        .await
        .unwrap();
    assert_eq!(resumed.calls()[0], Call::Resume("fake-1".into()));
    // A second session, not prompted yet.
    let fresh = h
        .manager()
        .create(CreateSessionParams {
            provider: "fake".into(),
            cwd: dir.path().to_str().unwrap().to_owned(),
            workspace: Some(ws.id.0.clone()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap();

    // Another restart, and its resume fails: having no turns, it starts
    // afresh, with a token of its own, not the failed resume's.
    let failing = ScriptedProvider::new().fail_resume(ProviderError::Failed("gone".into()));
    h.manager().shutdown().await;
    h.manager = Some(h.manager_on(SessionStore::open(&db).unwrap(), failing.clone()));
    h.manager()
        .prompt(&fresh.id, vec![ContentBlock::text("again")])
        .await
        .unwrap();
    assert!(
        matches!(failing.calls()[..2], [Call::Resume(_), Call::Start { .. }]),
        "{:?}",
        failing.calls()
    );

    let specs: Vec<McpServer> = [&first, &resumed, &failing]
        .into_iter()
        .flat_map(editor_specs)
        .collect();
    assert_eq!(specs.len(), 5, "start, resume, start, failed resume, start");
    assert_eq!(specs, *h.specs.lock().unwrap());
    let mut tokens = Vec::new();
    for spec in &specs {
        assert_eq!(spec.name, "coqo-editor");
        assert_eq!(spec.command.to_str(), Some(PROGRAM));
        assert_eq!(
            spec.args[..4],
            ["mcp", "--workspace", &ws.id.0, "--session"]
        );
        assert!([&session.id.0, &fresh.id.0].contains(&&spec.args[4]));
        let token = env(spec, SESSION_TOKEN_ENV).to_owned();
        assert!(!tokens.contains(&token), "a token handed out twice");
        tokens.push(token);
    }
    // Each lets in one connection at a time.
    for token in tokens {
        let held = h.connect(SessionToken::new(token.clone())).await.unwrap();
        assert!(unauthorized(h.connect(SessionToken::new(token)).await));
        drop(held);
    }
    drop(dir);
}

#[test]
fn the_switch_only_turns_the_server_off() {
    for off in ["0", "false", "off", "no", "OFF", " 0 "] {
        assert!(super::switched_off(Some(off)), "{off}");
    }
    for on in [None, Some("1"), Some("true"), Some("on"), Some("")] {
        assert!(!super::switched_off(on), "{on:?}");
    }
}

#[tokio::test]
async fn the_daemon_injects_the_server_by_default() {
    if std::env::var_os(super::SWITCH_ENV).is_some() {
        eprintln!("skipped: {} is set", super::SWITCH_ENV);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let ctx = routes::tests::context(dir.path());
    let source = super::source(&ctx).unwrap().expect("on by default");
    let info = coqo_agents::model::SessionInfo {
        id: coqo_agents::model::SessionId("s-1".into()),
        provider: "fake".into(),
        workspace: Some("ws-1".into()),
        cwd: "/work".into(),
        title: None,
        state: coqo_agents::model::AgentState::Idle,
        state_reason: None,
        state_since: None,
        status: None,
        criteria: Vec::new(),
        tool_use: Vec::new(),
        worktrees: Vec::new(),
        editor_tools: None,
        editor_tools_reason: None,
        terminal: None,
        skeleton_mode: None,
        walkthrough_mode: None,
        mode: None,
        closed: false,
        created_at: 0,
        updated_at: 0,
        parent: None,
    };
    let servers = source(&info);
    assert_eq!(servers.len(), 1);
    // The running binary, absolute and resolved.
    let exe = std::env::current_exe().unwrap().canonicalize().unwrap();
    assert_eq!(servers[0].command, exe);
    assert!(servers[0].command.is_absolute());
    assert_eq!(super::coqod_binary().unwrap(), exe);
    ctx.shutdown.cancel();
}

/// A session in a fresh workspace, on the `fake` provider.
async fn editor_session(h: &Harness, admin: &Client) -> (TempDir, WorkspaceInfo, SessionInfo) {
    let (dir, ws) = workspace(admin, "a.txt").await;
    let session = h
        .manager()
        .create(CreateSessionParams {
            provider: "fake".into(),
            cwd: dir.path().to_str().unwrap().to_owned(),
            workspace: Some(ws.id.0.clone()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap();
    (dir, ws, session)
}

/// Waits until `id`'s editor tools are `want`, as `sessions/changes` says.
async fn tools_become(manager: &SessionManager, id: &SessionId, want: EditorTools) -> SessionInfo {
    let mut events = manager.changes(None, None).unwrap().events;
    let info = manager.snapshot(id).unwrap().info;
    if info.editor_tools == Some(want) {
        return info;
    }
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let change = events.next().await.expect("the feed is open").unwrap();
            if change.event.id == *id && change.event.editor_tools == Some(want) {
                return change.event;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("editor tools never became {want:?}"))
}

#[tokio::test]
async fn the_session_shows_whether_its_bridge_is_attached() {
    let h = Harness::start();
    let admin = h.connect(h.ctx.auth.daemon_token()).await.unwrap();
    let (_dir, ws, session) = editor_session(&h, &admin).await;
    let id = &session.id;
    // Given the server, not attached yet.
    assert_eq!(session.editor_tools, Some(EditorTools::Disconnected));

    let first = Bridge::launch(&h, &h.last_spec(), None).await;
    tools_become(h.manager(), id, EditorTools::Connected).await;
    // A second bridge of the same session (a token of its own) keeps it
    // connected after the first exits; the last one to go disconnects it.
    let ticket = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), id.0.clone(), TICKET_TTL)
        .unwrap();
    let second = Bridge::launch(&h, &h.last_spec(), Some(ticket.expose())).await;
    assert_eq!(first.quit().await, Exit::StdinClosed);
    let mut attachments = h.ctx.auth.attachments();
    attachments
        .wait_for(|a| a.get(&(ws.id.0.clone(), id.0.clone())) == Some(&1))
        .await
        .unwrap();
    assert_eq!(second.quit().await, Exit::StdinClosed);
    let info = tools_become(h.manager(), id, EditorTools::Disconnected).await;
    assert_eq!(info.editor_tools_reason, None);
    assert!(h.ctx.auth.attachments().borrow().is_empty());

    // The daemon cuts a bridge when the session closes.
    let ticket = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), id.0.clone(), TICKET_TTL)
        .unwrap();
    let bridge = Bridge::launch(&h, &h.last_spec(), Some(ticket.expose())).await;
    tools_become(h.manager(), id, EditorTools::Connected).await;
    assert!(h.manager().close(id).await.unwrap());
    assert_eq!(bridge.exit().await, Exit::DaemonGone);
    let info = tools_become(h.manager(), id, EditorTools::Disconnected).await;
    assert!(info.closed);
    // A daemon-token connection is not a bridge.
    assert!(h.ctx.auth.attachments().borrow().is_empty());
    let _admin2 = h.connect(h.ctx.auth.daemon_token()).await.unwrap();
    assert!(h.ctx.auth.attachments().borrow().is_empty());
}

#[tokio::test]
async fn a_failed_notice_shows_failed_until_a_bridge_attaches() {
    let provider = ScriptedProvider::new();
    let h = Harness::open(SessionStore::open_in_memory().unwrap(), provider.clone());
    let admin = h.connect(h.ctx.auth.daemon_token()).await.unwrap();
    let (_dir, _ws, session) = editor_session(&h, &admin).await;
    let id = &session.id;
    let events = provider.events().pop().expect("the session's events");

    // What coqo-acp-host reports for the adapter's mcpServerStatus notice.
    let head = h.manager().snapshot(id).unwrap().head;
    events.update(AgentUpdate::EditorToolsFailed(
        "  Its tools are unavailable in this session. spawn ENOENT ".into(),
    ));
    let info = h.manager().snapshot(id).unwrap().info;
    assert_eq!(info.editor_tools, Some(EditorTools::Failed));
    assert_eq!(
        info.editor_tools_reason.as_deref(),
        Some("Its tools are unavailable in this session. spawn ENOENT")
    );
    // A detach does not hide the failure.
    let info = h.manager().editor_tools_attached(id, false).unwrap();
    assert_eq!(info.editor_tools, Some(EditorTools::Failed));
    // Not in the transcript.
    assert_eq!(h.manager().snapshot(id).unwrap().head, head);

    // A bridge that does attach wins.
    let bridge = Bridge::launch(&h, &h.last_spec(), None).await;
    let info = tools_become(h.manager(), id, EditorTools::Connected).await;
    assert_eq!(info.editor_tools_reason, None);
    // And a failure while attached shows too: Claude Code gave up on it.
    events.update(AgentUpdate::EditorToolsFailed(String::new()));
    let info = h.manager().snapshot(id).unwrap().info;
    assert_eq!(info.editor_tools, Some(EditorTools::Failed));
    assert_eq!(info.editor_tools_reason, None);
    drop(bridge);
}

#[tokio::test]
async fn without_the_server_the_tools_are_off() {
    // What `COQO_EDITOR_MCP=0` gives the session manager: no MCP source.
    let manager = SessionManager::open(
        SessionStore::open_in_memory().unwrap(),
        Arc::new(Fake(ScriptedProvider::new())),
        ManagerOptions::default(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let create = |workspace: Option<&str>| CreateSessionParams {
        provider: "fake".into(),
        cwd: dir.path().to_str().unwrap().to_owned(),
        workspace: workspace.map(Into::into),
        title: None,
        mode: None,
        from: None,
        parent: None,
    };
    let session = manager.create(create(Some("ws-1"))).await.unwrap();
    assert_eq!(session.editor_tools, Some(EditorTools::Off));
    // Nothing turns them on.
    let info = manager.editor_tools_attached(&session.id, true).unwrap();
    assert_eq!(info.editor_tools, Some(EditorTools::Off));
    // A session without a workspace never gets the server: nothing to show.
    let loose = manager.create(create(None)).await.unwrap();
    assert_eq!(loose.editor_tools, None);
    let json = serde_json::to_value(&session).unwrap();
    assert_eq!(json["editorTools"], "off");
}

/// Waits until no bridge of `session` is attached: its connection closed,
/// and its token is armed again (ADR 0048).
async fn detached(h: &Harness, ws: &WorkspaceInfo, session: &SessionId) {
    let key = (ws.id.0.clone(), session.0.clone());
    let mut attachments = h.ctx.auth.attachments();
    tokio::time::timeout(TIMEOUT, attachments.wait_for(|a| !a.contains_key(&key)))
        .await
        .expect("the bridge detaches")
        .unwrap();
}

#[tokio::test]
async fn a_restarted_bridge_attaches_again_while_its_session_lives() {
    let h = Harness::start();
    let admin = h.connect(h.ctx.auth.daemon_token()).await.unwrap();
    let (_dir, ws, session) = editor_session(&h, &admin).await;
    let id = &session.id;
    // What the agent launches every time: the same spec, the same token.
    let spec = h.last_spec();

    let mut bridge = Bridge::launch(&h, &spec, None).await;
    tools_become(h.manager(), id, EditorTools::Connected).await;
    for restart in 1..=2 {
        let (is_error, text, _) = bridge.call("editor_context", json!({})).await;
        assert!(!is_error, "{text}");
        // Claude Code's `/mcp reconnect`: the old server goes, a new one
        // starts from the same spec.
        assert_eq!(bridge.quit().await, Exit::StdinClosed);
        detached(&h, &ws, id).await;
        tools_become(h.manager(), id, EditorTools::Disconnected).await;
        bridge = Bridge::launch(&h, &spec, None).await;
        tools_become(h.manager(), id, EditorTools::Connected).await;
        // Still one connection at a time.
        let token = SessionToken::new(env(&spec, SESSION_TOKEN_ENV));
        assert!(unauthorized(h.connect(token).await), "restart {restart}");
    }
    let (is_error, text, context) = bridge.call("editor_context", json!({})).await;
    assert!(!is_error, "{text}");
    assert_eq!(context["workspace"]["session"], id.0);
    // The spec never carried more than the one token.
    assert_eq!(h.specs.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_closed_sessions_bridge_cannot_come_back() {
    let h = Harness::start();
    let admin = h.connect(h.ctx.auth.daemon_token()).await.unwrap();
    let (_dir, ws, first) = editor_session(&h, &admin).await;
    let first_spec = h.last_spec();
    let (_dir2, ws2, second) = editor_session(&h, &admin).await;
    let second_spec = h.last_spec();

    // Closed while its bridge runs: the daemon cuts it, and the token it
    // held is not armed again.
    let bridge = Bridge::launch(&h, &first_spec, None).await;
    assert!(h.manager().close(&first.id).await.unwrap());
    assert_eq!(bridge.exit().await, Exit::DaemonGone);
    detached(&h, &ws, &first.id).await;
    let token = SessionToken::new(env(&first_spec, SESSION_TOKEN_ENV));
    assert!(unauthorized(h.connect(token).await));

    // Closed after its bridge exited, within the window: gone too.
    let bridge = Bridge::launch(&h, &second_spec, None).await;
    assert_eq!(bridge.quit().await, Exit::StdinClosed);
    detached(&h, &ws2, &second.id).await;
    let revoked = revocation(&h, &ws2, &second.id);
    assert!(h.manager().close(&second.id).await.unwrap());
    // `revoke_on_close` follows the session feed: wait for its revocation.
    tokio::time::timeout(TIMEOUT, revoked)
        .await
        .expect("the session's scope is revoked");
    let token = SessionToken::new(env(&second_spec, SESSION_TOKEN_ENV));
    assert!(unauthorized(h.connect(token).await));
}

/// Resolves at `session`'s next revocation; take it before the close.
fn revocation(h: &Harness, ws: &WorkspaceInfo, session: &SessionId) -> coqo_protocol::Revoked {
    coqo_protocol::Authenticator::revoked(
        &h.ctx.auth,
        &coqo_protocol::Scope::Session {
            workspace: ws.id.0.clone(),
            session: session.0.clone(),
        },
    )
}

#[tokio::test]
async fn a_reopened_sessions_bridge_attaches_and_stays() {
    let h = Harness::start();
    let admin = h.connect(h.ctx.auth.daemon_token()).await.unwrap();
    let (_dir, ws, session) = editor_session(&h, &admin).await;
    let id = &session.id;
    let first_spec = h.last_spec();
    let bridge = Bridge::launch(&h, &first_spec, None).await;
    tools_become(h.manager(), id, EditorTools::Connected).await;

    // Closed: the bridge is cut off, and its scope revoked.
    let revoked = revocation(&h, &ws, id);
    assert!(h.manager().close(id).await.unwrap());
    assert_eq!(bridge.exit().await, Exit::DaemonGone);
    tokio::time::timeout(TIMEOUT, revoked)
        .await
        .expect("the session's scope is revoked");

    // Reopened and prompted: the agent starts again with a new token, and
    // its bridge gets in and keeps working (#832).
    h.manager().reopen(id).unwrap();
    h.manager()
        .prompt(id, vec![ContentBlock::text("again")])
        .await
        .unwrap();
    let spec = h.last_spec();
    assert_ne!(
        env(&spec, SESSION_TOKEN_ENV),
        env(&first_spec, SESSION_TOKEN_ENV)
    );
    let mut bridge = Bridge::launch(&h, &spec, None).await;
    tools_become(h.manager(), id, EditorTools::Connected).await;
    for _ in 0..2 {
        let (is_error, text, context) = bridge.call("editor_context", json!({})).await;
        assert!(!is_error, "{text}");
        assert_eq!(context["workspace"]["session"], id.0);
    }
    // The token from before the close stays dead.
    let old = SessionToken::new(env(&first_spec, SESSION_TOKEN_ENV));
    assert!(unauthorized(h.connect(old).await));

    // Closed again: cut off like the first time.
    assert!(h.manager().close(id).await.unwrap());
    assert_eq!(bridge.exit().await, Exit::DaemonGone);
}
