// SPDX-License-Identifier: Apache-2.0

//! `mods/search` (#936, ADR 0055, "Browsing mods on GitHub") against a
//! fake GitHub API on 127.0.0.1: the query is the topic and the typed text
//! only (with a workspace open), results say which are installed, answers
//! are kept for 60 seconds, and a rate limit is an answer. Nothing touches
//! the network.

use std::sync::{Arc, Mutex};

use coqo_githost::auth::{GITHUB, StaticTokens};
use coqo_mods::lock::{GitPin, Lock, LockSource, LockedMod};
use coqo_protocol::methods::mods::{ModSearchResults, SearchParams};
use coqo_protocol::methods::workspace;
use coqod::mods::search::{GitHubSearcher, ModSearch};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::*;

/// What the fake GitHub saw.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    authorization: Option<String>,
}

type Answer = Arc<dyn Fn(&Seen) -> (u16, Vec<(String, String)>, String) + Send + Sync>;

struct FakeGitHub {
    base: String,
    log: Arc<Mutex<Vec<Seen>>>,
}

impl FakeGitHub {
    async fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let l = Arc::clone(&log);
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let (answer, log) = (Arc::clone(&answer), Arc::clone(&l));
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0; 4096];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buf).into_owned();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split(' ').nth(1))
                        .unwrap_or_default()
                        .to_owned();
                    let authorization = head.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("authorization")
                            .then(|| v.trim().to_owned())
                    });
                    let seen = Seen {
                        path,
                        authorization,
                    };
                    let (status, headers, body) = answer(&seen);
                    log.lock().unwrap().push(seen);
                    let mut out = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        body.len()
                    );
                    for (k, v) in headers {
                        out.push_str(&format!("{k}: {v}\r\n"));
                    }
                    out.push_str("\r\n");
                    let _ = stream.write_all(out.as_bytes()).await;
                    let _ = stream.write_all(body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        Self { base, log }
    }

    fn seen(&self) -> Vec<Seen> {
        self.log.lock().unwrap().clone()
    }
}

fn repositories() -> String {
    json!({
        "total_count": 2,
        "items": [
            {
                "full_name": "Acme-Example/coqo-deploys",
                "description": "Deploy status beside the chat.",
                "stargazers_count": 128,
                "pushed_at": "2026-11-26T09:30:00Z",
                "html_url": "https://github.com/Acme-Example/coqo-deploys",
                "default_branch": "main",
                "archived": false
            },
            {
                "full_name": "someone-example/old-notes",
                "description": null,
                "stargazers_count": 3,
                "pushed_at": "2025-02-01T00:00:00Z",
                "html_url": "https://github.com/someone-example/old-notes",
                "default_branch": "trunk",
                "archived": true
            }
        ]
    })
    .to_string()
}

fn ok() -> Answer {
    Arc::new(|_| (200, Vec::new(), repositories()))
}

fn host_with(api: &str) -> coqod::mods::HostConfig {
    coqod::mods::HostConfig {
        github_api: Some(api.to_owned()),
        ..test_host()
    }
}

