// SPDX-License-Identifier: Apache-2.0

//! `git/fetch`, `git/pull` and `git/push` (#398, ADR 0034) over the
//! protocol, with the user's real `git` and a bare repository in a
//! temporary folder as the remote. Nothing here touches a real remote.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Instant;

use coqo_git::testing::{Fixture, bare};
use coqo_protocol::methods::git::PullMode;

use super::*;

/// A bare remote, the "other" clone that pushes to it, and ours.
struct Remote {
    tmp: TempDir,
    bare: PathBuf,
    them: Fixture,
    us: Fixture,
}

fn remote() -> Remote {
    let tmp = tempfile::tempdir().unwrap();
    let bare = bare(&tmp.path().join("remote.git"));
    let them = Fixture::init(&tmp.path().join("them"));
    them.write("a.txt", "a\n");
    them.commit_all("initial");
    them.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
    them.git(&["push", "-q", "-u", "origin", "main"]);
    let us = Fixture::clone_of(&bare, &tmp.path().join("us"));
    Remote {
        tmp,
        bare,
        them,
        us,
    }
}

impl Remote {
    /// `n` commits by "them", on top of what the remote has, pushed.
    fn they_push(&self, n: usize) {
        self.them
            .git(&["pull", "-q", "--ff-only", "origin", "main"]);
        let start = self.them.git(&["rev-list", "--count", "HEAD"]);
        let start: usize = start.trim().parse().unwrap();
        for i in start..start + n {
            self.them
                .write(&format!("theirs-{i}.txt"), &format!("{i}\n"));
            self.them.commit_all(&format!("theirs {i}"));
        }
        self.them.git(&["push", "-q", "origin", "main"]);
    }

    /// `n` local commits of ours.
    fn we_commit(&self, n: usize, tag: &str) {
        for i in 0..n {
            self.us
                .write(&format!("ours-{tag}-{i}.txt"), &format!("{i}\n"));
            self.us.commit_all(&format!("ours {tag} {i}"));
        }
    }

    fn remote_rev(&self, rev: &str) -> String {
        let out = std::process::Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(&self.bare)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }
}

async fn head(h: &Harness, ws: &WorkspaceInfo) -> gm::Head {
    h.call::<gm::Status>(status_of(ws)).await.head
}

fn pull(ws: &WorkspaceInfo, mode: Option<PullMode>) -> gm::PullParams {
    gm::PullParams {
        workspace: ws.id.clone(),
        root: ws.roots[0].id,
        mode,
    }
}

fn fetch(ws: &WorkspaceInfo) -> gm::FetchParams {
    gm::FetchParams {
        workspace: ws.id.clone(),
        root: ws.roots[0].id,
        all: false,
    }
}

#[tokio::test]
async fn fetch_then_pull_fast_forward() {
    let r = remote();
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;
    assert_eq!(head(&h, &ws).await.behind, 0);

    r.they_push(2);
    // Not fetched yet: nothing to see.
    assert_eq!(head(&h, &ws).await.behind, 0);
    let fetched = h.call::<gm::Fetch>(fetch(&ws)).await;
    assert_eq!(fetched.remotes, ["origin"]);
    let after = head(&h, &ws).await;
    assert_eq!((after.ahead, after.behind), (0, 2));
    assert_eq!(after.upstream.as_deref(), Some("origin/main"));

    // Fast-forward only, by default.
    let pulled = h.call::<gm::Pull>(pull(&ws, None)).await;
    assert_eq!(pulled.commits, 2);
    assert_eq!(pulled.upstream, "origin/main");
    let after = head(&h, &ws).await;
    assert_eq!((after.ahead, after.behind), (0, 0));
    assert_eq!(r.us.read("theirs-2.txt"), "2\n");

    // Again: already up to date.
    let pulled = h.call::<gm::Pull>(pull(&ws, None)).await;
    assert_eq!(pulled.commits, 0);

    // `all` fetches every remote.
    let all = h
        .call::<gm::Fetch>(gm::FetchParams {
            all: true,
            ..fetch(&ws)
        })
        .await;
    assert_eq!(all.remotes, ["origin"]);
}

