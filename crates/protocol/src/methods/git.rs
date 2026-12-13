// SPDX-License-Identifier: Apache-2.0

//! `git/*`: everyday git on a workspace root's repository (PLAN §7.7), from
//! the `coqo.git` service.
//!
//! Every method names a workspace root; the daemon opens the git
//! repository whose work tree contains it. **Paths are relative to the
//! repository's work tree**, `/`-separated (`git status` paths), not to the
//! root: [`StatusResult::repo`] says where the root is within the work tree
//! ([`RepoInfo::prefix`]), so a file tree can map them.
//!
//! - Reads: [`Status`], [`Diff`] (one file's hunks between two
//!   [`DiffSide`]s), [`DiffFiles`] (which files differ), [`Blame`] (the
//!   user's `git blame`, `.git-blame-ignore-revs` honoured),
//!   [`CommitDetails`], [`Log`] (paged, with graph lanes; or a file's or
//!   lines' history, through the user's `git`), [`Branches`],
//!   [`StashList`].
//! - Writes, through the user's `git`: [`Stage`] and [`Unstage`] (whole
//!   files, or chosen lines of one file via `git apply --cached`),
//!   [`Discard`] (back to the index version; untracked files to the
//!   trash), [`Commit`], [`SwitchBranch`], [`CreateBranch`], [`StashPush`],
//!   [`StashPop`], [`StashApply`], [`StashDrop`].
//! - Renames are paired as `git status` and `git diff -M` pair them with
//!   default settings ([`FileChange::Renamed`] with an `origPath`), and
//!   work-tree files are read through `.gitattributes` (eol, filters;
//!   `binary` and `-diff` make a diff binary).
//! - Network (ADR 0034), through the user's `git` with prompts off:
//!   [`Fetch`], [`Pull`] (fast-forward only unless a [`PullMode`] says
//!   otherwise) and [`Push`] (never forced; `-u` for a branch without an
//!   upstream). One runs at a time per repository. Errors name remotes,
//!   never their URLs, and userinfo is redacted from git's output:
//!   [`GIT_AUTH_FAILED`](super::codes::GIT_AUTH_FAILED),
//!   [`GIT_DIVERGED`](super::codes::GIT_DIVERGED),
//!   [`GIT_PUSH_REJECTED`](super::codes::GIT_PUSH_REJECTED),
//!   [`GIT_IN_PROGRESS`](super::codes::GIT_IN_PROGRESS).
//! - Worktrees (ADR 0028): [`Worktrees`], [`AddWorktree`] (which opens a
//!   workspace on the new one) and [`RemoveWorktree`] (never forced, never
//!   the main worktree).
//! - [`Changes`]: what may have changed (work tree, index, `HEAD`, refs,
//!   stash), from the workspace watcher and a watch on the git directory.
//!   Events carry no data: fetch again what the view shows.
//!
//! Errors: [`NOT_A_REPOSITORY`](super::codes::NOT_A_REPOSITORY),
//! [`STALE_SELECTION`](super::codes::STALE_SELECTION),
//! [`GIT_FAILED`](super::codes::GIT_FAILED) (with git's own message),
//! [`NOT_FOUND`](super::codes::NOT_FOUND) for unknown paths and
//! revisions, and `INVALID_PARAMS`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::workspace::{RootId, WorkspaceId, WorkspaceInfo};
use crate::method::{Method, Topic};

/// Params naming a workspace root, whose repository the method acts on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RepoParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root; its repository is the one whose work tree contains it.
    pub root: RootId,
}

/// Where a root's repository is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RepoInfo {
    /// The work tree's top folder, absolute.
    pub workdir: String,
    /// The root's path within the work tree (`""` when the root is the
    /// top). A git path `p` is the root-relative path `p` minus
    /// `prefix + "/"`.
    pub prefix: String,
}

/// How a path changed on one side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum FileChange {
    /// New (staged), or added with `--intent-to-add` (unstaged).
    Added,
    /// Contents or the executable bit changed.
    Modified,
    /// Gone.
    Deleted,
    /// It became another kind of entry (a file became a symlink).
    TypeChanged,
    /// Not tracked (unstaged only).
    Untracked,
    /// Moved from another path (`origPath`), with contents at least 50%
    /// the same: `git status` and `git diff -M` with git's default
    /// settings. Staged: deleted from `HEAD` and added to the index;
    /// unstaged: deleted from the work tree and added with
    /// `--intent-to-add`.
    Renamed,
}

impl FileChange {
    /// The `git status --short` letter: `A`, `M`, `D`, `T`, `?` or `R`.
    pub fn letter(self) -> char {
        match self {
            FileChange::Added => 'A',
            FileChange::Modified => 'M',
            FileChange::Deleted => 'D',
            FileChange::TypeChanged => 'T',
            FileChange::Untracked => '?',
            FileChange::Renamed => 'R',
        }
    }
}

