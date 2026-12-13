// SPDX-License-Identifier: Apache-2.0

//! `git/worktrees`, `git/addWorktree` and `git/removeWorktree` (#92, ADR
//! 0028): a root's repository's worktrees, through `coqo-git` (which
//! runs the user's `git worktree`).
//!
//! Each worktree is its own workspace: adding one opens a workspace on its
//! folder (`workspace/open`, so it joins its project on the rail), and
//! removing one forgets the workspaces on it. Removal is never forced and
//! never takes the main worktree.

use std::path::{Path, PathBuf};

use coqo_git::{Removal, Worktree};
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::git::{self as gm, GitChangeKind};
use coqo_protocol::methods::workspace::{OpenParams, WorkspaceParams};

use super::GitService;

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Whether process `pid` is alive on this machine (best effort: `kill -0`
/// answers no for another user's process, and a pid can be reused).
fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn worktree(w: Worktree, changes: Option<usize>) -> gm::Worktree {
    let lock_pid_alive = w.lock_pid().is_some_and(pid_alive);
    gm::Worktree {
        path: w.path.to_string_lossy().into_owned(),
        branch: w.branch,
        head: w.head,
        main: w.main,
        locked: w.locked,
        lock_pid_alive,
        lock_reason: w.lock_reason,
        prunable: w.prunable,
        changes: changes.map(count),
    }
}

impl GitService {
    /// `git/worktrees`.
    pub async fn worktrees(
        &self,
        p: gm::WorktreesParams,
    ) -> Result<gm::WorktreesResult, ErrorObject> {
        let counted = p.changes;
        self.with_repo(&p.workspace, p.root, move |repo| {
            let list = repo.worktrees()?;
            // A prunable worktree's folder is gone: nothing to count.
            let counts = if counted {
                let present: Vec<&Path> = list
                    .iter()
                    .filter(|w| !w.prunable)
                    .map(|w| w.path.as_path())
                    .collect();
                let mut counts = repo.worktrees_changes(&present).into_iter();
                list.iter()
                    .map(|w| {
                        if w.prunable {
                            None
                        } else {
                            counts.next().flatten()
                        }
                    })
                    .collect()
            } else {
                vec![None; list.len()]
            };
            let worktrees = list
                .into_iter()
                .zip(counts)
                .map(|(w, changes)| worktree(w, changes))
                .collect();
            Ok(gm::WorktreesResult {
                worktrees,
                worktrees_dir: repo.worktrees_dir()?.to_string_lossy().into_owned(),
            })
        })
        .await
    }

    /// `git/addWorktree`.
    pub async fn add_worktree(
        &self,
        p: gm::AddWorktreeParams,
    ) -> Result<gm::AddWorktreeResult, ErrorObject> {
        self.add_worktree_with(p, true).await
    }

    /// [`Self::add_worktree`] that opens the new workspace in the
    /// background (it doesn't become the most recently opened one).
    pub async fn add_worktree_background(
        &self,
        p: gm::AddWorktreeParams,
    ) -> Result<gm::AddWorktreeResult, ErrorObject> {
        self.add_worktree_with(p, false).await
    }

    async fn add_worktree_with(
        &self,
        p: gm::AddWorktreeParams,
        bump: bool,
    ) -> Result<gm::AddWorktreeResult, ErrorObject> {
        let (branch, mut base, path) = (p.branch, p.base, p.path.map(PathBuf::from));
        if p.update_base
            && let Some(from) = base.clone()
        {
            // Bring the base up to date first (#1305): a new branch starts
            // from its upstream's latest commit. A failed fetch or a
            // diverged base stops here, before anything is made.
            let name = branch.clone();
            let updated = self
                .network(&p.workspace, p.root, move |repo| {
                    if repo.commit_of(&format!("refs/heads/{name}")).is_some() {
                        // An existing branch is checked out as it is.
                        return Ok(None);
                    }
                    repo.update_base(&from)
                })
                .await;
            self.changed(&p.workspace, p.root, &[GitChangeKind::Refs]);
            if let Some(start) = updated? {
                base = Some(start);
            }
        }
        let wt = self
            .with_repo(&p.workspace, p.root, move |repo| {
                repo.add_worktree(&branch, base.as_deref(), path.as_deref())
            })
            .await?;
        self.changed(
            &p.workspace,
            p.root,
            &[GitChangeKind::Refs, GitChangeKind::Worktrees],
        );
        let open = OpenParams {
            path: Some(wt.path.to_string_lossy().into_owned()),
            ..OpenParams::default()
        };
        let workspace = if bump {
            self.workspaces.open_workspace(open).await?
        } else {
            self.workspaces.open_workspace_background(open).await?
        };
        Ok(gm::AddWorktreeResult {
            worktree: worktree(wt, Some(0)),
            workspace,
        })
    }

    /// `git/removeWorktree`.
    pub async fn remove_worktree(
        &self,
        p: gm::RemoveWorktreeParams,
    ) -> Result<gm::RemoveWorktreeResult, ErrorObject> {
        let (path, confirm) = (PathBuf::from(&p.path), p.confirm);
        let unlock = p.unlock;
        let target = path.clone();
        let removal = self
            .with_repo(&p.workspace, p.root, move |repo| {
                repo.remove_worktree_with(&target, confirm, unlock)
            })
            .await?;
        if let Removal::HasWork(work) = removal {
            return Ok(gm::RemoveWorktreeResult {
                removed: false,
                changes: count(work.changes),
                unpushed: count(work.unpushed),
                forgotten: Vec::new(),
            });
        }
        // The folder is gone: so are the workspaces on it.
        let forgotten = self.workspaces.workspaces_in(&path).await?;
        for id in &forgotten {
            self.workspaces
                .remove(WorkspaceParams { id: id.clone() })
                .await?;
        }
        if !forgotten.contains(&p.workspace) {
            self.changed(
                &p.workspace,
                p.root,
                &[GitChangeKind::Refs, GitChangeKind::Worktrees],
            );
        }
        Ok(gm::RemoveWorktreeResult {
            removed: true,
            changes: 0,
            unpushed: 0,
            forgotten,
        })
    }
}
