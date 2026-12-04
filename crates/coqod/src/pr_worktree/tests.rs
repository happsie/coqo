// SPDX-License-Identifier: Apache-2.0

//! The PR worktrees against real git and local bare repositories, a mock
//! code host and a controllable clock: no network, no sleeps.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use coqo_git::GitOptions;
use coqo_githost::{ChangeFilter, ChangeRef, ChangeState, ProviderKind, RepoRef};
use coqo_protocol::methods::inbox::{self as im, RefreshParams};
use coqo_protocol::methods::pr_worktree::{CheckoutParams, PrParams, WorktreeBusy};
use coqo_storage::DataDirs;
use futures_util::StreamExt as _;
use tempfile::TempDir;

use super::*;
use crate::inbox::tests::{Fixture, MINUTE, T0, git, pr_on, tokens};

const HOUR: i64 = 3_600_000;

fn out(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    git(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            text,
        ],
    );
    out(dir, &["rev-parse", "HEAD"])
}

#[derive(Default)]
struct FakeGuards {
    agent: AtomicBool,
    unsaved: AtomicBool,
}

impl Guards for FakeGuards {
    fn agent_running(&self, _: &[WorkspaceId], _: &Path) -> bool {
        self.agent.load(Ordering::SeqCst)
    }
    fn unsaved(&self, _: &[WorkspaceId]) -> bool {
        self.unsaved.load(Ordering::SeqCst)
    }
}

struct Env {
    fx: Fixture,
    svc: Arc<PrWorktrees>,
    guards: Arc<FakeGuards>,
    grace: Arc<AtomicU64>,
    workspaces: Arc<WorkspaceService>,
    /// A clone of `acme/app`, on `main`.
    app: PathBuf,
    /// Where the pull request's author pushes.
    seed: PathBuf,
    dir: PathBuf,
    /// PR #7's head.
    head: String,
}

fn id(name: &str, number: u64) -> im::ChangeRef {
    im::ChangeRef {
        repo: im::RepoRef {
            provider: "github".into(),
            host: "github.com".into(),
            owner: "acme".into(),
            name: name.into(),
        },
        number,
    }
}

fn params(name: &str, number: u64) -> PrParams {
    PrParams {
        id: id(name, number),
    }
}

impl Env {
    async fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        // The "host": a bare repository holding main and PR #7's head ref.
        let bare = root.join("origin.git");
        std::fs::create_dir_all(&bare).unwrap();
        git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "-q", "-b", "main"]);
        commit(&seed, "a.txt", "one");
        git(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&seed, &["push", "-q", "origin", "main"]);
        git(&seed, &["switch", "-q", "-c", "feat"]);
        let head = commit(&seed, "b.txt", "two");
        git(&seed, &["push", "-q", "origin", "feat:refs/pull/7/head"]);
        git(&seed, &["switch", "-q", "main"]);
        // The user's clone: github.com's URL, served by the bare one.
        let app = root.join("app");
        git(
            &root,
            &["clone", "-q", bare.to_str().unwrap(), app.to_str().unwrap()],
        );
        let url = "https://github.com/acme/app.git";
        git(&app, &["remote", "set-url", "origin", url]);
        git(
            &app,
            &[
                "config",
                &format!("url.{}.insteadOf", bare.to_str().unwrap()),
                url,
            ],
        );
        let workspaces = Arc::new(WorkspaceService::open(DataDirs::at(root.join("data"))).unwrap());
        workspaces
            .open_workspace(OpenParams {
                path: Some(app.to_str().unwrap().to_owned()),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        let fx = Fixture::build(
            tmp,
            tokens(&["github.com"]),
            &["github.com"],
            Some(Arc::clone(&workspaces)),
        );
        let mut seven = pr_on("github.com", "app", 7, T0);
        seven.head_sha.clone_from(&head);
        fx.gh().set(ChangeFilter::ReviewRequested, vec![seven]);
        fx.svc.refresh(&RefreshParams::default()).await;
        let guards = Arc::new(FakeGuards::default());
        let grace = Arc::new(AtomicU64::new(24));
        let dir = root.join("pr-worktrees");
        let g = Arc::clone(&grace);
        let svc = PrWorktrees::new(PrWorktreeConfig {
            inbox: Arc::clone(&fx.svc),
            workspaces: Arc::clone(&workspaces),
            git: Arc::new(|| Ok(Arc::new(Git::new(GitOptions::default())))),
            guards: Arc::clone(&guards) as Arc<dyn Guards>,
            grace_h: Arc::new(move || g.load(Ordering::SeqCst)),
            dir: dir.clone(),
        });
        Self {
            fx,
            svc,
            guards,
            grace,
            workspaces,
            app,
            seed,
            dir,
            head,
        }
    }

    async fn checkout(&self) -> Result<pm::CheckoutResult, ErrorObject> {
        self.svc
            .checkout(pm::CheckoutParams {
                id: id("app", 7),
                reason: None,
            })
            .await
    }

    /// PR #7's row in the inbox.
    fn row(&self) -> im::InboxRow {
        self.fx
            .svc
            .snapshot()
            .sections
            .into_iter()
            .flat_map(|s| s.rows)
            .find(|r| r.number == 7)
            .unwrap()
    }

    fn worktree_count(&self) -> usize {
        out(&self.app, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|l| l.starts_with("worktree "))
            .count()
    }

    /// The PR merges: it leaves the open list; its details say so.
    async fn merge_it(&self) {
        let mut merged = pr_on("github.com", "app", 7, T0 + MINUTE);
        merged.state = ChangeState::Merged;
        {
            let mut s = self.fx.gh().state();
            s.sections.clear();
            s.closed.push(merged);
        }
        self.fx.svc.refresh(&RefreshParams::default()).await;
    }
}

