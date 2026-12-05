// SPDX-License-Identifier: Apache-2.0

//! `git/*`: everyday git on a workspace root's repository (PLAN §7.7, issue
//! #91), served from the `coqo.git` service.
//!
//! Every call resolves `coqo.git@1` from the daemon's registries, so
//! without the service these methods are off (they fail with
//! `NOT_A_REPOSITORY`), and a later provider of the service replaces the
//! built-in one. Calls run on
//! blocking threads: reads use gix, writes the user's `git`.
//!
//! **`git/changes`** merges two sources per workspace: the workspace's
//! `fs/changes` feed (work-tree edits, already debounced and ignore-aware)
//! and a watch on each root's git directory (`HEAD`, the index, refs,
//! reflogs, the stash), classified into [`GitChangeKind`]s and debounced.
//! Writes made through `git/*` publish their event at once. The watch
//! starts with the first subscriber and stops with the last, or when the
//! workspace closes (the feeds end then). It follows `workspace/events`, so
//! a root added later has its git directory watched too.
//!
//! **`git/discard`** sends untracked files to the OS trash through the
//! workspace's `fs/delete` path (#161), so they can be restored; tracked
//! files go back to their index version through the mod.
//!
//! **Fetch, pull and push** (ADR 0034) run the user's own `git` through the
//! mod, with prompts off and URLs' userinfo redacted. They run one at a time
//! per repository (keyed by its common directory, so a repository's
//! worktrees queue behind each other too).
//!
//! **`git/clone`** (the PR inbox's "Clone owner/repo…", #105) clones into a
//! new folder under the same rules: the user's `git`, never a prompt. It
//! takes the ssh URL when one is given and most of the remotes of the open
//! workspaces' repositories use ssh, and https otherwise.
//!
//! **Access:** every route needs the daemon token. Agents have their own
//! git; the editor's MCP tools stay to what harnesses lack, so no git tools
//! are offered to them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use coqo_git::{self as mg, Git, GitError, Repo};
use coqo_kernel::Service as _;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::fs::{
    ChangesParams as FsChangesParams, DeleteParams as FsDeleteParams,
};
use coqo_protocol::methods::git::{self as gm, GitChangeKind, GitChanges};
use coqo_protocol::methods::workspace::{EventsParams, RootId, WorkspaceEvent, WorkspaceId};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog};
use futures_util::StreamExt as _;
use notify::{EventKind, RecursiveMode};
use tokio::sync::{Notify, watch};

use crate::os_watch::{self, OsWatcher};
use crate::workspace::WorkspaceService;
use coqo_kernel::Registries;

/// Default context of `git/diff`, as `git diff`.
const DEFAULT_CONTEXT: u32 = 3;
/// Largest `git/diff` context.
const MAX_CONTEXT: u32 = 10_000;
/// Default `git/log` page.
const DEFAULT_LOG_PAGE: u32 = 100;
/// Batches kept for `git/changes` subscribers catching up.
const RETAINED: usize = 256;

/// The daemon's git service.
#[derive(Debug)]
pub struct GitService {
    workspaces: Arc<WorkspaceService>,
    registries: Registries,
    debounce: Duration,
    watches: Mutex<HashMap<WorkspaceId, Weak<GitWatch>>>,
    /// Held while a watch starts, so two first subscribers share one.
    starting: tokio::sync::Mutex<()>,
    /// One fetch, pull or push at a time per repository (its common
    /// directory).
    network: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
}

pub(crate) fn error(e: GitError) -> ErrorObject {
    use mg::ErrorKind as K;
    match e.kind {
        K::NotARepository => ErrorObject::new(codes::NOT_A_REPOSITORY, e.message),
        K::NotFound => ErrorObject::new(codes::NOT_FOUND, e.message),
        K::StaleSelection => ErrorObject::new(codes::STALE_SELECTION, e.message),
        K::Unsupported => ErrorObject::new(codes::UNSUPPORTED, e.message),
        K::Invalid => ErrorObject::invalid_params(e.message),
        K::Command => ErrorObject::new(codes::GIT_FAILED, e.message),
        K::Auth => ErrorObject::new(codes::GIT_AUTH_FAILED, e.message),
        K::Diverged => ErrorObject::new(codes::GIT_DIVERGED, e.message),
        K::Rejected => ErrorObject::new(codes::GIT_PUSH_REJECTED, e.message),
        K::InProgress => ErrorObject::new(codes::GIT_IN_PROGRESS, e.message),
        K::Other => ErrorObject::new(codes::IO_ERROR, e.message),
    }
}

impl GitService {
    /// A service over `workspaces`, resolving `coqo.git@1` from `registries`.
    pub fn new(workspaces: Arc<WorkspaceService>, registries: Registries) -> Arc<Self> {
        Self::with_debounce(workspaces, registries, Duration::from_millis(100))
    }

