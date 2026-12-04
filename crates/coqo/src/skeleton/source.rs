// SPDX-License-Identifier: Apache-2.0

//! A skeleton revision's code as a [`DiffSource`] (ADR 0021, ADR 0054), for
//! the review's [`DiffView`](crate::diff::DiffView).
//!
//! - **Old side:** each file as it is in the worktree (empty for a new
//!   file; the move's source for a moved one), read with `fs/read`. When an
//!   r2 is compared with r1 ([`Compare::Previous`]), a file's old side is
//!   its r1 proposal instead.
//! - **New side:** the proposed text with the user's draft applied (as
//!   `skeletons/get` serves it); nothing for a removed file. It never goes
//!   through file buffers, so nothing can be saved before approval.
//! - A revision stored in the text form of an older Coqo (ADR 0051) may
//!   have flow elements: their file shows unchanged, and the review lists
//!   their steps beside the diff.
//!
//! The review reads the files once ([`read_files`]) and hands them to the
//! source ([`Shown`]); the source serves them from memory and the review
//! refreshes the view when they change, so `watch` is not used.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use coqo_protocol::methods::{
    fs,
    git::{DiffLine, FileChange, FileDiff, FileSide, Hunk, LineKind},
    skeletons::{ElementKind, ShapeChange, Skeleton},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::gpui::{App, SharedString};
use futures::future::BoxFuture;
use similar::{ChangeTag, TextDiff};

use crate::{
    daemon::{Daemon, DaemonError},
    diff::{DiffSource, SourceFile, source::SourceError},
};

/// What the old side of a revision after the first shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Compare {
    /// The files as they are: what approving would change.
    #[default]
    WorkingTree,
    /// The revision before: what this one changed.
    Previous,
}

/// A file of the skeleton, with its diff.
#[derive(Clone, Debug, PartialEq)]
pub struct SkeletonFile {
    pub root: RootId,
    /// The path on the new side (a move's destination).
    pub path: String,
    /// Where a moved file was.
    pub orig_path: Option<String>,
    /// The file's change; `None` for a file that only has an older
    /// revision's flow steps.
    pub change: Option<ShapeChange>,
    /// The element of the file (an index into the skeleton's elements).
    pub shape: Option<usize>,
    /// An older revision's flow elements anchored in the file, in proposal
    /// order.
    pub flows: Vec<usize>,
    /// Old side against new, every line in one hunk.
    pub diff: FileDiff,
    /// Changed lines against the worktree, whatever is compared: the
    /// skeleton's size.
    pub changed_lines: u32,
    /// The old side could not be read.
    pub error: Option<String>,
}

impl SkeletonFile {
    /// The lines, old against new.
    pub fn lines(&self) -> &[DiffLine] {
        self.diff.hunks.first().map_or(&[], |h| h.lines.as_slice())
    }

    /// Whether the file's text changes at all (a move with nothing else, or
    /// an older revision's flow steps alone, does not).
    pub fn has_changes(&self) -> bool {
        self.diff.additions + self.diff.deletions > 0
    }

    /// The elements of the file (indices into the skeleton's elements):
    /// its own, then any flows an older revision anchored in it.
    pub fn elements(&self) -> impl Iterator<Item = usize> + '_ {
        self.shape.iter().chain(&self.flows).copied()
    }
}

/// The worktree texts a skeleton's diff needs, by (root, path): `None` for
/// a file that does not exist (or could not be read: then the error).
pub type Texts = HashMap<(RootId, String), Result<Option<String>, String>>;

/// The (root, path)s whose worktree text `s` needs.
pub fn needed(s: &Skeleton) -> Vec<(RootId, String)> {
    let mut out: Vec<(RootId, String)> = Vec::new();
    let mut add = |key: (RootId, String)| {
        if !out.contains(&key) {
            out.push(key);
        }
    };
    for e in &s.elements {
        if let Some(shape) = &e.shape {
            match shape.change {
                ShapeChange::Add => {}
                ShapeChange::Modify | ShapeChange::Remove => {
                    add((shape.root, shape.path.clone()));
                }
                ShapeChange::Move => {
                    if let Some(from) = &shape.moved_from {
                        add((shape.root, from.clone()));
                    }
                }
            }
        }
        if let Some(flow) = &e.flow {
            add((flow.anchor.anchor.root, flow.anchor.anchor.path.clone()));
        }
    }
    out
}

/// The new side of element `ix` of `s`: its proposed text, the moved file
/// for a move without one, nothing for a removal.
fn new_text(s: &Skeleton, ix: usize, texts: &Texts) -> Option<String> {
    let shape = s.elements[ix].shape.as_ref()?;
    match shape.change {
        ShapeChange::Add | ShapeChange::Modify => shape.stub.clone(),
        ShapeChange::Remove => None,
        ShapeChange::Move => shape.stub.clone().or_else(|| {
            let from = shape.moved_from.clone()?;
            texts.get(&(shape.root, from))?.clone().ok().flatten()
        }),
    }
}