#[tokio::test]
async fn listing_and_opening_prs_make_no_worktrees() {
    let env = Env::new().await;
    let row = env.row();
    assert!(row.local.as_ref().unwrap().worktree.is_none());
    assert_eq!(
        env.svc.local_state(params("app", 7)).await.unwrap(),
        LocalState::None
    );
    env.svc.maintain().await;
    assert_eq!(env.worktree_count(), 1);
    assert!(!env.dir.exists());
}

#[tokio::test]
async fn checkout_creates_one_worktree_and_reuses_it() {
    let env = Env::new().await;
    let branch_before = out(&env.app, &["branch", "--show-current"]);
    let mut progress = env.svc.progress().unwrap().events;

    let first = env.checkout().await.unwrap();
    assert!(first.created);
    let wt = &first.worktree;
    assert_eq!(wt.branch, "pr/7-change-7");
    assert!(Path::new(&wt.path).starts_with(&env.dir), "{}", wt.path);
    assert!(!Path::new(&wt.path).starts_with(&env.app));
    assert_eq!(out(Path::new(&wt.path), &["rev-parse", "HEAD"]), env.head);
    assert_eq!(
        out(Path::new(&wt.path), &["branch", "--show-current"]),
        "pr/7-change-7"
    );
    // A workspace named for it.
    let list = env.workspaces.list().await.unwrap().workspaces;
    let ws = list.iter().find(|w| w.id == wt.workspace).unwrap();
    assert_eq!(ws.name, "#7 Change 7");

    // Again: the same one.
    let second = env.checkout().await.unwrap();
    assert!(!second.created);
    assert_eq!(second.worktree, first.worktree);
    assert_eq!(env.worktree_count(), 2);

    // No workspace's branch changed.
    assert_eq!(out(&env.app, &["branch", "--show-current"]), branch_before);
    // The fetched head is a remote-tracking ref, not a branch.
    assert_eq!(
        out(
            &env.app,
            &["branch", "--list", "--format=%(refname:short)", "pr/*"]
        ),
        "pr/7-change-7"
    );
    assert_eq!(
        out(&env.app, &["rev-parse", "refs/remotes/coqo-pr/origin/7"]),
        env.head
    );

    // The inbox row shows it.
    let worktree = env.row().local.unwrap().worktree.unwrap();
    assert_eq!(worktree.workspace, Some(wt.workspace.clone()));
    assert_eq!(
        worktree.state,
        Some(LocalState::Ready {
            path: wt.path.clone()
        })
    );
    assert_eq!(
        env.svc.local_state(params("app", 7)).await.unwrap(),
        LocalState::Ready {
            path: wt.path.clone()
        }
    );

    let started = progress.next().await.unwrap().unwrap().event;
    assert_eq!(started.phase, Phase::Started);
    assert_eq!(started.message, "Checking out #7 locally…");
    assert_eq!(
        progress.next().await.unwrap().unwrap().event.phase,
        Phase::Done
    );
}

