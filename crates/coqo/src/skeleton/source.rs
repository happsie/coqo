// SPDX-License-Identifier: Apache-2.0

//! The files a skeleton names, as the review shows them (ADR 0051).
//!
//! A skeleton is text only: it never carries code, and approving writes
//! nothing (#753). So the review shows no diff:
//!
//! - **A flow's file** is the worktree file as it is, read with `fs/read`;
//!   its steps are ghost rows at their `after` anchors, between its lines.
//! - **A shape's file** (one the change adds, removes or moves) has no
//!   lines here: its steps are all of it.
//!
//! The review follows `skeletons/changes` itself.

// Accessors serve the tests.
#![cfg_attr(not(test), allow(dead_code))]

use std::{collections::HashMap, rc::Rc};

use coqo_protocol::methods::{
    fs,
    git::{DiffLine, FileDiff, FileSide, Hunk, LineKind},
    skeletons::{ElementKind, ShapeChange, Skeleton},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::gpui::App;
use futures::future::BoxFuture;
use similar::{ChangeTag, TextDiff};

use crate::daemon::{Daemon, DaemonError};

/// What a revision after the first is shown against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Compare {
    /// On its own.
    #[default]
    WorkingTree,
    /// The revision before: its steps that changed show beside the new.
    Previous,
}

/// A file of the skeleton, with its lines.
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewFile {
    pub root: RootId,
    /// The path (a move's destination).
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
    /// The worktree file's lines, every one context, in one hunk; none for
    /// a shape's file.
    pub diff: FileDiff,
    /// The file could not be read.
    pub error: Option<String>,
}

impl ReviewFile {
    /// The lines.
    pub fn lines(&self) -> &[DiffLine] {
        self.diff.hunks.first().map_or(&[], |h| h.lines.as_slice())
    }
}

/// The worktree texts a skeleton's files need, by (root, path): `None` for
/// a file that does not exist (or could not be read: then the error).
pub type Texts = HashMap<(RootId, String), Result<Option<String>, String>>;

/// The (root, path)s whose worktree text `s` needs: its flows' files.
pub fn needed(s: &Skeleton) -> Vec<(RootId, String)> {
    let mut out: Vec<(RootId, String)> = Vec::new();
    for flow in s.elements.iter().filter_map(|e| e.flow.as_ref()) {
        let key = (flow.anchor.anchor.root, flow.anchor.anchor.path.clone());
        if !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

fn worktree(texts: &Texts, root: RootId, path: &str) -> (Option<String>, Option<String>) {
    match texts.get(&(root, path.to_owned())) {
        Some(Ok(text)) => (text.clone(), None),
        Some(Err(e)) => (None, Some(e.clone())),
        None => (None, None),
    }
}

/// The files of `s`, in the order its elements first name them.
pub fn build(s: &Skeleton, texts: &Texts) -> Vec<ReviewFile> {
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
            // A shape's file shows no code; a flow's shows the worktree's.
            let (text, error) = if shape.is_some() {
                (None, None)
            } else {
                worktree(texts, root, &path)
            };
            let text = text.unwrap_or_default();
            let (lines, _, _) = line_diff(&text, &text);
            let n = lines.len() as u32;
            let side = (!text.is_empty()).then_some(FileSide {
                mode: 0o100644,
                oid: None,
            });
            let diff = FileDiff {
                path: path.clone(),
                orig_path: orig_path.clone(),
                old: side.clone(),
                new: side,
                binary: false,
                hunks: vec![Hunk {
                    old_start: u32::from(n > 0),
                    old_lines: n,
                    new_start: u32::from(n > 0),
                    new_lines: n,
                    section: None,
                    lines,
                }],
                additions: 0,
                deletions: 0,
            };
            ReviewFile {
                root,
                path,
                orig_path,
                change,
                shape,
                flows,
                diff,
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

fn message(err: DaemonError) -> String {
    match err {
        DaemonError::NotConnected => "Not connected to coqod".to_owned(),
        err => err.to_string(),
    }
}

/// Read the files revision `skeleton` needs, and build its files.
pub fn load(
    skeleton: Rc<Skeleton>,
    cx: &mut App,
) -> BoxFuture<'static, Result<Vec<ReviewFile>, String>> {
    let Some(daemon) = Daemon::global(cx) else {
        return Box::pin(async { Err(message(DaemonError::NotConnected)) });
    };
    let workspace: WorkspaceId = skeleton.workspace.clone();
    let reads: Vec<_> = needed(&skeleton)
        .into_iter()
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
    let skeleton = (*skeleton).clone();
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
        Ok(build(&skeleton, &texts))
    })
}
