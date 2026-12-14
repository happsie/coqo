// SPDX-License-Identifier: Apache-2.0

//! What a command changed in a git work tree (ADR 0061, #1106).
//!
//! An agent that changes a file through a shell command (`printf … > f`,
//! `sed -i`) reports an `execute` tool call with no diff. The session
//! manager takes a [`Snapshot`] of the work tree before the command and
//! another after it, and [`changes`] turns the two into the `diff` content
//! an edit tool call carries.
//!
//! - A snapshot is `git status` (through [`coqo_git`], which reads with
//!   `gix` and writes nothing): `HEAD`, and every path that differs from it
//!   (modified, staged, deleted, untracked; never ignored), with the text of
//!   each such file. A file that is clean at a snapshot is as `HEAD` has
//!   it, so its text is read from the commit only when it is needed.
//! - A folder that is not in a git repository has no snapshot, and so no
//!   diff.
//! - Everything is bounded: see the constants.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use coqo_git::{Git, GitOptions, Repo, Side};
use coqo_protocol::methods::agents::{ContentBlock, ToolCallContent};

/// The most changed paths a snapshot follows. A work tree with more has no
/// snapshot (a `node_modules` nobody ignored, say).
pub(crate) const MAX_DIRTY: usize = 2000;
/// The largest file (either side) shown as a diff.
pub(crate) const MAX_FILE_BYTES: u64 = 256 * 1024;
/// The most file text one snapshot holds. Files past it are followed by
/// size and time only: a change to one is counted, not shown.
pub(crate) const MAX_SNAPSHOT_BYTES: u64 = 8 * 1024 * 1024;
/// The most diffs attached to one call.
pub(crate) const MAX_FILES: usize = 20;
/// The most text (both sides) in one call's diffs.
pub(crate) const MAX_DIFF_BYTES: usize = 1024 * 1024;
/// The most files read from a commit for one call.
const MAX_LOOKUPS: usize = 200;

/// A file's size and time on disk; `None` when it is not there.
type Stamp = Option<(u64, Option<SystemTime>)>;

/// What a snapshot knows of one path.
#[derive(Debug)]
struct FileState {
    stamp: Stamp,
    body: Body,
}

/// A file's contents, as far as a diff can show them.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Body {
    /// No such file.
    Missing,
    /// Its text.
    Text(String),
    /// Something a diff doesn't show: binary, too large, not a regular
    /// file, or unreadable.
    Opaque,
}

impl Body {
    fn of_bytes(bytes: Vec<u8>) -> Self {
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Self::Opaque;
        }
        String::from_utf8(bytes).map_or(Self::Opaque, Self::Text)
    }

    fn len(&self) -> usize {
        match self {
            Self::Text(t) => t.len(),
            _ => 0,
        }
    }
}

/// A git work tree at one moment: `HEAD` and the files that differ from it.
#[derive(Debug)]
pub(crate) struct Snapshot {
    /// The work tree's top folder (canonical).
    workdir: PathBuf,
    /// The commit `HEAD` is at; `None` before the first commit.
    head: Option<String>,
    /// The paths `git status` lists (repository-relative).
    files: BTreeMap<String, Arc<FileState>>,
}

fn stamp(meta: &Metadata) -> Stamp {
    Some((meta.len(), meta.modified().ok()))
}

impl Snapshot {
    /// The work tree that contains `dir`, now. `prev` is an earlier
    /// snapshot of it: a file with the same size and time as then is not
    /// read again. `None` when `dir` is not in a git work tree, when git
    /// can't read it, or when more than [`MAX_DIRTY`] paths are changed.
    /// Blocking.
    pub fn take(dir: &Path, prev: Option<&Snapshot>) -> Option<Self> {
        let repo = Git::new(GitOptions::default()).open(dir).ok()?;
        let status = repo.status().ok()?;
        if status.entries.len() > MAX_DIRTY {
            tracing::debug!(dir = %dir.display(), "too many changed files to follow a command's changes");
            return None;
        }
        let workdir = repo.workdir().to_path_buf();
        let prev = prev.filter(|p| p.workdir == workdir);
        let mut budget = MAX_SNAPSHOT_BYTES;
        let mut files = BTreeMap::new();
        let paths = status
            .entries
            .iter()
            .flat_map(|e| [Some(&e.path), e.orig_path.as_ref()])
            .flatten()
            // A folder git does not look into (a nested repository).
            .filter(|p| !p.ends_with('/'));
        for path in paths {
            if files.contains_key(path) {
                continue;
            }
            let state = file_state(&repo, path, prev.and_then(|p| p.files.get(path)), budget);
            budget = budget.saturating_sub(state.body.len() as u64);
            files.insert(path.clone(), state);
        }
        Some(Self {
            workdir,
            head: status.head.oid,
            files,
        })
    }
}

