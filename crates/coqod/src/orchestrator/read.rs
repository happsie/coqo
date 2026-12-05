// SPDX-License-Identifier: Apache-2.0

//! The orchestrator's read-only tools (#989): `list_projects`,
//! `list_agents` and `agent_status`. Coqo's permission rules allow them
//! without asking (`coqo_agents` `rules::ALWAYS_ALLOWED`), so reading the
//! team never shows the user a card.
//!
//! Each answers with text for the model and a JSON twin. A session the
//! caller can't reach is answered like one that doesn't exist.

use coqo_agents::model::{
    AcceptanceCriterion, AgentState, AgentStatus, CriterionStatus, ProviderInfo, SessionId,
    SessionInfo,
};
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::skeletons::{SkeletonListParams, SkeletonSummary};
use coqo_protocol::methods::workspace::WorkspaceId;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::team::{Project, Team, Wanted, Worktree};
use super::{Orchestrator, OrchestratorTool, PROVIDER, ProjectKey, Scope, add};
use crate::mcp_tools::{McpToolService, ToolFuture};

/// Offer the three tools.
pub fn register(mcp: &McpToolService, cx: &std::sync::Arc<Orchestrator>) {
    add(mcp, cx, ListProjects);
    add(mcp, cx, ListAgents);
    add(mcp, cx, AgentStatusTool);
}

fn schema(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(o) => o,
        _ => Map::new(),
    }
}

fn info(name: &str, description: &str, input_schema: Value) -> ToolInfo {
    ToolInfo {
        name: name.to_owned(),
        title: None,
        description: description.to_owned(),
        input_schema: schema(input_schema),
        read_only: true,
        provider: PROVIDER.to_owned(),
    }
}

fn to_json(value: &impl Serialize) -> Option<Value> {
    serde_json::to_value(value).ok()
}

/// A state's wire name (`needs_input`).
pub(super) fn state_name(state: AgentState) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

pub(super) fn title_of(s: &SessionInfo) -> &str {
    s.title.as_deref().unwrap_or("(untitled)")
}

// ---- list_projects ---------------------------------------------------------

#[derive(Debug)]
struct ListProjects;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProjectOut {
    id: String,
    name: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    worktrees: Vec<WorktreeOut>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeOut {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    main: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    changes: Option<u32>,
    /// The workspace Coqo has open on it, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace: Option<String>,
    sessions: Vec<SessionBrief>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionBrief {
    session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    state: AgentState,
}

fn kind(key: &ProjectKey) -> &'static str {
    match key {
        ProjectKey::Repo(_) => "repository",
        ProjectKey::Folder(_) => "folder",
    }
}

fn worktree_line(p: &Project, w: &Worktree) -> String {
    let label = match (&w.branch, &p.key) {
        (Some(branch), _) => branch.clone(),
        (None, ProjectKey::Folder(_)) => "folder, no git".to_owned(),
        (None, ProjectKey::Repo(_)) => "(no branch)".to_owned(),
    };
    let mut parts = vec![label];
    if w.main && matches!(p.key, ProjectKey::Repo(_)) {
        parts.push("main worktree".to_owned());
    }
    parts.push(w.path.clone());
    match w.changes {
        Some(0) => parts.push("clean".to_owned()),
        Some(n) => parts.push(format!("{n} changed")),
        None => {}
    }
    if w.workspaces.is_empty() {
        parts.push("not open in Coqo".to_owned());
    }
    format!("- {}", parts.join(" · "))
}

/// An agent `start_agent` can be given as its `provider`.
#[derive(Serialize)]
struct ProviderOut {
    id: String,
    name: String,
    available: bool,
}

fn list_projects(team: &Team, providers: &[ProviderInfo]) -> (String, Option<Value>) {
    let mut text = match team.projects.len() {
        0 => "No projects in reach.".to_owned(),
        1 => "1 project.".to_owned(),
        n => format!("{n} projects."),
    };
    let mut out = Vec::new();
    for p in &team.projects {
        text.push_str(&format!("\n\n{} ({}", p.name, kind(&p.key)));
        if let Some(path) = &p.path {
            text.push_str(&format!(", {path}"));
        }
        text.push_str(&format!(", id `{}`)", p.key.id()));
        let mut worktrees = Vec::new();
        for w in &p.worktrees {
            text.push('\n');
            text.push_str(&worktree_line(p, w));
            for s in &w.sessions {
                text.push_str(&format!(
                    "\n  - {} \"{}\" (session `{}`)",
                    state_name(s.state),
                    title_of(s),
                    s.id.0
                ));
            }
            worktrees.push(WorktreeOut {
                path: w.path.clone(),
                branch: w.branch.clone(),
                main: w.main,
                changes: w.changes,
                workspace: w.workspaces.first().map(|ws| ws.id.0.clone()),
                sessions: w
                    .sessions
                    .iter()
                    .map(|s| SessionBrief {
                        session: s.id.0.clone(),
                        title: s.title.clone(),
                        state: s.state,
                    })
                    .collect(),
            });
        }
        out.push(ProjectOut {
            id: p.key.id().to_owned(),
            name: p.name.clone(),
            kind: kind(&p.key),
            path: p.path.clone(),
            worktrees,
        });
    }
    let providers: Vec<ProviderOut> = providers
        .iter()
        .map(|p| ProviderOut {
            id: p.id.clone(),
            name: p.name.clone(),
            available: p.available,
        })
        .collect();
    text.push_str("\n\nAgents `start_agent` can start (`provider`):");
    for p in &providers {
        let note = if p.available { "" } else { " (not set up)" };
        text.push_str(&format!("\n- `{}` {}{note}", p.id, p.name));
    }
    (
        text,
        to_json(&json!({ "projects": to_json(&out), "providers": to_json(&providers) })),
    )
}

impl OrchestratorTool for ListProjects {
    fn info(&self) -> ToolInfo {
        info(
            "list_projects",
            "The projects you can reach in Coqo, each with its git worktrees: branch, path, \
             changed-file count, and the agent sessions working in it with their state. From a \
             Home chat that is every project the user added to Coqo; from any other chat, its \
             own project. Use it to find where work can go or who is already on it, before you \
             create a worktree or start an agent.",
            json!({ "type": "object", "additionalProperties": false, "properties": {} }),
        )
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        _args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let wanted = Wanted {
                project: None,
                changes: true,
            };
            let team = Team::gather(cx, &scope, &wanted).await?;
            Ok(list_projects(&team, &cx.sessions.providers()))
        })
    }
}

