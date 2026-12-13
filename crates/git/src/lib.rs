// SPDX-License-Identifier: Apache-2.0

//! `coqo.git`: everyday git (PLAN §7.7, issue #91).
//!
//! [`register`] provides the [`Git`] service (`coqo.git@1`) at daemon
//! startup; the daemon's `git/*` methods resolve it on every call.
//!
//! - **Reads** use [`gix`]: [`Repo::status`], [`Repo::diff`],
//!   [`Repo::changed_files`], [`Repo::blame`], [`Repo::log`],
//!   [`Repo::branches`] and [`Repo::stashes`].
//! - **Writes** run the user's `git` (hooks, config and credentials apply as
//!   in a terminal): [`Repo::stage`], [`Repo::unstage`] (whole files, or
//!   chosen lines through `git apply --cached`), [`Repo::discard`] and
//!   [`Repo::discard_lines`] (back to the index version; untracked files
//!   are refused, the daemon moves them to the trash), [`Repo::commit`],
//!   [`Repo::create_branch`], [`Repo::switch_branch`], the stash
//!   operations, and worktrees ([`Repo::worktrees`], [`Repo::add_worktree`]
//!   and [`Repo::remove_worktree`], which never forces).
//! - **Network** (ADR 0034), the user's `git` with prompts off and URLs
//!   [redacted](redact): [`Repo::fetch`], [`Repo::pull`] (fast-forward
//!   only unless asked) and [`Repo::push`] (never forced). [`register`]
//!   also registers the `git.pull_mode` and `git.auto_fetch_minutes` settings.
//!
//! **Paths** are relative to the repository's work tree and `/`-separated.
//! A repository opened from a subdirectory reports it as
//! [`Repo::prefix`]. Everything here is blocking; the daemon calls it on
//! blocking threads.
//!
//! **Fidelity:** results match the `git` CLI on the same repository (the
//! tests compare against `git status --porcelain=v2`, `git diff`, `git log`
//! and `git blame --porcelain`), with these choices: status lists untracked
//! files one by one (`-uall`); renames are paired with git's default
//! settings whatever `status.renames` / `diff.renames` say (50% similar, no
//! copies: `git status --renames`, `git diff -M`); work-tree files are read
//! through `.gitattributes` and the clean filters, and `binary` / `-diff`
//! make a file binary, but `textconv` is not run; blame covers committed
//! history only.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

mod blame;
mod cli;
mod diff;
mod history;
mod log;
mod mirror;
mod patch;
mod refs;
mod remote;
mod rename;
mod status;
pub mod testing;
mod worktree;
#[cfg(test)]
mod worktree_tests;

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use coqo_kernel::contrib::{Setting, SettingsSection};
use coqo_kernel::{KernelError, Registries, Service, ServiceVersion};

pub use blame::{Blame, BlameCommit, BlameHunk, IGNORE_REVS_FILE};
pub use cli::Commit;
pub use diff::{ChangedFile, DiffLine, FileDiff, FileSide, Hunk, LineKind, Side};
pub use history::{HistoryOptions, SearchField, SearchOptions};
pub use log::{CommitDetails, EdgeKind, GraphEdge, GraphRow, LogCommit, LogOptions, LogPage};
pub use mirror::{CommitInfo, Mirror, RemoteRefs, TreeEntry};
pub use patch::LineSelection;
pub use refs::{Branch, Stash};
pub use remote::{
    Cloned, Fetched, PullMode, Pulled, PushTarget, Pushed, check_remote_url, is_ssh_url, redact,
};
pub use status::{Change, Conflict, Head, Status, StatusEntry};
pub use worktree::{Removal, Worktree, WorktreeWork};

/// Who provides `coqo.git@1` and the `git` settings.
pub const PROVIDER: &str = "coqo.git";

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// The folder is not in a git work tree (or the repository is bare).
    NotARepository,
    /// A path or revision that does not exist.
    NotFound,
    /// A line selection that does not match the current diff: the file
    /// changed since it was shown. Show the diff again.
    StaleSelection,
    /// What was asked cannot be done this way (a line selection in a binary
    /// file, say).
    Unsupported,
    /// Invalid input (an empty commit message, a bad branch name).
    Invalid,
    /// `git` ran and failed; the message carries what it said.
    Command,
    /// A fetch, pull or push couldn't sign in to the remote (no credential
    /// helper, SSH key or agent that works, and prompts are off).
    Auth,
    /// A fast-forward-only pull found the branch and its upstream diverged;
    /// the message has both counts. Pull with rebase or merge instead.
    Diverged,
    /// The remote rejected a push as not a fast-forward: pull first.
    Rejected,
    /// A merge, rebase, cherry-pick or revert is in progress, or there are
    /// unmerged paths: a pull would make it worse.
    InProgress,
    /// Anything else (I/O, a corrupt object).
    Other,
}