    /// Like [`new`](Self::new), with the git-directory watch's debounce.
    pub fn with_debounce(
        workspaces: Arc<WorkspaceService>,
        registries: Registries,
        debounce: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspaces,
            registries,
            debounce,
            watches: Mutex::default(),
            starting: tokio::sync::Mutex::new(()),
            network: Mutex::default(),
        })
    }

    fn git(&self) -> Result<Arc<Git>, ErrorObject> {
        self.registries
            .services
            .consume::<Git>(&Git::service_ref())
            .map_err(|e| {
                ErrorObject::new(
                    codes::NOT_A_REPOSITORY,
                    format!("git is not available: the coqo.git service is not registered ({e})"),
                )
            })
    }

    async fn root_dir(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
    ) -> Result<PathBuf, ErrorObject> {
        self.workspaces
            .roots(workspace.clone())
            .await?
            .into_iter()
            .find(|(id, _)| *id == root)
            .map(|(_, p)| p)
            .ok_or_else(|| {
                ErrorObject::new(
                    codes::UNKNOWN_ROOT,
                    format!("workspace {workspace} has no root {root}"),
                )
            })
    }

    /// Open the repository of `(workspace, root)` and run `f` on it on a
    /// blocking thread.
    pub(crate) async fn with_repo<T, F>(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
        f: F,
    ) -> Result<T, ErrorObject>
    where
        T: Send + 'static,
        F: FnOnce(&Repo) -> Result<T, GitError> + Send + 'static,
    {
        let git = self.git()?;
        let dir = self.root_dir(workspace, root).await?;
        tokio::task::spawn_blocking(move || git.open(&dir).and_then(|repo| f(&repo)))
            .await
            .map_err(|e| ErrorObject::internal(format!("git task failed: {e}")))?
            .map_err(error)
    }

    /// A write changed `kinds` of `(workspace, root)`: tell subscribers now.
    fn changed(&self, workspace: &WorkspaceId, root: RootId, kinds: &[GitChangeKind]) {
        let watch = self
            .watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(workspace)
            .and_then(Weak::upgrade);
        if let Some(w) = watch {
            let mut kinds = kinds.to_vec();
            kinds.sort();
            w.log.publish(GitChanges { root, kinds });
        }
    }

    // ---- reads ---------------------------------------------------------------

    /// `git/status`.
    pub async fn status(&self, p: gm::StatusParams) -> Result<gm::StatusResult, ErrorObject> {
        let collapse = p.collapse_untracked;
        self.with_repo(&p.workspace, p.root, move |repo| {
            let status = if collapse {
                repo.status_collapsed()?
            } else {
                repo.status()?
            };
            let workdir = repo.workdir().to_path_buf();
            let mut entries: Vec<gm::StatusEntry> =
                status.entries.into_iter().map(status_entry).collect();
            if collapse {
                for e in &mut entries {
                    if e.unstaged == Some(gm::FileChange::Untracked) && e.path.ends_with('/') {
                        e.files = count_files(&workdir, e.path.trim_end_matches('/'));
                    }
                }
            }
            Ok(gm::StatusResult {
                repo: gm::RepoInfo {
                    workdir: workdir.to_string_lossy().into_owned(),
                    prefix: repo.prefix().to_owned(),
                },
                head: head(status.head),
                entries,
            })
        })
        .await
    }

    /// `git/untracked`: the files of one untracked folder, on demand.
    pub async fn untracked(&self, p: gm::FolderParams) -> Result<gm::UntrackedFiles, ErrorObject> {
        let folder = p.path.trim_end_matches('/').to_owned();
        self.with_repo(&p.workspace, p.root, move |repo| {
            mg::check_path(&folder)?;
            let workdir = repo.workdir().to_path_buf();
            Ok(list_files(&workdir, &folder))
        })
        .await
    }

    /// `git/ignore`: add the folder to the work tree's top `.gitignore`.
    pub async fn ignore(&self, p: gm::FolderParams) -> Result<(), ErrorObject> {
        let folder = p.path.trim_end_matches('/').to_owned();
        self.with_repo(&p.workspace, p.root, move |repo| {
            mg::check_path(&folder)?;
            let file = repo.workdir().join(".gitignore");
            let mut text = std::fs::read_to_string(&file).unwrap_or_default();
            let line = format!("/{folder}/");
            if text.lines().any(|l| l.trim() == line) {
                return Ok(());
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&line);
            text.push('\n');
            std::fs::write(&file, text).map_err(|e| GitError {
                kind: mg::ErrorKind::Other,
                message: format!("cannot write .gitignore: {e}"),
            })
        })
        .await?;
        self.changed(&p.workspace, p.root, &[GitChangeKind::Worktree]);
        Ok(())
    }

    /// `git/diff`.
    pub async fn diff(&self, p: gm::DiffParams) -> Result<gm::FileDiff, ErrorObject> {
        let context = p.context.unwrap_or(DEFAULT_CONTEXT).min(MAX_CONTEXT);
        let (base, head) = (side(p.base), side(p.head));
        let path = p.path;
        let orig = p.orig_path.unwrap_or_else(|| path.clone());
        self.with_repo(&p.workspace, p.root, move |repo| {
            repo.diff_paths(&orig, &path, &base, &head, context)
                .map(file_diff)
        })
        .await
    }

    /// A file's text as `version` has it, for a root-relative `path`;
    /// `None` if that version has no such file, or it is not UTF-8 text.
    /// Not a route: review threads anchor to the lines a diff side shows.
    pub async fn read_text(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
        path: &str,
        version: gm::DiffSide,
    ) -> Result<Option<String>, ErrorObject> {
        let path = path.to_owned();
        let version = side(version);
        self.with_repo(workspace, root, move |repo| {
            let path = match repo.prefix() {
                "" => path,
                prefix => format!("{prefix}/{path}"),
            };
            Ok(repo
                .read_file(&version, &path)?
                .and_then(|bytes| String::from_utf8(bytes).ok()))
        })
        .await
    }

    /// `git/diffFiles`.
    pub async fn diff_files(
        &self,
        p: gm::DiffFilesParams,
    ) -> Result<gm::DiffFilesResult, ErrorObject> {
        let (base, head) = (side(p.base), side(p.head));
        self.with_repo(&p.workspace, p.root, move |repo| {
            let files = repo.changed_files(&base, &head)?;
            Ok(gm::DiffFilesResult {
                files: files
                    .into_iter()
                    .map(|f| gm::ChangedFile {
                        path: f.path,
                        change: change(f.change),
                        orig_path: f.orig_path,
                        additions: f.additions,
                        deletions: f.deletions,
                        binary: f.binary,
                    })
                    .collect(),
            })
        })
        .await
    }

    /// `git/branches`.
    pub async fn branches(&self, p: gm::RepoParams) -> Result<gm::BranchesResult, ErrorObject> {
        self.with_repo(&p.workspace, p.root, |repo| {
            Ok(gm::BranchesResult {
                branches: repo
                    .branches()?
                    .into_iter()
                    .map(|b| gm::Branch {
                        name: b.name,
                        remote: b.remote,
                        current: b.current,
                        oid: b.oid,
                        upstream: b.upstream,
                        summary: b.summary,
                        time: b.time,
                    })
                    .collect(),
            })
        })
        .await
    }

    /// `git/stashList`.
    pub async fn stash_list(&self, p: gm::RepoParams) -> Result<gm::StashListResult, ErrorObject> {
        self.with_repo(&p.workspace, p.root, |repo| {
            Ok(gm::StashListResult {
                stashes: repo
                    .stashes()?
                    .into_iter()
                    .map(|s| gm::Stash {
                        index: u32::try_from(s.index).unwrap_or(u32::MAX),
                        message: s.message,
                        oid: s.oid,
                        time: s.time,
                    })
                    .collect(),
            })
        })
        .await
    }

    /// `git/blame`.
    pub async fn blame(&self, p: gm::BlameParams) -> Result<gm::BlameResult, ErrorObject> {
        let (path, rev, text) = (p.path, p.rev, p.text);
        self.with_repo(&p.workspace, p.root, move |repo| {
            let b = repo.blame(&path, rev.as_deref(), text)?;
            Ok(gm::BlameResult {
                rev: b.rev,
                line_count: b.line_count,
                text: b.text,
                ignored_revs: b.ignored_revs,
                hunks: b
                    .hunks
                    .into_iter()
                    .map(|h| gm::BlameHunk {
                        start: h.start,
                        lines: h.lines,
                        orig_start: h.orig_start,
                        oid: h.oid,
                        orig_path: h.orig_path,
                        previous: h.previous,
                        previous_path: h.previous_path,
                    })
                    .collect(),
                commits: b
                    .commits
                    .into_iter()
                    .map(|(k, c)| {
                        (
                            k,
                            gm::CommitInfo {
                                oid: c.oid,
                                author: c.author,
                                email: c.email,
                                time: c.time,
                                summary: c.summary,
                            },
                        )
                    })
                    .collect::<BTreeMap<_, _>>(),
            })
        })
        .await
    }

    /// `git/commitDetails`.
    pub async fn commit_details(
        &self,
        p: gm::CommitDetailsParams,
    ) -> Result<gm::CommitDetailsResult, ErrorObject> {
        let rev = p.rev;
        self.with_repo(&p.workspace, p.root, move |repo| {
            let d = repo.commit_details(&rev)?;
            Ok(gm::CommitDetailsResult {
                oid: d.oid,
                parents: d.parents,
                author: d.author,
                email: d.email,
                time: d.time,
                committer: d.committer,
                committer_email: d.committer_email,
                commit_time: d.commit_time,
                message: d.message,
                refs: d.refs,
            })
        })
        .await
    }

    /// `git/log`.
    pub async fn log(&self, p: gm::LogParams) -> Result<gm::LogResult, ErrorObject> {
        if p.path.is_some() && p.search.is_some() {
            return Err(ErrorObject::invalid_params("a path's history or a search"));
        }
        if !p.hide.is_empty() && (p.path.is_some() || p.search.is_some()) {
            return Err(ErrorObject::invalid_params(
                "hide is for the log, not a path's history or a search",
            ));
        }
        if let Some(path) = p.path {
            // A file's (or lines') history: the user's `git` (ADR 0040).
            let options = mg::HistoryOptions {
                path,
                rev: p.revs.into_iter().next(),
                lines: p.lines.map(|l| (l.start, l.end)),
                skip: p.skip as usize,
                limit: p.limit.unwrap_or(DEFAULT_LOG_PAGE) as usize,
            };
            return self
                .with_repo(&p.workspace, p.root, move |repo| {
                    let page = repo.history(&options)?;
                    Ok(gm::LogResult {
                        commits: page.commits.into_iter().map(log_commit).collect(),
                        more: page.more,
                    })
                })
                .await;
        }
        if p.lines.is_some() {
            return Err(ErrorObject::invalid_params("lines are for a path"));
        }
        if let Some(search) = p.search {
            // A search: the user's `git` (ADR 0040).
            let options = mg::SearchOptions {
                field: match search.field {
                    gm::LogSearchField::Message => mg::SearchField::Message,
                    gm::LogSearchField::Author => mg::SearchField::Author,
                    gm::LogSearchField::Path => mg::SearchField::Path,
                },
                text: search.text,
                rev: p.revs.into_iter().next(),
                skip: p.skip as usize,
                limit: p.limit.unwrap_or(DEFAULT_LOG_PAGE) as usize,
            };
            return self
                .with_repo(&p.workspace, p.root, move |repo| {
                    let page = repo.search_log(&options)?;
                    Ok(gm::LogResult {
                        commits: page.commits.into_iter().map(log_commit).collect(),
                        more: page.more,
                    })
                })
                .await;
        }
        let options = mg::LogOptions {
            revs: p.revs,
            hide: p.hide,
            skip: p.skip as usize,
            limit: p.limit.unwrap_or(DEFAULT_LOG_PAGE) as usize,
        };
        self.with_repo(&p.workspace, p.root, move |repo| {
            let page = repo.log(&options)?;
            Ok(gm::LogResult {
                commits: page.commits.into_iter().map(log_commit).collect(),
                more: page.more,
            })
        })
        .await
    }

    // ---- writes --------------------------------------------------------------

    async fn stage_or_unstage(&self, p: gm::StageParams, stage: bool) -> Result<(), ErrorObject> {
        if p.paths.is_empty() {
            return Err(ErrorObject::invalid_params("no paths given"));
        }
        let (paths, lines) = (p.paths, p.lines);
        if lines.is_some() && paths.len() != 1 {
            return Err(ErrorObject::invalid_params(
                "a line selection is for exactly one path",
            ));
        }
        self.with_repo(&p.workspace, p.root, move |repo| match lines {
            Some(l) => {
                let sel = mg::LineSelection {
                    removed: l.removed,
                    added: l.added,
                };
                if stage {
                    repo.stage_lines(&paths[0], &sel)
                } else {
                    repo.unstage_lines(&paths[0], &sel)
                }
            }
            None if stage => repo.stage(&paths),
            None => repo.unstage(&paths),
        })
        .await?;
        self.changed(&p.workspace, p.root, &[GitChangeKind::Index]);
        Ok(())
    }

    /// `git/stage`.
    pub async fn stage(&self, p: gm::StageParams) -> Result<(), ErrorObject> {
        self.stage_or_unstage(p, true).await
    }

    /// `git/unstage`.
    pub async fn unstage(&self, p: gm::StageParams) -> Result<(), ErrorObject> {
        self.stage_or_unstage(p, false).await
    }

    /// `git/discard`: chosen lines, or whole files back to the index
    /// version and untracked files to the trash. Everything is checked
    /// before anything changes; untracked files go first, so a trash that
    /// fails leaves the tracked files alone.
    pub async fn discard(&self, p: gm::DiscardParams) -> Result<gm::DiscardResult, ErrorObject> {
        if p.paths.is_empty() {
            return Err(ErrorObject::invalid_params("no paths given"));
        }
        if let Some(l) = p.lines {
            let [path] = <[String; 1]>::try_from(p.paths).map_err(|_| {
                ErrorObject::invalid_params("a line selection is for exactly one path")
            })?;
            let sel = mg::LineSelection {
                removed: l.removed,
                added: l.added,
            };
            self.with_repo(&p.workspace, p.root, move |repo| {
                repo.discard_lines(&path, &sel)
            })
            .await?;
            self.changed(&p.workspace, p.root, &[GitChangeKind::Worktree]);
            return Ok(gm::DiscardResult::default());
        }
        let paths = p.paths;
        // Which are untracked (to the trash), and that the rest can go back
        // to the index.
        let (prefix, untracked, tracked) = self
            .with_repo(&p.workspace, p.root, move |repo| {
                for path in &paths {
                    mg::check_path(path.trim_end_matches('/'))?;
                }
                let status = repo.status()?;
                let (mut untracked, mut tracked) = (Vec::new(), Vec::new());
                for path in paths {
                    let is_untracked = status.entries.iter().any(|e| {
                        e.path == path
                            && e.conflict.is_none()
                            && e.unstaged == Some(mg::Change::Untracked)
                    });
                    match (is_untracked, path.ends_with('/')) {
                        (true, true) => {
                            return Err(GitError {
                                kind: mg::ErrorKind::Unsupported,
                                message: format!(
                                    "{path} is a folder git does not look into (a nested repository): delete it yourself"
                                ),
                            });
                        }
                        (true, false) => untracked.push(path),
                        (false, _) => tracked.push(path),
                    }
                }
                repo.check_discard(&tracked)?;
                Ok((repo.prefix().to_owned(), untracked, tracked))
            })
            .await?;
        let mut moves = Vec::with_capacity(untracked.len());
        for path in untracked {
            let rel = root_relative(&prefix, &path).ok_or_else(|| {
                ErrorObject::new(
                    codes::UNSUPPORTED,
                    format!("{path} is outside this workspace root: delete it yourself"),
                )
            })?;
            moves.push((path, rel));
        }
        let mut trashed = Vec::with_capacity(moves.len());
        for (path, rel) in moves {
            let deleted = self
                .workspaces
                .delete_entry(FsDeleteParams {
                    workspace: p.workspace.clone(),
                    root: p.root,
                    path: rel.clone(),
                    permanent: false,
                })
                .await;
            let deleted = match deleted {
                Ok(d) => d,
                Err(mut e) => {
                    // The tracked files are left alone; say which untracked
                    // ones went already (they are in the OS trash).
                    if !trashed.is_empty() {
                        let gone: Vec<&str> = trashed
                            .iter()
                            .map(|t: &gm::TrashedFile| t.path.as_str())
                            .collect();
                        e.message = format!(
                            "{}. Already moved to the trash: {}",
                            e.message,
                            gone.join(", ")
                        );
                        self.changed(&p.workspace, p.root, &[GitChangeKind::Worktree]);
                    }
                    return Err(e);
                }
            };
            trashed.push(gm::TrashedFile {
                path,
                root_path: rel,
                restore: deleted.restore,
                no_restore: deleted.no_restore,
            });
        }
        if !tracked.is_empty() {
            self.with_repo(&p.workspace, p.root, move |repo| repo.discard(&tracked))
                .await?;
        }
        self.changed(&p.workspace, p.root, &[GitChangeKind::Worktree]);
        Ok(gm::DiscardResult { trashed })
    }

    /// `git/commit`.
    pub async fn commit(&self, p: gm::CommitParams) -> Result<gm::CommitResult, ErrorObject> {
        let (message, amend) = (p.message, p.amend);
        let c = self
            .with_repo(&p.workspace, p.root, move |repo| {
                repo.commit(&message, amend)
            })
            .await?;
        use GitChangeKind as K;
        self.changed(&p.workspace, p.root, &[K::Head, K::Index, K::Refs]);
        Ok(gm::CommitResult {
            oid: c.oid,
            summary: c.summary,
        })
    }

    /// `git/switchBranch`.
    pub async fn switch_branch(&self, p: gm::SwitchBranchParams) -> Result<(), ErrorObject> {
        let name = p.name;
        self.with_repo(&p.workspace, p.root, move |repo| repo.switch_branch(&name))
            .await?;
        use GitChangeKind as K;
        self.changed(
            &p.workspace,
            p.root,
            &[K::Head, K::Index, K::Refs, K::Worktree],
        );
        Ok(())
    }

    /// `git/createBranch`.
    pub async fn create_branch(&self, p: gm::CreateBranchParams) -> Result<(), ErrorObject> {
        let (name, start, switch) = (p.name, p.start, p.switch);
        self.with_repo(&p.workspace, p.root, move |repo| {
            repo.create_branch(&name, start.as_deref(), switch)
        })
        .await?;
        use GitChangeKind as K;
        let kinds: &[K] = if switch {
            &[K::Head, K::Index, K::Refs, K::Worktree]
        } else {
            &[K::Refs]
        };
        self.changed(&p.workspace, p.root, kinds);
        Ok(())
    }

    /// Run the network operation `f` on `(workspace, root)`'s repository
    /// once no other one runs on it.
    async fn network<T, F>(
        &self,
        workspace: &WorkspaceId,
        root: RootId,
        f: F,
    ) -> Result<T, ErrorObject>
    where
        T: Send + 'static,
        F: FnOnce(&Repo) -> Result<T, GitError> + Send + 'static,
    {
        let common = self
            .with_repo(workspace, root, |repo| {
                let dir = repo.common_dir();
                Ok(dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()))
            })
            .await?;
        let turn = Arc::clone(lock(&self.network).entry(common).or_default());
        let _turn = turn.lock().await;
        self.with_repo(workspace, root, f).await
    }

    /// `git/fetch`.
    pub async fn fetch(&self, p: gm::FetchParams) -> Result<gm::FetchResult, ErrorObject> {
        let all = p.all;
        let fetched = self
            .network(&p.workspace, p.root, move |repo| repo.fetch(all))
            .await?;
        self.changed(&p.workspace, p.root, &[GitChangeKind::Refs]);
        Ok(gm::FetchResult {
            remotes: fetched.remotes,
        })
    }

    /// `git/pull`.
    pub async fn pull(&self, p: gm::PullParams) -> Result<gm::PullResult, ErrorObject> {
        let mode = match p.mode.unwrap_or_default() {
            gm::PullMode::FfOnly => mg::PullMode::FfOnly,
            gm::PullMode::Rebase => mg::PullMode::Rebase,
            gm::PullMode::Merge => mg::PullMode::Merge,
        };
        let result = self
            .network(&p.workspace, p.root, move |repo| repo.pull(mode))
            .await;
        use GitChangeKind as K;
        // A failed pull can still have fetched, or stopped mid-merge.
        self.changed(
            &p.workspace,
            p.root,
            &[K::Head, K::Index, K::Refs, K::Worktree],
        );
        let pulled = result?;
        Ok(gm::PullResult {
            upstream: pulled.upstream,
            commits: pulled.commits,
        })
    }

    /// `git/push`.
    pub async fn push(&self, p: gm::RepoParams) -> Result<gm::PushResult, ErrorObject> {
        let pushed = self.network(&p.workspace, p.root, Repo::push).await?;
        self.changed(&p.workspace, p.root, &[GitChangeKind::Refs]);
        Ok(gm::PushResult {
            remote: pushed.remote,
            branch: pushed.branch,
            set_upstream: pushed.set_upstream,
            commits: pushed.commits,
            up_to_date: pushed.up_to_date,
        })
    }

    /// `git/clone`: the user's own `git`, prompts off (ADR 0034). Over ssh
    /// when an ssh URL is given and most known repositories' remotes use
    /// ssh; https otherwise.
    pub async fn clone_repo(&self, p: gm::CloneParams) -> Result<gm::CloneResult, ErrorObject> {
        let git = self.git()?;
        let ssh = match &p.ssh_url {
            Some(url) if !url.trim().is_empty() => self.prefer_ssh().await,
            _ => false,
        };
        let url = match (ssh, p.ssh_url) {
            (true, Some(url)) => url,
            _ => p.url,
        };
        let dest = PathBuf::from(&p.dest);
        let name = p.name.unwrap_or_else(|| "the repository".to_owned());
        let cloned = tokio::task::spawn_blocking(move || git.clone_repo(&url, &dest, &name))
            .await
            .map_err(|e| ErrorObject::internal(format!("git task failed: {e}")))?
            .map_err(error)?;
        Ok(gm::CloneResult {
            path: cloned.path.to_string_lossy().into_owned(),
            ssh,
        })
    }

    /// Whether most remotes of the repositories of the known workspaces use
    /// ssh (each repository counted once). No remote at all: no.
    async fn prefer_ssh(&self) -> bool {
        let Ok(git) = self.git() else {
            return false;
        };
        let Ok(list) = self.workspaces.list().await else {
            return false;
        };
        let dirs: Vec<PathBuf> = list
            .workspaces
            .iter()
            .flat_map(|w| w.roots.iter().map(|r| PathBuf::from(&r.path)))
            .collect();
        tokio::task::spawn_blocking(move || {
            let mut seen = BTreeSet::new();
            let (mut ssh, mut other) = (0usize, 0usize);
            for dir in dirs {
                let Ok(repo) = git.open(&dir) else { continue };
                let common = repo.common_dir().to_path_buf();
                if !seen.insert(common) {
                    continue;
                }
                for url in repo.remote_urls().unwrap_or_default() {
                    if mg::is_ssh_url(&url) {
                        ssh += 1;
                    } else {
                        other += 1;
                    }
                }
            }
            ssh > other
        })
        .await
        .unwrap_or(false)
    }

    /// `git/stashPush`.
    pub async fn stash_push(
        &self,
        p: gm::StashPushParams,
    ) -> Result<gm::StashPushResult, ErrorObject> {
        let (message, untracked) = (p.message, p.include_untracked);
        let created = self
            .with_repo(&p.workspace, p.root, move |repo| {
                repo.stash_push(message.as_deref(), untracked)
            })
            .await?;
        use GitChangeKind as K;
        self.changed(&p.workspace, p.root, &[K::Index, K::Stash, K::Worktree]);
        Ok(gm::StashPushResult { created })
    }

    async fn stash_op(&self, p: gm::StashParams, op: StashOp) -> Result<(), ErrorObject> {
        let index = p.index as usize;
        let expected = p.oid;
        self.with_repo(&p.workspace, p.root, move |repo| {
            if let Some(expected) = &expected {
                repo.expect_stash(index, expected)?;
            }
            match op {
                StashOp::Pop => repo.stash_pop(index),
                StashOp::Apply => repo.stash_apply(index),
                StashOp::Drop => repo.stash_drop(index),
            }
        })
        .await?;
        use GitChangeKind as K;
        let kinds: &[K] = match op {
            StashOp::Drop => &[K::Stash],
            StashOp::Pop | StashOp::Apply => &[K::Index, K::Stash, K::Worktree],
        };
        self.changed(&p.workspace, p.root, kinds);
        Ok(())
    }

    // ---- git/changes ---------------------------------------------------------

    /// The `git/changes` topic. Starts the workspace's git watch if needed.
    pub async fn changes(
        self: &Arc<Self>,
        p: gm::ChangesParams,
        since: Option<u64>,
    ) -> Result<EventFeed<GitChanges>, ErrorObject> {
        let watch = self.watch(&p.workspace).await?;
        let feed = watch.log.subscribe(since)?;
        let mut closed = watch.closed.subscribe();
        let until = async move {
            let _ = closed.wait_for(|c| *c).await;
        };
        // Each subscription keeps the watch alive.
        let keep = Arc::clone(&watch);
        Ok(EventFeed {
            head: feed.head,
            events: feed
                .events
                .take_until(until)
                .map(move |e| {
                    let _ = &keep;
                    e
                })
                .boxed(),
        })
    }

    async fn watch(
        self: &Arc<Self>,
        workspace: &WorkspaceId,
    ) -> Result<Arc<GitWatch>, ErrorObject> {
        let _starting = self.starting.lock().await;
        let live = self
            .watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(workspace)
            .and_then(Weak::upgrade)
            .filter(|w| !*w.closed.borrow());
        if let Some(w) = live {
            return Ok(w);
        }
        // Fails for a closed workspace, as `fs/changes` does.
        let fs = self
            .workspaces
            .fs_changes(
                FsChangesParams {
                    workspace: workspace.clone(),
                },
                None,
            )
            .await?;
        // Before reading the roots, so a root added in between is not missed.
        let events = self
            .workspaces
            .events(
                EventsParams {
                    workspace: Some(workspace.clone()),
                },
                None,
            )
            .await?;
        let roots = self.workspaces.roots(workspace.clone()).await?;
        let git = self.git().ok();
        let dirs = tokio::task::spawn_blocking(move || git_dirs(git.as_deref(), &roots))
            .await
            .map_err(|e| ErrorObject::internal(format!("git task failed: {e}")))?;
        let svc = Arc::downgrade(self);
        let resolve: GitResolver = Arc::new(move || svc.upgrade().and_then(|s| s.git().ok()));
        let watch = Arc::new(GitWatch::start(fs, events, dirs, resolve, self.debounce));
        self.watches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(workspace.clone(), Arc::downgrade(&watch));
        Ok(watch)
    }
}

