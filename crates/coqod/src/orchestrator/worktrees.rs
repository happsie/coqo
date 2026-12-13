// SPDX-License-Identifier: Apache-2.0

//! The orchestrator's worktree tools (#990): `create_worktree` and
//! `remove_worktree`, in any project the caller reaches.
//!
//! They keep the harness's normal permission request (they are not in
//! `rules::ALWAYS_ALLOWED`). Both follow ADR 0028: the folder and branch
//! rules of `git/addWorktree`, and removal that never forces: the main
//! worktree and a locked one are refused, and so is one with uncommitted
//! changes or unpushed commits (the reason is returned; only the user can
//! remove it anyway, in the UI). A new worktree opens in the background,
//! so it neither steals a window nor moves the project's rail button.

use std::path::Path;
use std::sync::Arc;

use coqo_agents::model::AgentState;
use coqo_protocol::methods::git::{AddWorktreeParams, RemoveWorktreeParams};
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::workspace::WorkspaceInfo;
use serde_json::{Map, Value, json};

use super::team::{Project, Team, Wanted, Worktree};
use super::{Orchestrator, OrchestratorTool, PROVIDER, ProjectKey, Reach, Scope, add};
use crate::mcp_tools::{McpToolService, ToolFuture};

/// Offer `create_worktree` and `remove_worktree`.
pub fn register(mcp: &McpToolService, cx: &Arc<Orchestrator>) {
    add(mcp, cx, CreateWorktree);
    add(mcp, cx, RemoveWorktree);
}

fn schema(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(o) => o,
        _ => Map::new(),
    }
}

fn str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The project `args` name (`project`: an id or a name from
/// `list_projects`), among those `scope` reaches, as its index in the
/// returned team. Without one, the caller's own; a Home chat has none, so
/// it must say.
async fn project_of(
    cx: &Orchestrator,
    scope: &Scope,
    args: &Map<String, Value>,
) -> Result<(Team, usize), String> {
    let named = str_arg(args, "project");
    let wanted = match (&scope.reach, named) {
        (Reach::Project(own), None) => Wanted {
            project: Some(own.clone()),
            changes: false,
        },
        (Reach::Everything, None) => {
            return Err(
                "name the project: `project` is a project id or name from `list_projects` \
                 (a Home chat has no project of its own)"
                    .to_owned(),
            );
        }
        _ => Wanted::default(),
    };
    let team = Team::gather(cx, scope, &wanted).await?;
    let index = match named {
        None => (!team.projects.is_empty()).then_some(0),
        Some(name) => {
            let by_id = team.projects.iter().position(|p| p.key.id() == name);
            let by_name: Vec<usize> = team
                .projects
                .iter()
                .enumerate()
                .filter(|(_, p)| p.name == name)
                .map(|(i, _)| i)
                .collect();
            match (by_id, by_name.as_slice()) {
                (Some(i), _) => Some(i),
                (None, [i]) => Some(*i),
                (None, []) => None,
                (None, _) => {
                    return Err(format!(
                        "several projects are named `{name}`: pass the project's id from \
                         `list_projects`"
                    ));
                }
            }
        }
    };
    match index {
        Some(i) => Ok((team, i)),
        None => Err(match named {
            Some(p) => format!("no project `{p}` in reach (see `list_projects`)"),
            None => "no project in reach".to_owned(),
        }),
    }
}

/// A workspace of `project` to run git through: an open one on its main
/// worktree first, then any open one, then any.
fn git_workspace(project: &Project) -> Option<&WorkspaceInfo> {
    let all = || project.worktrees.iter().flat_map(|w| w.workspaces.iter());
    project
        .worktrees
        .iter()
        .filter(|w| w.main)
        .flat_map(|w| w.workspaces.iter())
        .find(|ws| ws.open && !ws.roots.is_empty())
        .or_else(|| all().find(|ws| ws.open && !ws.roots.is_empty()))
        .or_else(|| all().find(|ws| !ws.roots.is_empty()))
}

fn same_path(a: &str, b: &str) -> bool {
    let canon = |p: &str| {
        Path::new(p)
            .canonicalize()
            .unwrap_or_else(|_| Path::new(p).to_path_buf())
    };
    canon(a) == canon(b)
}

fn runs(state: AgentState) -> bool {
    matches!(
        state,
        AgentState::Working | AgentState::NeedsInput | AgentState::NeedsPermission
    )
}

fn not_a_repository(project: &Project) -> String {
    format!(
        "`{}` is a folder, not a git repository: it has no worktrees",
        project.name
    )
}

// ---- create_worktree -------------------------------------------------------

#[derive(Debug)]
struct CreateWorktree;

impl OrchestratorTool for CreateWorktree {
    fn info(&self) -> ToolInfo {
        ToolInfo {
            name: "create_worktree".to_owned(),
            title: None,
            description: "Create a git worktree for `branch` in a project you can reach, in \
                Coqo's worktrees folder. A branch that doesn't exist is created from `base` \
                (default: the project's current HEAD); an existing one is checked out. The \
                worktree opens in Coqo in the background, so it doesn't take over the user's \
                window. `project` is a project id or name from `list_projects`; it is \
                required from a Home chat and defaults to your own project elsewhere. Returns \
                the worktree's path and workspace. One worktree per independent task."
                .to_owned(),
            input_schema: schema(json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["branch"],
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "A project id or name from `list_projects`."
                    },
                    "branch": {
                        "type": "string",
                        "description": "The branch to check out, created if it doesn't exist."
                    },
                    "base": {
                        "type": "string",
                        "description": "What a new branch starts from (default: HEAD)."
                    }
                }
            })),
            read_only: false,
            provider: PROVIDER.to_owned(),
        }
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let branch = str_arg(&args, "branch")
                .ok_or("`branch` is required")?
                .to_owned();
            let base = str_arg(&args, "base").map(str::to_owned);
            let (team, i) = project_of(cx, &scope, &args).await?;
            let project = &team.projects[i];
            if matches!(project.key, ProjectKey::Folder(_)) {
                return Err(not_a_repository(project));
            }
            let ws = git_workspace(project)
                .ok_or_else(|| format!("no workspace of `{}` to run git through", project.name))?;
            let created = cx
                .git
                .add_worktree_background(AddWorktreeParams {
                    workspace: ws.id.clone(),
                    root: ws.roots[0].id,
                    branch: branch.clone(),
                    base,
                    path: None,
                    update_base: false,
                })
                .await
                .map_err(|e| e.message)?;
            let path = created.worktree.path;
            let text = format!(
                "Created a worktree for `{branch}` in {} at {path} (workspace `{}`).",
                project.name, created.workspace.id.0
            );
            Ok((
                text,
                Some(json!({
                    "path": path,
                    "workspace": created.workspace.id.0,
                    "branch": branch,
                    "project": project.name,
                    "projectId": project.key.id(),
                })),
            ))
        })
    }
}

