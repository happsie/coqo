// SPDX-License-Identifier: Apache-2.0

//! `await_agent` (ADR 0057): wait until agents are done or waiting for the
//! user, for up to an hour.
//!
//! The daemon's tool of that name does the waiting, on `sessions/changes`,
//! and it decides who may call it and whom they may wait for: it is offered
//! only where the orchestrator's tools are, never to a child. `mcp/call`
//! carries no progress (ADR 0014), so [`daemon::sync`](super::daemon::sync)
//! offers it through this tool instead of a plain proxy: the call goes to
//! the daemon in slices of [`SLICE`], with MCP progress between them, until
//! the daemon says `until` holds (`met`) or the agent's timeout passes.

use std::time::Duration;

use coqo_protocol::methods::mcp::{self as mcpm, CallParams, ToolInfo};
use serde_json::{Map, Value};
use tokio::time::Instant;

use super::opt_u64;
use crate::registry::{BoxFuture, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// The daemon tool this one wraps, and its own name.
pub const NAME: &str = "await_agent";
/// The provider the daemon lists it under.
pub const PROVIDER: &str = "coqod";
/// How long a call waits unless it says otherwise.
pub const DEFAULT_WAIT: Duration = Duration::from_secs(600);
/// The longest wait a call may ask for.
pub const MAX_WAIT_SECS: u64 = 3600;
/// How long one daemon call waits; progress goes out after each.
pub const SLICE: Duration = Duration::from_secs(10);

/// The daemon's `await_agent`, waited for in slices with progress.
#[derive(Debug, Clone, PartialEq)]
pub struct AwaitAgentTool {
    info: ToolInfo,
}

impl AwaitAgentTool {
    /// Whether the daemon tool `info` is the one this wraps.
    pub fn wraps(info: &ToolInfo) -> bool {
        info.name == NAME && info.provider == PROVIDER
    }

    /// The tool over the daemon's `info`.
    pub fn new(info: ToolInfo) -> Self {
        Self { info }
    }
}

impl Tool for AwaitAgentTool {
    fn definition(&self) -> ToolDefinition {
        let mut def = ToolDefinition::new(self.info.name.clone(), self.info.description.clone())
            .with_schema(Value::Object(self.info.input_schema.clone()));
        if self.info.read_only {
            def = def.read_only();
        }
        def
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let wait = opt_u64(&args, "timeout_s").map_or(DEFAULT_WAIT, |s| {
                Duration::from_secs(s.clamp(1, MAX_WAIT_SECS))
            });
            let started = Instant::now();
            let deadline = started + wait;
            let mut reported = 0.0_f64;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let slice = left.min(SLICE).as_secs().max(1);
                let mut slice_args = args.clone();
                slice_args.insert("timeout_s".into(), Value::from(slice));
                let result = cx
                    .daemon()
                    .request::<mcpm::Call>(CallParams {
                        workspace: cx.workspace().clone(),
                        session: cx.session().to_owned(),
                        name: self.info.name.clone(),
                        arguments: slice_args,
                    })
                    .await?;
                if result.is_error {
                    return Err(ToolError::Failed(result.text));
                }
                let met = result
                    .structured
                    .as_ref()
                    .and_then(|s| s.get("met"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if met || Instant::now() >= deadline {
                    return Ok(ToolOutput {
                        text: result.text,
                        structured: result.structured,
                    });
                }
                // Progress must grow from one report to the next.
                reported = started.elapsed().as_secs_f64().floor().max(reported + 1.0);
                cx.progress(
                    reported,
                    Some(wait.as_secs_f64()),
                    Some("Waiting for the agents in Coqo".to_owned()),
                )
                .await;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use coqo_protocol::methods::mcp::CallResult;
    use coqo_protocol::methods::workspace::WorkspaceId;
    use coqo_protocol::{Client, ClientConfig, Router, Server, ServerConfig};
    use serde_json::json;

    use super::*;
    use crate::registry::ToolRegistry;
    use crate::tools::daemon::Synced;

    fn info() -> ToolInfo {
        ToolInfo {
            name: NAME.into(),
            title: None,
            description: "Wait for agents.".into(),
            input_schema: Map::new(),
            read_only: true,
            provider: PROVIDER.into(),
        }
    }

    type Calls = Arc<Mutex<Vec<Map<String, Value>>>>;

    /// A daemon whose `await_agent` holds from the `rounds`th call on; it
    /// records each call's arguments.
    async fn daemon(rounds: usize, calls: Calls) -> Client {
        let router = Router::new().method::<mcpm::Call, _, _>(move |_cx, p| {
            let calls = Arc::clone(&calls);
            async move {
                let n = {
                    let mut calls = calls.lock().unwrap();
                    calls.push(p.arguments);
                    calls.len()
                };
                Ok(CallResult {
                    text: format!("round {n}"),
                    structured: Some(json!({ "met": n >= rounds })),
                    is_error: false,
                })
            }
        });
        let server = Server::new(router, ServerConfig::new("fake-coqod", "test"));
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move { server.serve(server_io).await });
        Client::connect(client_io, ClientConfig::new("test", "test"))
            .await
            .unwrap()
            .0
    }

    #[test]
    fn only_the_daemons_own_await_agent_is_wrapped() {
        assert!(AwaitAgentTool::wraps(&info()));
        let from_a_mod = ToolInfo {
            provider: "git-glance".into(),
            ..info()
        };
        assert!(!AwaitAgentTool::wraps(&from_a_mod));
        let registry = ToolRegistry::new();
        Synced::default().apply(&registry, vec![info()]);
        assert!(registry.get(NAME).is_some());
    }

    #[tokio::test]
    async fn it_waits_in_slices_with_progress_until_the_daemon_says_it_holds() {
        let calls: Calls = Arc::default();
        let client = daemon(3, Arc::clone(&calls)).await;
        let reports = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&reports);
        let cx = ToolContext::new(client, WorkspaceId("ws-1".into()), "s-1").with_progress(
            Arc::new(move |p, total, _| {
                seen.lock().unwrap().push((p, total));
                Box::pin(async {})
            }),
        );
        let Value::Object(args) = json!({ "sessions": ["s-2"], "until": "any", "timeout_s": 60 })
        else {
            unreachable!()
        };
        let out = AwaitAgentTool::new(info()).call(&cx, args).await.unwrap();
        assert_eq!(out.text, "round 3");
        assert_eq!(out.structured, Some(json!({ "met": true })));

        // Each slice is short, and carries the rest of the arguments.
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        for call in calls.iter() {
            assert_eq!(call["timeout_s"], json!(SLICE.as_secs()));
            assert_eq!(call["sessions"], json!(["s-2"]));
            assert_eq!(call["until"], json!("any"));
        }
        // Progress between the slices, growing, out of the whole wait.
        let reports = reports.lock().unwrap();
        assert_eq!(reports.len(), 2);
        assert!(reports[0].0 < reports[1].0, "{reports:?}");
        assert!(reports.iter().all(|r| r.1 == Some(60.0)));
    }
}