/// An unmerged path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Conflict {
    /// `DD`.
    BothDeleted,
    /// `AU`.
    AddedByUs,
    /// `UD`.
    DeletedByThem,
    /// `UA`.
    AddedByThem,
    /// `DU`.
    DeletedByUs,
    /// `AA`.
    BothAdded,
    /// `UU`.
    BothModified,
}

/// One changed path of [`Status`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StatusEntry {
    /// Repository-relative. An untracked folder git does not look into (a
    /// nested repository) ends in `/`.
    pub path: String,
    /// `HEAD` → index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<FileChange>,
    /// Index → work tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unstaged: Option<FileChange>,
    /// Set for an unmerged path (then `staged` and `unstaged` are absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<Conflict>,
    /// Where a `renamed` path came from: its path in `HEAD` (staged) or in
    /// the index (unstaged). The old path has no entry of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// For an untracked folder ([`StatusParams::collapse_untracked`]): how
    /// many files are in it, counted on disk (capped at
    /// [`UNTRACKED_COUNT_CAP`]). Absent for a nested repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u32>,
}

/// The most files [`StatusEntry::files`] counts in one folder.
pub const UNTRACKED_COUNT_CAP: u32 = 100_000;

impl StatusEntry {
    /// One letter for a file tree: `U` (conflict), else the unstaged
    /// change's letter, else the staged one's.
    pub fn letter(&self) -> Option<char> {
        if self.conflict.is_some() {
            return Some('U');
        }
        self.unstaged.or(self.staged).map(FileChange::letter)
    }
}

/// Where `HEAD` is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Head {
    /// The branch's short name; absent when `HEAD` is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit; absent on a branch with no commits yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oid: Option<String>,
    /// The branch's upstream, such as `origin/main`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// Commits the upstream lacks.
    pub ahead: u32,
    /// Commits on the upstream the branch lacks.
    pub behind: u32,
}

/// Result of [`Status`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct StatusResult {
    /// Where the repository is.
    pub repo: RepoInfo,
    /// Where `HEAD` is.
    pub head: Head,
    /// Changed paths, sorted. Untracked files are listed one by one;
    /// ignored files are not listed; renames show as a deletion and an
    /// addition.
    pub entries: Vec<StatusEntry>,
}

/// One side of a diff.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum DiffSide {
    /// The files on disk: `"worktree"`.
    Worktree,
    /// The index (what the next commit gets): `"index"`.
    Index,
    /// A revision: `{"rev": "HEAD"}`, a branch, a commit id, `main~2`, …
    Rev(String),
}

impl DiffSide {
    /// `HEAD`.
    pub fn head() -> Self {
        DiffSide::Rev("HEAD".to_owned())
    }
}

/// Params of [`Diff`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiffParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// The file, repository-relative: its path on the new side.
    pub path: String,
    /// Its path on the old side, for a rename ([`ChangedFile::orig_path`],
    /// [`StatusEntry::orig_path`]). Default: `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// The old side. Unstaged changes: `index` → `worktree`; staged ones:
    /// `{"rev": "HEAD"}` → `index`.
    pub base: DiffSide,
    /// The new side.
    pub head: DiffSide,
    /// Lines of context around changes (default 3, at most 10 000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
}

/// A file as one diff side has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FileSide {
    /// Git's mode: `33188` (`0o100644`), `33261` (`0o100755`), `40960`
    /// (`0o120000`, a symlink) or `57344` (`0o160000`, a submodule).
    pub mode: u32,
    /// The blob id; absent for a work-tree file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oid: Option<String>,
}

/// What a diff line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum LineKind {
    /// On both sides.
    Context,
    /// Only on the new side.
    Added,
    /// Only on the old side.
    Removed,
}

/// One line of a [`Hunk`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    /// What it is.
    pub kind: LineKind,
    /// 1-based line on the old side (context and removed lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u32>,
    /// 1-based line on the new side (context and added lines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<u32>,
    /// The text, without its line break.
    pub text: String,
    /// `false` for a last line without a line break ("\ No newline at end
    /// of file").
    pub newline: bool,
}

/// A run of changes with context, as `git diff` groups them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    /// First old line (the one before, when `old_lines` is 0).
    pub old_start: u32,
    /// Old lines in the hunk.
    pub old_lines: u32,
    /// First new line (the one before, when `new_lines` is 0).
    pub new_start: u32,
    /// New lines in the hunk.
    pub new_lines: u32,
    /// The heading after `@@` (the enclosing function, roughly).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// The lines.
    pub lines: Vec<DiffLine>,
}

/// Result of [`Diff`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    /// The file, repository-relative (the new side's path).
    pub path: String,
    /// The old side's path, when it differs (a rename).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// The old side's file; absent for an added file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<FileSide>,
    /// The new side's file; absent for a deleted file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<FileSide>,
    /// Either side is binary (then there are no hunks).
    pub binary: bool,
    /// The changes; empty when the contents are equal.
    pub hunks: Vec<Hunk>,
    /// Added lines.
    pub additions: u32,
    /// Removed lines.
    pub deletions: u32,
}

