// SPDX-License-Identifier: Apache-2.0

//! `mcp/*`: the MCP tools the daemon runs (PLAN §7.4, issue #70), for the
//! `coqo-editor` bridge (`coqod mcp`).
//!
//! Some tools need what only the daemon has: the `lsp_*` navigation tools
//! of `lsp_tools` (#451) need the language servers, which only the daemon
//! token may call. Each is a [`DaemonTool`], added with
//! [`McpToolService::add_builtin`]. `mcp/tools` lists them, `mcp/call`
//! checks a call's arguments against the tool's schema and runs it, and
//! `mcp/toolsChanged` tells bridges when the set changed, so they refresh
//! and send `notifications/tools/list_changed`.
//!
//! Mods' tools (#934) come and go with their processes: each running mod's
//! set is replaced at once with [`McpToolService::set_provider`], so a mod
//! starting or stopping is one change for bridges.
//!
//! **Access:** a session token lists tools for its own workspace and calls
//! them for its own workspace and agent session; the tool is told both. A
//! tool can leave itself out for some callers ([`DaemonTool::offered`]):
//! it is then neither listed nor called for them.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use coqo_protocol::methods::codes::UNKNOWN_TOOL;
use coqo_protocol::methods::mcp::{
    self as mcpm, CallParams, CallResult, ToolInfo, ToolsChangedEvent, ToolsParams, ToolsResult,
};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, Scope, SeqLog};
use serde_json::{Map, Value};

/// Change events kept for slow subscribers.
const CHANGE_LOG: usize = 16;

/// What a [`DaemonTool`] returns: text for the model and an optional JSON
/// twin, or a failure message (shown to the model as a tool error).
pub type ToolOutput = Result<(String, Option<Value>), String>;

/// A boxed future of a [`DaemonTool`] call.
pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = ToolOutput> + Send + 'a>>;

/// A tool the daemon runs itself (see the module docs).
pub trait DaemonTool: Send + Sync + std::fmt::Debug {
    /// Its name, description and argument schema. `provider` is shown
    /// as the contributor.
    fn info(&self) -> ToolInfo;

    /// Whether agents of `workspace` get it: listed by `mcp/tools`, and
    /// run by `mcp/call` (else it is an unknown tool). `session` is the
    /// calling agent session, known for a session token and for every
    /// call; `None` when the daemon token lists the workspace's tools.
    /// Default: always.
    fn offered(&self, _workspace: &str, _session: Option<&str>) -> bool {
        true
    }

    /// Run it for `workspace` and agent `session`, with arguments already
    /// checked against the schema.
    fn call(&self, workspace: String, session: String, args: Map<String, Value>) -> ToolFuture<'_>;
}

/// The daemon's MCP tool service.
#[derive(Debug)]
pub struct McpToolService {
    builtins: Mutex<Vec<Arc<dyn DaemonTool>>>,
    changes: Arc<SeqLog<ToolsChangedEvent>>,
    /// The list the last change event described.
    last: Mutex<Vec<ToolInfo>>,
}

