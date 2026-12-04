// SPDX-License-Identifier: Apache-2.0

//! `prs/*`: a change request's local worktree, made on demand (PLAN §7.8,
//! issue #108, ADR 0039 *Local worktrees*).
//!
//! **Never automatic.** Opening, listing and reviewing change requests use
//! the code host's API only. A worktree is made by [`PrWorktrees::checkout`]
//! (`prs/checkout`), which "Check out locally" and the features that need
//! the code (walkthrough, review drafts, tests, an agent on the change)
//! all call.
//!
//! - **Which clone.** The inbox's local mapping ([`crate::inbox::local`]):
//!   the first workspace whose repository has a remote of the change's
//!   repository. None: [`codes::PR_NOT_CLONED`], and the UI offers "Clone
//!   owner/repo…" (#105).
//! - **Fetch.** Through the user's own `git` (ADR 0034: no prompts, URLs
//!   redacted), the ref the provider keeps for the change's head
//!   ([`GitHost::head_refspec`](coqo_githost::GitHost::head_refspec): GitHub's
//!   `refs/pull/<n>/head`, GitLab's `refs/merge-requests/<n>/head`; the
//!   daemon never spells one) into `refs/remotes/coqo-pr/<remote>/<n>`. That
//!   is a remote-tracking ref: it changes no branch, and the change's
//!   commits count as pushed, so removing the worktree never mistakes them
//!   for unpushed work.
//! - **Where.** `<data>/pr-worktrees/<owner>-<name>-<n>-<hash>`: under the
//!   daemon's data folder, never inside the user's repository, on the local
//!   branch `pr/<n>-<slug of the title>`. The only git writes to the clone
//!   are `git worktree add` and the fetch into `refs/remotes/coqo-pr`: no
//!   workspace's branch or work tree changes.
//! - **One per change request.** `index.json` beside the folders remembers
//!   them; a second `checkout` returns the same one (`created: false`). The
//!   worktree is a workspace named `#<n> <title>`, so it is in the project's
//!   worktree list (#92) and can be removed by hand there (#399): the
//!   record then goes at the next upkeep.
//! - **State** ([`LocalState`]): `dirty` (uncommitted changes, or commits of
//!   its own) over `behind` (the polled head is a commit the worktree does
//!   not contain) over `ready`. The inbox row's `local.worktree.state` shows
//!   it, refreshed after each poll and after each checkout, update and
//!   removal.
//! - **Updating** is the user's: `prs/updateWorktree` fast-forwards, and is
//!   refused while the worktree has changes, an agent is running in it, or
//!   a buffer there has unsaved edits.
//! - **Cleanup** ([`PrWorktrees::maintain`], after every poll): a change
//!   request that is no longer open is noted as ended when first seen so; a
//!   grace period later (`inbox.worktree_grace_h`, 24 hours) its worktree is
//!   removed through git's own safe removal (never forced), and only when it
//!   is clean, unlocked, no agent runs in it and no buffer there has
//!   unsaved edits. Otherwise it stays, and shows as `dirty`.
//!
//! **Access:** every route takes the daemon token.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use coqo_agents::SessionManager;
use coqo_git::{ErrorKind as GitErrorKind, Git, GitError, Removal, Repo};
use coqo_githost::remote::RemoteKey;
use coqo_githost::{ChangeRef, ChangeState, GitHostError, ProviderKind, RepoRef};
use coqo_kernel::Service as _;
use coqo_protocol::methods::agents::{AgentState, ListSessionsParams};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox::{self as im};
use coqo_protocol::methods::pr_worktree as pm;
use coqo_protocol::methods::pr_worktree::{LocalState, Phase, PrWorktree, ProgressEvent};
use coqo_protocol::methods::workspace::{OpenParams, WorkspaceId, WorkspaceParams};
use coqo_protocol::{Access, ErrorObject, EventFeed, Router, SeqLog};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::buffers::BufferService;
use crate::inbox::{InboxService, Managed, change_key};
use crate::workspace::WorkspaceService;
use coqo_kernel::Registries;

#[cfg(test)]
mod tests;

