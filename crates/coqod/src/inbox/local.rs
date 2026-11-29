// SPDX-License-Identifier: Apache-2.0

//! Matching inbox rows to local code (ADR 0039, *Local mapping*).
//!
//! The inbox lists change requests whether or not they are cloned; this is
//! the optional second step. A [`LocalIndex`] is built from the workspaces
//! Coqo knows:
//!
//! - each root's repository (its git common directory, ADR 0028), and that
//!   repository's remotes, read from its `config` and normalised with
//!   [`RemoteKey::parse`], so `git@github.com:acme/app.git` and
//!   `https://github.com/acme/app` are the same clone;
//! - each repository's worktrees (`git worktree list`'s, read from the
//!   files) and the branch each one has checked out.
//!
//! A row matches the roots whose repository has a remote of its repository
//! (or of its head repository, for a fork), and the worktree whose branch
//! is its head branch. Only files are read, no `git` runs: the index is
//! rebuilt whenever workspaces change and on every poll, so a branch
//! switched outside Coqo shows within a poll.
//!
//! Not followed: `include` and `url.<base>.insteadOf` in the git config.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use coqo_githost::RepoRef;
use coqo_githost::remote::RemoteKey;
use coqo_protocol::methods::inbox::{LocalMatch, LocalProject, LocalWorktree};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId, WorkspaceInfo};

use crate::workspace::{project_of, project_worktrees};

/// A workspace root in a clone.
#[derive(Clone, Debug, PartialEq, Eq)]
struct CloneRoot {
    workspace: WorkspaceId,
    root: RootId,
    /// The root is the repository's main worktree.
    main: bool,
    common: PathBuf,
}

/// A worktree of a clone.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Worktree {
    path: PathBuf,
    branch: Option<String>,
    workspace: Option<WorkspaceId>,
}

/// Where each repository is cloned, and each clone's worktrees.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocalIndex {
    clones: HashMap<RemoteKey, Vec<CloneRoot>>,
    /// The remotes of each clone (its common directory).
    remotes: BTreeMap<PathBuf, Vec<RemoteKey>>,
    worktrees: BTreeMap<PathBuf, Vec<Worktree>>,
}

impl LocalIndex {
    /// The index of `workspaces` (most recently opened first). Reads files:
    /// call it off the async runtime.
    pub fn build(workspaces: &[WorkspaceInfo]) -> Self {
        let mut index = Self::default();
        // The workspace open on each folder, to name a worktree's.
        let mut on_folder: HashMap<PathBuf, WorkspaceId> = HashMap::new();
        for ws in workspaces {
            for root in &ws.roots {
                on_folder
                    .entry(PathBuf::from(&root.path))
                    .or_insert_with(|| ws.id.clone());
            }
        }
        for ws in workspaces {
            for root in &ws.roots {
                let path = Path::new(&root.path);
                let Some(common) = project_of(path) else {
                    continue;
                };
                if !index.remotes.contains_key(&common) {
                    let keys = remote_keys(&common);
                    index.remotes.insert(common.clone(), keys);
                    let worktrees = project_worktrees(&common)
                        .into_iter()
                        .map(|path| path.canonicalize().unwrap_or(path))
                        .map(|path| Worktree {
                            branch: head_branch(&path),
                            workspace: on_folder.get(&path).cloned(),
                            path,
                        })
                        .collect();
                    index.worktrees.insert(common.clone(), worktrees);
                }
                let main = common.file_name().is_some_and(|n| n == ".git")
                    && common.parent() == Some(path);
                for key in &index.remotes[&common] {
                    let clones = index.clones.entry(key.clone()).or_default();
                    let clone = CloneRoot {
                        workspace: ws.id.clone(),
                        root: root.id,
                        main,
                        common: common.clone(),
                    };
                    if !clones.contains(&clone) {
                        clones.push(clone);
                    }
                }
            }
        }
        for clones in index.clones.values_mut() {
            // The main worktree's first; otherwise most recently opened.
            clones.sort_by_key(|c| !c.main);
        }
        index
    }

    /// Where `repo` (and, for a fork, its `head_repo`) is checked out, and
    /// the worktree on `head_ref`. `None` when it is not cloned.
    pub fn find(
        &self,
        repo: &RepoRef,
        head_repo: Option<&RepoRef>,
        head_ref: Option<&str>,
    ) -> Option<LocalMatch> {
        let mut keys = vec![repo.remote_key()];
        if let Some(head) = head_repo {
            keys.push(head.remote_key());
        }
        let mut found = LocalMatch::default();
        let mut commons: Vec<&PathBuf> = Vec::new();
        for clone in keys.iter().filter_map(|k| self.clones.get(k)).flatten() {
            let project = LocalProject {
                workspace: clone.workspace.clone(),
                root: clone.root,
            };
            if !found.projects.contains(&project) {
                found.projects.push(project);
            }
            if !commons.contains(&&clone.common) {
                commons.push(&clone.common);
            }
        }
        if found.projects.is_empty() {
            return None;
        }
        if let Some(branch) = head_ref {
            // A fork's head branch is only checked out where the fork is a
            // remote: `main` of a fork is not the user's `main`.
            let head_key = head_repo.map(RepoRef::remote_key);
            let worktrees = commons
                .iter()
                .filter(|c| {
                    head_key
                        .as_ref()
                        .is_none_or(|k| self.remotes.get(**c).is_some_and(|r| r.contains(k)))
                })
                .filter_map(|c| self.worktrees.get(*c))
                .flatten()
                .filter(|w| w.branch.as_deref() == Some(branch));
            // One open as a workspace first.
            let best = worktrees.min_by_key(|w| w.workspace.is_none());
            found.worktree = best.map(|w| LocalWorktree {
                workspace: w.workspace.clone(),
                path: w.path.to_string_lossy().into_owned(),
                branch: branch.to_owned(),
                state: None,
            });
        }
        Some(found)
    }
}

/// The normalised remotes of the repository whose common directory is
/// `common`, from its `config`.
fn remote_keys(common: &Path) -> Vec<RemoteKey> {
    let Ok(config) = std::fs::read_to_string(common.join("config")) else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for url in remote_urls(&config) {
        if let Some(key) = RemoteKey::parse(&url)
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    keys
}

/// The `url` and `pushurl` of every `[remote "…"]` in a git config file.
pub(crate) fn remote_urls(config: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut in_remote = false;
    for line in config.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line.strip_prefix('[') {
            let name = section.trim_start().to_ascii_lowercase();
            in_remote = name.starts_with("remote ") || name.starts_with("remote\"");
            continue;
        }
        if !in_remote {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        if key == "url" || key == "pushurl" {
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            urls.push(value.to_owned());
        }
    }
    urls
}

/// The branch checked out in the worktree at `folder`; `None` when `HEAD`
/// is detached or the folder is gone.
pub(crate) fn head_branch(folder: &Path) -> Option<String> {
    let dot_git = folder.join(".git");
    let meta = std::fs::metadata(&dot_git).ok()?;
    let git_dir = if meta.is_dir() {
        dot_git
    } else {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
        folder.join(target)
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim()
        .strip_prefix("ref:")?
        .trim()
        .strip_prefix("refs/heads/")
        .map(str::to_owned)
}