// ---- remove_worktree -------------------------------------------------------

#[derive(Debug)]
struct RemoveWorktree;

/// Nothing was removed, and why: an answer, not an error of the call.
fn kept(reason: String, path: &str) -> (String, Option<Value>) {
    (
        format!("Not removed: {reason}"),
        Some(json!({ "removed": false, "path": path, "reason": reason })),
    )
}

fn find<'a>(
    project: &'a Project,
    branch: Option<&str>,
    path: Option<&str>,
) -> Result<&'a Worktree, String> {
    let found: Vec<&Worktree> = project
        .worktrees
        .iter()
        .filter(|w| match (branch, path) {
            (_, Some(p)) => same_path(&w.path, p),
            (Some(b), None) => w.branch.as_deref() == Some(b),
            (None, None) => false,
        })
        .collect();
    match found.as_slice() {
        [w] => Ok(w),
        [] => Err(format!(
            "no worktree of `{}` for {} (see `list_projects`)",
            project.name,
            path.or(branch).unwrap_or("?")
        )),
        _ => Err("more than one worktree matches: pass `path`".to_owned()),
    }
}

impl OrchestratorTool for RemoveWorktree {
    fn info(&self) -> ToolInfo {
        ToolInfo {
            name: "remove_worktree".to_owned(),
            title: None,
            description: "Remove a git worktree of a project you can reach, by `branch` or \
                `path`. It never forces: the main worktree and a locked one are refused, and \
                so is one a session is working in, or waiting on the user in, or one with \
                uncommitted changes or unpushed commits. Then nothing is removed and the \
                reason is returned; only the user can remove it anyway, in Coqo. Remove a \
                worktree only after its work is merged. The branch stays. `project` is a project id or name from `list_projects`; it is required \
                from a Home chat and defaults to your own project elsewhere."
                .to_owned(),
            input_schema: schema(json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "project": {
                        "type": "string",
                        "description": "A project id or name from `list_projects`."
                    },
                    "branch": {
                        "type": "string",
                        "description": "The branch checked out in the worktree."
                    },
                    "path": {
                        "type": "string",
                        "description": "The worktree's folder (instead of `branch`)."
                    }
                }
            })),
            read_only: false,
            provider: PROVIDER.to_owned(),
        }
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let (branch, path) = (str_arg(&args, "branch"), str_arg(&args, "path"));
            if branch.is_none() && path.is_none() {
                return Err("pass the worktree's `branch` or `path`".to_owned());
            }
            let (team, i) = project_of(cx, &scope, &args).await?;
            let project = &team.projects[i];
            if matches!(project.key, ProjectKey::Folder(_)) {
                return Err(not_a_repository(project));
            }
            let wt = find(project, branch, path)?;
            if wt.main {
                return Ok(kept(
                    format!("{} is the main worktree, which is never removed", wt.path),
                    &wt.path,
                ));
            }
            if let Some(s) = wt.sessions.iter().find(|s| runs(s.state)) {
                return Ok(kept(
                    format!(
                        "an agent session (`{}`) is working in {}, or waits on the user",
                        s.id.0, wt.path
                    ),
                    &wt.path,
                ));
            }
            let ws = git_workspace(project)
                .ok_or_else(|| format!("no workspace of `{}` to run git through", project.name))?;
            let result = cx
                .git
                .remove_worktree(RemoveWorktreeParams {
                    workspace: ws.id.clone(),
                    root: ws.roots[0].id,
                    path: wt.path.clone(),
                    confirm: false,
                    unlock: false,
                })
                .await
                .map_err(|e| e.message)?;
            if !result.removed {
                let mut why = Vec::new();
                if result.changes > 0 {
                    why.push(format!("{} uncommitted changed file(s)", result.changes));
                }
                if result.unpushed > 0 {
                    why.push(format!("{} unpushed commit(s)", result.unpushed));
                }
                let mut refused = kept(
                    format!(
                        "{} has {}; only the user can remove it",
                        wt.path,
                        why.join(" and ")
                    ),
                    &wt.path,
                );
                if let Some(Value::Object(o)) = &mut refused.1 {
                    o.insert("changes".into(), json!(result.changes));
                    o.insert("unpushed".into(), json!(result.unpushed));
                }
                return Ok(refused);
            }
            Ok((
                format!("Removed the worktree {} (its branch stays).", wt.path),
                Some(json!({ "removed": true, "path": wt.path })),
            ))
        })
    }
}