/// `inbox.worktree_grace_h`: hours a merged or closed change request's
/// worktree is kept before cleanup.
pub const GRACE_SETTING: &str = "inbox.worktree_grace_h";
/// Its default.
pub const DEFAULT_GRACE_H: u64 = 24;
/// Progress events kept for slow subscribers.
const LOG: usize = 64;
/// Longest slug of a title in a branch name.
const SLUG_MAX: usize = 40;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the `coqo.git` service comes from.
pub type GitSource = Arc<dyn Fn() -> Result<Arc<Git>, ErrorObject> + Send + Sync>;
/// Reads `inbox.worktree_grace_h`.
pub type GraceSource = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The `coqo.git` service in the daemon's registries.
pub fn git_from(registries: &Registries) -> GitSource {
    let registries = registries.clone();
    Arc::new(move || {
        registries
            .services
            .consume::<Git>(&Git::service_ref())
            .map_err(|e| {
                ErrorObject::new(
                    codes::NOT_A_REPOSITORY,
                    format!("git is not available: the coqo.git service is not registered ({e})"),
                )
            })
    })
}

/// What stops a worktree from being updated or removed, besides what git
/// says of its files.
pub trait Guards: Send + Sync {
    /// An agent session is running in the worktree: in one of `workspaces`
    /// (the ones open on it), or with its working directory or recent tool
    /// calls in `path`.
    fn agent_running(&self, workspaces: &[WorkspaceId], path: &Path) -> bool;
    /// A buffer open in one of `workspaces` has unsaved edits.
    fn unsaved(&self, workspaces: &[WorkspaceId]) -> bool;
}

/// The daemon's sessions and buffers.
pub struct LiveGuards {
    /// The agent sessions.
    pub sessions: SessionManager,
    /// The open buffers.
    pub buffers: Arc<BufferService>,
}

impl std::fmt::Debug for LiveGuards {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveGuards").finish_non_exhaustive()
    }
}

impl Guards for LiveGuards {
    fn agent_running(&self, workspaces: &[WorkspaceId], path: &Path) -> bool {
        let Ok(list) = self.sessions.list(&ListSessionsParams::default()) else {
            // Can't tell: assume one runs.
            return true;
        };
        list.sessions.iter().any(|s| {
            let live = matches!(
                s.state,
                AgentState::Working
                    | AgentState::NeedsInput
                    | AgentState::NeedsPermission
                    | AgentState::Blocked
            );
            live && (s
                .workspace
                .as_ref()
                .is_some_and(|w| workspaces.iter().any(|ws| ws.0 == *w))
                || Path::new(&s.cwd).starts_with(path)
                || s.worktrees
                    .iter()
                    .any(|w| Path::new(&w.path).starts_with(path)))
        })
    }

    fn unsaved(&self, workspaces: &[WorkspaceId]) -> bool {
        workspaces.iter().any(|ws| {
            self.buffers
                .open_texts(ws)
                .keys()
                .any(|real| self.buffers.is_dirty(ws, real) == Some(true))
        })
    }
}

/// A change request's worktree, remembered in `index.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    /// [`change_key`].
    key: String,
    id: im::ChangeRef,
    title: String,
    /// The worktree's folder (canonical).
    path: String,
    branch: String,
    /// The remote of the clone the head is fetched from.
    remote: String,
    workspace: WorkspaceId,
    /// The head commit last fetched.
    head_sha: String,
    /// When the change request was first seen no longer open, Unix ms.
    #[serde(default)]
    ended_at: Option<i64>,
    created_at: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    #[serde(default)]
    worktrees: Vec<Record>,
}

/// Everything [`PrWorktrees::new`] needs.
pub struct PrWorktreeConfig {
    /// The inbox: where changes, clones and hosts come from.
    pub inbox: Arc<InboxService>,
    /// The workspaces: worktrees are opened as workspaces.
    pub workspaces: Arc<WorkspaceService>,
    /// The `coqo.git` service.
    pub git: GitSource,
    /// Agents and unsaved buffers.
    pub guards: Arc<dyn Guards>,
    /// The cleanup grace period, hours.
    pub grace_h: GraceSource,
    /// Where worktrees are made: `<data>/pr-worktrees`.
    pub dir: PathBuf,
}

impl std::fmt::Debug for PrWorktreeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrWorktreeConfig").finish_non_exhaustive()
    }
}

/// The daemon's PR worktrees. See the module docs.
pub struct PrWorktrees {
    inbox: Arc<InboxService>,
    workspaces: Arc<WorkspaceService>,
    git: GitSource,
    guards: Arc<dyn Guards>,
    grace_h: GraceSource,
    dir: PathBuf,
    records: Mutex<Vec<Record>>,
    /// One change to a worktree at a time.
    ops: tokio::sync::Mutex<()>,
    log: Arc<SeqLog<ProgressEvent>>,
}

