// SPDX-License-Identifier: Apache-2.0

//! `mcp/*`: the daemon's tools are listed, called with the session's
//! workspace and session, checked against their schemas, and changes are
//! announced; through the real router, a session reaches its own workspace
//! and session only.

use std::sync::Arc;
use std::time::Duration;

use coqo_kernel::serde_json::json;
use coqo_protocol::methods::mcp::{self as mcpm, CallParams, ToolsParams};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_protocol::{Client, ClientConfig, Server, ServerConfig, SessionToken, codes};
use futures_util::StreamExt as _;
use serde_json::{Map, Value};
use tempfile::TempDir;

use crate::daemon::DaemonContext;
use crate::routes;

const TIMEOUT: Duration = Duration::from_secs(5);

struct Harness {
    _dir: TempDir,
    ctx: DaemonContext,
    server: Server,
}

impl Harness {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ctx = routes::tests::context(dir.path());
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
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.ctx.shutdown.cancel();
    }
}

fn args(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(o) => o,
        _ => Map::new(),
    }
}

/// A test tool's name.
const PROBE_TOOL: &str = "probe_echo";

/// A daemon tool for the tests.
#[derive(Debug)]
struct Builtin;

impl crate::mcp_tools::DaemonTool for Builtin {
    fn info(&self) -> mcpm::ToolInfo {
        mcpm::ToolInfo {
            name: PROBE_TOOL.into(),
            title: None,
            description: "A built-in.".into(),
            input_schema: args(json!({
                "type": "object",
                "required": ["n"],
                "properties": {"n": {"type": "integer", "minimum": 1}},
            })),
            read_only: true,
            provider: "coqod".into(),
        }
    }

    fn call(
        &self,
        workspace: String,
        session: String,
        arguments: Map<String, Value>,
    ) -> crate::mcp_tools::ToolFuture<'_> {
        Box::pin(async move {
            Ok((
                format!("{workspace}/{session}"),
                Some(json!({ "n": arguments["n"] })),
            ))
        })
    }
}

#[tokio::test]
async fn daemon_tools_are_listed_called_and_announced() {
    let svc = crate::mcp_tools::McpToolService::new();
    let mut changes = svc.follow().unwrap().events;
    let ws = WorkspaceId("ws-a".into());
    let list = |svc: &crate::mcp_tools::McpToolService| {
        svc.tools(
            &ToolsParams {
                workspace: ws.clone(),
            },
            None,
        )
        .tools
    };
    assert!(list(&svc).is_empty());

    svc.add_builtin(Arc::new(Builtin));
    let tools = list(&svc);
    let tool = tools.iter().find(|t| t.name == PROBE_TOOL).unwrap();
    assert_eq!(tool.provider, "coqod");
    assert_eq!(tools.iter().filter(|t| t.name == PROBE_TOOL).count(), 1);
    // Bridges are told the list changed.
    let event = tokio::time::timeout(TIMEOUT, changes.next())
        .await
        .expect("a change in time")
        .unwrap()
        .unwrap();
    assert!(event.event.generation >= 1);

    let call = |arguments: Value| CallParams {
        workspace: ws.clone(),
        session: "s-1".into(),
        name: PROBE_TOOL.into(),
        arguments: args(arguments),
    };
    let r = svc.call(call(json!({ "n": 3 }))).await.unwrap();
    assert!(!r.is_error, "{r:?}");
    assert_eq!(r.text, "ws-a/s-1");
    assert_eq!(r.structured, Some(json!({ "n": 3 })));
    // Arguments are checked against its schema.
    let r = svc.call(call(json!({ "n": 0 }))).await.unwrap();
    assert!(r.is_error);
    assert!(r.text.starts_with("invalid arguments: "), "{}", r.text);
    // Adding it again replaces it.
    svc.add_builtin(Arc::new(Builtin));
    assert_eq!(list(&svc).len(), 1);
}

/// A tool of some provider, for [`McpToolService::set_provider`].
#[derive(Debug)]
struct Named(&'static str, &'static str);

impl crate::mcp_tools::DaemonTool for Named {
    fn info(&self) -> mcpm::ToolInfo {
        mcpm::ToolInfo {
            name: self.0.into(),
            title: None,
            description: "A mod's.".into(),
            input_schema: args(json!({ "type": "object" })),
            read_only: false,
            provider: self.1.into(),
        }
    }

