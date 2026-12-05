// SPDX-License-Identifier: Apache-2.0

//! The upstream check against local bare repositories (`file://`, no
//! network): commits behind for a branch, with and without a folder, a newer
//! tag, a moved tag, a force-pushed branch, and that a check changes
//! neither the lock's inputs nor the installed folders.

use std::path::{Path, PathBuf};

use coqo_git::GitOptions;
use coqo_git::testing::{Fixture, bare};

use super::*;
use crate::store::GitSpec;

const MANIFEST: &str = "api = 1\nid = \"acme.deploys\"\nname = \"Deploys\"\nversion = \"0.3.0\"\nrun = [\"node\", \"main.js\"]\n";

struct Env {
    tmp: tempfile::TempDir,
    work: Fixture,
    remote: PathBuf,
    store: Store,
    url: String,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let work = Fixture::init(&tmp.path().join("work"));
        let remote = bare(&tmp.path().join("remote.git"));
        work.write("mod/coqo-mod.toml", MANIFEST);
        work.write("mod/main.js", "1\n");
        work.write("docs/readme.md", "docs\n");
        work.commit_all("first");
        work.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
        work.git(&["push", "-q", "origin", "main"]);
        let store = Store::new(&tmp.path().join("data"), GitOptions::default());
        let url = format!("file://{}", remote.display());
        Self {
            tmp,
            work,
            remote,
            store,
            url,
        }
    }

    fn push(&self) {
        self.work.git(&["push", "-q", "origin", "main"]);
    }

    fn commit(&self, path: &str, text: &str) -> String {
        self.work.write(path, text);
        self.work.commit_all(&format!("change {path}"))
    }

    /// Pin `commit` as the lock would after an install of `track`.
    fn pin(&self, track: &str, subdir: Option<&str>, commit: &str) -> GitPin {
        GitPin {
            url: self.url.clone(),
            track: track.to_owned(),
            subdir: subdir.map(str::to_owned),
            commit: commit.to_owned(),
            committed_at: "2026-11-30T10:12:00Z".to_owned(),
            repository_id: None,
        }
    }

    /// Install `commit` for real, so the check has a store and a clone to
    /// leave alone.
    fn install(&self, track: &str, subdir: Option<&str>, commit: &str) -> GitPin {
        let resolved = self
            .store
            .resolve(
                &GitSpec {
                    url: self.url.clone(),
                    reference: Some(track.to_owned()),
                    subdir: subdir.map(str::to_owned),
                },
                Some(commit),
            )
            .unwrap();
        self.store.export("acme.deploys", &resolved).unwrap();
        self.pin(track, subdir, commit)
    }
}

/// Every file under `dir` with its bytes.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((
                    p.strip_prefix(dir).unwrap().to_owned(),
                    std::fs::read(&p).unwrap(),
                ));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn a_branch_counts_the_commits_it_is_behind() {
    let env = Env::new();
    let first = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.install("main", None, &first);
    env.commit("mod/main.js", "2\n");
    let head = env.commit("docs/readme.md", "more docs\n");
    env.push();

    let up = env.store.check_upstream(&pin);
    assert_eq!(up.problem, None);
    assert_eq!(up.kind, Some(TrackKind::Branch));
    assert_eq!(up.behind, Some(2));
    assert_eq!(up.head.as_deref(), Some(head.as_str()));
    assert!(up.head_date.is_some());
    assert_eq!(up.warning, None);
}

#[test]
fn a_pin_at_the_head_is_up_to_date() {
    let env = Env::new();
    let head = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.pin("main", None, &head);
    let up = env.store.check_upstream(&pin);
    assert_eq!((up.behind, up.problem), (Some(0), None));
}

#[test]
fn a_folder_counts_only_the_commits_that_touch_it() {
    let env = Env::new();
    let first = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.install("main", Some("mod"), &first);
    env.commit("docs/readme.md", "outside 1\n");
    env.commit("docs/readme.md", "outside 2\n");
    env.commit("mod/main.js", "inside\n");
    env.push();

    assert_eq!(env.store.check_upstream(&pin).behind, Some(1));
    let whole = env.pin("main", None, &first);
    assert_eq!(env.store.check_upstream(&whole).behind, Some(3));
}

#[test]
fn a_tag_offers_the_highest_newer_release() {
    let env = Env::new();
    env.work.git(&["tag", "v1.0.0"]);
    let first = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    env.commit("mod/main.js", "2\n");
    env.work.git(&["tag", "v1.4.0"]);
    env.commit("mod/main.js", "3\n");
    env.work.git(&["tag", "v1.10.0"]);
    env.commit("mod/main.js", "4\n");
    env.work.git(&["tag", "v2.0.0-rc.1"]);
    env.commit("mod/main.js", "5\n");
    env.work
        .git(&["tag", "-a", "-m", "not a version", "latest"]);
    env.work.git(&["push", "-q", "origin", "main", "--tags"]);
    let pin = env.install("v1.0.0", None, &first);

    let up = env.store.check_upstream(&pin);
    assert_eq!(up.problem, None);
    assert_eq!(up.kind, Some(TrackKind::Tag));
    assert_eq!(up.latest_tag.as_deref(), Some("v1.10.0"));
    assert_eq!(up.behind, Some(2));
    assert_eq!(up.warning, None);
}