impl std::fmt::Debug for PrWorktrees {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrWorktrees")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

// ---- small helpers ---------------------------------------------------------------

fn githost_id(c: &im::ChangeRef) -> Result<ChangeRef, ErrorObject> {
    let kind = ProviderKind::parse(&c.repo.provider).ok_or_else(|| {
        ErrorObject::invalid_params(format!("unknown provider {:?}", c.repo.provider))
    })?;
    Ok(ChangeRef::new(
        RepoRef::new(kind, &c.repo.host, &c.repo.owner, &c.repo.name),
        c.number,
    ))
}

fn host_error(e: &GitHostError) -> ErrorObject {
    match e {
        GitHostError::NotFound { .. } => ErrorObject::new(codes::NOT_FOUND, e.to_string()),
        GitHostError::Auth { .. } => ErrorObject::new(codes::GIT_AUTH_FAILED, e.to_string()),
        GitHostError::Unsupported { .. } => ErrorObject::new(codes::UNSUPPORTED, e.to_string()),
        _ => ErrorObject::new(codes::GIT_FAILED, e.to_string()),
    }
}

/// `title` as a branch-name slug: lowercase letters and digits, single
/// dashes, at most [`SLUG_MAX`] characters.
fn slug(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(SLUG_MAX);
    out.trim_matches('-').to_owned()
}

/// `pr/<number>-<slug>`.
fn branch_name(number: u64, title: &str) -> String {
    let slug = slug(title);
    if slug.is_empty() {
        format!("pr/{number}")
    } else {
        format!("pr/{number}-{slug}")
    }
}

/// FNV-1a, to tell folders of repositories with similar names apart.
fn fnv(text: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in text.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn folder_name(id: &ChangeRef, key: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '_') {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    };
    format!(
        "{}-{}-{}-{:08x}",
        clean(&id.repo.owner),
        clean(&id.repo.name),
        id.number,
        fnv(key)
    )
}

fn workspace_label(number: u64, title: &str) -> String {
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(80).collect();
    format!("#{number} {title}").trim().to_owned()
}

/// The remote of `repo` that is a clone of `repo_ref`'s repository.
fn remote_of(repo: &Repo, wanted: &RemoteKey) -> Result<Option<String>, GitError> {
    let urls = repo.remotes_with_urls()?;
    let matching: Vec<&String> = urls
        .iter()
        .filter(|(_, url)| RemoteKey::parse(url).as_ref() == Some(wanted))
        .map(|(name, _)| name)
        .collect();
    Ok(matching
        .iter()
        .find(|n| n.as_str() == "origin")
        .or(matching.first())
        .map(|n| (*n).clone()))
}

/// Where the fetched head of change request `number` is kept.
fn tracking_ref(remote: &str, number: u64) -> String {
    format!("refs/remotes/coqo-pr/{remote}/{number}")
}

/// The state of the worktree at `path`, given the head the inbox last saw.
fn compute_state(git: &Git, path: &Path, head: Option<&str>) -> LocalState {
    if !path.is_dir() {
        return LocalState::None;
    }
    let shown = path.to_string_lossy().into_owned();
    let Ok(repo) = git.open(path) else {
        return LocalState::None;
    };
    let clean = repo
        .worktree_work(path)
        .map(|w| w.is_clean())
        // Can't tell: leave it alone.
        .unwrap_or(false);
    if !clean {
        return LocalState::Dirty { path: shown };
    }
    let local = repo.head_commit().ok().flatten();
    match (local, head) {
        (Some(local), Some(head))
            if local != head && !repo.head_contains(head).unwrap_or(false) =>
        {
            LocalState::Behind {
                path: shown,
                local_sha: local,
                head_sha: head.to_owned(),
            }
        }
        _ => LocalState::Ready { path: shown },
    }
}

impl PrWorktrees {
    /// The service over `config`, with the worktrees remembered in
    /// `config.dir/index.json`. Nothing runs until a route is called or
    /// [`Self::spawn`] starts the upkeep.
    pub fn new(config: PrWorktreeConfig) -> Arc<Self> {
        let records = std::fs::read_to_string(config.dir.join("index.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Index>(&text).ok())
            .map(|i| i.worktrees)
            .unwrap_or_default();
        Arc::new(Self {
            inbox: config.inbox,
            workspaces: config.workspaces,
            git: config.git,
            guards: config.guards,
            grace_h: config.grace_h,
            dir: config.dir,
            records: Mutex::new(records),
            ops: tokio::sync::Mutex::new(()),
            log: Arc::new(SeqLog::new(LOG)),
        })
    }

    /// `prs/progress`.
    pub fn progress(&self) -> Result<EventFeed<ProgressEvent>, ErrorObject> {
        self.log.subscribe(None)
    }

    fn emit(&self, id: &im::ChangeRef, phase: Phase, message: String) {
        self.log.publish(ProgressEvent {
            id: id.clone(),
            phase,
            message,
        });
    }

    fn record(&self, key: &str) -> Option<Record> {
        lock(&self.records).iter().find(|r| r.key == key).cloned()
    }

    fn save(&self, records: &[Record]) {
        let result = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&self.dir)?;
            let text = serde_json::to_string_pretty(&Index {
                worktrees: records.to_vec(),
            })
            .map_err(std::io::Error::other)?;
            let tmp = self.dir.join("index.json.tmp");
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, self.dir.join("index.json"))
        })();
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot store the PR worktrees' index");
        }
    }

    fn put(&self, rec: Record) {
        let mut records = lock(&self.records);
        match records.iter_mut().find(|r| r.key == rec.key) {
            Some(r) => *r = rec,
            None => records.push(rec),
        }
        self.save(&records);
    }

    fn forget(&self, key: &str) {
        let mut records = lock(&self.records);
        records.retain(|r| r.key != key);
        self.save(&records);
    }

    fn git(&self) -> Result<Arc<Git>, ErrorObject> {
        (self.git)()
    }

    /// Run `f` on a blocking thread.
    async fn blocking<T, F>(f: F) -> Result<T, ErrorObject>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, ErrorObject> + Send + 'static,
    {
        tokio::task::spawn_blocking(f)
            .await
            .map_err(|e| ErrorObject::internal(format!("git task failed: {e}")))?
    }

    /// The workspaces open on the folder `dir` (the first root in it).
    async fn workspaces_in(&self, dir: &Path) -> Result<Vec<WorkspaceId>, ErrorObject> {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        Ok(self
            .workspaces
            .list()
            .await?
            .workspaces
            .into_iter()
            .filter(|w| {
                w.roots
                    .first()
                    .is_some_and(|r| Path::new(&r.path).starts_with(&dir))
            })
            .map(|w| w.id)
            .collect())
    }

    async fn open_workspace(&self, path: &str, label: &str) -> Result<WorkspaceId, ErrorObject> {
        Ok(self
            .workspaces
            .open_workspace(OpenParams {
                path: Some(path.to_owned()),
                name: Some(label.to_owned()),
                ..OpenParams::default()
            })
            .await?
            .id)
    }

    /// The first clone of `id`'s repository (or of its fork) that is on
    /// disk: its root's folder.
    async fn clone_dir(
        &self,
        id: &ChangeRef,
        head_repo: Option<&RepoRef>,
    ) -> Result<PathBuf, ErrorObject> {
        self.inbox.refresh_local().await;
        let projects = self.inbox.clones_of(&id.repo, head_repo);
        let list = self.workspaces.list().await?.workspaces;
        for p in projects {
            let dir = list
                .iter()
                .filter(|w| w.id == p.workspace)
                .flat_map(|w| &w.roots)
                .find(|r| r.id == p.root)
                .map(|r| PathBuf::from(&r.path));
            if let Some(dir) = dir.filter(|d| d.is_dir()) {
                return Ok(dir);
            }
        }
        Err(not_cloned(&id.repo))
    }

    // ---- checkout ---------------------------------------------------------------

    /// `prs/checkout`.
    pub async fn checkout(&self, p: pm::CheckoutParams) -> Result<pm::CheckoutResult, ErrorObject> {
        let id = githost_id(&p.id)?;
        let _op = self.ops.lock().await;
        let key = change_key(&id);
        // The one worktree this change request already has.
        if let Some(rec) = self.record(&key) {
            if Path::new(&rec.path).is_dir() {
                let workspace = self
                    .open_workspace(&rec.path, &workspace_label(id.number, &rec.title))
                    .await?;
                let mut rec = rec;
                rec.workspace = workspace.clone();
                let worktree = PrWorktree {
                    workspace,
                    path: rec.path.clone(),
                    branch: rec.branch.clone(),
                };
                self.put(rec);
                return Ok(pm::CheckoutResult {
                    worktree,
                    created: false,
                });
            }
            // Its folder is gone (removed by hand): make it again.
            self.forget(&key);
        }
        let reason = p.reason.unwrap_or_default();
        tracing::info!(change = %id, ?reason, "checking out a change request locally");
        self.emit(
            &p.id,
            Phase::Started,
            format!("Checking out #{} locally…", id.number),
        );
        match self.create(&id, &key).await {
            Ok(result) => {
                self.emit(
                    &p.id,
                    Phase::Done,
                    format!("#{} is checked out locally", id.number),
                );
                self.refresh_states().await;
                Ok(result)
            }
            Err(e) => {
                self.emit(
                    &p.id,
                    Phase::Failed,
                    format!("Could not check out #{}: {}", id.number, e.message),
                );
                Err(e)
            }
        }
    }

    async fn create(&self, id: &ChangeRef, key: &str) -> Result<pm::CheckoutResult, ErrorObject> {
        let git = self.git()?;
        let (title, head_repo) = match self.inbox.change_info(id) {
            Some(info) => (info.title, info.head_repo),
            None => {
                let host = self.inbox.host_of(&id.repo).ok_or_else(|| {
                    ErrorObject::new(
                        codes::UNKNOWN_CODE_HOST,
                        format!("not signed in to {} on {}", id.repo.host, id.repo.provider),
                    )
                })?;
                let d = host.change(id).await.map_err(|e| host_error(&e))?;
                (d.summary.title, d.head_repo)
            }
        };
        let host = self.inbox.host_of(&id.repo).ok_or_else(|| {
            ErrorObject::new(
                codes::UNKNOWN_CODE_HOST,
                format!("not signed in to {} on {}", id.repo.host, id.repo.provider),
            )
        })?;
        let src = host.head_refspec(id).ok_or_else(|| {
            ErrorObject::new(
                codes::UNSUPPORTED,
                format!(
                    "{} can't check a change request out locally",
                    id.repo.provider
                ),
            )
        })?;
        let clone = self.clone_dir(id, head_repo.as_ref()).await?;
        let branch = branch_name(id.number, &title);
        let path = self.dir.join(folder_name(id, key));
        let wanted = id.repo.remote_key();
        let number = id.number;
        let repo_ref = id.repo.clone();
        let (path, remote, sha) = Self::blocking({
            let (branch, path) = (branch.clone(), path.clone());
            move || {
                let repo = git.open(&clone).map_err(crate::git::error)?;
                let Some(remote) = remote_of(&repo, &wanted).map_err(crate::git::error)? else {
                    // Cloned as a fork only: the change's refs are in the
                    // base repository, which this clone has no remote for.
                    return Err(not_cloned(&repo_ref));
                };
                let sha = repo
                    .fetch_ref(&remote, &src, &tracking_ref(&remote, number))
                    .map_err(crate::git::error)?;
                std::fs::create_dir_all(path.parent().unwrap_or(&path))
                    .map_err(|e| ErrorObject::new(codes::IO_ERROR, e.to_string()))?;
                // A worktree already registered at the path (the index was
                // lost): adopt it.
                let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
                let adopted = path.exists()
                    && repo
                        .worktrees()
                        .map_err(crate::git::error)?
                        .iter()
                        .any(|w| w.path == canonical);
                let made = if adopted {
                    canonical
                } else {
                    repo.add_worktree(&branch, Some(&sha), Some(&path))
                        .map_err(crate::git::error)?
                        .path
                };
                // A branch left from an earlier checkout may be behind, or
                // (after a force push) on commits the change no longer has.
                let moved = (|| -> Result<(), GitError> {
                    let wt = git.open(&made)?;
                    if wt.head_commit()?.as_deref() == Some(sha.as_str()) {
                        return Ok(());
                    }
                    match wt.fast_forward_to(&sha) {
                        Err(e) if e.kind == GitErrorKind::Diverged => wt.reset_keep_to(&sha),
                        other => other,
                    }
                })();
                if let Err(e) = moved {
                    let e = crate::git::error(e);
                    if !adopted {
                        // Leave no half-made worktree for the next try to
                        // adopt.
                        let _ = repo.remove_worktree(&made, true);
                    }
                    return Err(e);
                }
                Ok((made, remote, sha))
            }
        })
        .await?;
        let shown = path.to_string_lossy().into_owned();
        let workspace = self
            .open_workspace(&shown, &workspace_label(id.number, &title))
            .await?;
        let wt_branch = {
            let (git, path) = (self.git()?, path.clone());
            Self::blocking(move || {
                Ok(git
                    .open(&path)
                    .ok()
                    .and_then(|r| r.head().ok())
                    .and_then(|h| h.branch))
            })
            .await?
            .unwrap_or(branch)
        };
        self.put(Record {
            key: key.to_owned(),
            id: crate::inbox::protocol_change_ref(id),
            title,
            path: shown.clone(),
            branch: wt_branch.clone(),
            remote,
            workspace: workspace.clone(),
            head_sha: sha,
            ended_at: None,
            created_at: self.inbox.now_ms(),
        });
        Ok(pm::CheckoutResult {
            worktree: PrWorktree {
                workspace,
                path: shown,
                branch: wt_branch,
            },
            created: true,
        })
    }

    // ---- state ------------------------------------------------------------------

    /// The head commit the inbox last saw for `rec`'s change request, else
    /// the one fetched.
    fn head_of(&self, rec: &Record) -> Option<String> {
        let id = githost_id(&rec.id).ok()?;
        Some(
            self.inbox
                .change_info(&id)
                .map_or_else(|| rec.head_sha.clone(), |i| i.head_sha),
        )
    }

    /// `prs/localState`.
    pub async fn local_state(&self, p: pm::PrParams) -> Result<LocalState, ErrorObject> {
        let id = githost_id(&p.id)?;
        let Some(rec) = self.record(&change_key(&id)) else {
            return Ok(LocalState::None);
        };
        let git = self.git()?;
        let head = self.head_of(&rec);
        Self::blocking(move || Ok(compute_state(&git, Path::new(&rec.path), head.as_deref()))).await
    }

    /// Work out every worktree's state and give them to the inbox's rows.
    /// A record whose folder is gone (removed by hand) is forgotten.
    pub async fn refresh_states(&self) {
        let Ok(git) = self.git() else {
            return;
        };
        let records: Vec<Record> = lock(&self.records).clone();
        let mut managed = HashMap::new();
        let mut gone = Vec::new();
        for rec in records {
            if !Path::new(&rec.path).is_dir() {
                gone.push(rec.key.clone());
                continue;
            }
            let head = self.head_of(&rec);
            let (g, path) = (Arc::clone(&git), rec.path.clone());
            let state = tokio::task::spawn_blocking(move || {
                compute_state(&g, Path::new(&path), head.as_deref())
            })
            .await
            .unwrap_or(LocalState::None);
            if state != LocalState::None {
                managed.insert(
                    rec.key,
                    Managed {
                        workspace: rec.workspace,
                        path: rec.path,
                        branch: rec.branch,
                        state,
                    },
                );
            }
        }
        for key in gone {
            self.forget(&key);
        }
        self.inbox.set_managed(managed);
    }

    // ---- update -----------------------------------------------------------------

    /// `prs/updateWorktree`.
    pub async fn update(&self, p: pm::PrParams) -> Result<pm::UpdateResult, ErrorObject> {
        let id = githost_id(&p.id)?;
        let _op = self.ops.lock().await;
        let key = change_key(&id);
        let Some(mut rec) = self.record(&key).filter(|r| Path::new(&r.path).is_dir()) else {
            return Err(ErrorObject::new(
                codes::PR_NO_WORKTREE,
                format!("{id} has no local worktree: check it out first"),
            ));
        };
        let path = PathBuf::from(&rec.path);
        let git = self.git()?;
        // Refuse while there is work in it.
        let dirty = {
            let (git, path) = (Arc::clone(&git), path.clone());
            Self::blocking(move || {
                let repo = git.open(&path).map_err(crate::git::error)?;
                Ok(!repo
                    .worktree_work(&path)
                    .map_err(crate::git::error)?
                    .is_clean())
            })
            .await?
        };
        let workspaces = self.workspaces_in(&path).await?;
        let busy = pm::WorktreeBusy {
            dirty,
            agent_running: self.guards.agent_running(&workspaces, &path),
            unsaved_buffers: self.guards.unsaved(&workspaces),
        };
        if busy != pm::WorktreeBusy::default() {
            let why = [
                (busy.dirty, "it has uncommitted changes"),
                (busy.agent_running, "an agent is running in it"),
                (busy.unsaved_buffers, "a buffer has unsaved edits"),
            ]
            .iter()
            .filter(|(on, _)| *on)
            .map(|(_, w)| *w)
            .collect::<Vec<_>>()
            .join(", ");
            return Err(ErrorObject::new(
                codes::PR_WORKTREE_BUSY,
                format!("#{} can't be updated: {why}", id.number),
            )
            .with_data(busy));
        }
        let host = self.inbox.host_of(&id.repo).ok_or_else(|| {
            ErrorObject::new(
                codes::UNKNOWN_CODE_HOST,
                format!("not signed in to {} on {}", id.repo.host, id.repo.provider),
            )
        })?;
        let src = host
            .head_refspec(&id)
            .ok_or_else(|| ErrorObject::new(codes::UNSUPPORTED, "this provider has no head ref"))?;
        self.emit(
            &p.id,
            Phase::Started,
            format!("Updating #{} locally…", id.number),
        );
        let (remote, number) = (rec.remote.clone(), id.number);
        let last_head = rec.head_sha.clone();
        let result = Self::blocking({
            let path = path.clone();
            move || {
                let wt = git.open(&path).map_err(crate::git::error)?;
                let previous = wt
                    .head_commit()
                    .map_err(crate::git::error)?
                    .unwrap_or_default();
                let head = wt
                    .fetch_ref(&remote, &src, &tracking_ref(&remote, number))
                    .map_err(crate::git::error)?;
                if head != previous {
                    match wt.fast_forward_to(&head) {
                        Ok(()) => {}
                        // The author rewrote history, and the worktree has
                        // no commits of its own (it is where the last fetch
                        // left it, and it was clean): follow the new head.
                        Err(e) if e.kind == GitErrorKind::Diverged && previous == last_head => {
                            wt.reset_keep_to(&head).map_err(crate::git::error)?;
                        }
                        Err(e) if e.kind == GitErrorKind::Diverged => {
                            return Err(ErrorObject::new(
                                codes::GIT_DIVERGED,
                                "The worktree has commits the change request doesn't: update it by hand",
                            ));
                        }
                        Err(e) => return Err(crate::git::error(e)),
                    }
                }
                Ok((previous, head))
            }
        })
        .await;
        let (previous_sha, head_sha) = match result {
            Ok(r) => r,
            Err(e) => {
                self.emit(
                    &p.id,
                    Phase::Failed,
                    format!("Could not update #{}: {}", id.number, e.message),
                );
                return Err(e);
            }
        };
        rec.head_sha.clone_from(&head_sha);
        let worktree = PrWorktree {
            workspace: rec.workspace.clone(),
            path: rec.path.clone(),
            branch: rec.branch.clone(),
        };
        self.put(rec);
        self.emit(
            &p.id,
            Phase::Updated,
            format!("#{} is up to date locally", id.number),
        );
        self.refresh_states().await;
        Ok(pm::UpdateResult {
            worktree,
            previous_sha,
            head_sha,
        })
    }

    // ---- upkeep -----------------------------------------------------------------

    /// After a poll: refresh the states, then clean up the worktrees of
    /// change requests that ended long enough ago. See the module docs.
    pub async fn maintain(&self) {
        let _op = self.ops.lock().await;
        self.refresh_states().await;
        let now = self.inbox.now_ms();
        let grace_ms =
            i64::try_from((self.grace_h)().saturating_mul(3_600_000)).unwrap_or(i64::MAX);
        let records: Vec<Record> = lock(&self.records).clone();
        let mut removed = false;
        for rec in records {
            let Ok(id) = githost_id(&rec.id) else {
                continue;
            };
            let ended_at = match self.ended(&id, &rec, now).await {
                Some(at) => at,
                None => {
                    if rec.ended_at.is_some() {
                        // Reopened.
                        let mut r = rec.clone();
                        r.ended_at = None;
                        self.put(r);
                    }
                    continue;
                }
            };
            if rec.ended_at != Some(ended_at) {
                let mut r = rec.clone();
                r.ended_at = Some(ended_at);
                self.put(r);
            }
            if now - ended_at >= grace_ms && self.remove(&rec).await {
                self.emit(
                    &rec.id,
                    Phase::Removed,
                    format!(
                        "#{} is merged or closed: its local worktree was removed",
                        rec.id.number
                    ),
                );
                removed = true;
            }
        }
        if removed {
            self.refresh_states().await;
        }
    }

    /// When `id` was first seen no longer open; `None` while it is open (or
    /// can't be told).
    async fn ended(&self, id: &ChangeRef, rec: &Record, now: i64) -> Option<i64> {
        if let Some(info) = self.inbox.change_info(id)
            && info.open
        {
            return None;
        }
        if let Some(at) = rec.ended_at {
            // Already noted; the grace period runs from then.
            return Some(at);
        }
        let host = self.inbox.host_of(&id.repo)?;
        match host.change(id).await {
            Ok(d) if d.summary.state != ChangeState::Open => Some(now),
            Ok(_) => None,
            Err(e) => {
                tracing::debug!(change = %id, error = %e, "cannot tell whether a change request ended");
                None
            }
        }
    }

    /// Remove `rec`'s worktree through git's safe removal. `true` when it
    /// is gone.
    async fn remove(&self, rec: &Record) -> bool {
        let path = PathBuf::from(&rec.path);
        let Ok(git) = self.git() else {
            return false;
        };
        let workspaces = self.workspaces_in(&path).await.unwrap_or_default();
        if self.guards.agent_running(&workspaces, &path) || self.guards.unsaved(&workspaces) {
            return false;
        }
        let target = path.clone();
        let removal = Self::blocking(move || {
            let repo = git.open(&target).map_err(crate::git::error)?;
            // Never forced, never unlocking: work and locks keep it.
            repo.remove_worktree_with(&target, false, false)
                .map_err(crate::git::error)
        })
        .await;
        match removal {
            Ok(Removal::Removed) => {
                for ws in workspaces {
                    if let Err(e) = self.workspaces.remove(WorkspaceParams { id: ws }).await {
                        tracing::debug!(error = %e.message, "cannot forget a removed worktree's workspace");
                    }
                }
                self.forget(&rec.key);
                true
            }
            Ok(Removal::HasWork(_)) => false,
            Err(e) => {
                tracing::debug!(change = %rec.key, error = %e.message, "keeping a worktree");
                false
            }
        }
    }

    /// Run the upkeep after each poll of the inbox until `shutdown`.
    pub fn spawn(self: &Arc<Self>, shutdown: CancellationToken) {
        let svc = Arc::clone(self);
        let mut polls = self.inbox.polls();
        tokio::spawn(async move {
            svc.maintain().await;
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    changed = polls.changed() => {
                        if changed.is_err() {
                            break;
                        }
                        svc.maintain().await;
                    }
                }
            }
        });
    }
}

