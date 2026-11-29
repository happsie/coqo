// SPDX-License-Identifier: Apache-2.0

//! The skeleton's stub diff as a [`DiffSource`] (ADR 0021, ADR 0035
//! Decision 10).
//!
//! - **Old side:** each file as it is in the worktree (empty for a new
//!   file; the move's source for a moved one), read with `fs/read`. When an
//!   r2 is compared with r1 ([`Compare::Previous`]), a shape's old side is
//!   its r1 stub instead.
//! - **New side:** the proposal (the stub; nothing for a removed file; the
//!   file unchanged for one that only has flow steps). It never goes through
//!   file buffers, so nothing can be saved before approval.
//! - **Flow steps** are not lines of either side: [`StubFile::worktree_to_new`]
//!   maps their anchors (lines of the worktree file) to new-side lines, and
//!   the review draws them as ghost rows there.
//!
//! `watch` follows `skeletons/changes` for the skeleton.

// Accessors serve the tests and #279/#282.
#![cfg_attr(not(test), allow(dead_code))]

use std::{collections::HashMap, rc::Rc};

use coqo_protocol::methods::{
    fs,
    git::{DiffLine, FileChange, FileDiff, FileSide, Hunk, LineKind},
    skeletons::{
        self as skm, ElementKind, ShapeChange, Skeleton, SkeletonChangesParams, SkeletonId,
    },
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::gpui::{App, SharedString, Subscription, Window};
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

/// A file of the skeleton, with its stub diff.
#[derive(Clone, Debug, PartialEq)]
pub struct StubFile {
    pub root: RootId,
    /// The path on the new side (a move's destination).
    pub path: String,
    /// Where a moved file was.
    pub orig_path: Option<String>,
    /// The shape's change; `None` for a file that only has flow steps.
    pub change: Option<ShapeChange>,
    /// The shape element of the file (an index into the skeleton's
    /// elements).
    pub shape: Option<usize>,
    /// The flow elements anchored in the file, in proposal order.
    pub flows: Vec<usize>,
    /// Old side against new, every line in one hunk.
    pub diff: FileDiff,
    /// For each line of the worktree file (0-based), the new side's line
    /// it is (1-based); `None` where the stub removes it.
    pub worktree_to_new: Vec<Option<u32>>,
    /// Changed stub lines against the worktree, whatever is compared: the
    /// skeleton's size.
    pub stub_changes: u32,
    /// The old side could not be read.
    pub error: Option<String>,
}

impl StubFile {
    /// The lines, old against new.
    pub fn lines(&self) -> &[DiffLine] {
        self.diff.hunks.first().map_or(&[], |h| h.lines.as_slice())
    }

    /// Whether the file changes at all (a move with nothing else, or flow
    /// steps alone, does not).
    pub fn has_changes(&self) -> bool {
        self.diff.additions + self.diff.deletions > 0
    }

    /// Whether the file is a move and nothing else.
    pub fn moved_only(&self) -> bool {
        self.change == Some(ShapeChange::Move) && !self.has_changes() && self.flows.is_empty()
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

/// The new side of shape element `e` (by id) of `s`: its stub, the moved
/// file for a move without one, nothing for a removal.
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

/// The stub files of `s`, in proposal order, compared as `compare` says
/// (`prev` is the revision before, for [`Compare::Previous`]).
pub fn build(
    s: &Skeleton,
    prev: Option<&Skeleton>,
    compare: Compare,
    texts: &Texts,
) -> Vec<StubFile> {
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
            let stub_changes = if compare == Compare::WorkingTree || shape.is_none() {
                additions + deletions
            } else {
                let (_, a, d) =
                    line_diff(wt.as_deref().unwrap_or(""), new.as_deref().unwrap_or(""));
                a + d
            };
            let worktree_to_new =
                line_map(wt.as_deref().unwrap_or(""), new.as_deref().unwrap_or(""));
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
            StubFile {
                root,
                path,
                orig_path,
                change,
                shape,
                flows,
                diff,
                worktree_to_new,
                stub_changes,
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

/// For each line of `old` (0-based), the line of `new` (1-based) it is.
pub fn line_map(old: &str, new: &str) -> Vec<Option<u32>> {
    let (lines, _, _) = line_diff(old, new);
    let mut map = Vec::new();
    for l in lines {
        match (l.old_line, l.new_line) {
            (Some(_), Some(n)) => map.push(Some(n)),
            (Some(_), None) => map.push(None),
            _ => {}
        }
    }
    map
}

fn message(err: DaemonError) -> SourceError {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

/// A revision of a skeleton as a diff. See the module docs.
pub struct SkeletonDiffSource {
    skeleton: Rc<Skeleton>,
    previous: Option<Rc<Skeleton>>,
    compare: Compare,
}

impl std::fmt::Debug for SkeletonDiffSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkeletonDiffSource")
            .field("id", &self.skeleton.id)
            .field("revision", &self.skeleton.revision)
            .field("compare", &self.compare)
            .finish_non_exhaustive()
    }
}

impl SkeletonDiffSource {
    /// Revision `skeleton` against the worktree, or against `previous` with
    /// [`Compare::Previous`].
    pub fn new(skeleton: Rc<Skeleton>, previous: Option<Rc<Skeleton>>, compare: Compare) -> Self {
        Self {
            skeleton,
            previous,
            compare,
        }
    }

    /// Read the worktree files and build the stub files.
    pub fn stub_files(
        &self,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<Vec<StubFile>, SourceError>> {
        let Some(daemon) = Daemon::global(cx) else {
            return Box::pin(async { Err(message(DaemonError::NotConnected)) });
        };
        let workspace: WorkspaceId = self.skeleton.workspace.clone();
        let reads: Vec<_> = needed(&self.skeleton)
            .into_iter()
            .chain(self.previous.as_deref().map(needed).unwrap_or_default())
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
        let (skeleton, previous, compare) = (
            (*self.skeleton).clone(),
            self.previous.as_deref().cloned(),
            self.compare,
        );
        Box::pin(async move {
            let mut texts = Texts::new();
            for (root, path, call) in reads {
                let text = match call.await {
                    Ok(r) if r.binary => Err("a binary file".to_owned()),
                    Ok(r) => Ok(r.text),
                    Err(DaemonError::Rpc(e))
                        if e.code == coqo_protocol::methods::codes::NOT_FOUND =>
                    {
                        Ok(None)
                    }
                    Err(e) => Err(message(e)),
                };
                texts.insert((root, path), text);
            }
            Ok(build(&skeleton, previous.as_ref(), compare, &texts))
        })
    }
}

fn source_file(f: &StubFile) -> SourceFile {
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
        let compare = match self.compare {
            Compare::WorkingTree => "worktree",
            Compare::Previous => "previous",
        };
        format!(
            "skeleton:{}:r{}:{compare}",
            self.skeleton.id, self.skeleton.revision
        )
    }

    fn base_label(&self) -> SharedString {
        match (self.compare, &self.previous) {
            (Compare::Previous, Some(p)) => format!("r{}", p.revision).into(),
            _ => "working tree".into(),
        }
    }

    fn head_label(&self) -> SharedString {
        format!("r{} stubs", self.skeleton.revision).into()
    }

    fn files(&self, cx: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let load = self.stub_files(cx);
        Box::pin(async move { Ok(load.await?.iter().map(source_file).collect()) })
    }

    fn file(
        &self,
        file: &SourceFile,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let load = self.stub_files(cx);
        let path = file.path.clone();
        Box::pin(async move {
            load.await?
                .into_iter()
                .find(|f| f.path == path)
                .map(|f| f.diff)
                .ok_or_else(|| format!("{path} is not in the skeleton"))
        })
    }

    fn watch(
        &self,
        changed: Rc<dyn Fn(&mut App)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Subscription> {
        let daemon = Daemon::global(cx)?;
        let subscribe = daemon
            .read(cx)
            .subscribe::<skm::Changes>(SkeletonChangesParams {
                workspace: Some(self.skeleton.workspace.clone()),
            });
        let id: SkeletonId = self.skeleton.id.clone();
        let task = window.spawn(cx, async move |cx| {
            let Ok(mut events) = subscribe.await else {
                return;
            };
            while let Some(Ok(change)) = events.next().await {
                if change.summary.id == id && cx.update(|_, cx| changed(cx)).is_err() {
                    return;
                }
            }
        });
        Some(Subscription::new(move || drop(task)))
    }
}
