// SPDX-License-Identifier: Apache-2.0

//! The PR view's routes against a scripted [`MockHost`]: the account of the
//! change request's host answers, files are read only when asked and at the
//! right commits, threads and the conversation map over, errors map to
//! protocol codes, and opening a change request touches no clone.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use coqo_githost::registry::HostRegistry;
use coqo_githost::{
    ChangedFile, Comment, CommentId, CommentState, DiffSide, FileStatus, GitHostError,
    RateLimitKind, RepoRef, Review, ReviewId, ReviewState, ReviewThread, ThreadComment, ThreadId,
    ThreadSubject, TimelineEvent, TimelineItem,
};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::prs::{
    self as pm, PrEvent, PrFileContent, PrFileParams, PrFileStatus, PrParams, PrReviewState,
    PrSide, RateLimited,
};
use coqo_protocol::methods::workspace as wsm;
use coqo_protocol::{Client, ClientConfig, ProtocolError, Router, Server, ServerConfig};

use super::testing::{Call, MockHost, details, user};
use super::{PrService, error_object, register};
use crate::auth::Auth;

fn repo(host: &str) -> RepoRef {
    RepoRef::new(
        coqo_githost::ProviderKind::Github,
        host,
        "acme",
        "checkout-service",
    )
}

fn id(host: &str, number: u64) -> im::ChangeRef {
    im::ChangeRef {
        repo: im::RepoRef {
            provider: "github".into(),
            host: host.into(),
            owner: "acme".into(),
            name: "checkout-service".into(),
        },
        number,
    }
}

fn changed(path: &str, status: FileStatus) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        previous_path: None,
        status,
        additions: 1,
        deletions: 1,
        patch: Some("@@ -1 +1 @@\n-a\n+b".into()),
    }
}

fn comment(id: &str, body: &str) -> ThreadComment {
    ThreadComment {
        id: CommentId(id.into()),
        author: Some(user("sara-l")),
        body: body.into(),
        created_at: 1,
        edited_at: None,
        url: String::new(),
        review: None,
        state: CommentState::Submitted,
        commit_sha: None,
        original_commit_sha: None,
        diff_hunk: Some("@@ -1 +1 @@\n-a\n+b".into()),
        reply_to: None,
        provider_data: serde_json::Value::Null,
    }
}

fn thread(id: &str, side: DiffSide, line: Option<u32>, outdated: bool) -> ReviewThread {
    ReviewThread {
        id: ThreadId(id.into()),
        path: "src/Checkout.java".into(),
        subject: ThreadSubject::Line,
        side,
        line,
        start_line: None,
        start_side: None,
        original_line: Some(7),
        original_start_line: None,
        outdated,
        resolved: false,
        resolved_by: None,
        can_reply: true,
        can_resolve: true,
        can_unresolve: false,
        comments: vec![comment(&format!("{id}-c"), "Log the discount?")],
        comments_truncated: false,
        provider_data: serde_json::Value::Null,
    }
}

/// A host with change request #482: three files, contents at the merge
/// base and the head, two threads, a review and a conversation.
fn scripted(host: &str) -> Arc<MockHost> {
    let mock = MockHost::new(host);
    {
        let mut s = mock.script();
        let mut d = details(&repo(host), 482, "Add volume discount to checkout");
        d.body = "Adds a **volume discount**.".into();
        d.summary.changed_files = 3;
        s.details.push(d);
        s.merge_base = "mb0000".into();
        s.files.insert(
            482,
            vec![
                changed("src/Checkout.java", FileStatus::Modified),
                changed("src/Discount.kt", FileStatus::Added),
                ChangedFile {
                    patch: None,
                    additions: 0,
                    deletions: 0,
                    ..changed("logo.png", FileStatus::Modified)
                },
            ],
        );
        s.contents.insert(
            ("src/Checkout.java".into(), "mb0000".into()),
            b"class A {}\n".to_vec(),
        );
        s.contents.insert(
            ("src/Checkout.java".into(), "head0000".into()),
            b"class A { int d; }\n".to_vec(),
        );
        s.contents.insert(
            ("src/Discount.kt".into(), "head0000".into()),
            b"object D\n".to_vec(),
        );
        s.contents
            .insert(("logo.png".into(), "head0000".into()), vec![0x89, 0, 1, 2]);
        s.threads.insert(
            482,
            vec![
                thread("T1", DiffSide::Left, Some(3), false),
                thread("T2", DiffSide::Right, None, true),
            ],
        );
        s.reviews.insert(
            482,
            vec![Review {
                id: ReviewId("R1".into()),
                author: Some(user("sara-l")),
                state: ReviewState::ChangesRequested,
                body: "A few things.".into(),
                submitted_at: Some(2),
                commit_sha: None,
                url: String::new(),
            }],
        );
        s.conversation.insert(
            482,
            vec![
                TimelineItem {
                    id: "C1".into(),
                    actor: Some(user("sara-l")),
                    at: 3,
                    event: TimelineEvent::Comment(Comment {
                        id: CommentId("C1".into()),
                        author: Some(user("sara-l")),
                        body: "Looks good overall".into(),
                        created_at: 3,
                        edited_at: None,
                        url: String::new(),
                    }),
                },
                TimelineItem {
                    id: "E1".into(),
                    actor: Some(user("jonas-b")),
                    at: 4,
                    event: TimelineEvent::Committed {
                        sha: "abc1234".into(),
                        headline: "Cap the discount".into(),
                    },
                },
            ],
        );
    }
    mock
}

