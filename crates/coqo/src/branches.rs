// SPDX-License-Identifier: Apache-2.0

//! The branch each workspace has checked out, for views that name many
//! workspaces at once (the chat's team card, #1011).
//!
//! The worktree switcher asks `git/worktrees` for its own window's
//! repository when it opens. A view that shows rows of several workspaces
//! can't ask per row per frame, so [`WorkspaceBranches`] asks once per
//! repository the first time a workspace is wanted: the answer lists every
//! worktree, so it fills the entries of every known workspace on one of
//! them. A workspace's entry is dropped when `workspace/events` says it
//! changed, so the next ask reads it again.

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::{
    git::{self as gm, WorktreesParams},
    workspace::{WorkspaceEvent, WorkspaceId},
};
use coqo_ui::gpui::{App, AppContext as _, Context, Entity, Global, Subscription, Task};

use crate::{daemon::Daemon, workspace::KnownWorkspaces};

/// The branch of each workspace's first root, as last read.
pub struct WorkspaceBranches {
    /// `None`: read, and detached or not in a repository.
    known: HashMap<WorkspaceId, Option<String>>,
    asked: HashSet<WorkspaceId>,
    _requests: Vec<Task<()>>,
    _subscription: Option<Subscription>,
}

struct GlobalBranches(Entity<WorkspaceBranches>);

impl Global for GlobalBranches {}

impl WorkspaceBranches {
    /// The app's cache, made on first use.
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<GlobalBranches>() {
            return g.0.clone();
        }
        let branches = cx.new(Self::new);
        cx.set_global(GlobalBranches(branches.clone()));
        branches
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let subscription = KnownWorkspaces::global(cx).map(|known| {
            cx.subscribe(&known, |this, _, event: &WorkspaceEvent, cx| {
                match event {
                    WorkspaceEvent::Opened { workspace }
                    | WorkspaceEvent::Closed { workspace }
                    | WorkspaceEvent::Changed { workspace } => this.forget(&workspace.id),
                    WorkspaceEvent::Removed { id } => this.forget(id),
                    WorkspaceEvent::StateChanged { .. } => return,
                }
                cx.notify();
            })
        });
        Self {
            known: HashMap::new(),
            asked: HashSet::new(),
            _requests: Vec::new(),
            _subscription: subscription,
        }
    }

    fn forget(&mut self, id: &WorkspaceId) {
        self.known.remove(id);
        self.asked.remove(id);
    }

    /// The branch `id` has checked out, once read.
    pub fn get(&self, id: &WorkspaceId) -> Option<&str> {
        self.known.get(id)?.as_deref()
    }

    /// Read the branch of `id`'s repository's worktrees, unless it was
    /// read or is being read.
    pub fn ensure(&mut self, id: &WorkspaceId, cx: &mut Context<Self>) {
        if self.known.contains_key(id) || self.asked.contains(id) {
            return;
        }
        let Some(known) = KnownWorkspaces::global(cx) else {
            return;
        };
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let Some(info) = known.read(cx).get(id).cloned() else {
            return;
        };
        let Some(root) = info.roots.first().map(|r| r.id) else {
            return;
        };
        if info.project.is_none() {
            self.known.insert(id.clone(), None);
            return;
        }
        self.asked.insert(id.clone());
        // Without the change counts: the list alone is `git worktree list`.
        let list = daemon.read(cx).request::<gm::Worktrees>(WorktreesParams {
            workspace: id.clone(),
            root,
            changes: false,
        });
        let id = id.clone();
        self._requests.push(cx.spawn(async move |this, cx| {
            let list = list.await;
            this.update(cx, |this, cx| {
                this.asked.remove(&id);
                let worktrees = list.map(|l| l.worktrees).unwrap_or_default();
                let Some(known) = KnownWorkspaces::global(cx) else {
                    return;
                };
                let known = known.read(cx);
                // Every known workspace on a worktree of the list.
                for wt in &worktrees {
                    if let Some(w) = known.on_folder(&wt.path) {
                        this.known.insert(w.id.clone(), wt.branch.clone());
                    }
                }
                // The asking one, even when its folder is not on the list.
                this.known.entry(id).or_insert(None);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Set a workspace's branch, for tests without a repository.
    #[cfg(test)]
    pub fn set_for_tests(
        &mut self,
        id: &WorkspaceId,
        branch: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.known.insert(id.clone(), branch.map(str::to_owned));
        cx.notify();
    }
}