#[tokio::test]
async fn a_diverged_branch_says_so_then_rebase_or_merge_pull() {
    let r = remote();
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;
    r.they_push(3);
    r.we_commit(2, "a");

    let err = h.fail::<gm::Pull>(pull(&ws, None)).await;
    assert_eq!(err.code, codes::GIT_DIVERGED, "{err:?}");
    assert_eq!(err.message, "main has diverged from origin/main (↑2 ↓3)");
    // Nothing changed: no merge commit, our commits as they were.
    assert_eq!(
        r.us.git(&["rev-list", "--count", "HEAD"]).trim(),
        "3",
        "only the initial commit and ours"
    );

    let pulled = h.call::<gm::Pull>(pull(&ws, Some(PullMode::Rebase))).await;
    assert_eq!(pulled.commits, 3);
    let after = head(&h, &ws).await;
    assert_eq!((after.ahead, after.behind), (2, 0));
    // Rebased: a straight line, no merge commit.
    assert_eq!(
        r.us.git(&["rev-list", "--merges", "--count", "HEAD"])
            .trim(),
        "0"
    );

    r.they_push(1);
    let pulled = h.call::<gm::Pull>(pull(&ws, Some(PullMode::Merge))).await;
    assert_eq!(pulled.commits, 1);
    let after = head(&h, &ws).await;
    assert_eq!(after.behind, 0);
    assert_eq!(
        r.us.git(&["rev-list", "--merges", "--count", "HEAD"])
            .trim(),
        "1"
    );
}

#[tokio::test]
async fn a_pull_waits_for_a_merge_in_progress() {
    let r = remote();
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;
    r.us.git(&["switch", "-q", "-c", "side"]);
    r.us.write("a.txt", "side\n");
    r.us.commit_all("side");
    r.us.git(&["switch", "-q", "main"]);
    r.us.write("a.txt", "main\n");
    r.us.commit_all("main");
    assert!(r.us.try_git(&["merge", "-q", "side"], None).is_err());
    let err = h.fail::<gm::Pull>(pull(&ws, None)).await;
    assert_eq!(err.code, codes::GIT_IN_PROGRESS, "{err:?}");
    assert!(err.message.starts_with("Finish a merge first"), "{err:?}");
}

#[tokio::test]
async fn push_with_and_without_an_upstream_and_never_forced() {
    let r = remote();
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;

    r.we_commit(2, "a");
    let pushed = h.call::<gm::Push>(repo(&ws)).await;
    assert_eq!(
        (pushed.remote.as_str(), pushed.branch.as_str()),
        ("origin", "main")
    );
    assert!(!pushed.set_upstream && !pushed.up_to_date);
    assert_eq!(pushed.commits, 2);
    assert_eq!(
        r.remote_rev("main"),
        r.us.git(&["rev-parse", "HEAD"]).trim()
    );
    assert_eq!(head(&h, &ws).await.ahead, 0);

    // Nothing new: up to date.
    let again = h.call::<gm::Push>(repo(&ws)).await;
    assert!(again.up_to_date, "{again:?}");

    // A branch with no upstream goes up with -u.
    r.us.git(&["switch", "-q", "-c", "topic"]);
    r.we_commit(1, "topic");
    let pushed = h.call::<gm::Push>(repo(&ws)).await;
    assert!(pushed.set_upstream, "{pushed:?}");
    assert_eq!(
        (pushed.remote.as_str(), pushed.branch.as_str()),
        ("origin", "topic")
    );
    assert_eq!(pushed.commits, 1);
    assert_eq!(
        r.remote_rev("topic"),
        r.us.git(&["rev-parse", "HEAD"]).trim()
    );
    let after = head(&h, &ws).await;
    assert_eq!(after.upstream.as_deref(), Some("origin/topic"));

    // They pushed to main meanwhile: ours is rejected, not forced.
    r.us.git(&["switch", "-q", "main"]);
    r.they_push(1);
    let theirs = r.remote_rev("main");
    r.we_commit(1, "b");
    let err = h.fail::<gm::Push>(repo(&ws)).await;
    assert_eq!(err.code, codes::GIT_PUSH_REJECTED, "{err:?}");
    assert_eq!(err.message, "origin has commits you don't have; pull first");
    assert_eq!(r.remote_rev("main"), theirs);
}