// ---- list_agents -----------------------------------------------------------

#[derive(Debug)]
struct ListAgents;

/// One agent, as `list_agents` and `agent_status` show it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentOut {
    session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    state: AgentState,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_reason: Option<String>,
    project: String,
    project_id: String,
    worktree: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    /// The session that started it, if one did.
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
}

fn agent_out(p: &Project, w: &Worktree, s: &SessionInfo) -> AgentOut {
    AgentOut {
        session: s.id.0.clone(),
        title: s.title.clone(),
        state: s.state,
        state_reason: s.state_reason.clone(),
        project: p.name.clone(),
        project_id: p.key.id().to_owned(),
        worktree: w.path.clone(),
        branch: w.branch.clone(),
        parent: s.parent.as_ref().map(|p| p.0.clone()),
    }
}

fn agent_line(a: &AgentOut) -> String {
    let mut line = format!("- `{}` {}", a.session, state_name(a.state));
    if let Some(reason) = &a.state_reason {
        line.push_str(&format!(" ({reason})"));
    }
    line.push_str(&format!(
        " · \"{}\" · {}",
        a.title.as_deref().unwrap_or("(untitled)"),
        a.project
    ));
    if let Some(branch) = &a.branch {
        line.push_str(&format!(" · {branch}"));
    }
    if let Some(parent) = &a.parent {
        line.push_str(&format!(" · started by `{parent}`"));
    }
    line
}

impl OrchestratorTool for ListAgents {
    fn info(&self) -> ToolInfo {
        info(
            "list_agents",
            "The agent sessions open in the projects you can reach, with state (and why, when \
             one waits or failed), title, project, branch and the session that started each. \
             `mine: true` lists only the agents this chat started. Use `agent_status` for one \
             agent's details. An agent that waits is waiting for the user: its questions and \
             reviews are the user's to answer, never yours.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "mine": {
                        "type": "boolean",
                        "description": "Only the agents this chat started (default false)."
                    }
                }
            }),
        )
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let mine = args.get("mine").and_then(Value::as_bool).unwrap_or(false);
            let team = Team::gather(cx, &scope, &Wanted::default()).await?;
            let agents: Vec<AgentOut> = team
                .sessions()
                .filter(|(_, _, s)| s.id != scope.session)
                .filter(|(_, _, s)| !mine || s.parent.as_ref() == Some(&scope.session))
                .map(|(p, w, s)| agent_out(p, w, s))
                .collect();
            let mut text = match (agents.len(), mine) {
                (0, true) => "You started no agents that are open.".to_owned(),
                (0, false) => "No other agents are open in reach.".to_owned(),
                (1, _) => "1 agent.".to_owned(),
                (n, _) => format!("{n} agents."),
            };
            for a in &agents {
                text.push('\n');
                text.push_str(&agent_line(a));
            }
            Ok((text, to_json(&json!({ "agents": to_json(&agents) }))))
        })
    }
}

// ---- agent_status ----------------------------------------------------------