#[derive(Clone, Copy, Debug)]
enum StashOp {
    Pop,
    Apply,
    Drop,
}

/// Each root's git directory and common directory (refs, logs, stash).
#[derive(Clone, Debug)]
struct GitDirs {
    root: RootId,
    git_dir: PathBuf,
    common_dir: PathBuf,
}

fn git_dirs(git: Option<&Git>, roots: &[(RootId, PathBuf)]) -> Vec<GitDirs> {
    let Some(git) = git else {
        return Vec::new();
    };
    roots
        .iter()
        .filter_map(|(root, path)| {
            let repo = git.open(path).ok()?;
            let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
            Some(GitDirs {
                root: *root,
                git_dir: canon(repo.git_dir()),
                common_dir: canon(repo.common_dir()),
            })
        })
        .collect()
}

/// What a change at `rel` (relative to a git or common directory) means.
fn classify(rel: &Path, in_git_dir: bool) -> Option<GitChangeKind> {
    let comps: Vec<&str> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    let last = comps.last()?;
    if last.ends_with(".lock") {
        return None;
    }
    use GitChangeKind as K;
    Some(match comps.as_slice() {
        ["index"] if in_git_dir => K::Index,
        ["HEAD" | "ORIG_HEAD" | "MERGE_HEAD" | "CHERRY_PICK_HEAD" | "REVERT_HEAD"]
            if in_git_dir =>
        {
            K::Head
        }
        ["logs", "HEAD"] if in_git_dir => K::Head,
        ["refs", "stash"] | ["logs", "refs", "stash"] => K::Stash,
        ["packed-refs"] | ["refs", ..] | ["logs", "refs", ..] => K::Refs,
        // A worktree's admin folder came or went (`git worktree add`,
        // `remove`, `prune`), or the folder holding them all did.
        // (The main worktree's git directory is the common directory, and
        // a linked one's has no `worktrees` of its own.)
        ["worktrees"] | ["worktrees", _] => K::Worktrees,
        _ => return None,
    })
}