/// An HTTP server on 127.0.0.1 that answers every request with `401` and a
/// Basic challenge: a remote that wants a password.
fn needs_auth() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(32) {
            let Ok(mut stream) = stream else { continue };
            let mut seen = Vec::new();
            let mut buf = [0u8; 1024];
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => seen.extend_from_slice(&buf[..n]),
                }
            }
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"coqo\"\r\n\
                  Content-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    port
}

/// Ours, with `origin` at `url` and no credential helper of the user's.
fn with_origin(tmp: &Path, url: &str) -> Fixture {
    let f = Fixture::init(&tmp.join("us"));
    f.write("a.txt", "a\n");
    f.commit_all("initial");
    // An empty helper resets the list: the user's helpers stay out of it.
    f.git(&["config", "--local", "credential.helper", ""]);
    f.git(&["remote", "add", "origin", url]);
    f.git(&["config", "--local", "branch.main.remote", "origin"]);
    f.git(&["config", "--local", "branch.main.merge", "refs/heads/main"]);
    f
}

#[tokio::test]
async fn a_remote_that_wants_a_password_fails_fast_without_prompting() {
    let tmp = tempfile::tempdir().unwrap();
    let port = needs_auth();
    let f = with_origin(
        tmp.path(),
        &format!("http://alice:s3cret@127.0.0.1:{port}/repo.git"),
    );
    let h = harness(true).await;
    let ws = h.open(f.path()).await;
    let started = Instant::now();
    for err in [
        h.fail::<gm::Fetch>(fetch(&ws)).await,
        h.fail::<gm::Pull>(pull(&ws, None)).await,
        h.fail::<gm::Push>(repo(&ws)).await,
    ] {
        assert_eq!(err.code, codes::GIT_AUTH_FAILED, "{err:?}");
        assert_eq!(
            err.message,
            "Git couldn't sign in to origin. Set up a credential helper or SSH key, then try again."
        );
        assert!(!err.message.contains("s3cret"));
    }
    // No prompt waited for an answer.
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "{:?}",
        started.elapsed()
    );

    // Without a user name in the URL, git would ask for one: it can't.
    f.git(&[
        "remote",
        "set-url",
        "origin",
        &format!("http://127.0.0.1:{port}/repo.git"),
    ]);
    let err = h.fail::<gm::Fetch>(fetch(&ws)).await;
    assert_eq!(err.code, codes::GIT_AUTH_FAILED, "{err:?}");
}

