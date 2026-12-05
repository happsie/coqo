// SPDX-License-Identifier: Apache-2.0

//! A change request's files as a [`DiffSource`] (ADR 0021): the shared
//! diff view shows a pull request the way it shows local changes.
//!
//! - **Old side:** the file at the merge base (a renamed file's old path);
//!   nothing for an added file.
//! - **New side:** the file at the head commit; nothing for a removed one.
//! - **Lazy** ([`DiffSource::lazy`]): the file list comes with the PR
//!   (`prs/files`, no contents); each file's two sides are read
//!   (`prs/file`) only when the view shows it. A 150-file pull request
//!   costs two reads per file looked at, not 300 up front.
//! - The diff is computed here, every line of both sides, so every fold
//!   can open, like any other source.

use std::{cell::RefCell, rc::Rc};

use coqo_protocol::methods::{
    git::{FileChange, FileDiff, FileSide, Hunk},
    prs::{ChangeRef, PrFile, PrFileContent, PrFileParams, PrFileStatus, PrSide},
};
use coqo_ui::gpui::{App, SharedString};
use futures::future::BoxFuture;

use super::backend::Backend;
use crate::diff::{DiffSource, SourceFile, patch::Fnv, source::SourceError};
use crate::skeleton::source::line_diff;

/// The diff source of one change request. See the module docs.
pub struct ChangeRequestDiffSource {
    id: ChangeRef,
    base: SharedString,
    head: SharedString,
    /// The head commit the files are of: part of each file's fingerprint,
    /// so "viewed" clears when a push changes the file.
    head_sha: String,
    /// The commit the base side is read at.
    merge_base: String,
    files: Rc<RefCell<Vec<PrFile>>>,
    backend: Backend,
}

impl std::fmt::Debug for ChangeRequestDiffSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeRequestDiffSource")
            .field("id", &self.id)
            .field("files", &self.files.borrow().len())
            .finish_non_exhaustive()
    }
}

impl ChangeRequestDiffSource {
    /// `id`'s files, `base_ref` → `head_ref`, read through `backend`.
    pub fn new(
        id: ChangeRef,
        base_ref: &str,
        head_ref: &str,
        head_sha: &str,
        merge_base: &str,
        files: Vec<PrFile>,
        backend: Backend,
    ) -> Self {
        Self {
            id,
            base: base_ref.to_owned().into(),
            head: head_ref.to_owned().into(),
            head_sha: head_sha.to_owned(),
            merge_base: merge_base.to_owned(),
            files: Rc::new(RefCell::new(files)),
            backend,
        }
    }
}

/// The diff view's entry for `f`.
pub fn source_file(f: &PrFile, head_sha: &str) -> SourceFile {
    let change = match f.status {
        PrFileStatus::Added => FileChange::Added,
        PrFileStatus::Removed => FileChange::Deleted,
        PrFileStatus::Renamed => FileChange::Renamed,
        PrFileStatus::Copied => FileChange::Added,
        PrFileStatus::Modified => FileChange::Modified,
    };
    // The file's path, its counts and the head commit: a push that changes
    // the file changes its counts or the commit (a push that leaves it
    // alone changes the commit too, which clears "viewed" a little early).
    let mut h = Fnv::default();
    h.write(f.path.as_bytes());
    h.write(&f.additions.to_le_bytes());
    h.write(&f.deletions.to_le_bytes());
    h.write(head_sha.as_bytes());
    SourceFile {
        path: f.path.clone(),
        change,
        orig_path: f.previous_path.clone(),
        additions: u32::try_from(f.additions).unwrap_or(u32::MAX),
        deletions: u32::try_from(f.deletions).unwrap_or(u32::MAX),
        binary: f.binary,
        hash: Some(format!("{:016x}", h.0)),
    }
}

/// A side's text, or why the diff can't show it.
fn side_text(c: PrFileContent) -> Result<Option<String>, Side> {
    match c {
        PrFileContent::Missing => Ok(None),
        PrFileContent::Text { text } => Ok(Some(text)),
        PrFileContent::Binary => Err(Side::Binary),
        PrFileContent::TooLarge { size_bytes } => Err(Side::TooLarge(size_bytes)),
    }
}

enum Side {
    Binary,
    TooLarge(u64),
}