#[tokio::test]
async fn the_index_survives_a_restart() {
    let env = Env::new().await;
    let first = env.checkout().await.unwrap();
    let again = PrWorktrees::new(PrWorktreeConfig {
        inbox: Arc::clone(&env.fx.svc),
        workspaces: Arc::clone(&env.workspaces),
        git: Arc::new(|| Ok(Arc::new(Git::new(GitOptions::default())))),
        guards: Arc::clone(&env.guards) as Arc<dyn Guards>,
        grace_h: Arc::new(|| 24),
        dir: env.dir.clone(),
    });
    let result = again
        .checkout(CheckoutParams {
            id: id("app", 7),
            reason: Some(pm::CheckoutReason::Walkthrough),
        })
        .await
        .unwrap();
    assert!(!result.created);
    assert_eq!(result.worktree.path, first.worktree.path);
}

#[tokio::test]
async fn no_clone_is_a_clear_error() {
    let env = Env::new().await;
    env.fx.gh().set(
        ChangeFilter::ReviewRequested,
        vec![pr_on("github.com", "elsewhere", 3, T0)],
    );
    env.fx.svc.refresh(&RefreshParams::default()).await;
    let err = env
        .svc
        .checkout(CheckoutParams {
            id: id("elsewhere", 3),
            reason: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.code, codes::PR_NOT_CLONED);
    let repo: im::RepoRef = serde_json::from_value(err.data.unwrap()).unwrap();
    assert_eq!(repo.name, "elsewhere");
    assert!(!env.dir.exists());
}

#[tokio::test]
async fn behind_then_update() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    let path = PathBuf::from(&made.path);

    // The author pushes; the poller sees the new head.
    git(&env.seed, &["switch", "-q", "feat"]);
    let new_head = commit(&env.seed, "c.txt", "three");
    git(
        &env.seed,
        &["push", "-q", "-f", "origin", "feat:refs/pull/7/head"],
    );
    env.fx.gh().update(7, |c| c.head_sha.clone_from(&new_head));
    env.fx.advance(MINUTE);
    env.fx.svc.refresh(&RefreshParams::default()).await;
    env.svc.maintain().await;

    let behind = LocalState::Behind {
        path: made.path.clone(),
        local_sha: env.head.clone(),
        head_sha: new_head.clone(),
    };
    assert_eq!(env.svc.local_state(params("app", 7)).await.unwrap(), behind);
    assert_eq!(
        env.row().local.unwrap().worktree.unwrap().state,
        Some(behind)
    );

    let updated = env.svc.update(params("app", 7)).await.unwrap();
    assert_eq!(updated.previous_sha, env.head);
    assert_eq!(updated.head_sha, new_head);
    assert_eq!(out(&path, &["rev-parse", "HEAD"]), new_head);
    assert_eq!(
        std::fs::read_to_string(path.join("c.txt")).unwrap(),
        "three"
    );
    let ready = LocalState::Ready {
        path: made.path.clone(),
    };
    assert_eq!(env.svc.local_state(params("app", 7)).await.unwrap(), ready);
    assert_eq!(
        env.row().local.unwrap().worktree.unwrap().state,
        Some(ready)
    );
}