fn worktree(texts: &Texts, root: RootId, path: &str) -> (Option<String>, Option<String>) {
    match texts.get(&(root, path.to_owned())) {
        Some(Ok(text)) => (text.clone(), None),
        Some(Err(e)) => (None, Some(e.clone())),
        None => (None, None),
    }
}

/// The files of `s`, in proposal order, compared as `compare` says (`prev`
/// is the revision before, for [`Compare::Previous`]).
pub fn build(
    s: &Skeleton,
    prev: Option<&Skeleton>,
    compare: Compare,
    texts: &Texts,
) -> Vec<SkeletonFile> {
    // Files in the order their elements first name them.
    let mut keys: Vec<(RootId, String)> = Vec::new();
    let mut shapes: HashMap<(RootId, String), usize> = HashMap::new();
    let mut flows: HashMap<(RootId, String), Vec<usize>> = HashMap::new();
    for (ix, e) in s.elements.iter().enumerate() {
        let key = match (e.kind, &e.shape, &e.flow) {
            (ElementKind::Shape, Some(shape), _) => {
                let key = (shape.root, shape.path.clone());
                shapes.entry(key.clone()).or_insert(ix);
                key
            }
            (ElementKind::Flow, _, Some(flow)) => {
                let key = (flow.anchor.anchor.root, flow.anchor.anchor.path.clone());
                flows.entry(key.clone()).or_default().push(ix);
                key
            }
            _ => continue,
        };
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.into_iter()
        .map(|key| {
            let shape = shapes.get(&key).copied();
            let flows = flows.remove(&key).unwrap_or_default();
            let (root, path) = key;
            let element = shape.and_then(|ix| s.elements[ix].shape.as_ref());
            let change = element.map(|sh| sh.change);
            let orig_path = element.and_then(|sh| sh.moved_from.clone());
            // The worktree file this one is now.
            let (wt, error) = match (element.map(|sh| sh.change), &orig_path) {
                (Some(ShapeChange::Add), _) => (None, None),
                (Some(ShapeChange::Move), Some(from)) => worktree(texts, root, from),
                _ => worktree(texts, root, &path),
            };
            let new = match shape {
                Some(ix) => new_text(s, ix, texts),
                None => wt.clone(),
            };
            let old = match (compare, shape, prev) {
                (Compare::Previous, Some(ix), Some(prev)) => {
                    let id = &s.elements[ix].id;
                    match prev
                        .elements
                        .iter()
                        .position(|e| &e.id == id && e.shape.is_some())
                    {
                        Some(pix) => new_text(prev, pix, texts),
                        None => wt.clone(),
                    }
                }
                _ => wt.clone(),
            };
            let (lines, additions, deletions) =
                line_diff(old.as_deref().unwrap_or(""), new.as_deref().unwrap_or(""));
            let changed_lines = if compare == Compare::WorkingTree || shape.is_none() {
                additions + deletions
            } else {
                let (_, a, d) =
                    line_diff(wt.as_deref().unwrap_or(""), new.as_deref().unwrap_or(""));
                a + d
            };
            let diff = FileDiff {
                path: path.clone(),
                orig_path: orig_path.clone(),
                old: old.is_some().then_some(FileSide {
                    mode: 0o100644,
                    oid: None,
                }),
                new: new.is_some().then_some(FileSide {
                    mode: 0o100644,
                    oid: None,
                }),
                binary: false,
                hunks: vec![Hunk {
                    old_start: u32::from(!lines.is_empty()),
                    old_lines: lines.iter().filter(|l| l.old_line.is_some()).count() as u32,
                    new_start: u32::from(!lines.is_empty()),
                    new_lines: lines.iter().filter(|l| l.new_line.is_some()).count() as u32,
                    section: None,
                    lines,
                }],
                additions,
                deletions,
            };
            SkeletonFile {
                root,
                path,
                orig_path,
                change,
                shape,
                flows,
                diff,
                changed_lines,
                error,
            }
        })
        .collect()
}

/// Every line of `old` against `new`, numbered, with the added and removed
/// counts.
pub fn line_diff(old: &str, new: &str) -> (Vec<DiffLine>, u32, u32) {
    let diff = TextDiff::from_lines(old, new);
    let (mut o, mut n, mut adds, mut dels) = (0u32, 0u32, 0u32, 0u32);
    let mut lines = Vec::new();
    for change in diff.iter_all_changes() {
        let value = change.value();
        let newline = value.ends_with('\n');
        let text = value.trim_end_matches(['\n', '\r']).to_owned();
        let (kind, old_line, new_line) = match change.tag() {
            ChangeTag::Equal => {
                o += 1;
                n += 1;
                (LineKind::Context, Some(o), Some(n))
            }
            ChangeTag::Delete => {
                o += 1;
                dels += 1;
                (LineKind::Removed, Some(o), None)
            }
            ChangeTag::Insert => {
                n += 1;
                adds += 1;
                (LineKind::Added, None, Some(n))
            }
        };
        lines.push(DiffLine {
            kind,
            old_line,
            new_line,
            text,
            newline,
        });
    }
    (lines, adds, dels)
}

fn message(err: DaemonError) -> SourceError {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

/// What a [`SkeletonDiffSource`] serves: the revision shown, what it is
/// compared with, and its files. The review keeps it and refreshes the view
/// when it changes.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub skeleton: Option<Rc<Skeleton>>,
    pub previous: Option<Rc<Skeleton>>,
    pub compare: Compare,
    pub files: Rc<Vec<SkeletonFile>>,
}

/// A revision of a skeleton as a diff. See the module docs.
pub struct SkeletonDiffSource {
    shown: Rc<RefCell<Shown>>,
}

impl std::fmt::Debug for SkeletonDiffSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let shown = self.shown.borrow();
        f.debug_struct("SkeletonDiffSource")
            .field("id", &shown.skeleton.as_ref().map(|s| s.id.clone()))
            .field("compare", &shown.compare)
            .finish_non_exhaustive()
    }
}

