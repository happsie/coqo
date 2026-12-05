// SPDX-License-Identifier: Apache-2.0

//! `prs/target` and `prs/create` end to end: a protocol client, the
//! workspace and git services, a fixture clone whose `origin` says GitHub
//! (rewritten by `insteadOf` to a bare repository on disk, so pushes work
//! offline) and a scripted host.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use coqo_git::testing::{Fixture, bare};
use coqo_githost::registry::HostRegistry;
use coqo_githost::{GitHostError, NewChange, ProviderKind, RepoRef};
use coqo_kernel::Registries;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::prs::{self as pm, PrCreateParams, PrTargetParams};
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, WorkspaceInfo};
use coqo_protocol::{
    Client, ClientConfig, ErrorObject, Method, ProtocolError, Router, Server, ServerConfig,
};
use coqo_storage::DataDirs;
use tempfile::TempDir;

use super::{PrCreateService, register};
use crate::git::{self, GitService};
use crate::pr_view::testing::{Call, MockHost, details};
use crate::workspace::{self, Trash, WatchConfig, WorkspaceService};

const URL: &str = "https://github.com/acme/checkout-service.git";

struct Harness {
    _data: TempDir,
    tmp: TempDir,
    client: Client,
    host: Arc<MockHost>,
    hosts: Arc<HostRegistry>,
    /// The user's clone, on `loyalty` two commits past `origin/main`.
    me: Fixture,
    /// `origin/main`'s commit: the merge base.
    initial: String,
    ws: WorkspaceInfo,
}

async fn harness() -> Harness {
    let data = tempfile::tempdir().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let remote = bare(&tmp.path().join("checkout-service.git"));
    let them = Fixture::init(&tmp.path().join("them"));
    them.write("README.md", "# checkout\n");
    let initial = them.commit_all("initial");
    them.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    them.git(&["push", "-q", "-u", "origin", "main"]);

    let me = Fixture::init(&tmp.path().join("me"));
    me.git(&["remote", "add", "origin", URL]);
    let rewrite = format!("url.{}.insteadOf", remote.to_str().unwrap());
    me.git(&["config", &rewrite, URL]);
    me.git(&["fetch", "-q", "origin"]);
    me.git(&["checkout", "-q", "-B", "main", "origin/main"]);
    me.git(&["remote", "set-head", "origin", "main"]);
    me.git(&["checkout", "-q", "-b", "loyalty"]);
    me.write("discount.txt", "5%\n");
    me.commit_all("feat: loyalty discount");
    me.write("discount.txt", "5% for members\n");
    me.commit_all("feat: members only");

    let config = WatchConfig {
        debounce: Duration::from_millis(50),
        ..WatchConfig::default()
    };
    let workspaces = Arc::new(
        WorkspaceService::open_with(DataDirs::at(data.path()), config)
            .unwrap()
            .with_trash(Trash::Folder(data.path().join("bin"))),
    );
    let mods = Registries::new();
    coqo_git::register(&mods, coqo_git::GitOptions::default()).unwrap();
    let git = GitService::with_debounce(Arc::clone(&workspaces), mods, Duration::from_millis(50));
    let host = MockHost::new("github.com");
    let hosts = Arc::new(HostRegistry::new());
    hosts.insert(Arc::clone(&host) as _);
    let router = workspace::register(Router::new(), workspaces);
    let router = git::register(router, Arc::clone(&git));
    let router = register(router, PrCreateService::new(git, Arc::clone(&hosts)));
    let server = Server::new(router, ServerConfig::new("coqod", "test"));
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move { server.serve(server_io).await });
    let (client, _) = Client::connect(client_io, ClientConfig::new("test", "test"))
        .await
        .unwrap();
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(me.path().to_str().unwrap().to_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    Harness {
        _data: data,
        tmp,
        client,
        host,
        hosts,
        me,
        initial,
        ws,
    }
}

impl Harness {
    async fn call<M: Method>(&self, params: M::Params) -> M::Result {
        self.client.request::<M>(params).await.unwrap()
    }