type Pending = Arc<Mutex<BTreeMap<RootId, BTreeSet<GitChangeKind>>>>;

/// Resolves the git service when a root is added later (the mod may have
/// changed since the watch started).
type GitResolver = Arc<dyn Fn() -> Option<Arc<Git>> + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The paths watched for one root's repository.
fn targets(d: &GitDirs) -> Vec<(PathBuf, RecursiveMode)> {
    let mut targets = vec![(d.git_dir.clone(), RecursiveMode::NonRecursive)];
    if d.common_dir != d.git_dir {
        targets.push((d.common_dir.clone(), RecursiveMode::NonRecursive));
    }
    targets.push((d.common_dir.join("refs"), RecursiveMode::Recursive));
    targets.push((d.common_dir.join("logs"), RecursiveMode::Recursive));
    // Worktrees made outside Coqo (#359): one entry per worktree. Only the
    // entries, not what is in them: each worktree's index and `HEAD` are
    // its own workspace's business.
    targets.push((worktrees_dir(d), RecursiveMode::NonRecursive));
    targets
}

/// The folder of a repository's worktrees' admin folders. Git makes it
/// with the first linked worktree and may remove it with the last.
fn worktrees_dir(d: &GitDirs) -> PathBuf {
    d.common_dir.join("worktrees")
}