/// Params of [`DiffFiles`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DiffFilesParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// The old side.
    pub base: DiffSide,
    /// The new side.
    pub head: DiffSide,
}

/// A file that differs, in [`DiffFilesResult`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    /// Repository-relative (the new side's path).
    pub path: String,
    /// `added`, `modified`, `deleted`, `typeChanged` or `renamed`.
    pub change: FileChange,
    /// Where a `renamed` file was on the old side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// Added lines (0 for binary files).
    pub additions: u32,
    /// Removed lines (0 for binary files).
    pub deletions: u32,
    /// Either side is binary.
    pub binary: bool,
}

/// Result of [`DiffFiles`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DiffFilesResult {
    /// The files, sorted by path (`git diff --numstat`). Untracked files
    /// are not on the `worktree` side.
    pub files: Vec<ChangedFile>,
}

/// Lines of one file's diff, by their numbers in it. Choosing a whole hunk
/// is choosing all its removed and added lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LineSelection {
    /// Old-side numbers of removed lines.
    #[serde(default)]
    pub removed: Vec<u32>,
    /// New-side numbers of added lines.
    #[serde(default)]
    pub added: Vec<u32>,
}

/// Params of [`Stage`] and [`Unstage`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct StageParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// Repository-relative paths. With `lines`, exactly one.
    pub paths: Vec<String>,
    /// Only these lines of the file's diff: for [`Stage`] the unstaged
    /// diff (`index` → `worktree`), for [`Unstage`] the staged one
    /// (`HEAD` → `index`), both with 3 lines of context. Lines that are not
    /// in the current diff fail with
    /// [`STALE_SELECTION`](super::codes::STALE_SELECTION).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<LineSelection>,
}

/// Params of [`Discard`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DiscardParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// Repository-relative paths with unstaged changes. With `lines`,
    /// exactly one.
    pub paths: Vec<String>,
    /// Only these lines of the file's unstaged diff (`index` → `worktree`,
    /// 3 lines of context). Lines that are not in the current diff fail
    /// with [`STALE_SELECTION`](super::codes::STALE_SELECTION).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<LineSelection>,
}

/// An untracked file [`Discard`] moved to the trash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct TrashedFile {
    /// Repository-relative, as given.
    pub path: String,
    /// Root-relative: what `fs/restore` takes as `path`.
    pub root_path: String,
    /// What `fs/restore` takes to bring it back (undo), while this daemon
    /// runs; absent when it can't be, and `noRestore` says why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<String>,
    /// Why it can't be restored, for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_restore: Option<String>,
}

/// Result of [`Discard`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct DiscardResult {
    /// The untracked files, moved to the OS trash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trashed: Vec<TrashedFile>,
}

/// Params of [`Commit`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CommitParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// The message. May be empty only when amending (keeps the old one).
    pub message: String,
    /// Amend the last commit instead.
    #[serde(default)]
    pub amend: bool,
}

/// Result of [`Commit`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CommitResult {
    /// The new commit.
    pub oid: String,
    /// Its message's first line.
    pub summary: String,
}

/// A branch, in [`BranchesResult`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Branch {
    /// Short name: `main`, or `origin/main` for a remote branch.
    pub name: String,
    /// A remote-tracking branch.
    pub remote: bool,
    /// `HEAD` is on it.
    pub current: bool,
    /// The commit it points at.
    pub oid: String,
    /// Its upstream (local branches).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// The commit's message's first line.
    pub summary: String,
    /// The commit's time, in Unix seconds.
    pub time: i64,
}

/// Result of [`Branches`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct BranchesResult {
    /// Local branches, then remote ones, each by name.
    pub branches: Vec<Branch>,
}

/// Params of [`SwitchBranch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct SwitchBranchParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// A local branch, or a remote branch's name without the remote (git
    /// then creates a tracking branch).
    pub name: String,
}

/// Params of [`CreateBranch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CreateBranchParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// The new branch.
    pub name: String,
    /// Where it starts (default `HEAD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    /// Switch to it.
    #[serde(default)]
    pub switch: bool,
}

/// A stash entry, in [`StashListResult`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Stash {
    /// `n` of `stash@{n}`.
    pub index: u32,
    /// As `git stash list` shows it: `On main: message`.
    pub message: String,
    /// The stash commit.
    pub oid: String,
    /// When it was made, in Unix seconds.
    pub time: i64,
}

/// Result of [`StashList`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct StashListResult {
    /// Newest (`stash@{0}`) first.
    pub stashes: Vec<Stash>,
}

/// Params of [`StashPush`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StashPushParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// A message (default: git's `WIP on …`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Stash untracked files too.
    #[serde(default)]
    pub include_untracked: bool,
}