impl SkeletonDiffSource {
    /// A source serving whatever `shown` holds.
    pub fn new(shown: Rc<RefCell<Shown>>) -> Self {
        Self { shown }
    }
}

/// Read the worktree files revision `skeleton` needs (and `previous`), and
/// build its files compared as `compare` says.
pub fn read_files(
    skeleton: Rc<Skeleton>,
    previous: Option<Rc<Skeleton>>,
    compare: Compare,
    cx: &mut App,
) -> BoxFuture<'static, Result<Vec<SkeletonFile>, SourceError>> {
    let Some(daemon) = Daemon::global(cx) else {
        return Box::pin(async { Err(message(DaemonError::NotConnected)) });
    };
    let workspace: WorkspaceId = skeleton.workspace.clone();
    let reads: Vec<_> = needed(&skeleton)
        .into_iter()
        .chain(previous.as_deref().map(needed).unwrap_or_default())
        .map(|(root, path)| {
            let call = daemon.read(cx).request::<fs::ReadFile>(fs::ReadParams {
                workspace: workspace.clone(),
                root,
                path: path.clone(),
                max_bytes: Some(4 * 1024 * 1024),
            });
            (root, path, call)
        })
        .collect();
    Box::pin(async move {
        let mut texts = Texts::new();
        for (root, path, call) in reads {
            let text = match call.await {
                Ok(r) if r.binary => Err("a binary file".to_owned()),
                Ok(r) => Ok(r.text),
                Err(DaemonError::Rpc(e)) if e.code == coqo_protocol::methods::codes::NOT_FOUND => {
                    Ok(None)
                }
                Err(e) => Err(message(e)),
            };
            texts.insert((root, path), text);
        }
        Ok(build(&skeleton, previous.as_deref(), compare, &texts))
    })
}

/// How the view lists `f`.
pub fn source_file(f: &SkeletonFile) -> SourceFile {
    let change = match f.change {
        Some(ShapeChange::Add) => FileChange::Added,
        Some(ShapeChange::Remove) => FileChange::Deleted,
        Some(ShapeChange::Move) => FileChange::Renamed,
        Some(ShapeChange::Modify) | None => FileChange::Modified,
    };
    SourceFile {
        path: f.path.clone(),
        change,
        orig_path: f.orig_path.clone(),
        additions: f.diff.additions,
        deletions: f.diff.deletions,
        binary: false,
        hash: None,
    }
}

impl DiffSource for SkeletonDiffSource {
    fn identity(&self) -> String {
        let shown = self.shown.borrow();
        match &shown.skeleton {
            Some(s) => format!("skeleton:{}", s.id),
            None => "skeleton".to_owned(),
        }
    }

    fn title(&self) -> SharedString {
        "Proposed code".into()
    }

    fn base_label(&self) -> SharedString {
        let shown = self.shown.borrow();
        match (shown.compare, &shown.previous) {
            (Compare::Previous, Some(p)) => format!("r{}", p.revision).into(),
            _ => "working tree".into(),
        }
    }

    fn head_label(&self) -> SharedString {
        let shown = self.shown.borrow();
        match &shown.skeleton {
            Some(s) => format!("r{} proposal", s.revision).into(),
            None => "proposal".into(),
        }
    }

    fn viewed_word(&self) -> &'static str {
        "seen"
    }

    fn files(&self, _: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let files: Vec<SourceFile> = self.shown.borrow().files.iter().map(source_file).collect();
        Box::pin(async move { Ok(files) })
    }

    fn file(
        &self,
        file: &SourceFile,
        _: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let path = file.path.clone();
        let diff = self
            .shown
            .borrow()
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.diff.clone());
        Box::pin(async move { diff.ok_or_else(|| format!("{path} is not in the skeleton")) })
    }
}