/// The diff of `file` between `old` and `new` (`None`: not on that side),
/// every line in one hunk.
pub fn build_diff(file: &SourceFile, old: Option<&str>, new: Option<&str>) -> FileDiff {
    let (lines, additions, deletions) = line_diff(old.unwrap_or(""), new.unwrap_or(""));
    let old_lines = lines.iter().filter(|l| l.old_line.is_some()).count() as u32;
    let new_lines = lines.iter().filter(|l| l.new_line.is_some()).count() as u32;
    let side = |present: bool| {
        present.then_some(FileSide {
            mode: 0o100644,
            oid: None,
        })
    };
    FileDiff {
        path: file.path.clone(),
        orig_path: file.orig_path.clone(),
        old: side(old.is_some()),
        new: side(new.is_some()),
        binary: false,
        hunks: if lines.is_empty() {
            Vec::new()
        } else {
            vec![Hunk {
                old_start: u32::from(old_lines > 0),
                old_lines,
                new_start: u32::from(new_lines > 0),
                new_lines,
                section: None,
                lines,
            }]
        },
        additions,
        deletions,
    }
}

/// A binary file's diff: no lines.
fn binary_diff(file: &SourceFile) -> FileDiff {
    FileDiff {
        path: file.path.clone(),
        orig_path: file.orig_path.clone(),
        old: (file.change != FileChange::Added).then_some(FileSide {
            mode: 0o100644,
            oid: None,
        }),
        new: (file.change != FileChange::Deleted).then_some(FileSide {
            mode: 0o100644,
            oid: None,
        }),
        binary: true,
        hunks: Vec::new(),
        additions: 0,
        deletions: 0,
    }
}

impl DiffSource for ChangeRequestDiffSource {
    fn identity(&self) -> String {
        format!(
            "pr:{}:{}/{}/{}#{}",
            self.id.repo.provider,
            self.id.repo.host.to_ascii_lowercase(),
            self.id.repo.owner,
            self.id.repo.name,
            self.id.number
        )
    }

    fn base_label(&self) -> SharedString {
        self.base.clone()
    }

    fn head_label(&self) -> SharedString {
        self.head.clone()
    }

    fn lazy(&self) -> bool {
        true
    }

    fn files(&self, _: &mut App) -> BoxFuture<'static, Result<Vec<SourceFile>, SourceError>> {
        let files: Vec<SourceFile> = self
            .files
            .borrow()
            .iter()
            .map(|f| source_file(f, &self.head_sha))
            .collect();
        Box::pin(async move { Ok(files) })
    }

    fn file(
        &self,
        file: &SourceFile,
        cx: &mut App,
    ) -> BoxFuture<'static, Result<FileDiff, SourceError>> {
        let file = file.clone();
        if file.binary {
            return Box::pin(async move { Ok(binary_diff(&file)) });
        }
        let read = |path: &str, side: PrSide, cx: &mut App| {
            // Pinned to the commits the file list is of.
            let commit = match side {
                PrSide::Base => &self.merge_base,
                PrSide::Head => &self.head_sha,
            };
            self.backend.file(
                &PrFileParams {
                    id: self.id.clone(),
                    path: path.to_owned(),
                    side,
                    commit: Some(commit.clone()),
                },
                cx,
            )
        };
        let base = (file.change != FileChange::Added).then(|| {
            let path = file.orig_path.as_deref().unwrap_or(&file.path);
            read(path, PrSide::Base, cx)
        });
        let head = (file.change != FileChange::Deleted).then(|| read(&file.path, PrSide::Head, cx));
        let executor = cx.background_executor().clone();
        Box::pin(async move {
            let base = match base {
                Some(f) => f.await.map_err(|e| e.message())?,
                None => PrFileContent::Missing,
            };
            let head = match head {
                Some(f) => f.await.map_err(|e| e.message())?,
                None => PrFileContent::Missing,
            };
            match (side_text(base), side_text(head)) {
                // The line diff of two big files is seconds of work: off
                // the main thread.
                (Ok(old), Ok(new)) => Ok(executor
                    .spawn(async move { build_diff(&file, old.as_deref(), new.as_deref()) })
                    .await),
                (Err(Side::TooLarge(n)), _) | (_, Err(Side::TooLarge(n))) => Err(format!(
                    "{} is too large to show here ({} MiB)",
                    file.path,
                    n.div_ceil(1024 * 1024)
                )),
                _ => Ok(binary_diff(&file)),
            }
        })
    }
}