/// Result of [`StashPush`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct StashPushResult {
    /// `false` if there was nothing to stash.
    pub created: bool,
}

/// Params of [`StashPop`], [`StashApply`] and [`StashDrop`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct StashParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// `n` of `stash@{n}`.
    pub index: u32,
    /// The stash commit the caller saw at `index`. When given, the daemon
    /// refuses the call if `stash@{index}` is no longer that commit (the
    /// list shifted since it was shown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oid: Option<String>,
}

/// Params of [`Blame`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct BlameParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// The file, repository-relative.
    pub path: String,
    /// The revision to blame (default `HEAD`). Uncommitted changes are not
    /// blamed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// Return the file's lines at `rev` too ([`BlameResult::text`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub text: bool,
}

/// Consecutive lines last changed by one commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct BlameHunk {
    /// 1-based first line in the file.
    pub start: u32,
    /// Lines in the hunk.
    pub lines: u32,
    /// 1-based first line in the file as that commit left it.
    pub orig_start: u32,
    /// The commit (a key of [`BlameResult::commits`]).
    pub oid: String,
    /// The file's path in that commit, if it was renamed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// The commit's parent the lines are blamed past (`previous` in `git
    /// blame --porcelain`): blame it at `previousPath` to see the lines
    /// before this commit. Absent for lines a root commit added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// The file's path in `previous`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
}

/// A commit blame points at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CommitInfo {
    /// Its id.
    pub oid: String,
    /// The author's name.
    pub author: String,
    /// The author's email.
    pub email: String,
    /// The author time, in Unix seconds.
    pub time: i64,
    /// The message's first line.
    pub summary: String,
}

/// Result of [`Blame`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct BlameResult {
    /// The commit blamed.
    pub rev: String,
    /// Lines in the file at that commit.
    pub line_count: u32,
    /// Hunks in line order, covering every line.
    pub hunks: Vec<BlameHunk>,
    /// The commits the hunks name, by id.
    pub commits: BTreeMap<String, CommitInfo>,
    /// With [`BlameParams::text`]: the file's lines at `rev`, without their
    /// line breaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<Vec<String>>,
    /// Commits listed in the work tree's `.git-blame-ignore-revs` were
    /// skipped (as with `git blame --ignore-revs-file`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignored_revs: bool,
}

/// Params of [`CommitDetails`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CommitDetailsParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// The commit: an id, a branch, `HEAD~2`, …
    pub rev: String,
}

/// Result of [`CommitDetails`]: one commit in full (`git show -s`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CommitDetailsResult {
    /// Its id.
    pub oid: String,
    /// Its parents, first parent first; empty for a root commit.
    pub parents: Vec<String>,
    /// The author's name.
    pub author: String,
    /// The author's email.
    pub email: String,
    /// The author time, in Unix seconds.
    pub time: i64,
    /// The committer's name.
    pub committer: String,
    /// The committer's email.
    pub committer_email: String,
    /// The commit time, in Unix seconds.
    pub commit_time: i64,
    /// The whole message, without trailing blank lines.
    pub message: String,
    /// Branches and tags at it (short names), and `HEAD`.
    pub refs: Vec<String>,
}

/// Params of [`Log`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LogParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// Start from these revisions (`git log a b`); empty for `HEAD`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revs: Vec<String>,
    /// Leave out these revisions and their history (`git log revs ^hide`):
    /// a branch's own commits are `hide: ["<merge base>"]`. Not with `path`
    /// or `search`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<String>,
    /// Commits to skip (paging).
    #[serde(default)]
    pub skip: u32,
    /// Commits to return (default 100, at most 1000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Only the commits that changed this file, following renames (`git
    /// log --follow`), from the first of `revs` (or `HEAD`). Each commit
    /// then says the file's [`LogCommit::path`] in it, and rows have no
    /// graph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// With `path`: only the commits that changed these lines of it (`git
    /// log -L`), as the file is at the starting revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<LineRange>,
    /// Only the commits matching this, from the first of `revs` (or
    /// `HEAD`), through the user's `git`. Rows then have no graph. Not
    /// with `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<LogSearch>,
}

/// A search of [`Log`]: `text` in one field, ignoring case, as is (not a
/// pattern).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LogSearch {
    pub field: LogSearchField,
    pub text: String,
}

/// Where a [`LogSearch`] looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum LogSearchField {
    /// The whole message.
    Message,
    /// The author's name or email.
    Author,
    /// The paths the commit changed (any part of one).
    Path,
}

/// 1-based lines, `start` to `end` inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LineRange {
    pub start: u32,
    pub end: u32,
}

/// How a graph line meets a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum EdgeKind {
    /// From lane `from` at the row's top to lane `to` at its bottom,
    /// passing the commit by.
    Through,
    /// From lane `from` at the row's top into the commit (in lane `to`).
    In,
    /// From the commit (in lane `from`) to lane `to` at the row's bottom,
    /// towards a parent.
    Out,
}