#[tokio::test]
async fn update_is_refused_while_there_is_work() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    let path = PathBuf::from(&made.path);
    git(&env.seed, &["switch", "-q", "feat"]);
    let new_head = commit(&env.seed, "c.txt", "three");
    git(
        &env.seed,
        &["push", "-q", "-f", "origin", "feat:refs/pull/7/head"],
    );
    env.fx.gh().update(7, |c| c.head_sha.clone_from(&new_head));
    env.fx.svc.refresh(&RefreshParams::default()).await;

    let busy = |e: ErrorObject| -> WorktreeBusy {
        assert_eq!(e.code, codes::PR_WORKTREE_BUSY);
        serde_json::from_value(e.data.unwrap()).unwrap()
    };
    // Uncommitted changes.
    std::fs::write(path.join("mine.txt"), "wip").unwrap();
    let b = busy(env.svc.update(params("app", 7)).await.unwrap_err());
    assert!(b.dirty && !b.agent_running && !b.unsaved_buffers);
    assert_eq!(
        env.svc.local_state(params("app", 7)).await.unwrap(),
        LocalState::Dirty {
            path: made.path.clone()
        }
    );
    std::fs::remove_file(path.join("mine.txt")).unwrap();
    // An agent running there.
    env.guards.agent.store(true, Ordering::SeqCst);
    let b = busy(env.svc.update(params("app", 7)).await.unwrap_err());
    assert!(b.agent_running && !b.dirty);
    env.guards.agent.store(false, Ordering::SeqCst);
    // Unsaved edits.
    env.guards.unsaved.store(true, Ordering::SeqCst);
    let b = busy(env.svc.update(params("app", 7)).await.unwrap_err());
    assert!(b.unsaved_buffers);
    env.guards.unsaved.store(false, Ordering::SeqCst);
    // Nothing moved.
    assert_eq!(out(&path, &["rev-parse", "HEAD"]), env.head);
    // And clear again, it updates.
    env.svc.update(params("app", 7)).await.unwrap();
    assert_eq!(out(&path, &["rev-parse", "HEAD"]), new_head);
}

#[tokio::test]
async fn update_without_a_worktree() {
    let env = Env::new().await;
    let err = env.svc.update(params("app", 7)).await.unwrap_err();
    assert_eq!(err.code, codes::PR_NO_WORKTREE);
}

#[tokio::test]
async fn a_clean_merged_worktree_goes_after_the_grace_period() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    // Open: kept, however long.
    env.fx.advance(100 * HOUR);
    env.svc.maintain().await;
    assert!(Path::new(&made.path).is_dir());

    env.merge_it().await;
    env.svc.maintain().await;
    // Noted as ended; within the grace period.
    env.fx.advance(23 * HOUR);
    env.svc.maintain().await;
    assert!(Path::new(&made.path).is_dir());
    assert_eq!(env.worktree_count(), 2);

    env.fx.advance(HOUR);
    env.svc.maintain().await;
    assert!(!Path::new(&made.path).exists());
    assert_eq!(env.worktree_count(), 1);
    assert_eq!(
        env.svc.local_state(params("app", 7)).await.unwrap(),
        LocalState::None
    );
    let list = env.workspaces.list().await.unwrap().workspaces;
    assert!(list.iter().all(|w| w.id != made.workspace));
    // The user's own clone is untouched, and a new checkout works again.
    assert_eq!(out(&env.app, &["branch", "--show-current"]), "main");
    let again = env.checkout().await.unwrap();
    assert!(again.created);
}

#[tokio::test]
async fn the_grace_period_is_a_setting() {
    let env = Env::new().await;
    env.grace.store(1, Ordering::SeqCst);
    let made = env.checkout().await.unwrap().worktree;
    env.merge_it().await;
    env.svc.maintain().await;
    env.fx.advance(HOUR);
    env.svc.maintain().await;
    assert!(!Path::new(&made.path).exists());
}

#[tokio::test]
async fn a_dirty_merged_worktree_is_kept_and_flagged() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    std::fs::write(Path::new(&made.path).join("mine.txt"), "wip").unwrap();
    env.merge_it().await;
    env.svc.maintain().await;
    env.fx.advance(48 * HOUR);
    env.svc.maintain().await;
    assert!(Path::new(&made.path).join("mine.txt").is_file());
    let dirty = LocalState::Dirty {
        path: made.path.clone(),
    };
    assert_eq!(env.svc.local_state(params("app", 7)).await.unwrap(), dirty);
    // The merged PR is not in the open list any more, so its row is gone;
    // the state still reaches the inbox for rows that are.
    env.fx.gh().set(
        ChangeFilter::ReviewRequested,
        vec![pr_on("github.com", "app", 7, T0)],
    );
    env.fx.gh().state().closed.clear();
    env.fx.svc.refresh(&RefreshParams::default()).await;
    env.svc.maintain().await;
    assert_eq!(
        env.row().local.unwrap().worktree.unwrap().state,
        Some(dirty)
    );
}