    async fn fail<M: Method>(&self, params: M::Params) -> ErrorObject
    where
        M::Result: std::fmt::Debug,
    {
        match self.client.request::<M>(params).await {
            Err(ProtocolError::Rpc(e)) => e,
            other => panic!("{} should fail, got {other:?}", M::NAME),
        }
    }

    fn target(&self, base: Option<&str>) -> PrTargetParams {
        PrTargetParams {
            workspace: self.ws.id.clone(),
            root: self.ws.roots[0].id,
            base: base.map(str::to_owned),
        }
    }

    fn create(&self, title: &str) -> PrCreateParams {
        PrCreateParams {
            workspace: self.ws.id.clone(),
            root: self.ws.roots[0].id,
            base: "main".into(),
            title: title.into(),
            body: "Members get 5% off.".into(),
            draft: true,
            branch: None,
            head_sha: None,
        }
    }

    fn head(&self) -> String {
        self.me.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }
}

fn repo() -> RepoRef {
    RepoRef::new(
        ProviderKind::Github,
        "github.com",
        "acme",
        "checkout-service",
    )
}

fn id(number: u64) -> im::ChangeRef {
    im::ChangeRef {
        repo: im::RepoRef {
            provider: "github".into(),
            host: "github.com".into(),
            owner: "acme".into(),
            name: "checkout-service".into(),
        },
        number,
    }
}

#[tokio::test]
async fn a_branch_goes_to_the_remote_s_default_branch_and_opens_once() {
    let h = harness().await;
    let t = h.call::<pm::Target>(h.target(None)).await;
    assert_eq!(t.repo, id(0).repo);
    assert_eq!(
        (
            t.remote.as_str(),
            t.branch.as_str(),
            t.head.as_str(),
            t.base.as_str()
        ),
        ("origin", "loyalty", "loyalty", "main")
    );
    assert_eq!(t.base_rev.as_deref(), Some("origin/main"));
    assert_eq!(t.merge_base.as_deref(), Some(h.initial.as_str()));
    assert_eq!(t.ahead, 2);
    assert_eq!(t.head_sha, Some(h.head()));
    assert_eq!((t.pushed, t.remote_sha.as_deref()), (false, None));
    assert!(t.drafts);
    assert_eq!(t.existing, None);
    assert_eq!(
        h.host.calls(),
        [Call::Search("head:loyalty base:main".into())]
    );

    // Not on the remote yet: push first.
    let e = h.fail::<pm::Create>(h.create("Loyalty discount")).await;
    assert_eq!(e.code, coqo_protocol::message::codes::INVALID_PARAMS);
    assert!(e.message.contains("push it first"), "{}", e.message);

    h.me.git(&["push", "-q", "-u", "origin", "loyalty"]);
    let t = h.call::<pm::Target>(h.target(None)).await;
    assert!(t.pushed);
    assert_eq!(t.remote_sha, Some(h.head()));

    let e = h.fail::<pm::Create>(h.create("  ")).await;
    assert_eq!(e.code, coqo_protocol::message::codes::INVALID_PARAMS);

    let created = h.call::<pm::Create>(h.create("  Loyalty discount ")).await;
    assert_eq!(created.id, id(1));
    assert_eq!(
        created.url,
        "https://github.com/acme/checkout-service/pull/1"
    );
    assert_eq!(
        h.host.calls().last(),
        Some(&Call::CreateChange(NewChange {
            base: "main".into(),
            head: "loyalty".into(),
            title: "Loyalty discount".into(),
            body: "Members get 5% off.".into(),
            draft: true,
        }))
    );

    // Now it's there: open it, not a second one.
    let t = h.call::<pm::Target>(h.target(None)).await;
    let existing = t.existing.expect("the open one");
    assert_eq!(
        (existing.id, existing.title.as_str(), existing.draft),
        (id(1), "Loyalty discount", true)
    );
    // Into another base it isn't the same one.
    let t = h.call::<pm::Target>(h.target(Some("release"))).await;
    assert_eq!(t.existing, None);

    // A commit the remote doesn't have yet.
    h.me.write("discount.txt", "6%\n");
    h.me.commit_all("fix: six");
    let t = h.call::<pm::Target>(h.target(None)).await;
    assert!(!t.pushed);
    let e = h.fail::<pm::Create>(h.create("Again")).await;
    assert!(e.message.contains("latest commits"), "{}", e.message);
}