/// A graph line within one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct GraphEdge {
    /// The lane it starts in.
    pub from: u32,
    /// The lane it ends in.
    pub to: u32,
    /// How it meets the row.
    pub kind: EdgeKind,
}

/// The graph at one commit's row. Rows are the same whatever the page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct GraphRow {
    /// The commit's lane (0 is leftmost).
    pub column: u32,
    /// The lines crossing the row.
    pub edges: Vec<GraphEdge>,
}

/// One commit of [`LogResult`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LogCommit {
    /// Its id.
    pub oid: String,
    /// Its parents, first parent first.
    pub parents: Vec<String>,
    /// The author's name.
    pub author: String,
    /// The author's email.
    pub email: String,
    /// The author time, in Unix seconds.
    pub time: i64,
    /// The message's first line.
    pub summary: String,
    /// Branches and tags at it (short names), and `HEAD`.
    pub refs: Vec<String>,
    /// Its row of the graph.
    pub graph: GraphRow,
    /// In a file's or lines' history ([`LogParams::path`]): the file's
    /// path in this commit, which differs before a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Result of [`Log`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct LogResult {
    /// Newest first (by committer time, as `git log`).
    pub commits: Vec<LogCommit>,
    /// More commits follow: ask again with `skip` past these.
    pub more: bool,
}

/// Params of the [`Changes`] topic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct ChangesParams {
    /// The workspace to watch. It must be open.
    pub workspace: WorkspaceId,
}

/// What may have changed, in a [`GitChanges`] event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum GitChangeKind {
    /// Files in the work tree: unstaged changes and untracked files.
    Worktree,
    /// The index: staged changes.
    Index,
    /// `HEAD`: a commit, a branch switch.
    Head,
    /// Branches and tags.
    Refs,
    /// The stash.
    Stash,
    /// The repository's worktrees: one was added, removed or pruned, by
    /// Coqo or outside it (`git worktree add`, an agent, another tool).
    /// `git/worktrees` lists them again.
    Worktrees,
}

/// One event of [`Changes`]: a root's repository may have changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct GitChanges {
    /// The root whose repository changed.
    pub root: RootId,
    /// What may have changed, sorted. Status depends on `worktree`,
    /// `index` and `head`; branches on `head` and `refs`; the log on
    /// `head` and `refs`; the stash list on `stash`; the worktree list on
    /// `worktrees`.
    pub kinds: Vec<GitChangeKind>,
}

/// Params of [`Status`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct StatusParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root; its repository is the one whose work tree contains it.
    pub root: RootId,
    /// List an untracked folder as one entry ending in `/` with its file
    /// count, as `git status` does by default, instead of every file in it
    /// (#457). Expand one with [`Untracked`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapse_untracked: bool,
}

/// `git/status`: the branch and every changed path.
#[derive(Debug)]
pub enum Status {}
impl Method for Status {
    const NAME: &'static str = "git/status";
    type Params = StatusParams;
    type Result = StatusResult;
}

/// Params of [`Untracked`] and [`Ignore`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FolderParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root.
    pub root: RootId,
    /// Repository-relative path of the untracked folder (a trailing `/` is
    /// fine).
    pub path: String,
}

/// Result of [`Untracked`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct UntrackedFiles {
    /// The files in the folder, repository-relative, sorted.
    pub files: Vec<String>,
    /// There were more than [`UNTRACKED_LIST_CAP`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// The most files [`Untracked`] lists.
pub const UNTRACKED_LIST_CAP: usize = 2_000;

/// `git/untracked`: the files of one untracked folder, listed on demand.
#[derive(Debug)]
pub enum Untracked {}
impl Method for Untracked {
    const NAME: &'static str = "git/untracked";
    type Params = FolderParams;
    type Result = UntrackedFiles;
}

/// `git/ignore`: add a folder (`path/`) to the repository's `.gitignore`.
#[derive(Debug)]
pub enum Ignore {}
impl Method for Ignore {
    const NAME: &'static str = "git/ignore";
    type Params = FolderParams;
    type Result = ();
}

/// `git/diff`: one file's hunks between two sides.
#[derive(Debug)]
pub enum Diff {}
impl Method for Diff {
    const NAME: &'static str = "git/diff";
    type Params = DiffParams;
    type Result = FileDiff;
}

/// `git/diffFiles`: the files that differ between two sides.
#[derive(Debug)]
pub enum DiffFiles {}
impl Method for DiffFiles {
    const NAME: &'static str = "git/diffFiles";
    type Params = DiffFilesParams;
    type Result = DiffFilesResult;
}

/// `git/stage`: stage whole files (`git add -A`), or chosen lines of one.
#[derive(Debug)]
pub enum Stage {}
impl Method for Stage {
    const NAME: &'static str = "git/stage";
    type Params = StageParams;
    type Result = ();
}