#[tokio::test]
async fn an_agent_or_unsaved_buffer_keeps_a_merged_worktree() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    env.merge_it().await;
    env.svc.maintain().await;
    env.fx.advance(48 * HOUR);
    env.guards.agent.store(true, Ordering::SeqCst);
    env.svc.maintain().await;
    assert!(Path::new(&made.path).is_dir());
    env.guards.agent.store(false, Ordering::SeqCst);
    env.svc.maintain().await;
    assert!(!Path::new(&made.path).exists());
}

#[tokio::test]
async fn a_worktree_removed_by_hand_is_forgotten() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    git(&env.app, &["worktree", "remove", &made.path]);
    env.svc.maintain().await;
    assert_eq!(
        env.svc.local_state(params("app", 7)).await.unwrap(),
        LocalState::None
    );
    assert!(env.row().local.unwrap().worktree.is_none());
    assert!(env.checkout().await.unwrap().created);
}

#[test]
fn branches_and_folders_are_named_safely() {
    assert_eq!(
        branch_name(123, "Fix: the  parser's \"edge\" case!"),
        "pr/123-fix-the-parser-s-edge-case"
    );
    assert_eq!(branch_name(5, "***"), "pr/5");
    assert!(branch_name(1, &"a".repeat(200)).len() <= "pr/1-".len() + SLUG_MAX);
    let a = ChangeRef::new(
        RepoRef::new(ProviderKind::Github, "github.com", "acme", "app"),
        1,
    );
    let b = ChangeRef::new(
        RepoRef::new(ProviderKind::Github, "github.com", "acme-app", "x"),
        1,
    );
    let (ka, kb) = (change_key(&a), change_key(&b));
    assert_ne!(folder_name(&a, &ka), folder_name(&b, &kb));
    assert!(folder_name(&a, &ka).starts_with("acme-app-1-"));
}

/// The author rewrites the head (a rebase): `feat` is reset to a commit that
/// is not a descendant of the old head, and force-pushed.
fn force_push_new_head(env: &Env) -> String {
    git(&env.seed, &["switch", "-q", "feat"]);
    git(&env.seed, &["reset", "-q", "--hard", "main"]);
    let new_head = commit(&env.seed, "d.txt", "rewritten");
    git(
        &env.seed,
        &["push", "-q", "-f", "origin", "feat:refs/pull/7/head"],
    );
    new_head
}

#[tokio::test]
async fn updating_after_a_force_push_follows_the_new_head() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    let path = PathBuf::from(&made.path);
    let new_head = force_push_new_head(&env);
    env.fx.gh().update(7, |c| c.head_sha.clone_from(&new_head));
    env.fx.advance(MINUTE);
    env.fx.svc.refresh(&RefreshParams::default()).await;

    let updated = env.svc.update(params("app", 7)).await.unwrap();
    assert_eq!(updated.head_sha, new_head);
    assert_eq!(out(&path, &["rev-parse", "HEAD"]), new_head);
    // Not dirty: nothing is "unpushed" any more.
    let ready = LocalState::Ready { path: made.path };
    assert_eq!(env.svc.local_state(params("app", 7)).await.unwrap(), ready);
}

#[tokio::test]
async fn checking_out_again_after_a_force_push_works() {
    let env = Env::new().await;
    let made = env.checkout().await.unwrap().worktree;
    git(&env.app, &["worktree", "remove", &made.path]);
    env.svc.maintain().await;
    let new_head = force_push_new_head(&env);
    env.fx.gh().update(7, |c| c.head_sha.clone_from(&new_head));
    env.fx.advance(MINUTE);
    env.fx.svc.refresh(&RefreshParams::default()).await;

    let again = env.checkout().await.unwrap();
    assert!(again.created);
    assert_eq!(
        out(Path::new(&again.worktree.path), &["rev-parse", "HEAD"]),
        new_head
    );
}
