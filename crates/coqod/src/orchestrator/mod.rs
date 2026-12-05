// SPDX-License-Identifier: Apache-2.0

//! The orchestrator's tools (ADR 0057, epic #986): daemon MCP tools with
//! which a chat sees, and later starts and steers, agents across projects.
//!
//! They are [`DaemonTool`]s, not bridge tools, because a session token
//! reaches its own workspace only. `mcp/call` tells a daemon tool the
//! verified workspace and session, and the tool enforces its own reach:
//! [`scope`] decides it once for all of them ([`Scope::of`]). Each tool is
//! an [`OrchestratorTool`], added with [`add`]: it is told the caller's
//! [`Scope`] and is never offered to a child (a session with a `parent`).
//! They add no session routes (`SESSION_ROUTES` in `routes/tests.rs`).
//!
//! - [`read`]: `list_projects`, `list_agents`, `agent_status` (#989).
//! - [`worktrees`]: `create_worktree`, `remove_worktree` (#990).
//! - [`agents`]: `start_agent`, `send_to_agent` (#991).
//! - [`wait`]: `await_agent` (#992), which the bridge wraps.
//!
//! [`team`] gathers the projects, worktrees and sessions in a scope, for
//! every tool that needs them. [`wake`] wakes a parent with notes about
//! its children (#992), and [`queue`] keeps the prompts that wait for a
//! session's turn to end, for it and `send_to_agent`.

pub mod agents;
pub mod queue;
pub mod read;
pub mod scope;
pub mod team;
pub mod wait;
pub mod wake;
pub mod worktrees;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use coqo_agents::SessionManager;
use coqo_agents::model::SessionId;
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::workspace::WorkspaceParams;
use serde_json::{Map, Value};

use crate::git::GitService;
use crate::mcp_tools::{DaemonTool, McpToolService, ToolFuture};
use crate::settings::SettingsService;
use crate::skeletons::SkeletonService;
use crate::workspace::WorkspaceService;
pub use scope::{ProjectKey, Reach, Scope};

/// The provider orchestrator tools are listed under.
pub const PROVIDER: &str = "coqod";

/// What the orchestrator's tools work with: the daemon's services.
#[derive(Debug)]
pub struct Orchestrator {
    /// Workspaces, and their projects.
    pub workspaces: Arc<WorkspaceService>,
    /// Agent sessions.
    pub sessions: SessionManager,
    /// Worktrees, branches and change counts.
    pub git: Arc<GitService>,
    /// Skeletons, for each session's stage.
    pub skeletons: Arc<SkeletonService>,
    /// Settings, such as `agents.max_children`.
    pub settings: Arc<SettingsService>,
    /// What `start_agent` and `send_to_agent` keep: who may start agents
    /// without asking, and follow-ups waiting for a turn to end.
    pub children: agents::Children,
}

impl Orchestrator {
    /// Over the daemon's services.
    pub fn new(
        workspaces: Arc<WorkspaceService>,
        sessions: SessionManager,
        git: Arc<GitService>,
        skeletons: Arc<SkeletonService>,
        settings: Arc<SettingsService>,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspaces,
            sessions,
            git,
            skeletons,
            settings,
            children: agents::Children::default(),
        })
    }

    /// Whether agent `session` gets orchestrator tools: any session but a
    /// child, and not one the daemon doesn't know. Without a session (the
    /// daemon token listing a workspace's tools), they are listed.
    pub fn offered(&self, session: Option<&str>) -> bool {
        let Some(session) = session else {
            return true;
        };
        self.sessions
            .info(&SessionId(session.to_owned()))
            .is_ok_and(|info| Scope::offered_to(&info))
    }

    /// The scope of `session` calling from `workspace`, or why it has none
    /// (as the tool's error).
    pub async fn scope(&self, workspace: &str, session: &str) -> Result<Scope, String> {
        let info = self
            .sessions
            .info(&SessionId(session.to_owned()))
            .map_err(|_| format!("no agent session `{session}`"))?;
        let ws = self
            .workspaces
            .get(WorkspaceParams {
                id: coqo_protocol::methods::workspace::WorkspaceId(workspace.to_owned()),
            })
            .await
            .map_err(|e| e.message)?;
        Scope::of(&ws, &info)
            .ok_or_else(|| "this session can't use the orchestrator's tools".to_owned())
    }
}

/// An orchestrator tool: [`DaemonTool`] with the caller's [`Scope`], never
/// offered to children. Add it with [`add`].
pub trait OrchestratorTool: Send + Sync + std::fmt::Debug + 'static {
    /// Its name, description and argument schema (`provider` is
    /// [`PROVIDER`]).
    fn info(&self) -> ToolInfo;

    /// Run it for the caller `scope`, with arguments already checked
    /// against the schema.
    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a>;
}

/// An [`OrchestratorTool`] as the daemon offers it.
#[derive(Debug)]
struct Scoped<T> {
    cx: Arc<Orchestrator>,
    tool: T,
}

impl<T: OrchestratorTool> DaemonTool for Scoped<T> {
    fn info(&self) -> ToolInfo {
        self.tool.info()
    }

    fn offered(&self, _workspace: &str, session: Option<&str>) -> bool {
        self.cx.offered(session)
    }

    fn call(&self, workspace: String, session: String, args: Map<String, Value>) -> ToolFuture<'_> {
        Box::pin(async move {
            let scope = self.cx.scope(&workspace, &session).await?;
            self.tool.run(&self.cx, scope, args).await
        })
    }
}

/// Offer `tool` through `mcp`.
pub fn add(mcp: &McpToolService, cx: &Arc<Orchestrator>, tool: impl OrchestratorTool) {
    mcp.add_builtin(Arc::new(Scoped {
        cx: Arc::clone(cx),
        tool,
    }));
}

/// Offer every orchestrator tool through `mcp`. Each task adds its own
/// tools' line here.
pub fn register(mcp: &McpToolService, cx: &Arc<Orchestrator>) {
    read::register(mcp, cx);
    worktrees::register(mcp, cx);
    agents::register(mcp, cx);
    wait::register(mcp, cx);
}