#[test]
fn the_highest_tag_installed_is_up_to_date() {
    let env = Env::new();
    env.work.git(&["tag", "-a", "-m", "1.0", "v1.0.0"]);
    env.work.git(&["push", "-q", "origin", "--tags"]);
    let head = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.pin("v1.0.0", None, &head);
    let up = env.store.check_upstream(&pin);
    assert_eq!(
        (up.latest_tag, up.behind, up.warning, up.problem),
        (None, Some(0), None, None)
    );
}

#[test]
fn a_tag_that_moved_is_a_warning() {
    let env = Env::new();
    env.work.git(&["tag", "v1.0.0"]);
    env.work.git(&["push", "-q", "origin", "--tags"]);
    let first = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.install("v1.0.0", None, &first);
    let moved = env.commit("mod/main.js", "evil\n");
    env.work.git(&["tag", "-f", "v1.0.0"]);
    env.work
        .git(&["push", "-q", "-f", "origin", "main", "--tags"]);

    let up = env.store.check_upstream(&pin);
    let warning = up.warning.expect("a warning");
    assert!(
        warning.contains("v1.0.0") && warning.contains(&moved[..7]),
        "{warning}"
    );
    assert_eq!(up.head.as_deref(), Some(moved.as_str()));
    assert_eq!(up.behind, Some(1));
}

#[test]
fn a_force_pushed_branch_says_so_and_has_no_count() {
    let env = Env::new();
    env.commit("mod/main.js", "2\n");
    env.push();
    let pinned = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.install("main", None, &pinned);
    // Rewrite history: the pinned commit goes away.
    env.work.git(&["reset", "-q", "--hard", "HEAD~1"]);
    env.commit("mod/main.js", "other\n");
    env.work.git(&["push", "-q", "-f", "origin", "main"]);

    let up = env.store.check_upstream(&pin);
    assert_eq!(up.behind, None);
    assert_eq!(up.problem, None);
    assert_eq!(
        up.warning.as_deref(),
        Some("main no longer contains the pinned commit")
    );
    assert!(up.head.is_some());
}

#[test]
fn an_unreachable_repository_is_a_problem_not_a_failure() {
    let env = Env::new();
    let head = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.pin("main", None, &head);
    std::fs::remove_dir_all(&env.remote).unwrap();
    let up = env.store.check_upstream(&pin);
    assert!(up.problem.is_some());
    assert_eq!((up.behind, up.head, up.warning), (None, None, None));
}

#[test]
fn a_deleted_branch_is_a_problem() {
    let env = Env::new();
    let head = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.pin("gone", None, &head);
    let up = env.store.check_upstream(&pin);
    assert!(up.problem.unwrap().contains("no longer has"));
}

#[test]
fn a_check_changes_nothing_but_the_clone() {
    let env = Env::new();
    let first = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let pin = env.install("main", Some("mod"), &first);
    env.commit("mod/main.js", "2\n");
    env.push();
    let data = env.tmp.path().join("data/mods");
    let installed = snapshot(&data.join("store"));
    assert!(!installed.is_empty());

    let up = env.store.check_upstream(&pin);
    assert_eq!(up.behind, Some(1));
    assert_eq!(snapshot(&data.join("store")), installed);
    assert!(!data.join("installed.toml").exists());
    // A second check is the same.
    assert_eq!(env.store.check_upstream(&pin), up);
}

#[test]
fn unused_old_clones_are_pruned() {
    let env = Env::new();
    let first = env.work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    // A clone made by an inspect that was never installed.
    env.store
        .resolve(
            &GitSpec {
                url: env.url.clone(),
                reference: None,
                subdir: Some("mod".into()),
            },
            None,
        )
        .unwrap();
    let dir = env.store.repo_dir(&env.url);
    assert!(dir.is_dir());
    // Too young, whatever is used.
    assert_eq!(env.store.prune_clones(&[], Duration::from_secs(86_400)), 0);
    assert!(dir.is_dir());
    // Old enough but in use.
    assert_eq!(
        env.store
            .prune_clones(std::slice::from_ref(&env.url), Duration::ZERO),
        0
    );
    assert!(dir.is_dir());
    // Old enough and unused.
    assert_eq!(env.store.prune_clones(&[], Duration::ZERO), 1);
    assert!(!dir.exists());
    let _ = first;
}