/// The decoded `q` of a request path.
fn q_of(path: &str) -> String {
    let q = path
        .split_once('?')
        .unwrap()
        .1
        .split('&')
        .find_map(|p| p.strip_prefix("q="))
        .unwrap();
    let bytes = q.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&q[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

async fn search(d: &Daemon, text: Option<&str>, page: Option<u32>) -> ModSearchResults {
    d.client
        .request::<mm::Search>(SearchParams {
            text: text.map(str::to_owned),
            page,
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_request_is_the_topic_and_the_typed_text_and_nothing_else() {
    let env = Env::new();
    let fake = FakeGitHub::start(ok()).await;
    let d = env.start_with(host_with(&fake.base)).await;

    // A workspace is open, and a mod from a repository is installed: none
    // of it may reach GitHub.
    let folder = env.tmp.path().join("secret-project-name");
    std::fs::create_dir_all(&folder).unwrap();
    d.client
        .request::<workspace::Open>(workspace::OpenParams {
            path: Some(folder.to_str().unwrap().into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let results = search(&d, Some("deploy user:acme"), None).await;
    assert_eq!(results.total, 2);
    assert!(!results.authenticated, "no account: anonymous");
    assert_eq!(results.rate_limited, None);
    let first = &results.results[0];
    assert_eq!(first.full_name, "Acme-Example/coqo-deploys");
    assert_eq!(first.stars, 128);
    assert!(results.results[1].archived);

    let seen = fake.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(q_of(&seen[0].path), "topic:coqo-mods deploy user:acme");
    assert_eq!(seen[0].authorization, None);
    for leak in ["secret-project-name", env.tmp.path().to_str().unwrap()] {
        assert!(!seen[0].path.contains(leak), "{}", seen[0].path);
    }
    // The path is the search endpoint with its fixed parameters.
    assert!(
        seen[0]
            .path
            .starts_with("/search/repositories?q=topic%3Acoqo-mods"),
        "{}",
        seen[0].path
    );
    assert!(
        seen[0].path.contains("per_page=30&page=1"),
        "{}",
        seen[0].path
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_is_installed_when_a_lock_entry_has_the_same_remote() {
    let env = Env::new();
    let fake = FakeGitHub::start(ok()).await;
    // A mod pinned from another spelling of the same repository.
    let mut lock = Lock::default();
    let mut m = LockedMod::new(
        "acme.deploys",
        LockSource::Git(GitPin {
            url: "git@github.com:acme-example/Coqo-Deploys.git".into(),
            track: "main".into(),
            subdir: None,
            commit: "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2".into(),
            committed_at: "2026-11-30T10:00:00Z".into(),
            repository_id: None,
        }),
    );
    m.enabled = false;
    lock.mods.push(m);
    std::fs::create_dir_all(env.lock_path().parent().unwrap()).unwrap();
    lock.save(&env.lock_path()).unwrap();
    let d = env.start_with(host_with(&fake.base)).await;

    let results = search(&d, None, None).await;
    let installed = results.results[0].installed.clone().expect("installed");
    assert_eq!(installed.id, "acme.deploys");
    assert_eq!(installed.commit, "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2");
    assert_eq!(results.results[1].installed, None);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_is_kept_for_a_minute_and_one_per_text_and_page() {
    let env = Env::new();
    let fake = FakeGitHub::start(ok()).await;
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000_000));
    let c = Arc::clone(&clock);
    let service = ModSearch::with_clock(
        &env.data(),
        Arc::new(GitHubSearcher::new(
            Arc::new(StaticTokens::new()),
            Some(fake.base.clone()),
        )),
        Arc::new(move || c.load(std::sync::atomic::Ordering::SeqCst)),
    );
    let ask = |text: &'static str, page| {
        service.search(SearchParams {
            text: Some(text.into()),
            page: Some(page),
        })
    };
    ask("a", 1).await.unwrap();
    ask("a", 1).await.unwrap();
    ask(" a ", 1).await.unwrap();
    assert_eq!(
        fake.seen().len(),
        1,
        "the same search is answered from memory"
    );
    ask("a", 2).await.unwrap();
    ask("b", 1).await.unwrap();
    assert_eq!(
        fake.seen().len(),
        3,
        "another text or page is another search"
    );
    clock.fetch_add(59_000, std::sync::atomic::Ordering::SeqCst);
    ask("a", 1).await.unwrap();
    assert_eq!(fake.seen().len(), 3);
    clock.fetch_add(1_001, std::sync::atomic::Ordering::SeqCst);
    ask("a", 1).await.unwrap();
    assert_eq!(fake.seen().len(), 4, "after a minute it asks again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_account_token_is_sent_and_never_in_the_results() {
    let env = Env::new();
    let fake = FakeGitHub::start(ok()).await;
    let tokens = StaticTokens::new().with(GITHUB, "github.com", &fake.base, "ghp_not_a_real_token");
    let service = ModSearch::new(
        &env.data(),
        Arc::new(GitHubSearcher::new(
            Arc::new(tokens),
            Some(fake.base.clone()),
        )),
    );
    let results = service.search(SearchParams::default()).await.unwrap();
    assert!(results.authenticated);
    assert_eq!(
        fake.seen()[0].authorization.as_deref(),
        Some("bearer ghp_not_a_real_token")
    );
    assert!(
        !serde_json::to_string(&results)
            .unwrap()
            .contains("ghp_not_a_real_token")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rate_limit_is_an_answer_with_the_reset_time_and_is_not_asked_again() {
    let env = Env::new();
    let reset_secs = 4_102_444_800_i64; // 2100-01-01
    let fake = FakeGitHub::start(Arc::new(move |_| {
        (
            403,
            vec![
                ("x-ratelimit-limit".into(), "10".into()),
                ("x-ratelimit-remaining".into(), "0".into()),
                ("x-ratelimit-reset".into(), reset_secs.to_string()),
            ],
            json!({ "message": "API rate limit exceeded" }).to_string(),
        )
    }))
    .await;
    let d = env.start_with(host_with(&fake.base)).await;
    for _ in 0..2 {
        let results = search(&d, Some("x"), None).await;
        assert_eq!(
            results.rate_limited.map(|r| r.reset_at),
            Some(reset_secs * 1000)
        );
        assert!(results.results.is_empty());
        assert!(!results.authenticated);
    }
    assert_eq!(fake.seen().len(), 1, "the client waits for the reset");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_github_is_an_error_not_an_answer() {
    let env = Env::new();
    let fake = FakeGitHub::start(Arc::new(|_| {
        (
            422,
            Vec::new(),
            json!({ "message": "Validation Failed" }).to_string(),
        )
    }))
    .await;
    let d = env.start_with(host_with(&fake.base)).await;
    let err = d
        .client
        .request::<mm::Search>(SearchParams::default())
        .await
        .unwrap_err();
    assert_eq!(err.rpc().map(|e| e.code), Some(mcodes::MOD_FETCH_FAILED));
    d.stop().await;
}