/// Watch the worktrees' folder again: it may have been made since the
/// watch started (the first `git worktree add`), or removed and made again.
/// Not from the watcher's callback, which runs on the watcher's own thread.
fn rewatch_worktrees(dirs: &Mutex<Vec<GitDirs>>, watcher: &Mutex<Option<OsWatcher>>) {
    let folders: BTreeSet<PathBuf> = lock(dirs).iter().map(worktrees_dir).collect();
    let mut watcher = lock(watcher);
    let Some(w) = watcher.as_mut() else { return };
    for folder in folders {
        // A watch on a folder that went is gone too; one on a folder that
        // is still there is replaced.
        let _ = w.unwatch(&folder);
        if folder.is_dir()
            && let Err(e) = w.watch(&folder, RecursiveMode::NonRecursive)
        {
            tracing::debug!(path = %folder.display(), error = %e, "cannot watch the worktrees folder");
        }
    }
}

fn watch_dirs(w: &mut dyn notify::Watcher, d: &GitDirs) {
    for (path, mode) in targets(d) {
        if path.exists()
            && let Err(e) = w.watch(&path, mode)
        {
            tracing::warn!(path = %path.display(), error = %e, "cannot watch git directory");
        }
    }
}

/// Watch every known repository's git directories. Never with `dirs`
/// locked: `watch()` waits for notify's event thread, and that thread's
/// callback locks `dirs` when an event for a watched path arrives
/// (#655).
fn watch_all(w: &mut dyn notify::Watcher, dirs: &Mutex<Vec<GitDirs>>) {
    let known = lock(dirs).clone();
    for d in &known {
        watch_dirs(w, d);
    }
}