/// `git/unstage`: unstage whole files (`git restore --staged`), or chosen
/// lines of one.
#[derive(Debug)]
pub enum Unstage {}
impl Method for Unstage {
    const NAME: &'static str = "git/unstage";
    type Params = StageParams;
    type Result = ();
}

/// `git/discard`: throw away unstaged changes. Tracked files (whole, or
/// chosen lines of one) go back to their index version: what the work tree
/// had is gone for good, so ask the user first. Untracked files go to the
/// OS trash, as `fs/delete` sends them, and can be restored with
/// `fs/restore`. Refused (`UNSUPPORTED`, before anything changes): an
/// unmerged path, an intent-to-add file, an untracked folder (a nested
/// repository), lines of a binary, untracked or deleted file. A file the
/// trash can't take fails with `TRASH_FAILED`.
#[derive(Debug)]
pub enum Discard {}
impl Method for Discard {
    const NAME: &'static str = "git/discard";
    type Params = DiscardParams;
    type Result = DiscardResult;
}

/// `git/commit`: commit what is staged (hooks run), or amend.
#[derive(Debug)]
pub enum Commit {}
impl Method for Commit {
    const NAME: &'static str = "git/commit";
    type Params = CommitParams;
    type Result = CommitResult;
}

/// `git/branches`: local and remote branches.
#[derive(Debug)]
pub enum Branches {}
impl Method for Branches {
    const NAME: &'static str = "git/branches";
    type Params = RepoParams;
    type Result = BranchesResult;
}

/// `git/switchBranch`: `git switch`.
#[derive(Debug)]
pub enum SwitchBranch {}
impl Method for SwitchBranch {
    const NAME: &'static str = "git/switchBranch";
    type Params = SwitchBranchParams;
    type Result = ();
}

/// `git/createBranch`: `git branch`, or `git switch -c`.
#[derive(Debug)]
pub enum CreateBranch {}
impl Method for CreateBranch {
    const NAME: &'static str = "git/createBranch";
    type Params = CreateBranchParams;
    type Result = ();
}

/// `git/stashList`: the stash, newest first.
#[derive(Debug)]
pub enum StashList {}
impl Method for StashList {
    const NAME: &'static str = "git/stashList";
    type Params = RepoParams;
    type Result = StashListResult;
}

/// `git/stashPush`: `git stash push`.
#[derive(Debug)]
pub enum StashPush {}
impl Method for StashPush {
    const NAME: &'static str = "git/stashPush";
    type Params = StashPushParams;
    type Result = StashPushResult;
}

/// `git/stashPop`: apply a stash and drop it.
#[derive(Debug)]
pub enum StashPop {}
impl Method for StashPop {
    const NAME: &'static str = "git/stashPop";
    type Params = StashParams;
    type Result = ();
}

/// `git/stashApply`: apply a stash and keep it.
#[derive(Debug)]
pub enum StashApply {}
impl Method for StashApply {
    const NAME: &'static str = "git/stashApply";
    type Params = StashParams;
    type Result = ();
}

/// `git/stashDrop`: drop a stash.
#[derive(Debug)]
pub enum StashDrop {}
impl Method for StashDrop {
    const NAME: &'static str = "git/stashDrop";
    type Params = StashParams;
    type Result = ();
}

/// `git/blame`: which commit last changed each line of a file.
#[derive(Debug)]
pub enum Blame {}
impl Method for Blame {
    const NAME: &'static str = "git/blame";
    type Params = BlameParams;
    type Result = BlameResult;
}

/// `git/commitDetails`: one commit in full.
#[derive(Debug)]
pub enum CommitDetails {}
impl Method for CommitDetails {
    const NAME: &'static str = "git/commitDetails";
    type Params = CommitDetailsParams;
    type Result = CommitDetailsResult;
}

/// `git/log`: commits newest first, a page at a time, with graph lanes.
#[derive(Debug)]
pub enum Log {}
impl Method for Log {
    const NAME: &'static str = "git/log";
    type Params = LogParams;
    type Result = LogResult;
}

/// `git/changes`: a root's repository may have changed (debounced, live
/// only: after a reconnect, resubscribe and fetch again).
#[derive(Debug)]
pub enum Changes {}
impl Topic for Changes {
    const NAME: &'static str = "git/changes";
    type Params = ChangesParams;
    type Event = GitChanges;
}

// ---- fetch, pull, push (#398, ADR 0034) --------------------------------------

/// Params of [`Fetch`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FetchParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root whose repository to fetch.
    pub root: RootId,
    /// Every remote (`--all`), not just the current branch's.
    #[serde(default)]
    pub all: bool,
}

/// What [`Fetch`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct FetchResult {
    /// The remotes fetched from, by name.
    pub remotes: Vec<String>,
}

