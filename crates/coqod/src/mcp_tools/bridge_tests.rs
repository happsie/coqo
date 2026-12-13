// SPDX-License-Identifier: Apache-2.0

//! Every `coqo-editor` tool end to end: an agent speaking MCP to the bridge
//! (`coqo_mcp::serve`), which holds a session token for workspace A and
//! calls the real router in-process. Results are right, the editor context
//! a UI publishes reaches `editor_context`, `editor_reveal` reaches a UI
//! following reveals, `set_status` reaches the
//! session and the UI's `sessions/changes`, and a bridge pointed at
//! another workspace or session gets nothing.

use std::sync::Arc;
use std::time::Duration;

use coqo_agents::model::{
    self as agm, AgentState, ChangesParams, CreateSessionParams, ListSessionsParams, PromptParams,
    SessionId, SessionInfo, SessionParams, StopReason,
};
use coqo_agents::testing::{Call, ScriptedProvider, Step};
use coqo_mcp::{BridgeError, BridgeOptions, Exit, ToolRegistry};
use coqo_protocol::methods::editor::{
    self as edm, EditorTab, LineRange, Position, PublishContextParams, Range, RevealsParams,
    Selection, WindowContext,
};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo};
use coqo_protocol::{Client, ClientConfig, Server, ServerConfig, SessionToken};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{
    AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::daemon::DaemonContext;
use crate::routes;

const TIMEOUT: Duration = Duration::from_secs(10);

struct Harness {
    _dir: TempDir,
    ctx: DaemonContext,
    server: Server,
}

impl Harness {
    fn start() -> Self {
        Self::start_with(ScriptedProvider::new())
    }

    /// With `agent` as the `fake` provider.
    fn start_with(agent: ScriptedProvider) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ctx = routes::tests::context_with(dir.path(), agent);
        let mut config = ServerConfig::new("coqod", "test");
        config.authenticator = Some(Arc::new(ctx.auth.clone()));
        let server = Server::new(routes::router(&ctx).unwrap(), config);
        Self {
            _dir: dir,
            ctx,
            server,
        }
    }

    async fn connect(&self, token: SessionToken) -> Client {
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        let server = self.server.clone();
        tokio::spawn(async move { server.serve(server_io).await });
        let mut config = ClientConfig::new("test", "test");
        config.token = Some(token);
        Client::connect(client_io, config).await.unwrap().0
    }

    async fn ui(&self) -> Client {
        self.connect(self.ctx.auth.daemon_token()).await
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.ctx.shutdown.cancel();
    }
}

/// A project folder opened as a workspace.
async fn project(ui: &Client) -> (TempDir, WorkspaceInfo) {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("README.md", "# Demo\n");
    write(
        "src/main.rs",
        "struct Circle { r: f64 }\n\nimpl Circle {\n    fn area(&self) -> f64 {\n        3.14 * self.r * self.r\n    }\n}\n\nfn main() {}\n",
    );
    let info = ui
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    (dir, info)
}

/// The agent's end of a bridge.
struct Agent {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
    notifications: Vec<Value>,
    next_id: u64,
    _bridge: JoinHandle<Result<Exit, BridgeError>>,
}

impl Agent {
    /// A bridge for `workspace` on `daemon`, initialized.
    async fn start(daemon: Client, workspace: &WorkspaceInfo) -> Self {
        Self::start_as(daemon, workspace, "s-1").await
    }