#[tokio::test]
async fn an_unreachable_remote_is_said_plainly_and_its_password_redacted() {
    let tmp = tempfile::tempdir().unwrap();
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let f = with_origin(
        tmp.path(),
        &format!("http://alice:s3cret@127.0.0.1:{port}/repo.git"),
    );
    let h = harness(true).await;
    let ws = h.open(f.path()).await;
    let started = Instant::now();
    let err = h.fail::<gm::Fetch>(fetch(&ws)).await;
    assert_eq!(err.code, codes::GIT_FAILED, "{err:?}");
    assert!(
        err.message.starts_with("Git couldn't reach origin: "),
        "{err:?}"
    );
    assert!(!err.message.contains("s3cret"), "{err:?}");
    assert!(!err.message.contains("alice"), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[tokio::test]
async fn no_remote_and_a_detached_head() {
    let (_tmp, f) = repo_fixture();
    let h = harness(true).await;
    let ws = h.open(f.path()).await;
    let err = h.fail::<gm::Fetch>(fetch(&ws)).await;
    assert_eq!(err.code, codes::GIT_FAILED);
    assert_eq!(err.message, "This repository has no remote to fetch from");
    let err = h.fail::<gm::Push>(repo(&ws)).await;
    assert_eq!(err.message, "This repository has no remote to push to");
    let err = h.fail::<gm::Pull>(pull(&ws, None)).await;
    assert_eq!(
        err.message,
        "main has no upstream branch to pull from. Push it to set one up."
    );
    f.git(&["switch", "-q", "--detach"]);
    let err = h.fail::<gm::Push>(repo(&ws)).await;
    assert_eq!(err.message, "HEAD is detached: switch to a branch to push");
}

#[tokio::test]
async fn network_operations_on_one_repository_take_turns() {
    let r = remote();
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;
    r.they_push(1);
    let (a, b) = tokio::join!(
        h.client.request::<gm::Fetch>(fetch(&ws)),
        h.client.request::<gm::Pull>(pull(&ws, None)),
    );
    a.unwrap();
    assert_eq!(b.unwrap().commits, 1);
    drop(r.tmp);
}

fn clone_params(url: &str, ssh_url: Option<&Path>, dest: &Path) -> gm::CloneParams {
    gm::CloneParams {
        url: url.to_owned(),
        ssh_url: ssh_url.map(|p| p.to_str().unwrap().to_owned()),
        dest: dest.to_str().unwrap().to_owned(),
        name: Some("acme/web".into()),
    }
}

#[tokio::test]
async fn clone_makes_a_new_folder_over_https_by_default() {
    let r = remote();
    let h = harness(true).await;
    let dest = r.tmp.path().join("cloned");
    let cloned = h
        .call::<gm::CloneRepo>(clone_params(r.bare.to_str().unwrap(), None, &dest))
        .await;
    assert_eq!(Path::new(&cloned.path), dest.canonicalize().unwrap());
    assert!(!cloned.ssh);
    assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "a\n");

    // Again into the same folder: refused, and the error names no URL.
    let err = h
        .fail::<gm::CloneRepo>(clone_params(r.bare.to_str().unwrap(), None, &dest))
        .await;
    assert_eq!(err.code, ErrorObject::invalid_params("").code, "{err:?}");

    // A remote that isn't there: git's failure, named by the repository.
    let missing = r.tmp.path().join("missing.git");
    let err = h
        .fail::<gm::CloneRepo>(clone_params(
            missing.to_str().unwrap(),
            None,
            &r.tmp.path().join("other"),
        ))
        .await;
    assert_eq!(err.code, codes::GIT_FAILED, "{err:?}");
}

#[tokio::test]
async fn clone_takes_the_ssh_url_when_known_remotes_use_ssh() {
    let r = remote();
    let h = harness(true).await;
    // No workspace yet: https (`url`), although an ssh URL is offered.
    let first = r.tmp.path().join("first");
    let cloned = h
        .call::<gm::CloneRepo>(clone_params(
            r.bare.to_str().unwrap(),
            Some(Path::new("/nowhere/web.git")),
            &first,
        ))
        .await;
    assert!(!cloned.ssh);

    // A known repository whose remote is ssh (never contacted): the ssh
    // URL wins. It is the local bare repository here, so no network.
    r.us.git(&[
        "remote",
        "set-url",
        "origin",
        "git@example.invalid:acme/web.git",
    ]);
    h.open(r.us.path()).await;
    let second = r.tmp.path().join("second");
    let cloned = h
        .call::<gm::CloneRepo>(clone_params("/nowhere/web.git", Some(&r.bare), &second))
        .await;
    assert!(cloned.ssh);
    assert!(second.join("a.txt").is_file());
}

// ---- a new worktree from an updated base (#1305) -------------------------------

fn add_worktree(
    ws: &WorkspaceInfo,
    branch: &str,
    base: &str,
    update: bool,
) -> gm::AddWorktreeParams {
    gm::AddWorktreeParams {
        workspace: ws.id.clone(),
        root: ws.roots[0].id,
        branch: branch.into(),
        base: Some(base.into()),
        path: None,
        update_base: update,
    }
}

#[tokio::test]
async fn a_new_worktree_starts_from_the_updated_base() {
    let r = remote();
    // `side` tracks origin/main and is checked out nowhere.
    r.us.git(&["branch", "-q", "--track", "side", "origin/main"]);
    let ours = r.us.git(&["rev-parse", "main"]).trim().to_owned();
    r.they_push(2);
    let theirs = r.remote_rev("main");
    assert_ne!(ours, theirs);
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;

    // Off: the local base as it is.
    let stale = h
        .call::<gm::AddWorktree>(add_worktree(&ws, "stale", "main", false))
        .await;
    assert_eq!(stale.worktree.head.as_deref(), Some(ours.as_str()));

    // On, with `main` checked out here: the remote's commit, and the
    // checked-out branch is left alone.
    let fresh = h
        .call::<gm::AddWorktree>(add_worktree(&ws, "fresh", "main", true))
        .await;
    assert_eq!(fresh.worktree.head.as_deref(), Some(theirs.as_str()));
    assert_eq!(r.us.git(&["rev-parse", "main"]).trim(), ours);
    // The new branch doesn't track the base's upstream.
    assert!(
        r.us.try_git(&["rev-parse", "--abbrev-ref", "fresh@{upstream}"], None)
            .is_err()
    );

    // On, with a base checked out nowhere: it is fast-forwarded.
    let side = h
        .call::<gm::AddWorktree>(add_worktree(&ws, "from-side", "side", true))
        .await;
    assert_eq!(side.worktree.head.as_deref(), Some(theirs.as_str()));
    assert_eq!(r.us.git(&["rev-parse", "side"]).trim(), theirs);
}

#[tokio::test]
async fn a_base_without_an_upstream_is_used_as_it_is() {
    let r = remote();
    r.us.git(&["branch", "-q", "--no-track", "local-only", "main"]);
    let ours = r.us.git(&["rev-parse", "main"]).trim().to_owned();
    r.they_push(1);
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;

    let added = h
        .call::<gm::AddWorktree>(add_worktree(&ws, "x", "local-only", true))
        .await;
    assert_eq!(added.worktree.head.as_deref(), Some(ours.as_str()));
    // A tag or a commit too.
    r.us.git(&["tag", "v1", "main"]);
    let tagged = h
        .call::<gm::AddWorktree>(add_worktree(&ws, "y", "v1", true))
        .await;
    assert_eq!(tagged.worktree.head.as_deref(), Some(ours.as_str()));
}

#[tokio::test]
async fn a_base_that_cant_be_updated_makes_no_worktree() {
    let r = remote();
    let h = harness(true).await;
    let ws = h.open(r.us.path()).await;
    let dir = r.tmp.path().canonicalize().unwrap().join("us-worktrees");

    // Diverged: never forced, nothing made.
    r.we_commit(1, "mine");
    r.they_push(1);
    let err = h
        .fail::<gm::AddWorktree>(add_worktree(&ws, "diverged", "main", true))
        .await;
    assert_eq!(err.code, codes::GIT_DIVERGED, "{err:?}");
    assert!(!dir.join("diverged").exists());
    assert!(
        r.us.try_git(
            &["rev-parse", "--verify", "-q", "refs/heads/diverged"],
            None
        )
        .is_err()
    );

    // A fetch that fails: refused, then made without the update.
    r.us.git(&["reset", "-q", "--hard", "origin/main"]);
    let missing = r.tmp.path().join("gone.git");
    r.us.git(&["remote", "set-url", "origin", missing.to_str().unwrap()]);
    let err = h
        .fail::<gm::AddWorktree>(add_worktree(&ws, "offline", "main", true))
        .await;
    assert_eq!(err.code, codes::GIT_FAILED, "{err:?}");
    assert!(!dir.join("offline").exists());
    h.call::<gm::AddWorktree>(add_worktree(&ws, "offline", "main", false))
        .await;
    assert!(dir.join("offline").is_dir());
}