fn service(hosts: &[Arc<MockHost>]) -> Arc<PrService> {
    let registry = Arc::new(HostRegistry::new());
    for h in hosts {
        registry.insert(Arc::clone(h) as Arc<dyn coqo_githost::GitHost>);
    }
    PrService::new(registry)
}

async fn client(svc: Arc<PrService>) -> Client {
    let auth = Auth::generate().unwrap();
    let mut config = ServerConfig::new("coqod", "test");
    config.authenticator = Some(Arc::new(auth.clone()));
    let server = Server::new(register(Router::new(), svc), config);
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let mut cc = ClientConfig::new("test", "test");
    cc.token = Some(auth.daemon_token());
    Client::connect(client_io, cc).await.unwrap().0
}

fn code<T>(r: &Result<T, ProtocolError>) -> Option<i64> {
    r.as_ref().err().and_then(|e| e.rpc()).map(|e| e.code)
}

#[tokio::test]
async fn the_account_of_the_change_requests_host_answers() {
    let dotcom = scripted("github.com");
    let ghe = scripted("ghe.example.com");
    ghe.script().details[0].summary.title = "On Enterprise".into();
    let c = client(service(&[Arc::clone(&dotcom), Arc::clone(&ghe)])).await;

    let got = c
        .request::<pm::Get>(PrParams {
            id: id("GHE.example.com", 482),
        })
        .await
        .unwrap();
    assert_eq!(got.details.title, "On Enterprise");
    assert_eq!(got.details.merge_base, "mb0000");
    assert_eq!(got.details.body, "Adds a **volume discount**.");
    assert!(got.capabilities.checks);
    assert_eq!(got.reviews.len(), 1);
    assert_eq!(got.reviews[0].state, PrReviewState::ChangesRequested);
    assert!(dotcom.calls().is_empty(), "{:?}", dotcom.calls());
    assert!(
        ghe.calls()
            .contains(&Call::MergeBase("base0000".into(), "head0000".into()))
    );

    // No account on the host: signed out, nothing asked.
    let r = c
        .request::<pm::Get>(PrParams {
            id: id("other.example.com", 482),
        })
        .await;
    assert_eq!(code(&r), Some(codes::CODE_HOST_SIGNED_OUT));
    // A provider Coqo cannot talk to.
    let mut gitlab = id("gitlab.com", 1);
    gitlab.repo.provider = "sourcehut".into();
    let r = c.request::<pm::Files>(PrParams { id: gitlab }).await;
    assert_eq!(code(&r), Some(codes::UNSUPPORTED));
}

#[tokio::test]
async fn files_are_listed_without_contents_and_read_one_by_one() {
    let gh = scripted("github.com");
    let c = client(service(&[Arc::clone(&gh)])).await;
    let pr = id("github.com", 482);

    c.request::<pm::Get>(PrParams { id: pr.clone() })
        .await
        .unwrap();
    let files = c
        .request::<pm::Files>(PrParams { id: pr.clone() })
        .await
        .unwrap();
    assert_eq!(files.files.len(), 3);
    assert_eq!(files.files[1].status, PrFileStatus::Added);
    assert!(files.files[2].binary);
    assert!(!files.files[0].binary);
    assert!(gh.file_reads().is_empty(), "listing reads no file");

    // The base side is the merge base, the head side the head commit.
    let file = |path: &str, side| PrFileParams {
        id: pr.clone(),
        path: path.into(),
        side,
        commit: None,
    };
    let base = c
        .request::<pm::File>(file("src/Checkout.java", PrSide::Base))
        .await
        .unwrap();
    assert_eq!(
        base,
        PrFileContent::Text {
            text: "class A {}\n".into()
        }
    );
    assert_eq!(
        gh.file_reads(),
        [("src/Checkout.java".to_owned(), "mb0000".to_owned())]
    );
    let head = c
        .request::<pm::File>(file("src/Checkout.java", PrSide::Head))
        .await
        .unwrap();
    assert!(matches!(head, PrFileContent::Text { text } if text.contains("int d")));
    assert_eq!(gh.file_reads()[1].1, "head0000");
    // An added file is missing at the base; bytes that aren't text say so.
    assert_eq!(
        c.request::<pm::File>(file("src/Discount.kt", PrSide::Base))
            .await
            .unwrap(),
        PrFileContent::Missing
    );
    assert_eq!(
        c.request::<pm::File>(file("logo.png", PrSide::Head))
            .await
            .unwrap(),
        PrFileContent::Binary
    );
    // The details were fetched once, by prs/get.
    let details = gh
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Details(_)))
        .count();
    assert_eq!(details, 1);
}