fn not_cloned(repo: &RepoRef) -> ErrorObject {
    ErrorObject::new(
        codes::PR_NOT_CLONED,
        format!(
            "{repo} is not cloned here. Clone {repo} first, then check the change request out."
        ),
    )
    .with_data(im::RepoRef {
        provider: repo.provider.as_str().to_owned(),
        host: repo.host.clone(),
        owner: repo.owner.clone(),
        name: repo.name.clone(),
    })
}

/// Walkthroughs published in a change request's worktree are linked to it
/// (#109).
impl crate::walkthroughs::PrIndex for PrWorktrees {
    fn change_of(&self, workspace: &WorkspaceId, root: &Path) -> Option<im::ChangeRef> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        lock(&self.records)
            .iter()
            .find(|r| &r.workspace == workspace || root.starts_with(&r.path))
            .map(|r| r.id.clone())
    }

    fn open_change_of_branch(
        &self,
        workspace: &WorkspaceId,
        branch: &str,
    ) -> Option<im::ChangeRef> {
        self.inbox
            .snapshot()
            .sections
            .into_iter()
            .flat_map(|s| s.rows)
            .find(|r| {
                r.state == im::ChangeState::Open
                    && r.head_ref.as_deref() == Some(branch)
                    && r.local
                        .as_ref()
                        .is_some_and(|l| l.projects.iter().any(|p| &p.workspace == workspace))
            })
            .map(|r| r.id)
    }

    fn worktree_of(&self, change: &im::ChangeRef) -> Option<PrWorktree> {
        let key = change_key(&githost_id(change).ok()?);
        self.record(&key)
            .filter(|r| Path::new(&r.path).is_dir())
            .map(|r| PrWorktree {
                workspace: r.workspace,
                path: r.path,
                branch: r.branch,
            })
    }
}

