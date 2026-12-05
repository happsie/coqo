// SPDX-License-Identifier: Apache-2.0

//! Where a [`DiffView`](super::DiffView) gets its files: the [`DiffSource`]
//! trait, and [`GitDiffSource`] over `git/diffFiles` and `git/diff`.
//! Walkthroughs (#100) and pull requests (#106) bring their own sources.

use std::rc::Rc;

use coqo_protocol::methods::git::{
    self as gm, DiffSide, FileChange, FileDiff, GitChangeKind, LineSelection,
};
use coqo_protocol::methods::workspace::{RootId, WorkspaceId};
use coqo_ui::gpui::{App, Entity, SharedString, Subscription, Window};
use futures::future::BoxFuture;

use crate::daemon::{Daemon, DaemonError};
use crate::git::{
    model::{GitModel, GitModelEvent},
    paths,
};

/// Context lines a source should fetch with: enough that every fold in a
/// file of up to 20,000 lines can open (`git/diff` allows at most 10,000).
pub const FULL_CONTEXT: u32 = 10_000;

/// One file of a diff, as the file list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    /// The path [`DiffSource::file`] takes, and the diff's `path`.
    pub path: String,
    pub change: FileChange,
    /// Where a renamed file was on the old side.
    pub orig_path: Option<String>,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    /// A stable fingerprint of the file's change, known before its diff is
    /// loaded (a [lazy](DiffSource::lazy) source's). "Viewed" marks use it
    /// instead of the loaded diff's content hash.
    pub hash: Option<String>,
}

/// What a source's line staging does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Staging {
    /// The source is index → work tree: lines go into the index.
    Stage,
    /// The source is `HEAD` → index: lines come out of it.
    Unstage,
}

/// A failure, as the view shows it.
pub type SourceError = String;

/// What a source compares, for views that pin things to its lines (comment
/// threads, #94): the root, and the file version each side shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceVersions {
    pub workspace: WorkspaceId,
    pub root: RootId,
    /// The root's folder within its repository (`RepoInfo::prefix`, `""`
    /// at the top): a diff path `p` is the root-relative path `p` minus
    /// `prefix + "/"`.
    pub prefix: String,
    /// The version the old side shows.
    pub base: DiffSide,
    /// The version the new side shows.
    pub head: DiffSide,
}

impl SourceVersions {
    /// The root-relative path of the diff path `path`, if it is in the root.
    pub fn root_path(&self, path: &str) -> Option<String> {
        paths::root_path(&self.prefix, path)
    }

    /// The diff path of the root-relative path `path`.
    pub fn diff_path(&self, path: &str) -> String {
        paths::repo_path(&self.prefix, path)
    }
}

/// A provider of file diffs.
pub trait DiffSource: 'static {
    /// What is compared, stable across sessions (`git:<root>:index..worktree`).
    /// "Viewed" marks are kept per workspace and identity.
    fn identity(&self) -> String;

    /// The old side, for the header (`index`, `main`).
    fn base_label(&self) -> SharedString;

    /// The new side (`working tree`, `feature/volume-discount`).
    fn head_label(&self) -> SharedString;

    /// Whether the view loads a file's diff only when the file is shown,
    /// not every file up front: a remote source with many files (a pull
    /// request). Its files should carry a [`SourceFile::hash`].
    fn lazy(&self) -> bool {
        false
    }

    /// The header's title: "Review changes", or what the diff is (a
    /// commit's summary, #437).
    fn title(&self) -> SharedString {
        "Review changes".into()
    }

    /// What a "viewed" mark is called in the file list's count ("3 of 5
    /// viewed"); a skeleton's files are "seen" (#851).
    fn viewed_word(&self) -> &'static str {
        "viewed"
    }

    /// The changed files, in display order.
    fn files(&self, cx: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>>;

    /// One file's diff, ideally with [`FULL_CONTEXT`] so folds can open.
    fn file(
        &self,
        file: &SourceFile,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>>;

    /// The root and file versions compared, if the sides are versions of a
    /// workspace root's files. Comment threads need it.
    fn versions(&self, _cx: &App) -> Option<SourceVersions> {
        None
    }

    /// Whether hunks and lines can be staged from this diff, and which way.
    fn staging(&self) -> Option<Staging> {
        None
    }

    /// Stage (or unstage, per [`staging`](Self::staging)) `lines` of
    /// `path`, or the whole file with `None`.
    fn stage(
        &self,
        _path: &str,
        _lines: Option<LineSelection>,
        _cx: &mut App,
    ) -> BoxFuture<'static, Result<(), SourceError>> {
        Box::pin(async { Err("this diff cannot be staged".to_owned()) })
    }

    /// Whether changed lines can be thrown away from the new side (the
    /// work tree), back to the old side's version.
    fn can_discard(&self) -> bool {
        false
    }

    /// Discard `lines` of `path` (`git/discard`): they go back to the old
    /// side's version. The view asks first.
    fn discard(
        &self,
        _path: &str,
        _lines: LineSelection,
        _cx: &mut App,
    ) -> BoxFuture<'static, Result<(), SourceError>> {
        Box::pin(async { Err("this diff cannot discard changes".to_owned()) })
    }

    /// Call `changed` whenever the files may have changed, for as long as
    /// the subscription lives. `None` for a source that never changes.
    fn watch(
        &self,
        _changed: Rc<dyn Fn(&mut App)>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<Subscription> {
        None
    }
}