#[derive(Debug)]
struct AgentStatusTool;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusOut {
    #[serde(flatten)]
    agent: AgentOut,
    /// What the agent last said it is doing (`set_status`).
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<AgentStatus>,
    criteria: Vec<AcceptanceCriterion>,
    /// Changed files in its worktree, when they could be counted.
    #[serde(skip_serializing_if = "Option::is_none")]
    changed_files: Option<u32>,
    /// Its latest skeleton.
    #[serde(skip_serializing_if = "Option::is_none")]
    skeleton: Option<SkeletonOut>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SkeletonOut {
    title: String,
    revision: u32,
    state: String,
    decisions: u32,
    answered: u32,
}

fn criterion_name(status: CriterionStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn status_text(s: &StatusOut) -> String {
    let a = &s.agent;
    let mut text = format!(
        "\"{}\" (session `{}`) is {}",
        a.title.as_deref().unwrap_or("(untitled)"),
        a.session,
        state_name(a.state)
    );
    if let Some(reason) = &a.state_reason {
        text.push_str(&format!(": {reason}"));
    }
    text.push_str(&format!(".\n{} · ", a.project));
    text.push_str(a.branch.as_deref().unwrap_or("(no branch)"));
    text.push_str(&format!(" · {}", a.worktree));
    if let Some(parent) = &a.parent {
        text.push_str(&format!(" · started by `{parent}`"));
    }
    if let Some(status) = &s.status {
        text.push_str(&format!("\nStatus: {}", status.text));
        if let Some(p) = status.progress {
            text.push_str(&format!(" ({} of {})", p.current, p.total));
        }
    }
    if !s.criteria.is_empty() {
        let met = s
            .criteria
            .iter()
            .filter(|c| c.status == CriterionStatus::Met)
            .count();
        text.push_str(&format!("\nCriteria: {met} of {} met", s.criteria.len()));
        for c in &s.criteria {
            text.push_str(&format!(
                "\n- {} [{}] {}",
                c.id,
                criterion_name(c.status),
                c.text
            ));
            let evidence: Vec<&str> = c.evidence.iter().map(|e| e.text.as_str()).collect();
            if !evidence.is_empty() {
                text.push_str(&format!(" (evidence: {})", evidence.join("; ")));
            }
        }
    }
    if let Some(n) = s.changed_files {
        text.push_str(&format!("\nChanged files: {n}"));
    }
    if let Some(k) = &s.skeleton {
        text.push_str(&format!(
            "\nSkeleton: \"{}\" revision {}, {}",
            k.title, k.revision, k.state
        ));
        if k.decisions > 0 {
            text.push_str(&format!(
                ", {} of {} decisions answered",
                k.answered, k.decisions
            ));
        }
    }
    text
}

/// The latest skeleton `session` proposed in its workspace.
fn skeleton(cx: &Orchestrator, s: &SessionInfo) -> Option<SkeletonOut> {
    let workspace = WorkspaceId(s.workspace.clone()?);
    let list = cx
        .skeletons
        .list(SkeletonListParams {
            workspace,
            session: Some(s.id.clone()),
            all_revisions: false,
        })
        .ok()?;
    let latest: &SkeletonSummary = list.skeletons.first()?;
    Some(SkeletonOut {
        title: latest.title.clone(),
        revision: latest.revision,
        state: latest.state.as_str().to_owned(),
        decisions: latest.decisions,
        answered: latest.answered,
    })
}

/// Refused like an unknown session, so the caller learns nothing of
/// sessions out of its reach.
pub(super) fn not_found(session: &str) -> String {
    format!("no open agent session `{session}` in your reach; `list_agents` lists them")
}

impl OrchestratorTool for AgentStatusTool {
    fn info(&self) -> ToolInfo {
        info(
            "agent_status",
            "One agent session in your reach in detail: state and why, project, branch, the \
             status line it last set, its acceptance criteria with evidence, the changed-file \
             count of its worktree and where its skeleton stands. Use it to check on an agent \
             before telling the user, or before pushing or merging its work: only a settled \
             agent's (done or idle, nothing waiting for the user, a clean worktree). Don't \
             poll it; Coqo wakes this chat with a note when an agent is done or waits.",
            json!({
                "type": "object",
                "required": ["session"],
                "additionalProperties": false,
                "properties": {
                    "session": {
                        "type": "string",
                        "minLength": 1,
                        "description": "The session id, as `list_agents` gives it."
                    }
                }
            }),
        )
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let id = args
                .get("session")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            // Only the session's own project, counted.
            let info = cx
                .sessions
                .info(&SessionId(id.clone()))
                .map_err(|_| not_found(&id))?;
            let workspace = match &info.workspace {
                Some(ws) => cx
                    .workspaces
                    .get(coqo_protocol::methods::workspace::WorkspaceParams {
                        id: WorkspaceId(ws.clone()),
                    })
                    .await
                    .ok(),
                None => None,
            };
            if !scope.allows_session(&info, workspace.as_ref()) {
                return Err(not_found(&id));
            }
            let project = workspace.as_ref().and_then(ProjectKey::of);
            let wanted = Wanted {
                project,
                changes: true,
            };
            let team = Team::gather(cx, &scope, &wanted).await?;
            let (p, w, s) = team.session(&info.id).ok_or_else(|| not_found(&id))?;
            let out = StatusOut {
                agent: agent_out(p, w, s),
                status: s.status.clone(),
                criteria: s.criteria.clone(),
                changed_files: w.changes,
                skeleton: skeleton(cx, s),
            };
            Ok((status_text(&out), to_json(&out)))
        })
    }
}
