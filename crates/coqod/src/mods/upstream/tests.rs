// SPDX-License-Identifier: Apache-2.0

//! The upstream check in the mod service: findings in `mods/list`, the
//! compare links, what a check leaves alone, and the timer (on virtual
//! time, observed through [`Round`]).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use coqo_git::testing::{Fixture, bare};
use coqo_mods::lock::Lock;
use coqo_protocol::methods::mods::{GitSource, InstallParams, ModSource};

use super::super::{Mods, StubRuntime};
use super::*;

const MANIFEST: &str = "api = 1\nid = \"acme.up\"\nname = \"Up\"\nversion = \"0.1.0\"\nrun = [\"node\", \"main.js\"]\n";

fn pin(url: &str, commit: &str) -> GitPin {
    GitPin {
        url: url.into(),
        track: "main".into(),
        subdir: None,
        commit: commit.into(),
        committed_at: "2026-11-30T10:12:00Z".into(),
        repository_id: None,
    }
}

fn ahead(head: &str) -> Upstream {
    Upstream {
        track: "main".into(),
        kind: Some(coqo_mods::store::TrackKind::Branch),
        head: Some(head.into()),
        head_date: Some("2026-12-01T00:00:00Z".into()),
        behind: Some(3),
        latest_tag: None,
        warning: None,
        problem: None,
    }
}

const A: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
const B: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";

#[test]
fn compare_links_follow_the_host() {
    let link = |url: &str, hosts: &[LinkHost]| finding(&pin(url, A), ahead(B), hosts).compare_url;
    assert_eq!(
        link("https://github.com/Acme/Coqo-Deploys.git", &[]).as_deref(),
        Some(format!("https://github.com/acme/coqo-deploys/compare/{A}...{B}").as_str())
    );
    assert_eq!(
        link("git@github.com:acme/m.git", &[]).as_deref(),
        Some(format!("https://github.com/acme/m/compare/{A}...{B}").as_str())
    );
    assert_eq!(
        link("https://gitlab.com/grp/sub/m", &[]).as_deref(),
        Some(format!("https://gitlab.com/grp/sub/m/-/compare/{A}...{B}").as_str())
    );
    // A host the user signed in to; others have no link.
    let ghe: LinkHost = (
        "ghe.example.com".into(),
        ProviderKind::Github,
        "https://ghe.example.com".into(),
    );
    assert_eq!(
        link("https://ghe.example.com/acme/m", std::slice::from_ref(&ghe)).as_deref(),
        Some(format!("https://ghe.example.com/acme/m/compare/{A}...{B}").as_str())
    );
    assert_eq!(link("https://ghe.example.com/acme/m", &[]), None);
    assert_eq!(link("https://git.example.org/acme/m", &[ghe]), None);
    assert_eq!(link("file:///srv/m.git", &[]), None);
}

#[test]
fn the_range_is_shown_when_there_is_no_link_and_nothing_when_up_to_date() {
    let f = finding(&pin("file:///srv/m.git", A), ahead(B), &[]);
    assert_eq!(f.range.as_deref(), Some("a1b2c3d..9f8e7d6"));
    assert_eq!(f.compare_url, None);
    let same = finding(&pin("file:///srv/m.git", A), ahead(A), &[]);
    assert_eq!((same.range, same.compare_url), (None, None));
}

struct Env {
    tmp: tempfile::TempDir,
    work: Fixture,
    data: std::path::PathBuf,
    mods: Arc<Mods>,
}

async fn installed() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let work = Fixture::init(&tmp.path().join("work"));
    let remote = bare(&tmp.path().join("remote.git"));
    work.write("coqo-mod.toml", MANIFEST);
    work.write("main.js", "1\n");
    let first = work.commit_all("first");
    work.git(&["push", "-q", remote.to_str().unwrap(), "main"]);
    work.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    let data = tmp.path().join("data");
    let mods = Mods::open(&data, |_| Arc::new(StubRuntime::default()));
    mods.install(InstallParams {
        source: ModSource::Git(GitSource {
            url: format!("file://{}", remote.display()),
            reference: None,
            subdir: None,
        }),
        enable: false,
        consent_sha256: None,
        commit: Some(first),
    })
    .await
    .unwrap();
    Env {
        tmp,
        work,
        data,
        mods,
    }
}