/// The daemon's PR worktrees over `inbox`, with the upkeep running.
pub fn open(
    ctx: &crate::DaemonContext,
    inbox: Arc<InboxService>,
    workspaces: Arc<WorkspaceService>,
    settings: Arc<crate::settings::SettingsService>,
    guards: Arc<dyn Guards>,
) -> Arc<PrWorktrees> {
    let svc = PrWorktrees::new(PrWorktreeConfig {
        inbox,
        workspaces,
        git: git_from(&ctx.registries),
        guards,
        grace_h: Arc::new(move || {
            settings
                .set_value(None, GRACE_SETTING)
                .and_then(|v| v.as_u64())
                .unwrap_or(DEFAULT_GRACE_H)
        }),
        dir: ctx.data.root().join("pr-worktrees"),
    });
    svc.spawn(ctx.shutdown.clone());
    svc
}

/// Register `prs/*` on `router`.
pub fn register(router: Router, svc: Arc<PrWorktrees>) -> Router {
    let checkout = Arc::clone(&svc);
    let state = Arc::clone(&svc);
    let update = Arc::clone(&svc);
    router
        .method_with::<pm::Checkout, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&checkout);
            async move { svc.checkout(p).await }
        })
        .method_with::<pm::LocalStateOf, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&state);
            async move { svc.local_state(p).await }
        })
        .method_with::<pm::UpdateWorktree, _, _>(Access::daemon(), move |_, p| {
            let svc = Arc::clone(&update);
            async move { svc.update(p).await }
        })
        .topic_with::<pm::Progress, _, _>(Access::daemon(), move |_, (), _| {
            std::future::ready(svc.progress())
        })
}