    /// A bridge for `workspace` and agent session `session` on `daemon`,
    /// initialized.
    async fn start_as(daemon: Client, workspace: &WorkspaceInfo, session: &str) -> Self {
        let registry = ToolRegistry::new();
        coqo_mcp::tools::core(&registry);
        let options = BridgeOptions {
            workspace: workspace.id.clone(),
            session: session.into(),
            build: "test".into(),
        };
        let (agent_io, bridge_io) = tokio::io::duplex(1 << 20);
        let (read, write) = tokio::io::split(bridge_io);
        let bridge =
            tokio::spawn(
                async move { coqo_mcp::serve(daemon, &options, registry, read, write).await },
            );
        let (read, writer) = tokio::io::split(agent_io);
        let mut agent = Self {
            lines: BufReader::new(read).lines(),
            writer,
            notifications: Vec::new(),
            next_id: 1,
            _bridge: bridge,
        };
        agent
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": { "name": "test-agent", "version": "0" },
                }),
            )
            .await;
        agent
            .send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        agent.request("ping", json!({})).await;
        agent
    }

    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    async fn next(&mut self) -> Value {
        let line = tokio::time::timeout(TIMEOUT, self.lines.next_line())
            .await
            .expect("a message in time")
            .unwrap()
            .expect("stdout open");
        serde_json::from_str(&line).unwrap()
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await;
        loop {
            let message = self.next().await;
            if message.get("id") == Some(&json!(id)) {
                return message;
            }
            self.notifications.push(message);
        }
    }

    async fn notification(&mut self, method: &str) -> Value {
        if let Some(i) = self
            .notifications
            .iter()
            .position(|n| n["method"] == method)
        {
            return self.notifications.remove(i);
        }
        loop {
            let message = self.next().await;
            if message["method"] == method {
                return message;
            }
            self.notifications.push(message);
        }
    }

    async fn names(&mut self) -> Vec<String> {
        let list = self.request("tools/list", json!({})).await;
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Call `name`; the result, which must not be an error.
    async fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let r = self.call(name, arguments.clone()).await;
        assert_eq!(r["isError"], false, "{name} {arguments}: {r}");
        r
    }

    /// Call `name`; the error text, which it must be.
    async fn error(&mut self, name: &str, arguments: Value) -> String {
        let r = self.call(name, arguments.clone()).await;
        assert_eq!(r["isError"], true, "{name} {arguments}: {r}");
        text(&r).to_owned()
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        let r = self
            .request(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await;
        r["result"].clone()
    }
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

fn root(ws: &WorkspaceInfo) -> &str {
    &ws.roots[0].path
}

#[tokio::test]
async fn core_tools_end_to_end() {
    let h = Harness::start();
    let ui = h.ui().await;
    let (a_dir, a) = project(&ui).await;
    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), "s-1", crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start(h.connect(token).await, &a).await;

    // Exactly the editor-only tools (ADR 0014), plus the daemon's
    // built-in lsp_* navigation tools (#451), mod_* tools for agents
    // developing a mod (#960) and run_* tools for the user's run
    // configurations (#1320).
    let mut names = agent.names().await;
    names.sort();
    assert_eq!(
        names,
        [
            "annotate",
            "ask_question",
            "await_answer",
            "editor_context",
            "editor_reveal",
            "find_references_approx",
            "find_symbol",
            "lsp_call_hierarchy",
            "lsp_definition",
            "lsp_implementations",
            "lsp_references",
            "lsp_type_hierarchy",
            "lsp_workspace_symbols",
            "map_symbols",
            "mod_check",
            "mod_log",
            "mod_restart",
            "mod_view",
            "propose_skeleton",
            "publish_walkthrough",
            "reply_to_review",
            "run_list",
            "run_logs",
            "run_start",
            "run_stop",
            "run_wait_ready",
            "set_status",
        ]
    );

    // editor_context: the workspace's roots and the session, and no
    // window until a UI publishes.
    let cx = agent.ok("editor_context", json!({})).await;
    assert_eq!(cx["structuredContent"]["attached"], false);
    assert_eq!(cx["structuredContent"]["workspace"]["id"], json!(a.id));
    assert_eq!(cx["structuredContent"]["workspace"]["session"], "s-1");
    assert_eq!(
        cx["structuredContent"]["workspace"]["roots"][0]["path"],
        json!(root(&a))
    );
    ui.notify::<edm::PublishContext>(PublishContextParams {
        workspace: a.id.clone(),
        window: "w-1".into(),
        context: Some(WindowContext {
            focused: true,
            tabs: vec![
                EditorTab {
                    root: a.roots[0].id,
                    path: "src/main.rs".into(),
                    active: true,
                    dirty: true,
                    selections: vec![Selection {
                        range: Range::new(Position::new(3, 7), Position::new(3, 11)),
                        text: Some("area".into()),
                        truncated: false,
                    }],
                    visible: Some(LineRange { start: 0, end: 8 }),
                },
                EditorTab {
                    root: a.roots[0].id,
                    path: "README.md".into(),
                    active: false,
                    dirty: false,
                    selections: Vec::new(),
                    visible: None,
                },
            ],
        }),
    })
    .await
    .unwrap();
    let cx = tokio::time::timeout(TIMEOUT, async {
        loop {
            let cx = agent.ok("editor_context", json!({})).await;
            if cx["structuredContent"]["attached"] == true {
                return cx;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the context in time");
    let main = format!("{}/src/main.rs", root(&a));
    let s = &cx["structuredContent"];
    assert_eq!(s["activeFile"]["path"], json!(main));
    assert_eq!(s["activeFile"]["unsaved"], true);
    assert_eq!(
        s["activeFile"]["selections"][0],
        json!({ "start": { "line": 4, "column": 8 }, "end": { "line": 4, "column": 12 }, "text": "area" })
    );
    assert_eq!(
        s["activeFile"]["visibleLines"],
        json!({ "start": 1, "end": 9 })
    );
    assert_eq!(s["openTabs"].as_array().unwrap().len(), 2);
    let summary = text(&cx);
    assert!(
        summary.contains(&format!("Active file: {main} (unsaved changes)")),
        "{summary}"
    );
    assert!(
        summary.contains("Selection: 4:8-4:12\n```\narea\n```"),
        "{summary}"
    );
    assert!(
        summary.contains(&format!("- {}/README.md", root(&a))),
        "{summary}"
    );

    // editor_reveal reaches a UI following reveals.
    let mut reveals = ui
        .subscribe::<edm::Reveals>(RevealsParams::default(), None)
        .await
        .unwrap();
    let r = agent
        .ok(
            "editor_reveal",
            json!({ "path": main, "line": 4, "column": 8, "end_column": 12 }),
        )
        .await;
    assert_eq!(r["structuredContent"]["delivered"], true, "{r}");
    let event = tokio::time::timeout(TIMEOUT, reveals.next())
        .await
        .expect("a reveal in time")
        .unwrap()
        .unwrap()
        .event;
    assert_eq!(event.path, "src/main.rs");
    assert_eq!(event.session.as_deref(), Some("s-1"));
    assert_eq!(
        event.range,
        Some(Range::new(Position::new(3, 7), Position::new(3, 11)))
    );

    // Through a symlink to the root (an agent whose cwd is one), and as
    // the temp folder was given (not canonical on macOS).
    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("project");
    std::os::unix::fs::symlink(a_dir.path(), &link).unwrap();
    for path in [link.join("README.md"), a_dir.path().join("README.md")] {
        let r = agent.ok("editor_reveal", json!({ "path": path })).await;
        assert_eq!(
            r["structuredContent"]["path"],
            json!(format!("{}/README.md", root(&a)))
        );
        let event = tokio::time::timeout(TIMEOUT, reveals.next())
            .await
            .expect("a reveal in time")
            .unwrap()
            .unwrap()
            .event;
        assert_eq!(event.path, "README.md");
    }

    // Bad arguments are tool errors the model can read.
    assert!(
        agent
            .error("editor_reveal", json!({ "path": main, "line": 0 }))
            .await
            .contains("`line` must be at least 1")
    );
    assert!(
        agent
            .error("editor_reveal", json!({ "path": "nope.rs" }))
            .await
            .contains("nope.rs")
    );
    assert!(
        agent
            .error("editor_reveal", json!({ "path": "/etc/passwd" }))
            .await
            .contains("outside the workspace")
    );
}

#[tokio::test]
async fn other_workspaces_are_forbidden() {
    let h = Harness::start();
    let ui = h.ui().await;
    let (_a_dir, a) = project(&ui).await;
    let (_b_dir, b) = project(&ui).await;
    // A token for A, in a bridge told to work on B.
    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), "s-1", crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start(h.connect(token).await, &b).await;
    for (name, args) in [
        ("editor_context", json!({})),
        ("editor_reveal", json!({ "path": "src/main.rs" })),
        ("find_symbol", json!({ "query": "area" })),
        ("find_references_approx", json!({ "symbol": "area" })),
        (
            "map_symbols",
            json!({ "symbols": [{ "path": "src/main.rs", "name": "area" }] }),
        ),
    ] {
        let error = agent.error(name, args).await;
        assert!(
            error.contains("outside this connection's scope"),
            "{name}: {error}"
        );
    }
    // Listing B's daemon tools was refused too, so there are none.
    assert!(!agent.names().await.iter().any(|n| n == "lsp_definition"));
}

/// The next `sessions/changes` event of `session`.
async fn next_change(
    changes: &mut coqo_protocol::Subscription<agm::Changes>,
    session: &SessionId,
) -> SessionInfo {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let change = changes.next().await.expect("open").expect("ok").event;
            if &change.id == session {
                return change;
            }
        }
    })
    .await
    .expect("a change in time")
}

/// Waits for the change that shows `session`'s bridge attached: a
/// connection let in by its one-time token is one (#201).
async fn bridge_attached(
    changes: &mut coqo_protocol::Subscription<agm::Changes>,
    session: &SessionId,
) {
    while next_change(changes, session).await.editor_tools != Some(agm::EditorTools::Connected) {}
}