/// An error of a git operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitError {
    /// What went wrong.
    pub kind: ErrorKind,
    /// For people.
    pub message: String,
}

impl GitError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn other(e: impl fmt::Display) -> Self {
        Self::new(ErrorKind::Other, e.to_string())
    }
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GitError {}

/// The result of a git operation.
pub type Result<T, E = GitError> = std::result::Result<T, E>;

/// How the `Git` service runs `git`.
#[derive(Clone, Debug)]
pub struct GitOptions {
    /// The `git` executable (default `git`, found on `PATH`).
    pub program: PathBuf,
}

impl Default for GitOptions {
    fn default() -> Self {
        Self {
            program: PathBuf::from("git"),
        }
    }
}

/// The `coqo.git@1` service: opens repositories.
#[derive(Debug, Default)]
pub struct Git {
    options: GitOptions,
}

impl Service for Git {
    const ID: &'static str = "coqo.git";
    const VERSION: ServiceVersion = ServiceVersion::new(1, 0);
}

impl Git {
    /// The service, running `git` as `options` say.
    pub fn new(options: GitOptions) -> Self {
        Self { options }
    }

    /// The repository whose work tree contains `dir`.
    pub fn open(&self, dir: &Path) -> Result<Repo> {
        Repo::open(dir, self.options.clone())
    }
}

/// A repository with a work tree, opened from a folder in it.
pub struct Repo {
    repo: gix::Repository,
    workdir: PathBuf,
    prefix: String,
    options: GitOptions,
}

impl fmt::Debug for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Repo")
            .field("workdir", &self.workdir)
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

impl Repo {
    fn open(dir: &Path, options: GitOptions) -> Result<Self> {
        let dir = dir
            .canonicalize()
            .map_err(|e| GitError::new(ErrorKind::NotFound, format!("{}: {e}", dir.display())))?;
        let repo = gix::discover(&dir).map_err(|e| {
            GitError::new(
                ErrorKind::NotARepository,
                format!("{} is not in a git repository: {e}", dir.display()),
            )
        })?;
        let workdir = repo
            .workdir()
            .ok_or_else(|| {
                GitError::new(
                    ErrorKind::NotARepository,
                    format!("{} is in a bare repository", dir.display()),
                )
            })?
            .canonicalize()
            .map_err(GitError::other)?;
        let prefix = dir
            .strip_prefix(&workdir)
            .ok()
            .and_then(|p| p.to_str())
            .map(|p| p.replace(std::path::MAIN_SEPARATOR, "/"))
            .unwrap_or_default();
        Ok(Self {
            repo,
            workdir,
            prefix,
            options,
        })
    }

    /// The work tree's top folder (canonical).
    pub fn workdir(&self) -> &Path {
        &self.workdir
    }

    /// The repository's git directory (`.git`, or the worktree's own under
    /// `.git/worktrees/` for a linked worktree).
    pub fn git_dir(&self) -> &Path {
        self.repo.git_dir()
    }

    /// The directory refs, objects and the stash live in, shared by linked
    /// worktrees (the same as [`git_dir`](Self::git_dir) otherwise).
    pub fn common_dir(&self) -> &Path {
        self.repo.common_dir()
    }

    /// Where the folder it was opened from is, relative to the work tree
    /// (`""` at the top).
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    pub(crate) fn gix(&self) -> &gix::Repository {
        &self.repo
    }
}

/// Whether `dir` is a git directory: a repository's `.git` folder, a bare
/// repository (`.bare` in the bare-repository-and-worktrees layout), or a
/// linked worktree's own folder under `worktrees/`, by what is in it
/// (`HEAD`, `objects`, `refs`). A work tree's top folder isn't one.
pub fn is_git_dir(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) && gix::discover::is_git(dir).is_ok()
}