/// Unstaged (index → work tree, untracked files included) or staged
/// (`HEAD` → index) changes of one root.
pub struct GitDiffSource {
    workspace: WorkspaceId,
    root: RootId,
    staged: bool,
    model: Entity<GitModel>,
}

impl std::fmt::Debug for GitDiffSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitDiffSource")
            .field("workspace", &self.workspace)
            .field("root", &self.root)
            .field("staged", &self.staged)
            .finish_non_exhaustive()
    }
}

impl GitDiffSource {
    pub fn new(
        workspace: WorkspaceId,
        root: RootId,
        staged: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self {
            workspace,
            root,
            staged,
            model: GitModel::for_window(window, cx),
        }
    }

    fn sides(&self) -> (DiffSide, DiffSide) {
        if self.staged {
            (DiffSide::head(), DiffSide::Index)
        } else {
            (DiffSide::Index, DiffSide::Worktree)
        }
    }
}

/// What a failed daemon request says in the view.
pub fn message(err: DaemonError) -> SourceError {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

/// The changed files of `root` from `base` to `head`, as a git source
/// lists them: `git/diffFiles`, plus, with `untracked`, the untracked files
/// `git diff` leaves out (as the Git pane lists them with the changes).
/// Untracked files come one by one from an uncollapsed `git/status`: a
/// folder entry left there (a nested repository) is no file and is left
/// out. Only the files in the root's folder `prefix` (`""`: all of them),
/// named relative to it ([`paths::root_path`]), sorted by path.
#[allow(clippy::too_many_arguments)]
pub fn list_git_files(
    workspace: &WorkspaceId,
    root: RootId,
    base: DiffSide,
    head: DiffSide,
    untracked: bool,
    prefix: String,
    cx: &App,
) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
    let Some(daemon) = Daemon::global(cx) else {
        return Box::pin(async { Err(message(DaemonError::NotConnected)) });
    };
    let daemon = daemon.read(cx);
    let call = daemon.request::<gm::DiffFiles>(gm::DiffFilesParams {
        workspace: workspace.clone(),
        root,
        base,
        head,
    });
    let status = untracked.then(|| {
        daemon.request::<gm::Status>(gm::StatusParams {
            workspace: workspace.clone(),
            root,
            collapse_untracked: false,
        })
    });
    Box::pin(async move {
        let untracked: Vec<String> = match status {
            Some(status) => status
                .await
                .map_err(message)?
                .entries
                .into_iter()
                .filter(|e| e.unstaged == Some(FileChange::Untracked) && !e.path.ends_with('/'))
                .map(|e| e.path)
                .collect(),
            None => Vec::new(),
        };
        let mut files: Vec<SourceFile> = call
            .await
            .map_err(message)?
            .files
            .into_iter()
            .filter_map(|f| {
                Some(SourceFile {
                    path: paths::root_path(&prefix, &f.path)?,
                    change: f.change,
                    orig_path: f.orig_path.and_then(|o| paths::root_path(&prefix, &o)),
                    additions: f.additions,
                    deletions: f.deletions,
                    binary: f.binary,
                    hash: None,
                })
            })
            .collect();
        for path in untracked
            .iter()
            .filter_map(|p| paths::root_path(&prefix, p))
        {
            if !files.iter().any(|f| f.path == path) {
                files.push(SourceFile {
                    path,
                    change: FileChange::Untracked,
                    orig_path: None,
                    additions: 0,
                    deletions: 0,
                    binary: false,
                    hash: None,
                });
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    })
}

impl DiffSource for GitDiffSource {
    fn identity(&self) -> String {
        let side = if self.staged {
            "HEAD..index"
        } else {
            "index..worktree"
        };
        format!("git:{}:{side}", self.root.0)
    }

    fn base_label(&self) -> SharedString {
        if self.staged { "HEAD" } else { "index" }.into()
    }

    fn head_label(&self) -> SharedString {
        if self.staged { "index" } else { "working tree" }.into()
    }

    fn files(&self, cx: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let (base, head) = self.sides();
        // Named as git names them: the repository's paths.
        list_git_files(
            &self.workspace,
            self.root,
            base,
            head,
            !self.staged,
            String::new(),
            cx,
        )
    }

    fn file(
        &self,
        file: &SourceFile,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let (base, head) = self.sides();
        let call = daemon.read(cx).request::<gm::Diff>(gm::DiffParams {
            workspace: self.workspace.clone(),
            root: self.root,
            path: file.path.clone(),
            orig_path: file.orig_path.clone(),
            base,
            head,
            context: Some(FULL_CONTEXT),
        });
        Box::pin(async move { call.await.map_err(message) })
    }

    fn versions(&self, cx: &App) -> Option<SourceVersions> {
        let (base, head) = self.sides();
        let prefix = self.model.read(cx).repo_prefix(self.root).to_owned();
        Some(SourceVersions {
            workspace: self.workspace.clone(),
            root: self.root,
            prefix,
            base,
            head,
        })
    }

    fn staging(&self) -> Option<Staging> {
        Some(if self.staged {
            Staging::Unstage
        } else {
            Staging::Stage
        })
    }

    fn stage(
        &self,
        path: &str,
        lines: Option<LineSelection>,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<(), SourceError>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let mut paths = vec![path.to_owned()];
        // A whole renamed file takes its old path along, so the pair moves
        // together.
        if lines.is_none() {
            let staged = self.staged;
            let orig = self.model.read(cx).root(self.root).and_then(|r| {
                let e = r.status.as_ref()?.entries.iter().find(|e| e.path == path)?;
                let change = if staged { e.staged } else { e.unstaged };
                (change == Some(FileChange::Renamed)).then(|| e.orig_path.clone())?
            });
            paths.extend(orig);
        }
        let params = gm::StageParams {
            workspace: self.workspace.clone(),
            root: self.root,
            paths,
            lines,
        };
        let daemon = daemon.read(cx);
        if self.staged {
            let call = daemon.request::<gm::Unstage>(params);
            Box::pin(async move { call.await.map_err(message) })
        } else {
            let call = daemon.request::<gm::Stage>(params);
            Box::pin(async move { call.await.map_err(message) })
        }
    }

    fn can_discard(&self) -> bool {
        !self.staged
    }

    fn discard(
        &self,
        path: &str,
        lines: LineSelection,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<(), SourceError>> {
        if self.staged {
            return Box::pin(async { Err("staged changes can't be discarded".to_owned()) });
        }
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let call = daemon.read(cx).request::<gm::Discard>(gm::DiscardParams {
            workspace: self.workspace.clone(),
            root: self.root,
            paths: vec![path.to_owned()],
            lines: Some(lines),
        });
        Box::pin(async move { call.await.map(|_| ()).map_err(message) })
    }

    fn watch(
        &self,
        changed: Rc<dyn Fn(&mut App)>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Subscription> {
        let (root, staged) = (self.root, self.staged);
        Some(
            cx.subscribe(&self.model, move |_, event: &GitModelEvent, cx| {
                let GitModelEvent::Changed { root: r, kinds } = event else {
                    return;
                };
                use GitChangeKind as K;
                let ours = if staged {
                    [K::Index, K::Head].as_slice()
                } else {
                    [K::Index, K::Worktree].as_slice()
                };
                if *r == root && kinds.iter().any(|k| ours.contains(k)) {
                    changed(cx);
                }
            }),
        )
    }
}

/// A fixed set of diffs, for tests and screenshots.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct StaticSource {
    pub identity: String,
    pub base: SharedString,
    pub head: SharedString,
    pub files: Vec<FileDiff>,
    /// What [`DiffSource::versions`] says, for overlays.
    pub versions: Option<SourceVersions>,
}

#[cfg(test)]
impl DiffSource for StaticSource {
    fn identity(&self) -> String {
        self.identity.clone()
    }

    fn base_label(&self) -> SharedString {
        self.base.clone()
    }

    fn head_label(&self) -> SharedString {
        self.head.clone()
    }

    fn versions(&self, _: &App) -> Option<SourceVersions> {
        self.versions.clone()
    }

    fn files(&self, _: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let files = self.list();
        Box::pin(async move { Ok(files) })
    }

    fn file(
        &self,
        file: &SourceFile,
        _: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let diff = self.files.iter().find(|d| d.path == file.path).cloned();
        let path = file.path.clone();
        Box::pin(async move { diff.ok_or_else(|| format!("{path} is not in this diff")) })
    }
}

#[cfg(test)]
impl StaticSource {
    /// The file list, at once.
    pub fn list(&self) -> Vec<SourceFile> {
        self.files
            .iter()
            .map(|d| SourceFile {
                path: d.path.clone(),
                orig_path: d.orig_path.clone(),
                change: match (&d.old, &d.new) {
                    _ if d.orig_path.is_some() => FileChange::Renamed,
                    (None, _) => FileChange::Added,
                    (_, None) => FileChange::Deleted,
                    _ => FileChange::Modified,
                },
                additions: d.additions,
                deletions: d.deletions,
                binary: d.binary,
                hash: None,
            })
            .collect()
    }
}