    fn call(
        &self,
        _: String,
        _: String,
        _: Map<String, Value>,
    ) -> crate::mcp_tools::ToolFuture<'_> {
        Box::pin(async { Ok((String::new(), None)) })
    }
}

#[tokio::test]
async fn a_providers_tools_are_replaced_at_once_and_removed() {
    let svc = crate::mcp_tools::McpToolService::new();
    svc.add_builtin(Arc::new(Builtin));
    let mut changes = svc.follow().unwrap().events;
    let names = |svc: &crate::mcp_tools::McpToolService| -> Vec<String> {
        svc.tools(
            &ToolsParams {
                workspace: WorkspaceId("ws-a".into()),
            },
            None,
        )
        .tools
        .into_iter()
        .map(|t| t.name)
        .collect()
    };
    let next = async |changes: &mut coqo_protocol::EventStream<mcpm::ToolsChangedEvent>| {
        tokio::time::timeout(TIMEOUT, changes.next())
            .await
            .expect("a change in time")
            .unwrap()
            .unwrap()
            .event
            .generation
    };

    // Two tools of a mod: one change.
    svc.set_provider(
        "me.a",
        vec![
            Arc::new(Named("me_a__one", "me.a")),
            Arc::new(Named("me_a__two", "me.a")),
        ],
    );
    let first = next(&mut changes).await;
    assert_eq!(names(&svc), ["me_a__one", "me_a__two", PROBE_TOOL]);
    // The same set again changes nothing; a smaller one drops the rest.
    svc.set_provider(
        "me.a",
        vec![
            Arc::new(Named("me_a__one", "me.a")),
            Arc::new(Named("me_a__two", "me.a")),
        ],
    );
    svc.set_provider("me.a", vec![Arc::new(Named("me_a__one", "me.a"))]);
    assert_eq!(next(&mut changes).await, first + 1);
    assert_eq!(names(&svc), ["me_a__one", PROBE_TOOL]);
    // Other providers' tools stay.
    svc.set_provider("me.a", Vec::new());
    assert_eq!(names(&svc), [PROBE_TOOL]);
    assert_eq!(next(&mut changes).await, first + 2);
    assert!(svc.remove(PROBE_TOOL));
    assert!(!svc.remove(PROBE_TOOL));
    assert_eq!(next(&mut changes).await, first + 3);
    assert!(names(&svc).is_empty());
}

#[tokio::test]
async fn the_lsp_tools_are_offered_to_agents_and_checked() {
    let h = Harness::start();
    let ws = WorkspaceId("ws-a".into());
    let agent = h
        .connect(
            h.ctx
                .auth
                .issue_ticket(ws.0.clone(), "s-1", crate::auth::TICKET_TTL)
                .unwrap(),
        )
        .await;
    let list = agent
        .request::<mcpm::Tools>(ToolsParams {
            workspace: ws.clone(),
        })
        .await
        .unwrap();
    for name in [
        "lsp_definition",
        "lsp_references",
        "lsp_implementations",
        "lsp_type_hierarchy",
        "lsp_call_hierarchy",
        "lsp_workspace_symbols",
    ] {
        let tool = list
            .tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("no {name}"));
        assert!(tool.read_only, "{name}");
    }
    let call = |name: &str, arguments: Value| CallParams {
        workspace: ws.clone(),
        session: "s-1".into(),
        name: name.into(),
        arguments: args(arguments),
    };
    let bad = json!({ "path": "a.rs", "line": 0, "column": 1 });
    let r = agent
        .request::<mcpm::Call>(call("lsp_definition", bad.clone()))
        .await
        .unwrap();
    assert!(r.is_error);
    assert!(r.text.starts_with("invalid arguments: "), "{}", r.text);
    // Unknown tools, and other sessions or workspaces.
    let err = agent
        .request::<mcpm::Call>(call("nope", json!({})))
        .await
        .unwrap_err();
    assert_eq!(
        err.rpc().map(|e| e.code),
        Some(coqo_protocol::methods::codes::UNKNOWN_TOOL)
    );
    for params in [
        CallParams {
            session: "s-2".into(),
            ..call("lsp_definition", bad.clone())
        },
        CallParams {
            workspace: WorkspaceId("ws-b".into()),
            ..call("lsp_definition", bad.clone())
        },
    ] {
        let err = agent.request::<mcpm::Call>(params).await.unwrap_err();
        assert_eq!(err.rpc().map(|e| e.code), Some(codes::FORBIDDEN), "{err}");
    }
}