/// The folder `core.hooksPath` points git's hooks at, for the repository
/// `dir` is in, made absolute: a relative one is from the work tree's top
/// (the git dir of a bare repository), where git runs hooks. `None` when it
/// isn't set, isn't from a trusted config file, or `dir` is in no
/// repository.
pub fn hooks_path(dir: &Path) -> Option<PathBuf> {
    let repo = gix::discover(dir).ok()?;
    let path = repo
        .config_snapshot()
        .trusted_path("core.hooksPath")
        .ok()??;
    if path.is_absolute() {
        return Some(path);
    }
    let base = repo.workdir().unwrap_or_else(|| repo.git_dir());
    Some(base.join(path))
}

/// Check a repository-relative path: `/`-separated, relative, no `.` or
/// `..` components, no `.git`.
pub fn check_path(path: &str) -> Result<()> {
    let bad = path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == ".." || c.eq_ignore_ascii_case(".git"));
    if bad {
        return Err(GitError::new(
            ErrorKind::Invalid,
            format!("not a repository-relative path: {path:?}"),
        ));
    }
    Ok(())
}

/// `git.pull_mode`: `ff-only` (default), `rebase` or `merge`.
pub const PULL_MODE: &str = "git.pull_mode";
/// `git.auto_fetch_minutes`: fetch every n minutes; `0` (default) is off.
pub const AUTO_FETCH_MINUTES: &str = "git.auto_fetch_minutes";

/// `git.update_base_on_new_worktree`: the New worktree form's "Pull <base>
/// first" starts ticked (#1305). On by default.
pub const UPDATE_BASE_ON_NEW_WORKTREE: &str = "git.update_base_on_new_worktree";

/// `git.commit_message_prompt`: how the agent writes the commit message
/// Draft suggests.
pub const COMMIT_MESSAGE_PROMPT: &str = "git.commit_message_prompt";
/// The built-in commit-message guidance: the default of
/// [`COMMIT_MESSAGE_PROMPT`], and what the drafter falls back to when the
/// setting is empty. Defined in the protocol crate so the UI can use it
/// without linking this crate.
pub use coqo_protocol::methods::settings::DEFAULT_COMMIT_MESSAGE_PROMPT;
/// `git.pr_description_prompt`: how the agent writes a pull request's title
/// and description in the Git pane's "Create pull request" form (#756).
pub const PR_DESCRIPTION_PROMPT: &str = "git.pr_description_prompt";
/// The built-in pull-request guidance: the default of
/// [`PR_DESCRIPTION_PROMPT`] and the drafter's fallback.
pub use coqo_protocol::methods::settings::DEFAULT_PR_DESCRIPTION_PROMPT;

/// Registers the `git` settings and provides [`Git`], running `git` as
/// `options` say. Called once, at daemon startup.
pub fn register(registries: &Registries, options: GitOptions) -> Result<(), KernelError> {
    let cx = registries.registrar(PROVIDER.parse()?);
    cx.register_settings(
        SettingsSection::new("git".parse()?, "Git")
            .with_description("Fetching, pulling and pushing, through your own git.")
            .with_order(35),
        [
            Setting::enumeration(
                PULL_MODE.parse()?,
                "Pull",
                ["ff-only", "rebase", "merge"],
                "ff-only",
            )
            .with_description(
                "Fast-forward only never makes a merge commit or rewrites your \
                 commits; when the branch has diverged, Coqo asks which to do.",
            ),
            Setting::integer(AUTO_FETCH_MINUTES.parse()?, "Fetch every n minutes", 0)
                .with_description("0 is off. Fetching uses the network and your git credentials.")
                .with_bounds(Some(0.), Some(1440.)),
            Setting::boolean(
                UPDATE_BASE_ON_NEW_WORKTREE.parse()?,
                "Pull the base before a new worktree",
                true,
            )
            .with_description(
                "A new worktree's branch starts from its base's latest commit on the remote. \
                 The New worktree form can turn it off for one worktree.",
            ),
            Setting::text(
                COMMIT_MESSAGE_PROMPT.parse()?,
                "Commit message instructions",
                DEFAULT_COMMIT_MESSAGE_PROMPT,
            )
            .with_description(
                "How the agent writes the commit message Draft suggests. Coqo adds the \
                 staged diff and the recent commits, and asks for the message only.",
            ),
            Setting::text(
                PR_DESCRIPTION_PROMPT.parse()?,
                "Pull request instructions",
                DEFAULT_PR_DESCRIPTION_PROMPT,
            )
            .with_description(
                "How the agent writes a pull request's title and description in Create pull \
                 request. Coqo adds the branch's commits and diff, and asks for the title \
                 and the description only.",
            ),
        ],
    )?;
    cx.provide::<Git>(Arc::new(Git::new(options)));
    Ok(())
}