/// The review round trip (#95): the user's pending comments go to the
/// session in one prompt that names every thread, a second send while that
/// turn runs is refused and keeps its comment pending, and the agent's
/// `reply_to_review` calls land in the threads (one resolved) for the UI's
/// `threads/changes`.
#[tokio::test]
async fn a_review_goes_to_the_agent_and_its_replies_land_in_the_threads() {
    use coqo_protocol::methods::git::DiffSide;
    use coqo_protocol::methods::threads::{
        self as tm, Author, ReviewParams, SendReviewParams, ThreadLines, ThreadSide, ThreadStatus,
    };

    let go = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([Step::Wait(Arc::clone(&go)), Step::Stop(StopReason::EndTurn)])
        .turn([Step::Stop(StopReason::EndTurn)]);
    let h = Harness::start_with(provider.clone());
    let ui = h.ui().await;
    let (a_dir, a) = project(&ui).await;
    let session = ui
        .request::<agm::Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: a_dir.path().to_str().unwrap().to_owned(),
            workspace: Some(a.id.0.clone()),
            title: Some("Circle area".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
        .id;
    let diff = Some("git:0:index..worktree".to_owned());
    let start = |lines: ThreadLines, body: &str, pending: bool| tm::CreateParams {
        workspace: a.id.clone(),
        root: a.roots[0].id,
        path: "src/main.rs".into(),
        side: ThreadSide::New,
        version: DiffSide::Worktree,
        lines: Some(lines),
        diff: diff.clone(),
        body: body.into(),
        pending,
    };
    // Thread 1: an earlier, sent comment and a pending reply. Thread 2: one
    // pending comment.
    let first = ui
        .request::<tm::Create>(start(
            ThreadLines { start: 5, end: 5 },
            "Is 3.14 precise enough?",
            false,
        ))
        .await
        .unwrap();
    ui.request::<tm::Reply>(tm::ReplyParams {
        thread: first.id,
        body: "Use std::f64::consts::PI.".into(),
        pending: true,
    })
    .await
    .unwrap();
    let second = ui
        .request::<tm::Create>(start(
            ThreadLines { start: 1, end: 1 },
            "Derive Debug.",
            true,
        ))
        .await
        .unwrap();
    let seq = ui
        .request::<tm::List>(tm::ListParams {
            workspace: a.id.clone(),
            root: None,
            path: None,
            diff: None,
        })
        .await
        .unwrap()
        .seq;
    let mut changes = ui
        .subscribe::<tm::Changes>(
            tm::ChangesParams {
                workspace: Some(a.id.clone()),
            },
            Some(seq),
        )
        .await
        .unwrap();
    let send = || SendReviewParams {
        workspace: a.id.clone(),
        diff: diff.clone(),
        session: session.clone(),
    };
    let pending = || ReviewParams {
        workspace: a.id.clone(),
        diff: diff.clone(),
    };

    let sent = ui.request::<tm::SendReview>(send()).await.unwrap();
    assert_eq!(sent.count, 2);
    assert_eq!(sent.threads, [first.id, second.id]);
    assert_eq!(sent.turn, 1);
    assert_eq!(
        ui.request::<tm::Pending>(pending()).await.unwrap().count,
        0,
        "sent comments are not pending"
    );
    // The prompt has every comment, its code and its thread's id.
    let prompt = tokio::time::timeout(TIMEOUT, async {
        loop {
            if let Some(content) = provider.calls().into_iter().find_map(|c| match c {
                Call::Prompt(content) => Some(content),
                _ => None,
            }) {
                return content;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let agm::ContentBlock::Text { text: message } = &prompt[0] else {
        panic!("{prompt:?}")
    };
    let file = a_dir.path().canonicalize().unwrap().join("src/main.rs");
    for want in [
        "Please address my code review: 2 comments in 2 threads on the unstaged changes."
            .to_owned(),
        "`reply_to_review`".to_owned(),
        format!("## Thread {}: {}:5", first.id, file.display()),
        "3.14 * self.r * self.r".to_owned(),
        "Earlier in this thread:\n\n**Me:**\n> Is 3.14 precise enough?".to_owned(),
        "My comment:\n\n> Use std::f64::consts::PI.".to_owned(),
        format!("## Thread {}: {}:1", second.id, file.display()),
        "> Derive Debug.".to_owned(),
    ] {
        assert!(message.contains(&want), "{want:?} in {message}");
    }
    assert!(
        matches!(&prompt[1], agm::ContentBlock::ResourceLink { uri, .. }
            if tm::ReviewLink::parse(uri).is_some_and(|l| l.comments == 2)),
        "{prompt:?}"
    );

    // Mid-turn: refused, and the new comment stays pending.
    ui.request::<tm::Reply>(tm::ReplyParams {
        thread: second.id,
        body: "And Clone.".into(),
        pending: true,
    })
    .await
    .unwrap();
    let busy = ui.request::<tm::SendReview>(send()).await;
    match busy {
        Err(coqo_protocol::ProtocolError::Rpc(e)) => {
            assert_eq!(e.code, coqo_protocol::methods::codes::SESSION_BUSY);
            assert!(
                e.message
                    .contains("\"Circle area\" is in the middle of a turn"),
                "{e:?}"
            );
            assert!(e.message.contains("your 1 comment stays pending"), "{e:?}");
        }
        other => panic!("a busy session takes no review: {other:?}"),
    }
    assert_eq!(ui.request::<tm::Pending>(pending()).await.unwrap().count, 1);

    // The agent replies in each thread through its bridge.
    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start_as(h.connect(token).await, &a, &session.0).await;
    let r = agent
        .ok(
            "reply_to_review",
            json!({ "thread_id": first.id.0, "body": "Now uses `PI`.", "resolve": true }),
        )
        .await;
    assert!(text(&r).contains("resolved"), "{r}");
    assert_eq!(r["structuredContent"]["status"], "resolved");
    let r = agent
        .ok(
            "reply_to_review",
            json!({ "thread_id": second.id.0, "body": "Added `Debug`." }),
        )
        .await;
    assert!(text(&r).contains("stays open"), "{r}");
    let e = agent
        .error("reply_to_review", json!({ "thread_id": 99, "body": "?" }))
        .await;
    assert!(e.contains("no thread 99"), "{e}");
    // The UI sees each reply as it lands.
    let mut replied = std::collections::HashMap::new();
    tokio::time::timeout(TIMEOUT, async {
        while replied.len() < 2 {
            let event = changes.next().await.expect("open").expect("ok").event;
            if let tm::ThreadEvent::Changed { thread } = event
                && thread.comments.last().is_some_and(
                    |c| matches!(&c.author, Author::Agent { session: s } if *s == session),
                )
            {
                replied.insert(thread.id, *thread);
            }
        }
    })
    .await
    .expect("both replies on threads/changes");
    let one = &replied[&first.id];
    assert_eq!(one.status, ThreadStatus::Resolved);
    assert_eq!(one.comments.last().unwrap().body, "Now uses `PI`.");
    assert!(one.comments.iter().all(|c| !c.pending), "{one:?}");
    let two = &replied[&second.id];
    assert_eq!(two.status, ThreadStatus::Open);
    let bodies: Vec<_> = two
        .comments
        .iter()
        .map(|c| (c.body.as_str(), c.pending))
        .collect();
    assert_eq!(
        bodies,
        [
            ("Derive Debug.", false),
            ("And Clone.", true),
            ("Added `Debug`.", false)
        ]
    );

    // Once the turn ended, the refused comment goes; then nothing is left.
    go.notify_one();
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let s = ui
                .request::<agm::Get>(SessionParams {
                    session: session.clone(),
                })
                .await
                .unwrap();
            if !s.running {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let again = ui.request::<tm::SendReview>(send()).await.unwrap();
    assert_eq!((again.count, again.turn), (1, 2));
    assert_eq!(again.threads, [second.id]);
    let nothing = ui.request::<tm::SendReview>(send()).await;
    assert!(
        matches!(&nothing, Err(coqo_protocol::ProtocolError::Rpc(e))
            if e.message.contains("no pending comments")),
        "{nothing:?}"
    );
    drop(a_dir);
}

#[tokio::test]
async fn set_status_reaches_the_session_and_the_ui() {
    let go = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([Step::Wait(Arc::clone(&go)), Step::Stop(StopReason::EndTurn)]);
    let h = Harness::start_with(provider);
    let ui = h.ui().await;
    let (a_dir, a) = project(&ui).await;
    let create = || CreateSessionParams {
        provider: "fake".into(),
        cwd: a_dir.path().to_str().unwrap().to_owned(),
        workspace: Some(a.id.0.clone()),
        title: Some("Fix the tests".into()),
        mode: None,
        from: None,
        parent: None,
    };
    let session = ui.request::<agm::Create>(create()).await.unwrap().id;
    let other = ui.request::<agm::Create>(create()).await.unwrap().id;
    let seq = ui
        .request::<agm::List>(ListSessionsParams::default())
        .await
        .unwrap()
        .seq;
    let mut changes = ui
        .subscribe::<agm::Changes>(ChangesParams::default(), Some(seq))
        .await
        .unwrap();
    ui.request::<agm::Prompt>(PromptParams {
        session: session.clone(),
        content: vec![agm::ContentBlock::text("fix the tests")],
    })
    .await
    .unwrap();
    assert_eq!(
        next_change(&mut changes, &session).await.state,
        AgentState::Working
    );

    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start_as(h.connect(token).await, &a, &session.0).await;
    bridge_attached(&mut changes, &session).await;
    assert!(agent.names().await.iter().any(|n| n == "set_status"));
    let tool = agent.request("tools/list", json!({})).await["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "set_status")
        .cloned()
        .unwrap();
    assert_eq!(tool["inputSchema"]["required"], json!(["status"]));

    // Progress: the UI sees it on sessions/changes.
    let r = agent
        .ok(
            "set_status",
            json!({ "status": "Running the tests", "progress": { "current": 2, "total": 5 } }),
        )
        .await;
    assert!(text(&r).contains("Running the tests"), "{r}");
    assert!(text(&r).contains("2 of 5"), "{r}");
    assert_eq!(r["structuredContent"]["state"], "working");
    let seen = next_change(&mut changes, &session).await;
    let status = seen.status.clone().unwrap();
    assert_eq!(status.text, "Running the tests");
    assert_eq!(status.progress.map(|p| (p.current, p.total)), Some((2, 5)));

    // Blocked: the session needs the user.
    let r = agent
        .ok(
            "set_status",
            json!({ "status": "Need DATABASE_URL to run the integration tests", "state": "blocked" }),
        )
        .await;
    assert_eq!(r["structuredContent"]["state"], "blocked");
    let seen = next_change(&mut changes, &session).await;
    assert_eq!(seen.state, AgentState::Blocked);
    assert_eq!(
        seen.state_reason.as_deref(),
        Some("Need DATABASE_URL to run the integration tests")
    );

    // Bad arguments never reach the daemon.
    let e = agent
        .error(
            "set_status",
            json!({ "status": "x", "state": "needs_input" }),
        )
        .await;
    assert!(e.contains("invalid arguments"), "{e}");

    // A bridge told it works for another session, with this session's
    // token, reaches nothing: the route checks the token's session.
    let ticket = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut lying = Agent::start_as(h.connect(ticket).await, &a, &other.0).await;
    let e = lying
        .error("set_status", json!({ "status": "Not mine" }))
        .await;
    assert!(e.contains("outside this connection's scope"), "{e}");
    let snap = ui
        .request::<agm::Get>(SessionParams {
            session: other.clone(),
        })
        .await
        .unwrap();
    assert!(snap.info.status.is_none(), "{:?}", snap.info);

    // The turn ends; the agent said it is blocked, so that stays.
    go.notify_one();
    let ended = tokio::time::timeout(TIMEOUT, async {
        loop {
            let s = ui
                .request::<agm::Get>(SessionParams {
                    session: session.clone(),
                })
                .await
                .unwrap();
            if !s.running {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(ended.info.state, AgentState::Blocked);
    assert!(ended.info.status.is_some());
    drop(a_dir);
}

/// The mod reference ships with Coqo (#1027): an agent lists and reads the
/// guide and the protocol summary through the bridge, as compiled in.
#[tokio::test]
async fn the_mod_reference_is_listed_and_readable() {
    use coqo_protocol::modref;

    let h = Harness::start();
    let ui = h.ui().await;
    let (a_dir, a) = project(&ui).await;
    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), "s-1", crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start(h.connect(token).await, &a).await;

    let list = agent.request("resources/list", json!({})).await;
    let listed = list["result"]["resources"].as_array().unwrap();
    for (uri, text, words) in [
        (modref::GUIDE_URI, modref::GUIDE_MD, "# Writing a Coqo mod"),
        (
            modref::PROTOCOL_URI,
            modref::PROTOCOL_MD,
            "# The Coqo mod protocol, in brief",
        ),
    ] {
        let r = listed
            .iter()
            .find(|r| r["uri"] == uri)
            .unwrap_or_else(|| panic!("{uri} is not listed: {list}"));
        assert_eq!(r["mimeType"], "text/markdown", "{r}");
        assert_eq!(r["size"], text.len(), "{r}");
        assert!(
            r["description"].as_str().is_some_and(|d| !d.is_empty()),
            "{r}"
        );

        let read = agent.request("resources/read", json!({ "uri": uri })).await;
        let contents = &read["result"]["contents"][0];
        assert_eq!(contents["uri"], uri, "{read}");
        assert_eq!(contents["mimeType"], "text/markdown", "{read}");
        let body = contents["text"].as_str().unwrap();
        assert_eq!(body, text);
        assert!(body.starts_with(words), "{uri}: {}", &body[..80]);
    }
    // The summary names what a mod calls, with its permission.
    assert!(
        modref::PROTOCOL_MD.contains("- `fs/read` (`workspace.read`)"),
        "{}",
        modref::PROTOCOL_MD
    );
    drop(a_dir);
}

#[tokio::test]
async fn publish_walkthrough_end_to_end() {
    use coqo_protocol::methods::walkthroughs as wtm;

    let h = Harness::start();
    let ui = h.ui().await;
    let (a_dir, a) = project(&ui).await;
    let create = || CreateSessionParams {
        provider: "fake".into(),
        cwd: a_dir.path().to_str().unwrap().to_owned(),
        workspace: Some(a.id.0.clone()),
        title: Some("Circle area".into()),
        mode: None,
        from: None,
        parent: None,
    };
    let session = ui.request::<agm::Create>(create()).await.unwrap().id;
    let other = ui.request::<agm::Create>(create()).await.unwrap().id;
    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start_as(h.connect(token).await, &a, &session.0).await;

    // The tool, and the schema as a resource.
    let list = agent.request("tools/list", json!({})).await;
    let tool = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "publish_walkthrough")
        .expect("publish_walkthrough is offered")
        .clone();
    assert!(
        tool["inputSchema"]["$defs"]["StepDraft"].is_object(),
        "{tool}"
    );
    let resources = agent.request("resources/list", json!({})).await;
    assert_eq!(
        resources["result"]["resources"][0]["uri"],
        wtm::SCHEMA_URI,
        "{resources}"
    );
    let read = agent
        .request("resources/read", json!({ "uri": wtm::SCHEMA_URI }))
        .await;
    let text_json = read["result"]["contents"][0]["text"].as_str().unwrap();
    let schema: Value = serde_json::from_str(text_json).unwrap();
    assert_eq!(schema["$id"], wtm::SCHEMA_URI);
    let missing = agent
        .request("resources/read", json!({ "uri": "coqo://nope" }))
        .await;
    assert!(missing["error"].is_object(), "{missing}");

    let walkthrough = json!({
        "title": "Circle area",
        "summary": "Circles compute their area.",
        "scope": { "kind": "worktree" },
        "steps": [{
            "id": "area",
            "title": "The area",
            "kind": "logic",
            "anchors": [{ "path": "src/main.rs", "start_line": 4, "end_line": 6, "text": "fn area" }],
            "what": "pi r squared.",
            "why": "Geometry.",
        }],
    });

    // A bad draft: every problem at once, and nothing published. The
    // bridge does not cut the list short with its own schema check.
    let mut bad = walkthrough.clone();
    bad["title"] = json!("");
    bad["steps"][0]["kind"] = json!("maths");
    bad["steps"][0]["anchors"][0]["start_line"] = json!(1);
    bad["steps"][0]["anchors"][0]["end_line"] = json!(2);
    bad["steps"][0]["depends_on"] = json!(["base"]);
    let e = agent.error("publish_walkthrough", bad).await;
    assert!(
        e.starts_with("the walkthrough was not published: 4 problems."),
        "{e}"
    );
    for part in [
        "\n- title: is empty",
        "\n- steps[0].kind: `maths` is not a step kind",
        "\n- steps[0].depends_on[0]: no step has id `base`",
        "\n- steps[0].anchors[0].text: `fn area` is not in lines 1-2 of src/main.rs",
    ] {
        assert!(e.contains(part), "{part:?} in {e}");
    }

    // A good one.
    let r = agent.ok("publish_walkthrough", walkthrough.clone()).await;
    assert!(
        text(&r).starts_with("Published walkthrough `circle-area-"),
        "{r}"
    );
    let id = r["structuredContent"]["id"].as_str().unwrap().to_owned();
    let list = ui
        .request::<wtm::List>(wtm::ListParams {
            workspace: a.id.clone(),
            session: Some(session.clone()),
        })
        .await
        .unwrap();
    assert_eq!(list.walkthroughs.len(), 1);
    assert_eq!(list.walkthroughs[0].id.0, id);
    assert_eq!(list.walkthroughs[0].session, session);

    // A bridge claiming another session with this session's token is
    // refused.
    let ticket = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut lying = Agent::start_as(h.connect(ticket).await, &a, &other.0).await;
    let e = lying.error("publish_walkthrough", walkthrough).await;
    assert!(e.contains("outside this connection's scope"), "{e}");
    let list = ui
        .request::<wtm::List>(wtm::ListParams {
            workspace: a.id.clone(),
            session: Some(other.clone()),
        })
        .await
        .unwrap();
    assert!(list.walkthroughs.is_empty());
    drop(a_dir);
}

#[tokio::test]
async fn publish_walkthrough_lists_uncovered_hunks() {
    use coqo_protocol::methods::walkthroughs as wtm;

    let h = Harness::start();
    let ui = h.ui().await;
    let (dir, a) = project(&ui).await;
    // The project as a repository, then a change: a function added at the
    // end (lines 10-13).
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "first"]);
    let main = dir.path().join("src/main.rs");
    let mut source = std::fs::read_to_string(&main).unwrap();
    source.push_str("\nfn perimeter(r: f64) -> f64 {\n    2.0 * 3.14 * r\n}\n");
    std::fs::write(&main, source).unwrap();

    let session = ui
        .request::<agm::Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: dir.path().to_str().unwrap().to_owned(),
            workspace: Some(a.id.0.clone()),
            title: Some("Perimeter".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
        .id;
    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start_as(h.connect(token).await, &a, &session.0).await;
    let walkthrough = |strict: bool| {
        json!({
            "title": "Perimeter",
            "summary": "Circles compute their perimeter.",
            "scope": { "kind": "worktree" },
            "steps": [{
                "id": "area",
                "title": "The area",
                "kind": "logic",
                "anchors": [{ "path": "src/main.rs", "start_line": 4, "end_line": 6 }],
                "what": "pi r squared.",
                "why": "Geometry.",
            }],
            "require_coverage": strict,
        })
    };

    // Published, with the hunk no step explains first in the result.
    let r = agent.ok("publish_walkthrough", walkthrough(false)).await;
    let t = text(&r);
    assert!(
        t.starts_with(
            "COVERAGE INCOMPLETE: 0 of 1 changed hunk covered (0 by steps, 0 trivial). 1 hunk is not explained by any step and not in trivial_hunks"
        ),
        "{t}"
    );
    assert!(
        t.contains("\n- src/main.rs:10-13 (+4)\n    +fn perimeter(r: f64) -> f64 {"),
        "{t}"
    );
    assert!(t.contains("call publish_walkthrough again"), "{t}");
    assert!(t.contains("\n\nPublished walkthrough `perimeter-"), "{t}");
    let coverage = &r["structuredContent"]["coverage"];
    assert_eq!(coverage["total"], 1, "{r}");
    assert_eq!(coverage["uncovered"][0]["path"], "src/main.rs", "{r}");
    assert_eq!(
        coverage["uncovered"][0]["newRange"],
        json!({ "start": 9, "end": 12 }),
        "{r}"
    );

    // Strict: refused, saying which hunk.
    let e = agent.error("publish_walkthrough", walkthrough(true)).await;
    assert!(
        e.starts_with("the walkthrough was not published: 1 problem."),
        "{e}"
    );
    assert!(
        e.contains("\n- require_coverage: src/main.rs:10-13 (+4, `+fn perimeter(r: f64) -> f64 {`) is not explained by any step"),
        "{e}"
    );

    // Published again with the hunk explained (#253): the same walkthrough,
    // replaced in place, so the list and the session panel have one.
    let id = r["structuredContent"]["id"].as_str().unwrap().to_owned();
    assert!(
        t.contains(&format!("(or with `\"replaces\": \"{id}\"`)")),
        "{t}"
    );
    let mut fixed = walkthrough(false);
    fixed["steps"].as_array_mut().unwrap().push(json!({
        "id": "perimeter",
        "title": "The perimeter",
        "kind": "logic",
        "anchors": [{ "path": "src/main.rs", "start_line": 11, "end_line": 13 }],
        "what": "2 pi r.",
        "why": "Geometry.",
    }));
    let r = agent.ok("publish_walkthrough", fixed).await;
    let t = text(&r);
    assert!(
        t.starts_with(&format!(
            "Updated walkthrough `{id}` \"Perimeter\" in place: 2 steps."
        )),
        "{t}"
    );
    assert_eq!(r["structuredContent"]["id"], json!(id), "{r}");
    assert_eq!(r["structuredContent"]["revision"], 1, "{r}");
    let list = ui
        .request::<wtm::List>(wtm::ListParams {
            workspace: a.id.clone(),
            session: Some(session.clone()),
        })
        .await
        .unwrap();
    assert_eq!(list.walkthroughs.len(), 1, "{list:?}");
    assert!(
        list.walkthroughs[0]
            .coverage
            .as_ref()
            .unwrap()
            .is_complete()
    );
    drop(dir);
}

/// `propose_skeleton` end to end: a refused draft with every problem, a
/// proposal that returns at once (the turn is not held while the user
/// reviews), an approval that writes nothing and is the resource
/// `coqo://skeletons/approved`, and a next revision that returns at once
/// too, even when the agent still asks to wait. The user's side is the
/// daemon token. How the outcome reaches the agent is `skeletons::tests`'.
#[tokio::test]
async fn propose_a_skeleton_end_to_end() {
    use coqo_protocol::methods::skeletons::{
        self as skm, AnswerDecisionParams, SkeletonId, SkeletonListParams, SkeletonState,
        SkeletonVerdict,
    };

    let h = Harness::start();
    let ui = h.ui().await;
    let (a_dir, a) = project(&ui).await;
    let session = ui
        .request::<agm::Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: a_dir.path().to_str().unwrap().to_owned(),
            workspace: Some(a.id.0.clone()),
            title: Some("Shapes".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
        .id;
    let token = h
        .ctx
        .auth
        .issue_ticket(a.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start_as(h.connect(token).await, &a, &session.0).await;

    // The schema as a resource, and the approved skeleton listed.
    let read = agent
        .request("resources/read", json!({ "uri": skm::SCHEMA_URI }))
        .await;
    let schema: Value =
        serde_json::from_str(read["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(schema["$id"], skm::SCHEMA_URI);
    let listed = agent.request("resources/list", json!({})).await;
    assert!(
        listed["result"]["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["uri"] == skm::APPROVED_URI),
        "{listed}"
    );
    let read = agent
        .request("resources/read", json!({ "uri": skm::APPROVED_URI }))
        .await;
    assert_eq!(
        read["result"]["contents"][0]["text"],
        "This session has no approved skeleton."
    );

    let draft = json!({
        "title": "Squares",
        "summary": "Squares next to circles.",
        "boxes": [{
            "id": "b1",
            "touches": { "path": "src/main.rs", "name": "Circle.area" },
            "note": "Use PI",
            "steps": [{ "id": "s1", "text": "Multiply PI by r squared" }],
        }, {
            "id": "b2",
            "new": { "path": "src/square.rs", "name": "Square", "kind": "type" },
            "note": "A square",
            "members": [{ "name": "side", "text": "f64, in metres" }],
        }],
        "decisions": [{ "id": "d1", "question": "f32 or f64?", "options": ["f32", "f64"], "box": "b1", "step": "s1" }],
    });

    // A bad draft: every problem at once, nothing proposed. The bridge
    // does not cut the list short with its own schema check.
    let mut bad = draft.clone();
    bad["boxes"][0]["touches"]["name"] = json!("Circle.aera");
    bad["boxes"][1]["new"]["kind"] = json!("create");
    bad["decisions"][0]["box"] = json!("nope");
    let e = agent.error("propose_skeleton", bad).await;
    assert!(
        e.starts_with("the skeleton was not proposed: 3 problems."),
        "{e}"
    );
    assert!(e.contains("Did you mean `Circle.area` (line 4)?"), "{e}");
    let list = |all_revisions| SkeletonListParams {
        workspace: a.id.clone(),
        session: Some(session.clone()),
        all_revisions,
    };
    assert!(
        ui.request::<skm::List>(list(true))
            .await
            .unwrap()
            .skeletons
            .is_empty()
    );

    // The id at once, and the agent is told to end its turn; the session
    // waits on the user.
    let r = agent.ok("propose_skeleton", draft.clone()).await;
    let t = text(&r);
    assert!(t.starts_with("Proposed skeleton `squares-"), "{r}");
    assert!(t.contains("2 boxes, 1 step, 1 decision."), "{t}");
    assert!(t.contains("End your turn now"), "{t}");
    assert_eq!(r["structuredContent"]["revision"], 1);
    assert_eq!(r["structuredContent"]["state"], "proposed");
    let id = SkeletonId(r["structuredContent"]["id"].as_str().unwrap().to_owned());
    let state = ui
        .request::<agm::Get>(SessionParams {
            session: session.clone(),
        })
        .await
        .unwrap()
        .info
        .state;
    assert_eq!(state, AgentState::NeedsInput);

    // The user answers and approves; nothing is written.
    ui.request::<skm::Answer>(AnswerDecisionParams {
        id: id.clone(),
        revision: 1,
        decision: "d1".into(),
        option: Some("f64".into()),
        text: Some("as today".into()),
    })
    .await
    .unwrap();
    let approved = ui
        .request::<skm::Approve>(skm::ApproveSkeletonParams {
            id: id.clone(),
            revision: 1,
            mode: None,
            note: Some("Derive Debug".into()),
            with_notes: false,
        })
        .await
        .unwrap();
    assert_eq!(approved.state, SkeletonState::Approved);
    assert!(!a_dir.path().join("src/square.rs").exists());
    // The approved skeleton as the agent's resource.
    let read = agent
        .request("resources/read", json!({ "uri": skm::APPROVED_URI }))
        .await;
    let approved_text = read["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(
        approved_text.contains("## Box `b2`: `Square` in "),
        "{approved_text}"
    );
    assert!(
        approved_text.contains("- member `side`: f64, in metres"),
        "{approved_text}"
    );
    assert!(
        approved_text.ends_with(coqo_mcp::tools::skeleton::APPROVED_END),
        "{approved_text}"
    );

    // The next revision returns at once too, though the agent asks to
    // wait as the tool once let it.
    let mut args = draft;
    args["boxes"][0]["steps"][0]["text"] = json!("Multiply std PI by r squared");
    args["wait"] = json!(true);
    args["timeout_s"] = json!(600);
    let r = agent.ok("propose_skeleton", args).await;
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structuredContent"]["revision"], 2, "{r}");
    let summary = until_revision(&ui, list(false), 2).await;
    assert_eq!(summary.state, SkeletonState::Proposed);
    // The approved revision 1 was superseded by revision 2, its approval
    // kept on record.
    let one = ui
        .request::<skm::Get>(skm::SkeletonParams {
            id: id.clone(),
            revision: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(one.state, SkeletonState::Superseded);
    assert_eq!(one.outcome.unwrap().verdict, SkeletonVerdict::Approved);
    drop(a_dir);
}

/// The summary of revision `revision`, once it is there.
async fn until_revision(
    ui: &Client,
    params: coqo_protocol::methods::skeletons::SkeletonListParams,
    revision: u32,
) -> coqo_protocol::methods::skeletons::SkeletonSummary {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let list = ui
            .request::<coqo_protocol::methods::skeletons::List>(params.clone())
            .await
            .unwrap();
        if let Some(s) = list.skeletons.into_iter().find(|s| s.revision == revision) {
            return s;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "revision {revision} in time"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// `skeleton.mode = never` for a session takes `propose_skeleton` out of
/// its `tools/list` (#280), and choosing another mode brings it back with
/// `tools/list_changed`.
#[tokio::test]
async fn never_leaves_the_skeleton_tools_out_of_the_list() {
    use coqo_protocol::methods::skeletons::SkeletonMode;
    let h = Harness::start();
    let ui = h.ui().await;
    let (dir, ws) = project(&ui).await;
    let create = || CreateSessionParams {
        provider: "fake".into(),
        cwd: dir.path().to_str().unwrap().to_owned(),
        workspace: Some(ws.id.0.clone()),
        title: None,
        mode: None,
        from: None,
        parent: None,
    };
    let session = ui.request::<agm::Create>(create()).await.unwrap().id;
    let set = |mode: Option<SkeletonMode>| {
        ui.request::<agm::SetSkeletonMode>(agm::SetSkeletonModeParams {
            session: session.clone(),
            mode,
        })
    };
    let skeleton_tools =
        |names: &[String]| names.iter().filter(|n| *n == "propose_skeleton").count();

    // The bridge starts after the choice: the tools are never listed.
    set(Some(SkeletonMode::Never)).await.unwrap();
    let token = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start_as(h.connect(token).await, &ws, &session.0).await;
    let names = agent.names().await;
    assert_eq!(skeleton_tools(&names), 0, "{names:?}");
    assert!(names.iter().any(|n| n == "ask_question"), "{names:?}");

    // Back to the default (auto): they return, and the agent is told.
    set(None).await.unwrap();
    agent.notification("notifications/tools/list_changed").await;
    let names = agent.names().await;
    assert_eq!(skeleton_tools(&names), 1, "{names:?}");

    // And away again.
    set(Some(SkeletonMode::Never)).await.unwrap();
    agent.notification("notifications/tools/list_changed").await;
    let names = agent.names().await;
    assert_eq!(skeleton_tools(&names), 0, "{names:?}");

    // A session token reads only its own session's mode.
    let other = ui.request::<agm::Create>(create()).await.unwrap().id;
    let token = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let bridge = h.connect(token).await;
    let err = bridge
        .request::<coqo_protocol::methods::skeletons::GetMode>(
            coqo_protocol::methods::skeletons::SkeletonModeParams { session: other },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.rpc().map(|e| e.code),
        Some(coqo_protocol::codes::FORBIDDEN)
    );
}

/// `walkthrough.mode = never` for a session takes `publish_walkthrough` out
/// of its `tools/list` (#1152), and choosing another mode brings it back
/// with `tools/list_changed`. The setting decides for a session with no
/// choice of its own.
#[tokio::test]
async fn never_leaves_publish_walkthrough_out_of_the_list() {
    use coqo_protocol::methods::walkthroughs::{GetMode, WalkthroughMode, WalkthroughModeParams};
    let h = Harness::start();
    let ui = h.ui().await;
    let (dir, ws) = project(&ui).await;
    let create = || CreateSessionParams {
        provider: "fake".into(),
        cwd: dir.path().to_str().unwrap().to_owned(),
        workspace: Some(ws.id.0.clone()),
        title: None,
        mode: None,
        from: None,
        parent: None,
    };
    let session = ui.request::<agm::Create>(create()).await.unwrap().id;
    let set = |mode: Option<WalkthroughMode>| {
        ui.request::<agm::SetWalkthroughMode>(agm::SetWalkthroughModeParams {
            session: session.clone(),
            mode,
        })
    };
    let published = |names: &[String]| names.iter().filter(|n| *n == "publish_walkthrough").count();

    // The bridge starts after the choice: the tool is never listed.
    set(Some(WalkthroughMode::Never)).await.unwrap();
    let token = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start_as(h.connect(token).await, &ws, &session.0).await;
    let names = agent.names().await;
    assert_eq!(published(&names), 0, "{names:?}");
    assert!(names.iter().any(|n| n == "propose_skeleton"), "{names:?}");

    // Back to the default (auto): it returns, and the agent is told.
    set(None).await.unwrap();
    agent.notification("notifications/tools/list_changed").await;
    let names = agent.names().await;
    assert_eq!(published(&names), 1, "{names:?}");

    // And away again.
    set(Some(WalkthroughMode::Never)).await.unwrap();
    agent.notification("notifications/tools/list_changed").await;
    let names = agent.names().await;
    assert_eq!(published(&names), 0, "{names:?}");

    // A session token reads only its own session's mode.
    let other = ui.request::<agm::Create>(create()).await.unwrap().id;
    let token = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), session.0.clone(), crate::auth::TICKET_TTL)
        .unwrap();
    let bridge = h.connect(token).await;
    let own = bridge
        .request::<GetMode>(WalkthroughModeParams {
            session: session.clone(),
        })
        .await
        .unwrap();
    assert_eq!(own.mode, WalkthroughMode::Never);
    let err = bridge
        .request::<GetMode>(WalkthroughModeParams { session: other })
        .await
        .unwrap_err();
    assert_eq!(
        err.rpc().map(|e| e.code),
        Some(coqo_protocol::codes::FORBIDDEN)
    );
}

/// A mixed Java and Kotlin project, opened as a workspace.
async fn jvm_project(ui: &Client) -> (TempDir, WorkspaceInfo) {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "src/main/java/shop/CheckoutService.java",
        "package shop;\n\npublic class CheckoutService {\n    public long placeOrder(Cart cart) {\n        return cart.total();\n    }\n}\n",
    );
    write(
        "src/main/kotlin/shop/Cart.kt",
        "package shop\n\nclass Cart {\n    fun total(): Long {\n        return 1\n    }\n}\n",
    );
    // A hundred more, for the cap.
    for i in 0..100 {
        write(
            &format!("src/main/kotlin/shop/gen/Place{i}.kt"),
            &format!("package shop.gen\n\nfun place{i}() {{}}\n"),
        );
    }
    let info = ui
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    (dir, info)
}

#[tokio::test]
async fn find_symbol_and_references_end_to_end() {
    let h = Harness::start();
    let ui = h.ui().await;
    let (dir, ws) = jvm_project(&ui).await;
    let token = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), "s-1", crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start(h.connect(token).await, &ws).await;
    let root = std::path::Path::new(root(&ws));
    let java = root.join("src/main/java/shop/CheckoutService.java");
    let kotlin = root.join("src/main/kotlin/shop/Cart.kt");

    // The index builds in the background: wait until it says it is done.
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let found = loop {
        let r = agent
            .ok("find_symbol", json!({ "query": "placeOrder" }))
            .await;
        if r["structuredContent"]["indexing"] == false {
            break r;
        }
        assert!(tokio::time::Instant::now() < deadline, "the index is built");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let s = &found["structuredContent"]["symbols"][0];
    assert_eq!(s["path"], java.to_str().unwrap(), "{found}");
    assert_eq!(
        (s["line"].clone(), s["column"].clone()),
        (json!(4), json!(17))
    );
    assert_eq!(s["kind"], "method");
    assert_eq!(s["qualifiedName"], "CheckoutService.placeOrder");
    assert_eq!(s["container"], json!(["CheckoutService"]));
    assert!(
        text(&found).contains(&format!(
            "{}:4  method CheckoutService.placeOrder",
            java.display()
        )),
        "{}",
        text(&found)
    );

    // Filters: kinds and a path glob.
    let r = agent
        .ok(
            "find_symbol",
            json!({ "query": "cart", "kinds": ["type"], "path": "*.kt" }),
        )
        .await;
    let names: Vec<&str> = r["structuredContent"]["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["qualifiedName"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Cart"]);

    // The cap: the results say they were cut, and how to narrow them.
    let r = agent
        .ok("find_symbol", json!({ "query": "place", "limit": 5 }))
        .await;
    assert_eq!(
        r["structuredContent"]["symbols"].as_array().unwrap().len(),
        5
    );
    assert_eq!(r["structuredContent"]["truncated"], true);
    assert!(
        r["structuredContent"]["total"].as_u64().unwrap() > 100,
        "{r}"
    );
    assert!(text(&r).contains("more matches not shown"), "{}", text(&r));

    // References: from the Kotlin definition, by position and by name.
    let by_place = agent
        .ok(
            "find_references_approx",
            json!({ "path": kotlin.to_str().unwrap(), "line": 4, "symbol": "total" }),
        )
        .await;
    let by_name = agent
        .ok("find_references_approx", json!({ "symbol": "total" }))
        .await;
    for r in [&by_place, &by_name] {
        let c = &r["structuredContent"];
        assert_eq!(c["approximate"], true);
        assert_eq!(c["identifier"], "total");
        let refs: Vec<(String, u64, bool)> = c["references"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["path"].as_str().unwrap().to_owned(),
                    f["line"].as_u64().unwrap(),
                    f["definition"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            refs,
            [
                (java.to_str().unwrap().to_owned(), 5, false),
                (kotlin.to_str().unwrap().to_owned(), 4, true),
            ],
            "{r}"
        );
        // Checked by the resolver (#574): the call through `Cart cart`.
        assert!(
            text(r).contains("2 resolved through imports and declared types, 0 possible"),
            "{}",
            text(r)
        );
    }
    // A name that is not on the line is the agent's mistake.
    let error = agent
        .error(
            "find_references_approx",
            json!({ "path": kotlin.to_str().unwrap(), "line": 3, "symbol": "total" }),
        )
        .await;
    assert!(error.contains("is not on line 3"), "{error}");
    drop(dir);
}

/// A small Rust project: `Cart::total` calls `sum` and is called by
/// `checkout`; two `refund`s share a file.
async fn shop_project(ui: &Client) -> (TempDir, WorkspaceInfo) {
    let dir = tempfile::tempdir().unwrap();
    let write = |path: &str, text: &str| {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "src/cart.rs",
        "pub struct Cart { items: Vec<u32> }\n\nimpl Cart {\n    pub fn total(&self) -> u32 {\n        sum(&self.items)\n    }\n}\n\nfn sum(items: &[u32]) -> u32 {\n    items.iter().sum()\n}\n",
    );
    write(
        "src/checkout.rs",
        "use crate::cart::Cart;\n\npub fn checkout(cart: &Cart) -> u32 {\n    cart.total()\n}\n",
    );
    write(
        "src/pay.rs",
        "pub struct Card;\npub struct Cash;\n\nimpl Card {\n    pub fn refund(&self) {}\n}\n\nimpl Cash {\n    pub fn refund(&self) {}\n}\n",
    );
    let info = ui
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    (dir, info)
}

#[tokio::test]
async fn map_symbols_end_to_end() {
    let h = Harness::start();
    let ui = h.ui().await;
    let (dir, ws) = shop_project(&ui).await;
    let token = h
        .ctx
        .auth
        .issue_ticket(ws.id.0.clone(), "s-1", crate::auth::TICKET_TTL)
        .unwrap();
    let mut agent = Agent::start(h.connect(token).await, &ws).await;
    let root = std::path::Path::new(root(&ws));
    let cart = root.join("src/cart.rs");
    let checkout = root.join("src/checkout.rs");
    let pay = root.join("src/pay.rs");
    let args = json!({ "symbols": [
        // Relative, qualified as Rust writes it.
        { "path": "src/cart.rs", "name": "Cart::total" },
        // Two in one file: ambiguous, then narrowed by a line.
        { "path": pay.to_str().unwrap(), "name": "refund" },
        { "path": "src/pay.rs", "name": "refund", "line": 9 },
        { "path": "src/cart.rs", "name": "nope" },
        { "path": "src/missing.rs", "name": "total" },
    ]});

    // The index builds in the background: wait until it says it is done.
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let r = loop {
        let r = agent.ok("map_symbols", args.clone()).await;
        if r["structuredContent"]["indexing"] == false {
            break r;
        }
        assert!(tokio::time::Instant::now() < deadline, "the index is built");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let t = text(&r);
    let c = &r["structuredContent"]["symbols"];
    // `total`: its caller and its callee, each with how sure it is.
    assert_eq!(c[0]["status"], "mapped", "{r}");
    assert_eq!(c[0]["qualifiedName"], "Cart::total");
    assert_eq!(c[0]["path"], cart.to_str().unwrap());
    assert_eq!(c[0]["line"], 4);
    assert_eq!(c[0]["callers"][0]["qualifiedName"], "checkout", "{r}");
    assert_eq!(c[0]["callers"][0]["path"], checkout.to_str().unwrap());
    assert_eq!(c[0]["callees"][0]["qualifiedName"], "sum", "{r}");
    assert_eq!(c[0]["callees"][0]["confidence"], "certain");
    for line in [
        format!("{}:4  method Cart::total", cart.display()),
        format!("    {}:3  function checkout  likely", checkout.display()),
        format!("    {}:9  function sum  certain", cart.display()),
    ] {
        assert!(t.contains(&line), "{line}\n{t}");
    }
    // Two `refund`s: reported with both, not guessed; a line picks one.
    assert_eq!(c[1]["status"], "ambiguous", "{r}");
    assert_eq!(c[1]["candidates"].as_array().unwrap().len(), 2);
    assert!(t.contains("container (`Card::refund`)"), "{t}");
    assert!(
        t.contains(&format!("    {}:5  method Card::refund", pay.display())),
        "{t}"
    );
    assert!(
        t.contains(&format!("    {}:9  method Cash::refund", pay.display())),
        "{t}"
    );
    assert_eq!(c[2]["status"], "mapped", "{r}");
    assert_eq!(c[2]["qualifiedName"], "Cash::refund");
    // Unknown names and files are reported as such.
    assert_eq!(c[3]["status"], "unknown", "{r}");
    assert!(t.contains("`nope` in"), "{t}");
    assert!(t.contains("no such definition in that file"), "{t}");
    assert_eq!(c[4]["status"], "noFile", "{r}");
    assert!(t.contains("Map of 2 of 5 named symbols"), "{t}");

    // The schema's limits hold.
    let error = agent.error("map_symbols", json!({ "symbols": [] })).await;
    assert!(error.contains("symbols"), "{error}");
    drop(dir);
}