/// How [`Pull`] joins the upstream's commits with the branch's (the
/// `git.pull_mode` setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum PullMode {
    /// `git pull --ff-only`: a diverged branch fails with `GIT_DIVERGED`.
    #[default]
    FfOnly,
    /// `git pull --rebase`.
    Rebase,
    /// `git pull --no-rebase`: a merge commit when they diverged.
    Merge,
}

impl PullMode {
    /// The mode a `git.pull_mode` value names (`ff-only`, `rebase`,
    /// `merge`); `None` for anything else.
    pub fn from_setting(value: &str) -> Option<Self> {
        Some(match value {
            "ff-only" => PullMode::FfOnly,
            "rebase" => PullMode::Rebase,
            "merge" => PullMode::Merge,
            _ => return None,
        })
    }
}

/// Params of [`Pull`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PullParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root whose repository to pull into.
    pub root: RootId,
    /// How; fast-forward only when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<PullMode>,
}

/// What [`Pull`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct PullResult {
    /// The upstream pulled from, such as `origin/main`.
    pub upstream: String,
    /// Commits of the upstream the branch did not have; `0` is "already up
    /// to date".
    pub commits: u32,
}

/// What [`Push`] did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct PushResult {
    /// The remote pushed to, by name.
    pub remote: String,
    /// The branch pushed.
    pub branch: String,
    /// The branch had no upstream: it was pushed with `-u` and now tracks
    /// `remote/branch`.
    pub set_upstream: bool,
    /// Commits the remote did not have.
    pub commits: u32,
    /// The remote already had everything.
    pub up_to_date: bool,
}

/// `git/fetch`: `git fetch --prune` from the current branch's remote (or
/// every remote). The ahead and behind counts of `git/status` follow.
#[derive(Debug)]
pub enum Fetch {}
impl Method for Fetch {
    const NAME: &'static str = "git/fetch";
    type Params = FetchParams;
    type Result = FetchResult;
}

/// `git/pull`: `git pull` the current branch from its upstream. Refused
/// with `GIT_IN_PROGRESS` while a merge or rebase is in progress; a
/// fast-forward-only pull of a diverged branch fails with `GIT_DIVERGED`.
#[derive(Debug)]
pub enum Pull {}
impl Method for Pull {
    const NAME: &'static str = "git/pull";
    type Params = PullParams;
    type Result = PullResult;
}

/// `git/push`: `git push` the current branch, with `-u <remote> <branch>`
/// when it has no upstream. Never forced: a non-fast-forward rejection is
/// `GIT_PUSH_REJECTED`.
#[derive(Debug)]
pub enum Push {}
impl Method for Push {
    const NAME: &'static str = "git/push";
    type Params = RepoParams;
    type Result = PushResult;
}

// ---- clone (#105, ADR 0034) ----------------------------------------------------

/// Params of [`CloneRepo`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct CloneParams {
    /// Where to clone from: the repository's https URL (or any URL `git`
    /// takes, a local path included).
    pub url: String,
    /// Its ssh URL, if it has one. The daemon clones from it instead of
    /// `url` when most of the remotes of the repositories Coqo knows use
    /// ssh; https is the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_url: Option<String>,
    /// The new clone's folder, absolute. Its parent must exist, and it
    /// must not exist yet (or be empty).
    pub dest: String,
    /// The repository as errors name it (`owner/repo`), never by its URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Result of [`CloneRepo`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct CloneResult {
    /// The clone's top folder (canonical). Open it with `workspace/open`.
    pub path: String,
    /// Cloned over ssh (`sshUrl`) rather than `url`.
    pub ssh: bool,
}

/// `git/clone`: `git clone` with the user's own `git` and prompts off
/// (ADR 0034), for "Clone owner/repo…" in the PR inbox. Errors name the
/// repository, never its URL: `GIT_AUTH_FAILED` when git couldn't sign in,
/// `GIT_FAILED` otherwise, `INVALID_PARAMS` for a destination that exists
/// or a URL that is an option or a command transport (`ext::`).
#[derive(Debug)]
pub enum CloneRepo {}
impl Method for CloneRepo {
    const NAME: &'static str = "git/clone";
    type Params = CloneParams;
    type Result = CloneResult;
}

// ---- worktrees (#92, ADR 0028) -----------------------------------------------

/// One worktree of a root's repository ([`Worktrees`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct Worktree {
    /// Its top folder, absolute (canonical when it exists). A workspace
    /// whose first root is this folder shows it.
    pub path: String,
    /// The branch checked out (short name); absent when `HEAD` is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit checked out; absent on a branch with no commits yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The main worktree, which is never removed.
    pub main: bool,
    /// Locked (`git worktree lock`): git refuses to remove it.
    pub locked: bool,
    /// Why it is locked, as `git worktree lock --reason` or the tool that
    /// locked it wrote it (Claude Code: `claude agent agent-… (pid 6034 …)`).
    /// Absent when unlocked or locked without a reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
    /// The lock reason names a process (`pid N`) that is alive on this
    /// machine: an agent is using the worktree right now (best effort).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock_pid_alive: bool,
    /// Its folder is gone; removing it only forgets it.
    pub prunable: bool,
    /// Changed files, staged or not, untracked included; absent when its
    /// status could not be read (its folder is gone) or was not asked for
    /// ([`WorktreesParams::changes`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<u32>,
}