/// Watches one workspace's repositories for `git/changes`. Dropping it
/// stops the watch and ends its subscriptions.
struct GitWatch {
    log: Arc<SeqLog<GitChanges>>,
    closed: watch::Sender<bool>,
    _watcher: Arc<Mutex<Option<OsWatcher>>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl std::fmt::Debug for GitWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitWatch")
            .field("head", &self.log.head())
            .finish_non_exhaustive()
    }
}

impl Drop for GitWatch {
    fn drop(&mut self) {
        self.closed.send_replace(true);
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl GitWatch {
    /// Watch `dirs`, merge in `fs` as work-tree changes, and follow the
    /// workspace's `events` to watch roots added later (and drop removed
    /// ones).
    fn start(
        mut fs: EventFeed<coqo_protocol::methods::fs::FsChanges>,
        mut events: EventFeed<WorkspaceEvent>,
        dirs: Vec<GitDirs>,
        resolve: GitResolver,
        debounce: Duration,
    ) -> Self {
        let log = Arc::new(SeqLog::new(RETAINED));
        let pending: Pending = Arc::default();
        let wake = Arc::new(Notify::new());
        let closed = watch::channel(false).0;
        let dirs = Arc::new(Mutex::new(dirs));

        let record = {
            let (pending, wake) = (Arc::clone(&pending), Arc::clone(&wake));
            move |root: RootId, kind: GitChangeKind| {
                lock(&pending).entry(root).or_default().insert(kind);
                wake.notify_one();
            }
        };

        let watcher = {
            let record = record.clone();
            let dirs_cb = Arc::clone(&dirs);
            let cb = move |res: notify::Result<notify::Event>| {
                let Ok(ev) = res else {
                    // Lost events: anything may have changed.
                    for d in lock(&dirs_cb).iter() {
                        for k in [
                            GitChangeKind::Index,
                            GitChangeKind::Head,
                            GitChangeKind::Refs,
                        ] {
                            record(d.root, k);
                        }
                    }
                    return;
                };
                if matches!(ev.kind, EventKind::Access(_)) {
                    return;
                }
                for path in &ev.paths {
                    for d in lock(&dirs_cb).iter() {
                        let kind = path
                            .strip_prefix(&d.git_dir)
                            .ok()
                            .and_then(|rel| classify(rel, true))
                            .or_else(|| {
                                path.strip_prefix(&d.common_dir)
                                    .ok()
                                    .and_then(|rel| classify(rel, d.common_dir == d.git_dir))
                            });
                        if let Some(kind) = kind {
                            record(d.root, kind);
                        }
                    }
                }
            };
            // Polling when the OS has no watcher left (#859).
            match os_watch::start(cb, "git directories", None) {
                Ok((mut w, _)) => {
                    watch_all(w.as_mut(), &dirs);
                    Some(w)
                }
                Err(e) => {
                    tracing::warn!(error = %e, "cannot watch git directories; git/changes reports work-tree changes only");
                    None
                }
            }
        };
        let watcher = Arc::new(Mutex::new(watcher));

        let forward = {
            let record = record.clone();
            let closed = closed.clone();
            tokio::spawn(async move {
                while let Some(Ok(batch)) = fs.events.next().await {
                    record(batch.event.root, GitChangeKind::Worktree);
                }
                // The workspace closed (or the watcher stopped).
                closed.send_replace(true);
            })
        };

        // Roots added after the watch started get their git directories
        // watched too; removed ones stop being reported.
        let follow_roots = {
            let (dirs, watcher) = (Arc::clone(&dirs), Arc::clone(&watcher));
            tokio::spawn(async move {
                while let Some(Ok(item)) = events.events.next().await {
                    let WorkspaceEvent::Changed { workspace } = item.event else {
                        continue;
                    };
                    let roots: Vec<(RootId, PathBuf)> = workspace
                        .roots
                        .iter()
                        .map(|r| (r.id, PathBuf::from(&r.path)))
                        .collect();
                    let is_root = |id: RootId| roots.iter().any(|(r, _)| *r == id);
                    let known = lock(&dirs).clone();
                    let (removed, kept): (Vec<_>, Vec<_>) =
                        known.into_iter().partition(|d| !is_root(d.root));
                    let added: Vec<_> = roots
                        .iter()
                        .filter(|(id, _)| !kept.iter().any(|d| d.root == *id))
                        .cloned()
                        .collect();
                    if !removed.is_empty()
                        && let Some(w) = lock(&watcher).as_mut()
                    {
                        // Two roots can share a repository: keep what a
                        // remaining root still needs.
                        let needed: Vec<PathBuf> =
                            kept.iter().flat_map(targets).map(|(p, _)| p).collect();
                        for (path, _) in removed.iter().flat_map(targets) {
                            if !needed.contains(&path) {
                                let _ = w.unwatch(&path);
                            }
                        }
                    }
                    *lock(&dirs) = kept;
                    if added.is_empty() {
                        continue;
                    }
                    let git = resolve();
                    let Ok(found) =
                        tokio::task::spawn_blocking(move || git_dirs(git.as_deref(), &added)).await
                    else {
                        continue;
                    };
                    lock(&dirs).extend(found.iter().cloned());
                    if let Some(w) = lock(&watcher).as_mut() {
                        for d in &found {
                            watch_dirs(w.as_mut(), d);
                        }
                    }
                }
            })
        };

        let publish = {
            let log = Arc::clone(&log);
            let (dirs, watcher) = (Arc::clone(&dirs), Arc::clone(&watcher));
            tokio::spawn(async move {
                loop {
                    wake.notified().await;
                    tokio::time::sleep(debounce).await;
                    let batch = std::mem::take(&mut *lock(&pending));
                    if batch
                        .values()
                        .any(|kinds| kinds.contains(&GitChangeKind::Worktrees))
                    {
                        rewatch_worktrees(&dirs, &watcher);
                    }
                    for (root, kinds) in batch {
                        log.publish(GitChanges {
                            root,
                            kinds: kinds.into_iter().collect(),
                        });
                    }
                }
            })
        };

        Self {
            log,
            closed,
            _watcher: watcher,
            tasks: vec![forward, follow_roots, publish],
        }
    }
}

// ---- conversions ------------------------------------------------------------

/// The root-relative path of the repository path `path`, if it is in the
/// root (`prefix` is the root's folder in the work tree).
fn root_relative(prefix: &str, path: &str) -> Option<String> {
    if prefix.is_empty() {
        return Some(path.to_owned());
    }
    path.strip_prefix(prefix)
        .and_then(|p| p.strip_prefix('/'))
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
}

fn side(s: gm::DiffSide) -> mg::Side {
    match s {
        gm::DiffSide::Worktree => mg::Side::Worktree,
        gm::DiffSide::Index => mg::Side::Index,
        gm::DiffSide::Rev(r) => mg::Side::Rev(r),
    }
}

fn change(c: mg::Change) -> gm::FileChange {
    match c {
        mg::Change::Added => gm::FileChange::Added,
        mg::Change::Modified => gm::FileChange::Modified,
        mg::Change::Deleted => gm::FileChange::Deleted,
        mg::Change::TypeChanged => gm::FileChange::TypeChanged,
        mg::Change::Untracked => gm::FileChange::Untracked,
        mg::Change::Renamed => gm::FileChange::Renamed,
    }
}

fn conflict(c: mg::Conflict) -> gm::Conflict {
    match c {
        mg::Conflict::BothDeleted => gm::Conflict::BothDeleted,
        mg::Conflict::AddedByUs => gm::Conflict::AddedByUs,
        mg::Conflict::DeletedByThem => gm::Conflict::DeletedByThem,
        mg::Conflict::AddedByThem => gm::Conflict::AddedByThem,
        mg::Conflict::DeletedByUs => gm::Conflict::DeletedByUs,
        mg::Conflict::BothAdded => gm::Conflict::BothAdded,
        mg::Conflict::BothModified => gm::Conflict::BothModified,
    }
}

fn status_entry(e: mg::StatusEntry) -> gm::StatusEntry {
    gm::StatusEntry {
        path: e.path,
        staged: e.staged.map(change),
        unstaged: e.unstaged.map(change),
        conflict: e.conflict.map(conflict),
        orig_path: e.orig_path,
        files: None,
    }
}

/// The files git would show under the untracked folder `workdir/folder`:
/// the ignore rules apply (`.gitignore`, `.git/info/exclude`, global
/// excludes) and nested repositories and worktrees at any depth are skipped
/// (`stands_apart`), like the file tree does. `visit` returns whether to go
/// on.
fn walk_untracked(
    workdir: &std::path::Path,
    folder: &str,
    mut visit: impl FnMut(&std::path::Path) -> bool,
) {
    use crate::workspace::ignores::IgnoreCache;
    let cache = IgnoreCache::default();
    let comps: Vec<&str> = folder.split('/').filter(|c| !c.is_empty()).collect();
    let Some((_, parents)) = comps.split_last() else {
        return;
    };
    let top = workdir.join(folder);
    // The folder itself is untracked, so the ignore files keep it; only its
    // contents are filtered.
    let top_chain = cache.descend(&cache.chain(workdir, parents), &top);
    let mut stack = vec![(top, top_chain)];
    while let Some((dir, chain)) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let Ok(t) = entry.file_type() else { continue };
            let path = entry.path();
            if chain.is_ignored(&path, t.is_dir()) {
                continue;
            }
            if t.is_dir() {
                let below = cache.descend(&chain, &path);
                stack.push((path, below));
            } else if !visit(&path) {
                return;
            }
        }
    }
}