#[tokio::test]
async fn a_fork_s_branch_of_the_same_name_is_not_this_one() {
    let h = harness().await;
    let mut fork = details(&repo(), 7, "Someone else's loyalty");
    fork.head_ref = "loyalty".into();
    fork.head_repo = Some(RepoRef::new(
        ProviderKind::Github,
        "github.com",
        "someone",
        "checkout-service",
    ));
    let mut ours = details(&repo(), 8, "Ours");
    ours.head_ref = "loyalty".into();
    h.host.script().details.push(fork);
    let t = h.call::<pm::Target>(h.target(None)).await;
    assert_eq!(t.existing, None);
    h.host.script().details.push(ours);
    let t = h.call::<pm::Target>(h.target(None)).await;
    assert_eq!(t.existing.map(|e| e.id), Some(id(8)));
}

#[tokio::test]
async fn bases_the_remote_lacks_and_names_that_aren_t_branches() {
    let h = harness().await;
    let t = h.call::<pm::Target>(h.target(Some("release"))).await;
    assert_eq!(t.base, "release");
    assert_eq!((t.base_rev, t.merge_base, t.ahead), (None, None, 0));
    for bad in ["a b", "-x", "main..HEAD", ""] {
        let e = h.fail::<pm::Target>(h.target(Some(bad))).await;
        assert_eq!(
            e.code,
            coqo_protocol::message::codes::INVALID_PARAMS,
            "{bad:?}"
        );
    }
    // Merging a branch into itself.
    h.me.git(&["push", "-q", "-u", "origin", "loyalty"]);
    let mut p = h.create("Self");
    p.base = "loyalty".into();
    let e = h.fail::<pm::Create>(p).await;
    assert!(e.message.contains("into itself"), "{}", e.message);
}

#[tokio::test]
async fn hosts_it_can_t_reach_say_why() {
    let h = harness().await;
    // A rate-limited search doesn't stop the answer.
    h.host.script().fail = Some(GitHostError::RateLimited {
        host: "github.com".into(),
        kind: coqo_githost::RateLimitKind::Primary,
        reset_at: 0,
    });
    let t = h.call::<pm::Target>(h.target(None)).await;
    assert_eq!(t.existing, None);
    // A rejected sign-in does.
    h.host.script().fail = Some(GitHostError::Auth {
        host: "github.com".into(),
        message: "Bad credentials".into(),
    });
    let e = h.fail::<pm::Target>(h.target(None)).await;
    assert_eq!(e.code, codes::CODE_HOST_AUTH_FAILED);
    h.host.script().fail = None;

    // Not signed in to the remote's host.
    h.hosts.remove(ProviderKind::Github, "github.com");
    let e = h.fail::<pm::Target>(h.target(None)).await;
    assert_eq!(e.code, codes::CODE_HOST_SIGNED_OUT);
    assert!(e.message.contains("github.com"), "{}", e.message);

    // A remote that is a folder.
    let elsewhere = h.tmp.path().join("checkout-service.git");
    set_url(&h.me, &elsewhere);
    let e = h.fail::<pm::Target>(h.target(None)).await;
    assert_eq!(e.code, codes::UNSUPPORTED);

    // A detached HEAD has no branch.
    h.me.git(&["checkout", "-q", "--detach"]);
    let e = h.fail::<pm::Target>(h.target(None)).await;
    assert!(e.message.contains("detached"), "{}", e.message);
}

fn set_url(f: &Fixture, path: &Path) {
    f.git(&["remote", "set-url", "origin", path.to_str().unwrap()]);
}