/// Result of [`Worktrees`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct WorktreesResult {
    /// Every worktree, the main one first (as `git worktree list`; a bare
    /// repository's own entry is left out).
    pub worktrees: Vec<Worktree>,
    /// Where [`AddWorktree`] puts new ones: `<parent>/<repo>-worktrees`
    /// beside the main worktree.
    pub worktrees_dir: String,
}

/// Params of [`AddWorktree`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct AddWorktreeParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root whose repository gets the worktree.
    pub root: RootId,
    /// The branch to check out. One that does not exist is created from
    /// `base`; an existing one is checked out as it is.
    pub branch: String,
    /// What a new branch starts from (default: `HEAD` of the root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Where the worktree goes, absolute (default:
    /// [`WorktreesResult::worktrees_dir`]`/<branch>`, `/` in the branch as
    /// `-`). It must not exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Bring `base` up to date from its upstream first (#1305): its remote
    /// is fetched and a new branch starts from the upstream's latest commit
    /// (the local base is fast-forwarded when it is checked out nowhere). A
    /// base with no upstream, a tag or a commit is used as it is. A failed
    /// fetch, or a base that diverged from its upstream, is an error and
    /// no worktree is made. Ignored for an existing branch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub update_base: bool,
}

/// Result of [`AddWorktree`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct AddWorktreeResult {
    /// The new worktree.
    pub worktree: Worktree,
    /// The workspace opened on it (`workspace/open` of its folder).
    pub workspace: WorkspaceInfo,
}

/// Params of [`RemoveWorktree`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RemoveWorktreeParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// A root in the worktree's repository (any of its worktrees).
    pub root: RootId,
    /// The worktree's folder, as [`Worktree::path`].
    pub path: String,
    /// Remove it although it has commits no other branch, remote-tracking
    /// branch or tag has. Uncommitted changes stop removal regardless:
    /// Coqo never forces it.
    #[serde(default)]
    pub confirm: bool,
    /// Remove it although it is locked (`git worktree lock`; Claude Code
    /// locks an agent's worktree while it uses it): unlock it, then remove
    /// it, still never forced. Without this a locked worktree is refused.
    #[serde(default)]
    pub unlock: bool,
}

/// Result of [`RemoveWorktree`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct RemoveWorktreeResult {
    /// Whether it was removed (its branch stays). `false`: it has work,
    /// counted below; commit or stash the changes, or confirm the commits.
    pub removed: bool,
    /// Its changed files, staged or not, untracked included.
    pub changes: u32,
    /// Commits only its `HEAD` has.
    pub unpushed: u32,
    /// The workspaces on it, forgotten with it (`workspace/remove`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forgotten: Vec<WorkspaceId>,
}

/// Params of [`Worktrees`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
pub struct WorktreesParams {
    /// The workspace.
    pub workspace: WorkspaceId,
    /// The root; its repository is the one whose work tree contains it.
    pub root: RootId,
    /// Count each worktree's changed files (default `true`). Counting reads
    /// the status of every worktree, which takes long on a large
    /// repository; without it the list is `git worktree list` alone and
    /// every [`Worktree::changes`] is absent. The switcher asks without,
    /// shows the list, then asks with.
    #[serde(default = "counted", skip_serializing_if = "is_counted")]
    pub changes: bool,
}

fn counted() -> bool {
    true
}

fn is_counted(changes: &bool) -> bool {
    *changes
}

impl From<RepoParams> for WorktreesParams {
    /// The list with change counts.
    fn from(p: RepoParams) -> Self {
        Self {
            workspace: p.workspace,
            root: p.root,
            changes: true,
        }
    }
}

/// `git/worktrees`: every worktree of a root's repository, with its branch
/// and (unless asked without) its change count.
#[derive(Debug)]
pub enum Worktrees {}
impl Method for Worktrees {
    const NAME: &'static str = "git/worktrees";
    type Params = WorktreesParams;
    type Result = WorktreesResult;
}

/// `git/addWorktree`: `git worktree add`, then open a workspace on it.
#[derive(Debug)]
pub enum AddWorktree {}
impl Method for AddWorktree {
    const NAME: &'static str = "git/addWorktree";
    type Params = AddWorktreeParams;
    type Result = AddWorktreeResult;
}

/// `git/removeWorktree`: `git worktree remove`, never forced and never the
/// main worktree, and forget the workspaces on it.
#[derive(Debug)]
pub enum RemoveWorktree {}
impl Method for RemoveWorktree {
    const NAME: &'static str = "git/removeWorktree";
    type Params = RemoveWorktreeParams;
    type Result = RemoveWorktreeResult;
}
