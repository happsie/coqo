// SPDX-License-Identifier: Apache-2.0

//! Mods' tools for agents (#934, ADR 0055 "UI integration", "MCP tools").
//!
//! While a mod's process runs, each `[[tools]]` entry of its manifest is a
//! [`DaemonTool`] of the `coqo-editor` MCP server, named
//! `<id with dots as _>__<name>` (`acme_deploys__recent_deploys`, see
//! [`tool_name`]), with the mod's id as its provider and the manifest's
//! description and input schema. A call goes to the mod as `tool/call {
//! tool, workspace, args }` over its connection, with the calling session's
//! workspace and never its session id, and waits
//! [`HostConfig::tool_timeout`](super::HostConfig) (120 s). The mod's
//! `{ text, json?, isError? }` is the agent's result; an error, a timeout,
//! an answer of the wrong shape or the mod going away is a tool error.
//!
//! The tools leave the list when the process goes (it stopped, crashed, was
//! turned off or removed), and come back with the next one: each is one
//! `mcp/toolsChanged` for bridges ([`McpToolService::set_provider`]).
//!
//! A name agents would see that is over 64 characters (the MCP limit) can't
//! be offered: the tool is left out and the mod's log says so.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use coqo_mods::manifest::Tool;
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::modwire::{LogLevel, ToolCall, ToolCallParams};
use serde_json::{Map, Value};

use super::conn::{CallError, ModConn, ModHandler, human};
use crate::mcp_tools::{DaemonTool, McpToolService, ToolFuture};

/// Longest tool name agents can be given (MCP's, and `coqo-mcp`'s check).
pub const MAX_TOOL_NAME: usize = 64;

/// The name agents see for tool `name` of mod `mod_id`:
/// `acme.deploys` + `recent_deploys` → `acme_deploys__recent_deploys`.
/// Mod ids have no `_` and tool names start with a letter, so two mods'
/// tools never share a name.
pub fn tool_name(mod_id: &str, name: &str) -> String {
    format!("{}__{name}", mod_id.replace('.', "_"))
}

/// Offers each running mod's tools on the [`McpToolService`]. One of the
/// host's handlers, through [`ModDispatch`](super::ModDispatch).
#[derive(Debug)]
pub struct ModTools {
    /// Weak: the service's tools (`mod_*`, #960) hold the mods, whose host
    /// holds this; the router keeps the service alive (#859).
    mcp: Weak<McpToolService>,
    timeout: Duration,
    /// The process whose tools are offered, by mod id.
    offered: Mutex<HashMap<String, Arc<ModConn>>>,
}

impl ModTools {
    /// Offer tools on `mcp`; a call waits `timeout` for the mod.
    pub fn new(mcp: &Arc<McpToolService>, timeout: Duration) -> Arc<Self> {
        Arc::new(Self {
            mcp: Arc::downgrade(mcp),
            timeout,
            offered: Mutex::default(),
        })
    }

    fn offered(&self) -> MutexGuard<'_, HashMap<String, Arc<ModConn>>> {
        self.offered.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl ModHandler for ModTools {
    fn connected(&self, conn: &Arc<ModConn>) {
        let manifest = &conn.launch().manifest;
        let mut tools: Vec<Arc<dyn DaemonTool>> = Vec::new();
        for tool in &manifest.tools {
            let name = tool_name(conn.id(), &tool.name);
            if name.len() > MAX_TOOL_NAME {
                conn.log(
                    LogLevel::Warn,
                    &format!(
                        "Its tool `{}` isn't offered to agents: the name they would see, \
                         `{name}`, is over {MAX_TOOL_NAME} characters",
                        tool.name
                    ),
                );
                continue;
            }
            tools.push(Arc::new(ModTool {
                name,
                tool: tool.clone(),
                conn: Arc::clone(conn),
                timeout: self.timeout,
            }));
        }
        let mut offered = self.offered();
        offered.insert(conn.id().to_owned(), Arc::clone(conn));
        if let Some(mcp) = self.mcp.upgrade() {
            mcp.set_provider(conn.id(), tools);
        }
    }

    fn disconnected(&self, conn: &Arc<ModConn>) {
        let mut offered = self.offered();
        // A newer process's tools stay.
        if offered.get(conn.id()).is_some_and(|c| Arc::ptr_eq(c, conn)) {
            offered.remove(conn.id());
            if let Some(mcp) = self.mcp.upgrade() {
                mcp.set_provider(conn.id(), Vec::new());
            }
        }
    }
}

/// One tool of a running mod's process.
#[derive(Debug)]
struct ModTool {
    /// The name agents see.
    name: String,
    tool: Tool,
    conn: Arc<ModConn>,
    timeout: Duration,
}

impl DaemonTool for ModTool {
    fn info(&self) -> ToolInfo {
        ToolInfo {
            name: self.name.clone(),
            title: None,
            description: self.tool.description.clone(),
            // The manifest checked it is an object.
            input_schema: match &self.tool.input_schema {
                Value::Object(schema) => schema.clone(),
                _ => Map::new(),
            },
            read_only: false,
            provider: self.conn.id().to_owned(),
        }
    }

    fn call(
        &self,
        workspace: String,
        _session: String,
        args: Map<String, Value>,
    ) -> ToolFuture<'_> {
        Box::pin(async move {
            let id = self.conn.id();
            let params = ToolCallParams {
                tool: self.tool.name.clone(),
                workspace,
                args,
            };
            match self.conn.call::<ToolCall>(params, self.timeout).await {
                Ok(r) if r.is_error => Err(r.text),
                Ok(r) => Ok((r.text, r.json.map(Value::Object))),
                Err(CallError::Closed) => Err(format!(
                    "The mod `{id}` stopped before it answered; it may be restarting"
                )),
                Err(CallError::Timeout(after)) => {
                    self.conn.log(
                        LogLevel::Warn,
                        &format!(
                            "Its tool `{}` didn't answer within {}",
                            self.tool.name,
                            human(after)
                        ),
                    );
                    Err(format!(
                        "The mod `{id}` didn't answer within {}",
                        human(after)
                    ))
                }
                Err(CallError::Error(e)) => Err(format!(
                    "The mod `{id}` answered with an error: {}",
                    e.message
                )),
                Err(CallError::BadResult(e)) => {
                    self.conn.log(
                        LogLevel::Warn,
                        &format!(
                            "Its answer to `tool/call` for `{}` isn't valid: {e}",
                            self.tool.name
                        ),
                    );
                    Err(format!("The mod `{id}`'s answer isn't valid: {e}"))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_join_the_id_and_the_tool() {
        assert_eq!(
            tool_name("acme.deploys", "recent_deploys"),
            "acme_deploys__recent_deploys"
        );
        assert_eq!(tool_name("me.my-mod.x", "list"), "me_my-mod_x__list");
        assert!(coqo_mcp::registry::valid_name(&tool_name("a-b.c", "d_e")));
    }
}
