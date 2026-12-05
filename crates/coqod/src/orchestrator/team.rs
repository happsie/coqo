// SPDX-License-Identifier: Apache-2.0

//! The projects, worktrees and agent sessions a [`Scope`] reaches, gathered
//! for one tool call.
//!
//! A repository's worktrees come from `git worktree list` (`git/worktrees`),
//! so worktrees no workspace is open on are there too. Each workspace of
//! the project joins the worktree that holds its first root (the innermost
//! one, since worktrees may nest); a workspace no worktree holds is listed
//! as its own entry. A folder project is one entry, its folder. Sessions
//! are the open ones, each with its workspace's entry.

use std::collections::BTreeMap;
use std::path::Path;

use coqo_agents::model::{ListSessionsParams, SessionId, SessionInfo};
use coqo_protocol::methods::git::{self as gm, WorktreesParams};
use coqo_protocol::methods::workspace::WorkspaceInfo;
use futures_util::future::join_all;

use super::{Orchestrator, ProjectKey, Scope};

/// What to gather.
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    /// Only this project (it must be in scope).
    pub project: Option<ProjectKey>,
    /// Count each worktree's changed files, which reads every worktree's
    /// status.
    pub changes: bool,
}

/// The projects in a scope, by name.
#[derive(Clone, Debug, Default)]
pub struct Team {
    /// Projects, by name (then id).
    pub projects: Vec<Project>,
}

/// A project in scope.
#[derive(Clone, Debug)]
pub struct Project {
    /// Its identity.
    pub key: ProjectKey,
    /// Display name: the repository's or the folder workspace's.
    pub name: String,
    /// The main worktree's folder (the folder, for a folder project).
    pub path: Option<String>,
    /// Its worktrees, the main one first, then by path.
    pub worktrees: Vec<Worktree>,
}

/// A worktree of a project, or a folder project's folder.
#[derive(Clone, Debug)]
pub struct Worktree {
    /// Its top folder.
    pub path: String,
    /// The branch checked out; none when detached, or for a folder.
    pub branch: Option<String>,
    /// The main worktree.
    pub main: bool,
    /// Changed files, when counted and readable.
    pub changes: Option<u32>,
    /// The workspaces open on it (usually one; none for a worktree Coqo
    /// has no workspace on).
    pub workspaces: Vec<WorkspaceInfo>,
    /// Open sessions in those workspaces, most recently updated first.
    pub sessions: Vec<SessionInfo>,
}

impl Team {
    /// Gather what `scope` reaches.
    pub async fn gather(cx: &Orchestrator, scope: &Scope, wanted: &Wanted) -> Result<Self, String> {
        let workspaces = cx.workspaces.list().await.map_err(|e| e.message)?;
        let mut by_project: BTreeMap<ProjectKey, Vec<WorkspaceInfo>> = BTreeMap::new();
        for ws in workspaces.workspaces {
            let Some(key) = ProjectKey::of(&ws) else {
                continue;
            };
            if !scope.allows_project(&key) || wanted.project.as_ref().is_some_and(|p| *p != key) {
                continue;
            }
            by_project.entry(key).or_default().push(ws);
        }
        let sessions = cx
            .sessions
            .list(&ListSessionsParams {
                workspace: None,
                include_closed: false,
            })
            .map_err(|e| e.to_string())?
            .sessions;
        let projects = join_all(
            by_project
                .into_iter()
                .map(|(key, workspaces)| project(cx, key, workspaces, &sessions, wanted.changes)),
        )
        .await;
        let mut projects = projects;
        projects.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.key.cmp(&b.key)));
        Ok(Self { projects })
    }

    /// Every worktree, with its project.
    pub fn worktrees(&self) -> impl Iterator<Item = (&Project, &Worktree)> {
        self.projects
            .iter()
            .flat_map(|p| p.worktrees.iter().map(move |w| (p, w)))
    }

    /// Every session, with its project and worktree.
    pub fn sessions(&self) -> impl Iterator<Item = (&Project, &Worktree, &SessionInfo)> {
        self.worktrees()
            .flat_map(|(p, w)| w.sessions.iter().map(move |s| (p, w, s)))
    }

    /// Session `id`, with its project and worktree, if it is in the team.
    pub fn session(&self, id: &SessionId) -> Option<(&Project, &Worktree, &SessionInfo)> {
        self.sessions().find(|(_, _, s)| s.id == *id)
    }
}

fn first_root(ws: &WorkspaceInfo) -> &str {
    ws.roots.first().map_or("", |r| r.path.as_str())
}

/// One project's worktrees and sessions.
async fn project(
    cx: &Orchestrator,
    key: ProjectKey,
    mut workspaces: Vec<WorkspaceInfo>,
    sessions: &[SessionInfo],
    changes: bool,
) -> Project {
    // Ask git through an open workspace, if there is one.
    workspaces.sort_by_key(|w| (!w.open, w.created_at));
    let (name, path) = match (&key, workspaces.first().and_then(|w| w.project.as_ref())) {
        (ProjectKey::Repo(_), Some(p)) => (p.name.clone(), p.main_worktree.clone()),
        _ => {
            let ws = workspaces.first();
            (
                ws.map(|w| w.name.clone()).unwrap_or_default(),
                ws.map(|w| first_root(w).to_owned()),
            )
        }
    };
    let mut worktrees: Vec<Worktree> = match key {
        ProjectKey::Repo(_) => listed(cx, &workspaces, changes).await,
        ProjectKey::Folder(_) => Vec::new(),
    };
    for ws in workspaces {
        let root = Path::new(first_root(&ws));
        let holder = worktrees
            .iter_mut()
            .filter(|w| root.starts_with(&w.path))
            .max_by_key(|w| w.path.len());
        let worktree = match holder {
            Some(w) => w,
            None => {
                worktrees.push(Worktree {
                    path: first_root(&ws).to_owned(),
                    branch: None,
                    main: matches!(key, ProjectKey::Folder(_)),
                    changes: None,
                    workspaces: Vec::new(),
                    sessions: Vec::new(),
                });
                worktrees.last_mut().expect("just pushed")
            }
        };
        worktree.sessions.extend(
            sessions
                .iter()
                .filter(|s| s.workspace.as_deref() == Some(&ws.id.0))
                .cloned(),
        );
        worktree.workspaces.push(ws);
    }
    for w in &mut worktrees {
        w.sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    }
    // git lists linked worktrees in no set order.
    worktrees.sort_by(|a, b| b.main.cmp(&a.main).then_with(|| a.path.cmp(&b.path)));
    Project {
        key,
        name,
        path,
        worktrees,
    }
}

/// A repository's worktrees as git lists them, through the first of
/// `workspaces` git can read; none when it can read none.
async fn listed(cx: &Orchestrator, workspaces: &[WorkspaceInfo], changes: bool) -> Vec<Worktree> {
    for ws in workspaces {
        let Some(root) = ws.roots.first() else {
            continue;
        };
        let result = cx
            .git
            .worktrees(WorktreesParams {
                workspace: ws.id.clone(),
                root: root.id,
                changes,
            })
            .await;
        match result {
            Ok(list) => return list.worktrees.into_iter().map(worktree).collect(),
            Err(e) => {
                tracing::debug!(workspace = %ws.id.0, error = %e.message, "cannot list worktrees");
            }
        }
    }
    Vec::new()
}

fn worktree(w: gm::Worktree) -> Worktree {
    Worktree {
        path: w.path,
        branch: w.branch,
        main: w.main,
        changes: w.changes,
        workspaces: Vec::new(),
        sessions: Vec::new(),
    }
}