fn file_state(
    repo: &Repo,
    path: &str,
    prev: Option<&Arc<FileState>>,
    budget: u64,
) -> Arc<FileState> {
    let meta = std::fs::symlink_metadata(repo.workdir().join(path)).ok();
    let stamp = meta.as_ref().and_then(stamp);
    if let Some(prev) = prev.filter(|p| p.stamp == stamp && stamp.is_some()) {
        return Arc::clone(prev);
    }
    let body = match &meta {
        None => Body::Missing,
        Some(m) if !m.is_file() || m.len() > MAX_FILE_BYTES.min(budget) => Body::Opaque,
        Some(_) => match repo.read_file(&Side::Worktree, path) {
            Ok(Some(bytes)) => Body::of_bytes(bytes),
            Ok(None) => Body::Missing,
            Err(_) => Body::Opaque,
        },
    };
    Arc::new(FileState { stamp, body })
}

/// What changed between two snapshots.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Changes {
    /// One `diff` per changed text file, by path, up to the caps.
    pub diffs: Vec<ToolCallContent>,
    /// Changed files not among `diffs`: past a cap, binary or too large.
    pub more: usize,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.diffs.is_empty() && self.more == 0
    }

    /// The tool call content: the diffs, then a line counting the files
    /// that have none.
    pub fn into_content(self) -> Vec<ToolCallContent> {
        let mut content = self.diffs;
        if self.more > 0 {
            let files = if self.more == 1 { "file" } else { "files" };
            let more = if content.is_empty() { "" } else { "more " };
            content.push(ToolCallContent::Content {
                content: ContentBlock::text(format!("{} {more}{files} changed", self.more)),
            });
        }
        content
    }
}

/// A file as the commit `head` has it.
fn committed(repo: &Repo, head: Option<&str>, path: &str) -> Body {
    let Some(head) = head else {
        return Body::Missing;
    };
    match repo.read_file(&Side::Rev(head.to_owned()), path) {
        Ok(Some(bytes)) => Body::of_bytes(bytes),
        Ok(None) => Body::Missing,
        Err(_) => Body::Opaque,
    }
}

/// The files whose contents differ between `before` and `after` (two
/// snapshots of one work tree), leaving out the absolute paths in `skip`,
/// and the files last written before `since` (#1356): `before` can be
/// older than the command, and what changed before the command started is
/// not the command's. A deleted file has no time and is kept. Blocking.
pub(crate) fn changes(
    before: &Snapshot,
    after: &Snapshot,
    skip: &HashSet<PathBuf>,
    since: Option<SystemTime>,
) -> Changes {
    let mut found = Changes::default();
    if before.workdir != after.workdir {
        return found;
    }
    let Ok(repo) = Git::new(GitOptions::default()).open(&after.workdir) else {
        return found;
    };
    let same_head = before.head == after.head;
    let mut lookups = 0;
    let mut bytes = 0;
    let paths: BTreeSet<&String> = before.files.keys().chain(after.files.keys()).collect();
    for path in paths {
        let (old, new) = (before.files.get(path), after.files.get(path));
        if let (Some(old), Some(new)) = (old, new)
            && (Arc::ptr_eq(old, new) || (old.stamp == new.stamp && old.stamp.is_some()))
        {
            continue;
        }
        let full = after.workdir.join(path);
        if skip.contains(&full) || since.is_some_and(|since| written_before(&full, since)) {
            continue;
        }
        // A path a snapshot doesn't list was as its commit has it.
        if (old.is_none() || new.is_none()) && lookups == MAX_LOOKUPS {
            // Not read: with one commit on both sides, a path only one
            // snapshot lists has changed.
            if same_head && old.is_some() != new.is_some() {
                found.more += 1;
            }
            continue;
        }
        let mut side = |state: Option<&Arc<FileState>>, head: &Option<String>| match state {
            Some(state) => state.body.clone(),
            None => {
                lookups += 1;
                committed(&repo, head.as_deref(), path)
            }
        };
        let old = side(old, &before.head);
        let new = side(new, &after.head);
        let (old_text, new_text) = match (old, new) {
            (old, new) if old == new && old != Body::Opaque => continue,
            (Body::Opaque, _) | (_, Body::Opaque) => {
                found.more += 1;
                continue;
            }
            (Body::Missing, Body::Text(new)) => (None, new),
            (Body::Text(old), Body::Missing) => (Some(old), String::new()),
            (Body::Text(old), Body::Text(new)) => (Some(old), new),
            (Body::Missing, Body::Missing) => continue,
        };
        let size = old_text.as_ref().map_or(0, String::len) + new_text.len();
        if found.diffs.len() == MAX_FILES || bytes + size > MAX_DIFF_BYTES {
            found.more += 1;
            continue;
        }
        bytes += size;
        found.diffs.push(ToolCallContent::Diff {
            path: full.display().to_string(),
            old_text,
            new_text,
        });
    }
    found
}