impl McpToolService {
    /// No tools yet.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            builtins: Mutex::default(),
            changes: Arc::new(SeqLog::new(CHANGE_LOG)),
            last: Mutex::default(),
        })
    }

    fn builtins(&self) -> Vec<Arc<dyn DaemonTool>> {
        self.builtins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn infos(&self) -> Vec<ToolInfo> {
        self.infos_where(|_| true)
    }

    fn infos_where(&self, offered: impl Fn(&dyn DaemonTool) -> bool) -> Vec<ToolInfo> {
        let mut all: BTreeMap<String, ToolInfo> = BTreeMap::new();
        for tool in self.builtins() {
            if !offered(tool.as_ref()) {
                continue;
            }
            let info = tool.info();
            all.insert(info.name.clone(), info);
        }
        all.into_values().collect()
    }

    /// Offer `tool` to agents, replacing an earlier tool of its name.
    /// Bridges are told the list changed.
    pub fn add_builtin(&self, tool: Arc<dyn DaemonTool>) {
        let name = tool.info().name;
        {
            let mut all = self.builtins.lock().unwrap_or_else(PoisonError::into_inner);
            all.retain(|t| t.info().name != name);
            all.push(tool);
        }
        self.check_changed();
    }

    /// Stop offering the tool `name`. Bridges are told when it was there.
    pub fn remove(&self, name: &str) -> bool {
        let removed = {
            let mut all = self.builtins.lock().unwrap_or_else(PoisonError::into_inner);
            let before = all.len();
            all.retain(|t| t.info().name != name);
            all.len() != before
        };
        self.check_changed();
        removed
    }

    /// Offer exactly `tools` for `provider`: its other tools go, these
    /// replace tools of the same name. One change for bridges, if any.
    pub fn set_provider(&self, provider: &str, tools: Vec<Arc<dyn DaemonTool>>) {
        {
            let mut all = self.builtins.lock().unwrap_or_else(PoisonError::into_inner);
            let names: Vec<String> = tools.iter().map(|t| t.info().name).collect();
            all.retain(|t| {
                let info = t.info();
                info.provider != provider && !names.contains(&info.name)
            });
            all.extend(tools);
        }
        self.check_changed();
    }

    /// Tell bridges when the list isn't the one they last heard of.
    pub fn check_changed(&self) {
        let now = self.infos();
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if *last != now {
            *last = now;
            let generation = self.changes.head() + 1;
            self.changes.publish(ToolsChangedEvent { generation });
        }
    }

    /// `mcp/tools`: those offered to agent `session` of the workspace
    /// (the caller's, for a session token), or to the workspace's agents.
    pub fn tools(&self, p: &ToolsParams, session: Option<&str>) -> ToolsResult {
        ToolsResult {
            tools: self.infos_where(|t| t.offered(&p.workspace.0, session)),
        }
    }

    /// `mcp/call`.
    pub async fn call(&self, p: CallParams) -> Result<CallResult, ErrorObject> {
        let Some(tool) = self
            .builtins()
            .into_iter()
            .find(|t| t.info().name == p.name)
            .filter(|t| t.offered(&p.workspace.0, Some(&p.session)))
        else {
            return Err(ErrorObject::new(
                UNKNOWN_TOOL,
                format!("no MCP tool named `{}`", p.name),
            ));
        };
        if let Err(e) =
            coqo_mcp::schema::validate_arguments(&tool.info().input_schema, &p.arguments)
        {
            return Ok(CallResult {
                text: format!("invalid arguments: {e}"),
                structured: None,
                is_error: true,
            });
        }
        tracing::debug!(tool = %p.name, "mcp/call");
        Ok(
            match tool.call(p.workspace.0, p.session, p.arguments).await {
                Ok((text, structured)) => CallResult {
                    text,
                    structured,
                    is_error: false,
                },
                Err(text) => CallResult {
                    text,
                    structured: None,
                    is_error: true,
                },
            },
        )
    }

    /// `mcp/toolsChanged`.
    pub fn follow(&self) -> Result<EventFeed<ToolsChangedEvent>, ErrorObject> {
        self.changes.subscribe(None)
    }
}

/// Register `mcp/*` on `router`.
pub fn register(router: Router, svc: Arc<McpToolService>) -> Router {
    let list = Arc::clone(&svc);
    let call = Arc::clone(&svc);
    let follow = svc;
    let own_session = Access::check(|scope, p: &CallParams| {
        scope.require_workspace(&p.workspace.0)?;
        scope.require_session(&p.session)
    });
    router
        .method_with::<mcpm::Tools, _, _>(Access::workspace(|p| &p.workspace.0), move |ctx, p| {
            let session = match &*ctx.scope {
                Scope::Session { session, .. } => Some(session.as_str()),
                _ => None,
            };
            std::future::ready(Ok(list.tools(&p, session)))
        })
        .method_with::<mcpm::Call, _, _>(own_session, move |_ctx, p| {
            let s = Arc::clone(&call);
            async move { s.call(p).await }
        })
        .topic_with::<mcpm::ToolsChanged, _, _>(
            Access::workspace(|p| &p.workspace.0),
            move |_ctx, _p, _since| std::future::ready(follow.follow()),
        )
}

#[cfg(test)]
mod bridge_tests;
#[cfg(test)]
pub(crate) mod tests;