/// How many files are under `workdir/folder`, at most
/// [`gm::UNTRACKED_COUNT_CAP`]. `None` for a nested repository.
fn count_files(workdir: &std::path::Path, folder: &str) -> Option<u32> {
    if workdir.join(folder).join(".git").exists() {
        return None;
    }
    let mut count = 0u32;
    walk_untracked(workdir, folder, |_| {
        count += 1;
        count < gm::UNTRACKED_COUNT_CAP
    });
    Some(count)
}

/// The files under `workdir/folder`, repository-relative and sorted, at most
/// [`gm::UNTRACKED_LIST_CAP`] of them.
fn list_files(workdir: &std::path::Path, folder: &str) -> gm::UntrackedFiles {
    let mut files = Vec::new();
    let mut truncated = false;
    walk_untracked(workdir, folder, |path| {
        let Ok(rel) = path.strip_prefix(workdir) else {
            return true;
        };
        if files.len() >= gm::UNTRACKED_LIST_CAP {
            truncated = true;
            return false;
        }
        files.push(rel.to_string_lossy().replace('\\', "/"));
        true
    });
    files.sort();
    gm::UntrackedFiles { files, truncated }
}

fn head(h: mg::Head) -> gm::Head {
    gm::Head {
        branch: h.branch,
        oid: h.oid,
        upstream: h.upstream,
        ahead: h.ahead,
        behind: h.behind,
    }
}