/// Whether the file at `path` was last written before `at`.
fn written_before(path: &Path, at: SystemTime) -> bool {
    std::fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|written| written < at)
}

/// Whether tool call content has a `diff`.
pub(crate) fn has_diff(content: &[ToolCallContent]) -> bool {
    content
        .iter()
        .any(|c| matches!(c, ToolCallContent::Diff { .. }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use coqo_git::testing::Fixture;

    fn repo() -> (tempfile::TempDir, Fixture) {
        let dir = tempfile::tempdir().unwrap();
        let f = Fixture::init(&dir.path().join("repo"));
        f.write(".gitignore", "target/\n");
        f.write("kept.txt", "one\ntwo\n");
        f.write("gone.txt", "bye\n");
        f.commit_all("first");
        (dir, f)
    }

    fn snap(f: &Fixture) -> Snapshot {
        Snapshot::take(f.path(), None).expect("a snapshot")
    }

    fn between(f: &Fixture, command: impl FnOnce()) -> Changes {
        let before = snap(f);
        command();
        let after = Snapshot::take(f.path(), Some(&before)).expect("a snapshot");
        changes(&before, &after, &HashSet::new(), None)
    }

    fn diff(f: &Fixture, rel: &str, old: Option<&str>, new: &str) -> ToolCallContent {
        ToolCallContent::Diff {
            path: f.path().join(rel).display().to_string(),
            old_text: old.map(str::to_owned),
            new_text: new.to_owned(),
        }
    }

    fn note(text: &str) -> ToolCallContent {
        ToolCallContent::Content {
            content: ContentBlock::text(text),
        }
    }

    #[test]
    fn a_new_a_modified_and_a_deleted_file_each_get_a_diff() {
        let (_dir, f) = repo();
        let found = between(&f, || {
            f.write("src/new.txt", "hello\n");
            f.write("kept.txt", "one\n2\n");
            std::fs::remove_file(f.path().join("gone.txt")).unwrap();
        });
        assert_eq!(
            found.into_content(),
            vec![
                diff(&f, "gone.txt", Some("bye\n"), ""),
                diff(&f, "kept.txt", Some("one\ntwo\n"), "one\n2\n"),
                diff(&f, "src/new.txt", None, "hello\n"),
            ]
        );
    }

    #[test]
    fn a_command_that_changes_nothing_has_no_changes() {
        let (_dir, f) = repo();
        // Changed before the command, and left alone by it.
        f.write("kept.txt", "mine\n");
        f.write("draft.txt", "wip\n");
        assert!(between(&f, || {}).is_empty());
    }

    #[test]
    fn a_file_that_was_already_changed_is_diffed_from_what_it_was() {
        let (_dir, f) = repo();
        f.write("kept.txt", "mine\n");
        f.write("draft.txt", "wip\n");
        let found = between(&f, || {
            f.write("kept.txt", "mine\nand the agent's\n");
            f.write("draft.txt", "done!\n");
        });
        assert_eq!(
            found.into_content(),
            vec![
                diff(&f, "draft.txt", Some("wip\n"), "done!\n"),
                diff(&f, "kept.txt", Some("mine\n"), "mine\nand the agent's\n"),
            ]
        );
    }

    #[test]
    fn a_change_put_back_and_a_commit_are_no_change() {
        let (_dir, f) = repo();
        f.write("kept.txt", "mine\n");
        // `git checkout -- kept.txt`: the file is clean again, and changed.
        let found = between(&f, || {
            f.git(&["checkout", "--", "kept.txt"]);
        });
        assert_eq!(
            found.into_content(),
            vec![diff(&f, "kept.txt", Some("mine\n"), "one\ntwo\n")]
        );
        // A commit moves `HEAD` and changes no file.
        f.write("kept.txt", "mine\n");
        let found = between(&f, || {
            f.commit_all("second");
        });
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn an_ignored_file_is_not_followed() {
        let (_dir, f) = repo();
        let found = between(&f, || {
            f.write("target/out.txt", "built\n");
            f.write("seen.txt", "x\n");
        });
        assert_eq!(
            found.into_content(),
            vec![diff(&f, "seen.txt", None, "x\n")]
        );
    }

    #[test]
    fn a_folder_outside_git_has_no_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        assert!(Snapshot::take(dir.path(), None).is_none());
        assert!(Snapshot::take(&dir.path().join("missing"), None).is_none());
    }

    #[test]
    fn a_repository_without_a_commit_works() {
        let dir = tempfile::tempdir().unwrap();
        let f = Fixture::init(dir.path());
        let found = between(&f, || f.write("first.txt", "1\n"));
        assert_eq!(
            found.into_content(),
            vec![diff(&f, "first.txt", None, "1\n")]
        );
    }

    #[test]
    fn files_past_the_cap_are_counted() {
        let (_dir, f) = repo();
        let found = between(&f, || {
            for n in 0..MAX_FILES + 3 {
                f.write(&format!("many/{n:02}.txt"), "x\n");
            }
        });
        assert_eq!((found.diffs.len(), found.more), (MAX_FILES, 3));
        let content = found.into_content();
        assert_eq!(content.len(), MAX_FILES + 1);
        assert_eq!(content.last(), Some(&note("3 more files changed")));
    }

    #[test]
    fn a_binary_and_a_large_file_are_counted_not_shown() {
        let (_dir, f) = repo();
        let found = between(&f, || {
            std::fs::write(f.path().join("image.bin"), [0u8, 159, 146, 150]).unwrap();
        });
        assert_eq!(found.into_content(), vec![note("1 file changed")]);
        let big = "x".repeat(MAX_FILE_BYTES as usize + 1);
        let found = between(&f, || {
            f.write("big.txt", &big);
            f.write("small.txt", "s\n");
        });
        assert_eq!(
            found.into_content(),
            vec![
                diff(&f, "small.txt", None, "s\n"),
                note("1 more file changed")
            ]
        );
    }

    #[test]
    fn the_diff_text_is_capped() {
        let (_dir, f) = repo();
        // Each file is under the per-file cap; together they pass the
        // total.
        let text = "y".repeat(MAX_FILE_BYTES as usize - 1);
        let files = MAX_DIFF_BYTES / text.len() + 2;
        let found = between(&f, || {
            for n in 0..files {
                f.write(&format!("part{n}.txt"), &text);
            }
        });
        assert_eq!(found.diffs.len(), MAX_DIFF_BYTES / text.len());
        assert_eq!(found.more, 2);
    }

    #[test]
    fn too_many_changed_files_give_no_snapshot() {
        let (_dir, f) = repo();
        for n in 0..=MAX_DIRTY {
            f.write(&format!("lots/{n}.txt"), "");
        }
        assert!(Snapshot::take(f.path(), None).is_none());
    }

    #[test]
    fn skipped_paths_are_left_out() {
        let (_dir, f) = repo();
        let before = snap(&f);
        f.write("a.txt", "a\n");
        f.write("b.txt", "b\n");
        let after = snap(&f);
        let skip = HashSet::from([f.path().join("a.txt")]);
        assert_eq!(
            changes(&before, &after, &skip, None).into_content(),
            vec![diff(&f, "b.txt", None, "b\n")]
        );
    }

    /// #1356: what was written before the command started is not its; a
    /// deleted file has no time and stays.
    #[test]
    fn files_written_before_the_command_started_are_left_out() {
        let (_dir, f) = repo();
        let before = snap(&f);
        f.write("earlier.txt", "someone else's\n");
        let long_ago = SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(f.path().join("earlier.txt"))
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        let started = long_ago + std::time::Duration::from_secs(30);
        f.write("now.txt", "the command's\n");
        std::fs::remove_file(f.path().join("gone.txt")).unwrap();
        let after = snap(&f);
        assert_eq!(
            changes(&before, &after, &HashSet::new(), Some(started)).into_content(),
            vec![
                diff(&f, "gone.txt", Some("bye\n"), ""),
                diff(&f, "now.txt", None, "the command's\n"),
            ]
        );
    }

    #[test]
    fn a_snapshot_changes_nothing_in_the_repository() {
        let (_dir, f) = repo();
        f.write("kept.txt", "mine\n");
        let index = f.path().join(".git/index");
        let stamp = |p: &Path| std::fs::metadata(p).unwrap().modified().unwrap();
        let (before, objects) = (stamp(&index), f.git(&["count-objects", "-v"]));
        let _ = between(&f, || f.write("new.txt", "n\n"));
        assert_eq!(stamp(&index), before);
        assert_eq!(f.git(&["count-objects", "-v"]), objects);
    }
}