#[tokio::test]
async fn a_file_before_get_fetches_the_commits_first() {
    let gh = scripted("github.com");
    let c = client(service(&[Arc::clone(&gh)])).await;
    let r = c
        .request::<pm::File>(PrFileParams {
            id: id("github.com", 482),
            path: "src/Checkout.java".into(),
            side: PrSide::Base,
            commit: None,
        })
        .await
        .unwrap();
    assert!(matches!(r, PrFileContent::Text { .. }));
    assert_eq!(gh.file_reads()[0].1, "mb0000");
}

#[tokio::test]
async fn a_file_with_a_commit_reads_there_not_at_the_remembered_head() {
    let gh = scripted("github.com");
    let c = client(service(&[Arc::clone(&gh)])).await;
    let pr = id("github.com", 482);
    c.request::<pm::Get>(PrParams { id: pr.clone() })
        .await
        .unwrap();
    for side in [PrSide::Base, PrSide::Head] {
        c.request::<pm::File>(PrFileParams {
            id: pr.clone(),
            path: "src/Checkout.java".into(),
            side,
            commit: Some("pinned1".into()),
        })
        .await
        .unwrap();
    }
    let reads = gh.file_reads();
    assert_eq!(reads.len(), 2);
    assert!(reads.iter().all(|r| r.1 == "pinned1"), "{reads:?}");
}

#[tokio::test]
async fn a_big_change_request_lists_in_pages_and_reads_nothing() {
    let gh = scripted("github.com");
    {
        let mut s = gh.script();
        let many: Vec<ChangedFile> = (0..150)
            .map(|i| changed(&format!("src/f{i:03}.rs"), FileStatus::Modified))
            .collect();
        s.files.insert(482, many);
    }
    let c = client(service(&[Arc::clone(&gh)])).await;
    let files = c
        .request::<pm::Files>(PrParams {
            id: id("github.com", 482),
        })
        .await
        .unwrap();
    assert_eq!(files.files.len(), 150);
    assert!(!files.truncated);
    let pages = gh.calls().iter().filter(|c| **c == Call::Files).count();
    assert_eq!(pages, 2, "100 a page");
    assert!(gh.file_reads().is_empty());
}

#[tokio::test]
async fn the_conversation_maps_over() {
    // Threads are the thread service's now (`threads::host`, #257).
    let gh = scripted("github.com");
    let c = client(service(&[Arc::clone(&gh)])).await;
    let pr = id("github.com", 482);
    let conv = c
        .request::<pm::Conversation>(PrParams { id: pr })
        .await
        .unwrap();
    assert_eq!(conv.items.len(), 2);
    assert!(
        matches!(&conv.items[0].event, PrEvent::Comment { body, .. } if body == "Looks good overall")
    );
    assert!(
        matches!(&conv.items[1].event, PrEvent::Committed { headline, .. } if headline == "Cap the discount")
    );
    assert!(
        gh.calls().iter().all(|c| !matches!(c, Call::Other(_))),
        "the PR view writes nothing: {:?}",
        gh.calls()
    );
}

#[test]
fn host_errors_map_to_protocol_codes() {
    let cases = [
        (
            GitHostError::Auth {
                host: "github.com".into(),
                message: "401".into(),
            },
            codes::CODE_HOST_AUTH_FAILED,
        ),
        (
            GitHostError::Forbidden {
                message: "Resource protected by organization SAML enforcement".into(),
            },
            codes::CODE_HOST_FORBIDDEN,
        ),
        (
            GitHostError::NotFound { what: "x".into() },
            codes::CHANGE_REQUEST_NOT_FOUND,
        ),
        (
            GitHostError::Rejected {
                message: "bad".into(),
            },
            codes::CODE_HOST_REJECTED,
        ),
        (
            GitHostError::TooLarge {
                what: "x".into(),
                limit: 1,
            },
            codes::CODE_HOST_REJECTED,
        ),
        (
            GitHostError::Server {
                host: "h".into(),
                status: 502,
            },
            codes::CODE_HOST_UNREACHABLE,
        ),
        (
            GitHostError::Network {
                host: "h".into(),
                message: "timeout".into(),
            },
            codes::CODE_HOST_UNREACHABLE,
        ),
        (
            GitHostError::Unsupported {
                provider: "x".into(),
                what: "y".into(),
            },
            codes::UNSUPPORTED,
        ),
    ];
    for (e, want) in cases {
        assert_eq!(error_object(&e).code, want, "{e:?}");
    }
    // SAML's message reaches the user as the host wrote it.
    let saml = error_object(&GitHostError::Forbidden {
        message: "SAML enforcement".into(),
    });
    assert_eq!(saml.message, "SAML enforcement");
}