fn files(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((p.clone(), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

#[tokio::test]
async fn a_check_fills_the_list_and_changes_neither_lock_nor_store() {
    let env = installed().await;
    assert_eq!(env.mods.list().await.mods[0].upstream, None);
    env.work.write("main.js", "2\n");
    env.work.commit_all("second");
    env.work.write("main.js", "3\n");
    let head = env.work.commit_all("third");
    env.work.git(&["push", "-q", "origin", "main"]);
    let lock_before = std::fs::read(Lock::path_in(&env.data)).unwrap();
    let store_before = files(&env.data.join("mods/store"));

    let list = env
        .mods
        .check_updates(CheckUpdatesParams {
            id: Some("acme.up".into()),
        })
        .await
        .unwrap();
    let up = list.mods[0].upstream.clone().expect("a finding");
    assert_eq!((up.track.as_str(), up.behind), ("main", Some(2)));
    assert_eq!(up.head.as_deref(), Some(head.as_str()));
    assert_eq!(up.problem, None);
    // A file:// repository has no web page: the range, no link.
    assert_eq!(up.compare_url, None);
    assert!(up.range.is_some());
    assert_eq!(
        std::fs::read(Lock::path_in(&env.data)).unwrap(),
        lock_before
    );
    assert_eq!(files(&env.data.join("mods/store")), store_before);
    let _ = &env.tmp;
}

#[tokio::test]
async fn a_failed_check_keeps_the_last_answer_and_says_why() {
    let env = installed().await;
    env.work.write("main.js", "2\n");
    env.work.commit_all("second");
    env.work.git(&["push", "-q", "origin", "main"]);
    let all = CheckUpdatesParams::default();
    let good = env.mods.check_updates(all.clone()).await.unwrap().mods[0]
        .upstream
        .clone()
        .unwrap();
    assert_eq!(good.behind, Some(1));
    std::fs::remove_dir_all(env.tmp.path().join("remote.git")).unwrap();

    let after = env.mods.check_updates(all).await.unwrap().mods[0]
        .upstream
        .clone()
        .unwrap();
    assert!(after.problem.is_some());
    assert_eq!((after.behind, after.head), (good.behind, good.head));
}

#[tokio::test]
async fn an_update_to_the_pin_drops_the_old_finding() {
    let env = installed().await;
    env.mods
        .check_updates(CheckUpdatesParams::default())
        .await
        .unwrap();
    assert!(env.mods.list().await.mods[0].upstream.is_some());
    // The finding is about one pin: a mod pinned elsewhere shows none.
    env.mods
        .upstream
        .lock()
        .unwrap()
        .get_mut("acme.up")
        .unwrap()
        .pin = "0".repeat(40);
    assert_eq!(env.mods.list().await.mods[0].upstream, None);
}

#[tokio::test]
async fn an_unknown_mod_is_refused() {
    let env = installed().await;
    let e = env
        .mods
        .check_updates(CheckUpdatesParams {
            id: Some("nope".into()),
        })
        .await
        .unwrap_err();
    assert_eq!(e.code, coqo_protocol::methods::codes::MOD_UNKNOWN);
}

fn config(on: &Arc<AtomicBool>, hosts_asked: &Arc<AtomicUsize>) -> UpstreamConfig {
    let on = Arc::clone(on);
    let asked = Arc::clone(hosts_asked);
    UpstreamConfig {
        enabled: Arc::new(move || on.load(Ordering::SeqCst)),
        hosts: Arc::new(move || {
            asked.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::ready(Vec::new()))
        }),
        first: FIRST_CHECK_AFTER,
        every: CHECK_EVERY,
    }
}

#[tokio::test(start_paused = true)]
async fn the_timer_checks_after_60_s_then_daily_and_the_setting_turns_it_off() {
    let tmp = tempfile::tempdir().unwrap();
    let mods = Mods::open(tmp.path(), |_| Arc::new(StubRuntime::default()));
    let (on, asked) = (
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicUsize::new(0)),
    );
    let mut rounds = mods.upstream_rounds();
    mods.start_upstream_checks(config(&on, &asked), CancellationToken::new());

    tokio::time::advance(Duration::from_secs(59)).await;
    tokio::task::yield_now().await;
    assert!(!rounds.has_changed().unwrap(), "not before 60 s");
    tokio::time::advance(Duration::from_secs(1)).await;
    rounds.changed().await.unwrap();
    assert_eq!(
        *rounds.borrow(),
        Round {
            number: 1,
            checked: true
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    // Off: the daily round still comes, and checks nothing.
    on.store(false, Ordering::SeqCst);
    tokio::time::advance(CHECK_EVERY).await;
    rounds.changed().await.unwrap();
    assert_eq!(
        *rounds.borrow(),
        Round {
            number: 2,
            checked: false
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1, "no check while off");

    // On again: the next day's round checks.
    on.store(true, Ordering::SeqCst);
    tokio::time::advance(CHECK_EVERY).await;
    rounds.changed().await.unwrap();
    assert_eq!(
        *rounds.borrow(),
        Round {
            number: 3,
            checked: true
        }
    );
    assert_eq!(asked.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn clones_nobody_installed_are_pruned_once_a_day_old() {
    let env = installed().await;
    // A repository only inspected.
    let other = bare(&env.tmp.path().join("other.git"));
    let w = Fixture::init(&env.tmp.path().join("other-work"));
    w.write(
        "coqo-mod.toml",
        MANIFEST.replace("acme.up", "acme.other").as_str(),
    );
    w.commit_all("x");
    w.git(&["push", "-q", other.to_str().unwrap(), "main"]);
    let url = format!("file://{}", other.display());
    env.mods
        .inspect(ModSource::Git(GitSource {
            url: url.clone(),
            reference: None,
            subdir: None,
        }))
        .await
        .unwrap();
    let unused = env.mods.store.repo_dir(&url);
    assert!(unused.is_dir());
    // `bare` gave the install the canonical path; on macOS the temp folder is
    // behind the `/var` -> `/private/var` symlink, so build the URL the same way.
    let remote = env.tmp.path().join("remote.git").canonicalize().unwrap();
    let used = env
        .mods
        .store
        .repo_dir(&format!("file://{}", remote.display()));
    assert!(used.is_dir());
    // Young clones stay, used or not.
    env.mods.prune_unused_clones().await;
    assert!(unused.is_dir() && used.is_dir());
    // Two days on, the unused one goes and the installed mod's stays.
    let old = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
    for dir in [&unused, &used] {
        std::fs::File::open(dir).unwrap().set_modified(old).unwrap();
    }
    env.mods.prune_unused_clones().await;
    assert!(!unused.exists());
    assert!(used.is_dir());
}