fn file_diff(d: mg::FileDiff) -> gm::FileDiff {
    let side = |s: mg::FileSide| gm::FileSide {
        mode: s.mode,
        oid: s.oid,
    };
    gm::FileDiff {
        path: d.path,
        orig_path: d.orig_path,
        old: d.old.map(side),
        new: d.new.map(side),
        binary: d.binary,
        additions: d.additions,
        deletions: d.deletions,
        hunks: d
            .hunks
            .into_iter()
            .map(|h| gm::Hunk {
                old_start: h.old_start,
                old_lines: h.old_lines,
                new_start: h.new_start,
                new_lines: h.new_lines,
                section: h.section,
                lines: h
                    .lines
                    .into_iter()
                    .map(|l| gm::DiffLine {
                        kind: match l.kind {
                            mg::LineKind::Context => gm::LineKind::Context,
                            mg::LineKind::Added => gm::LineKind::Added,
                            mg::LineKind::Removed => gm::LineKind::Removed,
                        },
                        old_line: l.old_line,
                        new_line: l.new_line,
                        text: l.text,
                        newline: l.newline,
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn log_commit(c: mg::LogCommit) -> gm::LogCommit {
    gm::LogCommit {
        oid: c.oid,
        parents: c.parents,
        author: c.author,
        email: c.email,
        time: c.time,
        summary: c.summary,
        refs: c.refs,
        graph: gm::GraphRow {
            column: c.graph.column,
            edges: c
                .graph
                .edges
                .into_iter()
                .map(|e| gm::GraphEdge {
                    from: e.from,
                    to: e.to,
                    kind: match e.kind {
                        mg::EdgeKind::Through => gm::EdgeKind::Through,
                        mg::EdgeKind::In => gm::EdgeKind::In,
                        mg::EdgeKind::Out => gm::EdgeKind::Out,
                    },
                })
                .collect(),
        },
        path: c.path,
    }
}

// ---- routes -----------------------------------------------------------------

macro_rules! route {
    ($router:expr, $svc:expr, $method:ty, |$s:ident, $p:ident| $body:expr) => {{
        let svc = Arc::clone(&$svc);
        $router.method_with::<$method, _, _>(Access::daemon(), move |_ctx, $p| {
            let $s = Arc::clone(&svc);
            async move { $body.await }
        })
    }};
}

/// Register every `git/*` method and the `git/changes` topic. All need the
/// daemon token: agents use their own git, and no MCP tool wraps these.
pub fn register(router: Router, svc: Arc<GitService>) -> Router {
    let router = route!(router, svc, gm::Status, |s, p| s.status(p));
    let router = route!(router, svc, gm::Diff, |s, p| s.diff(p));
    let router = route!(router, svc, gm::DiffFiles, |s, p| s.diff_files(p));
    let router = route!(router, svc, gm::Stage, |s, p| s.stage(p));
    let router = route!(router, svc, gm::Unstage, |s, p| s.unstage(p));
    let router = route!(router, svc, gm::Untracked, |s, p| s.untracked(p));
    let router = route!(router, svc, gm::Ignore, |s, p| s.ignore(p));
    let router = route!(router, svc, gm::Discard, |s, p| s.discard(p));
    let router = route!(router, svc, gm::Commit, |s, p| s.commit(p));
    let router = route!(router, svc, gm::Branches, |s, p| s.branches(p));
    let router = route!(router, svc, gm::SwitchBranch, |s, p| s.switch_branch(p));
    let router = route!(router, svc, gm::CreateBranch, |s, p| s.create_branch(p));
    let router = route!(router, svc, gm::StashList, |s, p| s.stash_list(p));
    let router = route!(router, svc, gm::StashPush, |s, p| s.stash_push(p));
    let router = route!(router, svc, gm::StashPop, |s, p| s
        .stash_op(p, StashOp::Pop));
    let router = route!(router, svc, gm::StashApply, |s, p| s
        .stash_op(p, StashOp::Apply));
    let router = route!(router, svc, gm::StashDrop, |s, p| s
        .stash_op(p, StashOp::Drop));
    let router = route!(router, svc, gm::Blame, |s, p| s.blame(p));
    let router = route!(router, svc, gm::CommitDetails, |s, p| s.commit_details(p));
    let router = route!(router, svc, gm::Log, |s, p| s.log(p));
    let router = route!(router, svc, gm::Fetch, |s, p| s.fetch(p));
    let router = route!(router, svc, gm::Pull, |s, p| s.pull(p));
    let router = route!(router, svc, gm::Push, |s, p| s.push(p));
    let router = route!(router, svc, gm::CloneRepo, |s, p| s.clone_repo(p));
    let router = route!(router, svc, gm::Worktrees, |s, p| s.worktrees(p));
    let router = route!(router, svc, gm::AddWorktree, |s, p| s.add_worktree(p));
    let router = route!(router, svc, gm::RemoveWorktree, |s, p| s.remove_worktree(p));
    router.topic_with::<gm::Changes, _, _>(Access::daemon(), move |_ctx, p, since| {
        let s = Arc::clone(&svc);
        async move { s.changes(p, since).await }
    })
}

mod worktrees;

#[cfg(test)]
mod tests;
