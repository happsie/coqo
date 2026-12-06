// SPDX-License-Identifier: Apache-2.0

//! A mod's `fs/*` writes, confined (#1072): the gate checked a real,
//! symlink-free path, then a folder on it became a symlink before the
//! operation ran. The operation is refused, and nothing changes where the
//! symlink points. Each test is the seam: it holds the checked path, swaps,
//! then acts; no threads, no sleeps.

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use coqo_protocol::methods::fs::EntryKind;

use super::super::restore::Restores;
use super::*;

struct Tree {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    all: Vec<PathBuf>,
}

/// A root with git's own folder (`.git/hooks`, `.git/config`), `src/a.rs`
/// and `a.sh`.
fn tree() -> Tree {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap().join("root");
    fs::create_dir_all(root.join(".git/hooks")).unwrap();
    fs::write(root.join(".git/config"), "[core]\n").unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/a.rs"), "a").unwrap();
    fs::write(root.join("a.sh"), "#!/bin/sh\n").unwrap();
    let all = vec![root.clone()];
    Tree {
        _tmp: tmp,
        root,
        all,
    }
}

impl Tree {
    fn roots(&self) -> Roots<'_> {
        Roots {
            root: &self.root,
            all: &self.all,
            confined: true,
        }
    }

    /// `src` becomes a symlink to `to` (relative to the root), after the
    /// gate checked a path through it.
    fn swap_src_for(&self, to: &str) {
        fs::rename(self.root.join("src"), self.root.join("src.old")).unwrap();
        symlink(self.root.join(to), self.root.join("src")).unwrap();
    }

    fn names(&self, rel: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.root.join(rel))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn refused<T: std::fmt::Debug>(r: Result<T, ErrorObject>) {
    let e = r.unwrap_err();
    assert!(e.message.contains("symlink"), "{e:?}");
}

#[test]
fn create_never_follows_a_swapped_folder() {
    let t = tree();
    t.swap_src_for(".git/hooks");
    refused(create(&t.roots(), "src/pre-commit", EntryKind::File));
    refused(create(&t.roots(), "src/deep/pre-commit", EntryKind::File));
    refused(create(&t.roots(), "src/new", EntryKind::Dir));
    assert!(t.names(".git/hooks").is_empty());
}

#[test]
fn rename_never_moves_into_a_swapped_folder() {
    let t = tree();
    t.swap_src_for(".git/hooks");
    refused(rename(&t.roots(), "a.sh", "src/pre-commit"));
    assert!(t.names(".git/hooks").is_empty());
    assert!(t.root.join("a.sh").exists());
}

#[test]
fn rename_never_moves_out_of_a_swapped_folder() {
    let t = tree();
    t.swap_src_for(".git");
    refused(rename(&t.roots(), "src/config", "config"));
    assert!(t.root.join(".git/config").exists());
    assert!(!t.root.join("config").exists());
}

#[test]
fn copy_never_lands_in_a_swapped_folder() {
    let t = tree();
    t.swap_src_for(".git/hooks");
    refused(copy(&t.roots(), "a.sh", "src"));
    assert!(t.names(".git/hooks").is_empty());
}

#[test]
fn copy_never_reads_through_a_swapped_folder() {
    let t = tree();
    t.swap_src_for(".git");
    refused(copy(&t.roots(), "src/config", ""));
    assert!(!t.root.join("config").exists());
}

#[test]
fn delete_never_bins_through_a_swapped_folder() {
    let t = tree();
    let bin = t.root.parent().unwrap().join("bin");
    t.swap_src_for(".git");
    refused(delete(&t.roots(), "src/config", false, &Trash::Folder(bin)));
    assert!(t.root.join(".git/config").exists());
}

#[test]
fn restore_never_lands_in_a_swapped_folder() {
    let t = tree();
    let data = t.root.parent().unwrap();
    let restores = Restores::new(data.join("undo"), true);
    let trash = Trash::Folder(data.join("bin"));
    let deleted = restores
        .delete(&t.roots(), "src/a.rs", false, &trash)
        .unwrap();
    let token = deleted.restore.unwrap();
    t.swap_src_for(".git/hooks");
    refused(restores.restore(&t.roots(), "src/a.rs", &token));
    assert!(t.names(".git/hooks").is_empty());
}

/// Nothing swapped: each operation works as the file tree's does.
#[test]
fn confined_operations_work_on_a_tree_left_alone() {
    let t = tree();
    let roots = t.roots();
    assert_eq!(
        create(&roots, "src/deep/new.rs", EntryKind::File).unwrap(),
        "src/deep/new.rs"
    );
    assert!(create(&roots, "src/deep/new.rs", EntryKind::File).is_err());
    create(&roots, "docs", EntryKind::Dir).unwrap();
    rename(&roots, "src/deep/new.rs", "docs/moved.rs").unwrap();
    assert!(t.root.join("docs/moved.rs").is_file());
    symlink("a.rs", t.root.join("src/link.rs")).unwrap();
    assert_eq!(copy(&roots, "src", "docs").unwrap(), "docs/src");
    assert_eq!(
        fs::read_to_string(t.root.join("docs/src/a.rs")).unwrap(),
        "a"
    );
    assert_eq!(
        fs::read_link(t.root.join("docs/src/link.rs")).unwrap(),
        Path::new("a.rs")
    );
    assert_eq!(copy(&roots, "a.sh", "").unwrap(), "a copy.sh");
    let data = t.root.parent().unwrap();
    let restores = Restores::new(data.join("undo"), true);
    let trash = Trash::Folder(data.join("bin"));
    let deleted = restores.delete(&roots, "docs", false, &trash).unwrap();
    assert!(!t.root.join("docs").exists());
    restores
        .restore(&roots, "docs", &deleted.restore.unwrap())
        .unwrap();
    assert_eq!(
        fs::read_to_string(t.root.join("docs/src/a.rs")).unwrap(),
        "a"
    );
    // The link was renamed and removed as a link, never through it.
    rename(&roots, "src/link.rs", "src/link2.rs").unwrap();
    delete(&roots, "src/link2.rs", false, &trash).unwrap();
    assert_eq!(fs::read_to_string(t.root.join("src/a.rs")).unwrap(), "a");
}