#[tokio::test]
async fn a_rate_limit_carries_its_reset() {
    let gh = scripted("github.com");
    gh.script().fail = Some(GitHostError::RateLimited {
        host: "github.com".into(),
        kind: RateLimitKind::Primary,
        reset_at: 1_795_950_000_000,
    });
    let c = client(service(&[Arc::clone(&gh)])).await;
    let r = c
        .request::<pm::Get>(PrParams {
            id: id("github.com", 482),
        })
        .await;
    let err = r.unwrap_err();
    let rpc = err.rpc().unwrap();
    assert_eq!(rpc.code, codes::CODE_HOST_RATE_LIMITED);
    let data: RateLimited = serde_json::from_value(rpc.data.clone().unwrap()).unwrap();
    assert_eq!(data.reset_at, 1_795_950_000_000);
}

// ---- no clone is touched ------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// What a clone looks like: its branch, its branches and its worktrees.
fn clone_state(dir: &Path) -> (String, String, String, String) {
    (
        git(dir, &["symbolic-ref", "HEAD"]),
        git(dir, &["branch", "--list"]),
        git(dir, &["worktree", "list", "--porcelain"]),
        git(dir, &["status", "--porcelain"]),
    )
}

/// The whole daemon, with a workspace on a clone of the change request's
/// repository: every PR view route leaves the clone as it was.
#[tokio::test]
async fn opening_a_change_request_changes_no_branch_and_makes_no_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let clone = dir.path().join("checkout-service");
    std::fs::create_dir_all(&clone).unwrap();
    git(&clone, &["init", "-q", "-b", "main"]);
    git(
        &clone,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/acme/checkout-service.git",
        ],
    );
    std::fs::write(clone.join("a.txt"), "a\n").unwrap();
    git(&clone, &["add", "a.txt"]);
    git(
        &clone,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    let before = clone_state(&clone);

    let mut ctx = crate::routes::tests::context(&dir.path().join("daemon"));
    // Signed in to github.com (a token in the test's memory keychain), with
    // the mock as that account's host: the registry keeps an open host.
    let secrets = coqo_secrets::Secrets::memory();
    secrets
        .set(
            &coqo_host_auth::service::token_key("github", "github.com").unwrap(),
            coqo_secrets::Secret::new("t"),
        )
        .await
        .unwrap();
    ctx.code_hosts = coqo_host_auth::CodeHosts::open(
        secrets,
        crate::code_hosts::in_process_config(&dir.path().join("daemon/config")),
    );
    let gh = scripted("github.com");
    ctx.git_hosts
        .insert(Arc::clone(&gh) as Arc<dyn coqo_githost::GitHost>);
    let router = crate::routes::router(&ctx).unwrap();
    let mut config = ServerConfig::new("coqod", "test");
    config.authenticator = Some(Arc::new(ctx.auth.clone()));
    let server = Server::new(router, config);
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let mut cc = ClientConfig::new("test", "test");
    cc.token = Some(ctx.auth.daemon_token());
    let c: Client = Client::connect(client_io, cc).await.unwrap().0;
    c.request::<wsm::Open>(wsm::OpenParams {
        path: Some(clone.to_str().unwrap().to_owned()),
        ..wsm::OpenParams::default()
    })
    .await
    .unwrap();

    let pr = id("github.com", 482);
    c.request::<pm::Get>(PrParams { id: pr.clone() })
        .await
        .unwrap();
    c.request::<pm::Files>(PrParams { id: pr.clone() })
        .await
        .unwrap();
    for side in [PrSide::Base, PrSide::Head] {
        c.request::<pm::File>(PrFileParams {
            id: pr.clone(),
            path: "src/Checkout.java".into(),
            side,
            commit: None,
        })
        .await
        .unwrap();
    }
    c.request::<pm::Threads>(PrParams { id: pr.clone() })
        .await
        .unwrap();
    c.request::<pm::Conversation>(PrParams { id: pr })
        .await
        .unwrap();

    assert_eq!(clone_state(&clone), before);
    assert!(!clone.join(".git/worktrees").exists());
    ctx.shutdown.cancel();
}
