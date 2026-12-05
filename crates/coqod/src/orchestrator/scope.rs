// SPDX-License-Identifier: Apache-2.0

//! What an orchestrator tool's caller may reach (ADR 0057, "Orchestrator
//! tools are daemon tools, scoped by the caller's workspace"). One place
//! decides it, for every orchestrator tool:
//!
//! - **a Home session** reaches every project and worktree Coqo knows;
//! - **any other session** reaches its own project only: every worktree of
//!   its repository, or just its own workspace when that is a folder in no
//!   repository;
//! - **a child** (a session with a `parent`) gets no orchestrator tools at
//!   all, which keeps the team one level deep.

use coqo_protocol::methods::agents::{SessionId, SessionInfo};
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceInfo};

/// A project as the orchestrator counts them: a repository (all of its
/// worktrees), or a folder workspace in no repository. Home is none.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProjectKey {
    /// A repository, by its git common directory
    /// ([`ProjectInfo::id`](coqo_protocol::methods::workspace::ProjectInfo::id)).
    Repo(String),
    /// A folder workspace in no repository.
    Folder(WorkspaceId),
}

impl ProjectKey {
    /// The project `ws` belongs to; `None` for Home, which is never one.
    pub fn of(ws: &WorkspaceInfo) -> Option<Self> {
        if ws.home {
            return None;
        }
        Some(match &ws.project {
            Some(p) => Self::Repo(p.id.clone()),
            None => Self::Folder(ws.id.clone()),
        })
    }

    /// The id agents see and pass back: the repository's git common
    /// directory, or the folder workspace's id.
    pub fn id(&self) -> &str {
        match self {
            Self::Repo(id) => id,
            Self::Folder(ws) => &ws.0,
        }
    }
}

/// How far a caller reaches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Every project and worktree (a Home session).
    Everything,
    /// One project (any other session).
    Project(ProjectKey),
}

/// The caller of an orchestrator tool and what it may reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    /// The caller's workspace.
    pub workspace: WorkspaceId,
    /// The calling session.
    pub session: SessionId,
    /// What it reaches.
    pub reach: Reach,
}

impl Scope {
    /// Whether `session` gets the orchestrator tools at all: not a child.
    pub fn offered_to(session: &SessionInfo) -> bool {
        session.parent.is_none()
    }

    /// The scope of `session` calling from `workspace` (its own, as the
    /// session token proves); `None` for a child, or a session that isn't
    /// in `workspace`.
    pub fn of(workspace: &WorkspaceInfo, session: &SessionInfo) -> Option<Self> {
        if !Self::offered_to(session) || session.workspace.as_deref() != Some(&workspace.id.0) {
            return None;
        }
        let reach = match ProjectKey::of(workspace) {
            None => Reach::Everything,
            Some(project) => Reach::Project(project),
        };
        Some(Self {
            workspace: workspace.id.clone(),
            session: session.id.clone(),
            reach,
        })
    }

    /// Whether the caller reaches the whole of `project`.
    pub fn allows_project(&self, project: &ProjectKey) -> bool {
        match &self.reach {
            Reach::Everything => true,
            Reach::Project(own) => own == project,
        }
    }

    /// Whether the caller reaches `ws`: a worktree (or folder) of a project
    /// it reaches. Home is in no project, so no caller reaches it.
    pub fn allows_workspace(&self, ws: &WorkspaceInfo) -> bool {
        ProjectKey::of(ws).is_some_and(|p| self.allows_project(&p))
    }

    /// Whether the caller reaches `session`, which is in `workspace`
    /// (`None`: in no workspace, or one the daemon no longer knows, which
    /// nobody reaches).
    pub fn allows_session(&self, session: &SessionInfo, workspace: Option<&WorkspaceInfo>) -> bool {
        workspace.is_some_and(|ws| {
            session.workspace.as_deref() == Some(&ws.id.0) && self.allows_workspace(ws)
        })
    }
}
