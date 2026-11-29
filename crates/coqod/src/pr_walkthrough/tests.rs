// SPDX-License-Identifier: Apache-2.0

//! PR walkthroughs against the daemon's real router: a scripted code host
//! ([`MockHost`]), a local bare repository standing in for it (the change
//! request's head ref is fetched from there), a scripted agent's session.
//! No network.
//!
//! - A walkthrough published in the change request's worktree is linked to
//!   it on publish, found by `prs/walkthrough`, and outdated once the head
//!   moves.
//! - A walkthrough committed in the change request is found at its head
//!   through the host with no checkout, and imported into the worktree
//!   after `prs/checkout`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use coqo_agents::model::{self as agm, CreateSessionParams};
use coqo_agents::testing::ScriptedProvider;
use coqo_githost::{ChangedFile, FileStatus, ProviderKind, RepoRef};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::inbox as im;
use coqo_protocol::methods::pr_walkthrough::{
    FindWalkthrough, ImportParams, ImportWalkthrough, PrWalkthrough,
};
use coqo_protocol::methods::pr_worktree::{self as pw, CheckoutParams, CheckoutReason};
use coqo_protocol::methods::prs::PrParams;
use coqo_protocol::methods::questions::AnchorStatus;
use coqo_protocol::methods::walkthroughs::{
    self as wtm, CreateParams, ScopeKind, StorageMode, Walkthrough, WalkthroughParams,
};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo};
use coqo_protocol::{Client, ClientConfig, ProtocolError, Server, ServerConfig, SessionToken};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::is_committed_walkthrough;
use crate::daemon::DaemonContext;
use crate::pr_view::testing::{Call, MockHost, details};

const BEFORE: &str = "pub fn price(units: u32) -> u32 {\n    units * 10\n}\n";
const AFTER: &str = "pub fn price(units: u32) -> u32 {\n    units * 10 - discount(units)\n}\n\npub fn discount(units: u32) -> u32 {\n    if units >= 100 {\n        units\n    } else {\n        0\n    }\n}\n";
const COMMITTED: &str = ".coqo/walkthroughs/volume-discount-0a1b2c3d.json";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn id() -> im::ChangeRef {
    im::ChangeRef {
        repo: im::RepoRef {
            provider: "github".into(),
            host: "github.com".into(),
            owner: "acme".into(),
            name: "app".into(),
        },
        number: 7,
    }
}

/// The host's repository (a bare one), the change request's author's clone
/// (on the change's branch), the user's clone, and the daemon over them.
struct Env {
    _tmp: TempDir,
    ctx: DaemonContext,
    server: Server,
    host: Arc<MockHost>,
    /// The author's clone, at the head.
    seed: PathBuf,
    /// The user's clone of `acme/app`, on `main`.
    app: PathBuf,
    merge_base: String,
    head: String,
}

impl Env {
    async fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let bare = root.join("origin.git");
        std::fs::create_dir_all(&bare).unwrap();
        git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "-q", "-b", "main"]);
        write(&seed, "src/price.rs", BEFORE);
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-q", "-m", "price"]);
        let merge_base = git(&seed, &["rev-parse", "HEAD"]);
        git(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&seed, &["push", "-q", "origin", "main"]);
        git(&seed, &["switch", "-q", "-c", "feat"]);
        write(&seed, "src/price.rs", AFTER);
        git(&seed, &["commit", "-q", "-am", "discount"]);
        let head = git(&seed, &["rev-parse", "HEAD"]);
        git(&seed, &["push", "-q", "origin", "feat:refs/pull/7/head"]);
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

        let host = MockHost::new("github.com");
        {
            let mut s = host.script();
            let repo = RepoRef::new(ProviderKind::Github, "github.com", "acme", "app");
            let mut d = details(&repo, 7, "Volume discount");
            d.summary.head_sha.clone_from(&head);
            d.base_sha.clone_from(&merge_base);
            s.details.push(d);
            s.merge_base.clone_from(&merge_base);
            s.files.insert(
                7,
                vec![ChangedFile {
                    path: "src/price.rs".into(),
                    previous_path: None,
                    status: FileStatus::Modified,
                    additions: 9,
                    deletions: 1,
                    patch: Some("@@".into()),
                }],
            );
        }
        let mut ctx =
            crate::routes::tests::context_with(&root.join("daemon"), ScriptedProvider::new());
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
            crate::code_hosts::in_process_config(&root.join("daemon/config")),
        );
        ctx.git_hosts
            .insert(Arc::clone(&host) as Arc<dyn coqo_githost::GitHost>);
        ctx.mods.start().await;
        let mut config = ServerConfig::new("coqod", "test");
        config.authenticator = Some(Arc::new(ctx.auth.clone()));
        let server = Server::new(crate::routes::router(&ctx).unwrap(), config);
        let env = Self {
            _tmp: tmp,
            ctx,
            server,
            host,
            seed,
            app,
            merge_base,
            head,
        };
        let ui = env.ui().await;
        env.open(&ui, &env.app).await;
        env
    }

    async fn connect(&self, token: SessionToken) -> Client {
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        let server = self.server.clone();
        tokio::spawn(async move { server.serve(server_io).await });
        let mut config = ClientConfig::new("test", "test");
        config.token = Some(token);
        Client::connect(client_io, config).await.unwrap().0
    }

    async fn ui(&self) -> Client {
        self.connect(self.ctx.auth.daemon_token()).await
    }

    async fn agent(&self, ws: &WorkspaceInfo, session: &str) -> Client {
        let token = self
            .ctx
            .auth
            .mint_session(ws.id.0.clone(), session)
            .unwrap();
        self.connect(token).await
    }

    async fn open(&self, ui: &Client, dir: &Path) -> WorkspaceInfo {
        ui.request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap()
    }

    async fn find(&self, ui: &Client) -> PrWalkthrough {
        let found = ui
            .request::<FindWalkthrough>(PrParams { id: id() })
            .await
            .unwrap();
        assert_eq!(found.merge_base, self.merge_base);
        found.walkthrough
    }

    async fn checkout(&self, ui: &Client) -> pw::CheckoutResult {
        ui.request::<pw::Checkout>(CheckoutParams {
            id: id(),
            reason: Some(CheckoutReason::Walkthrough),
        })
        .await
        .unwrap()
    }

    /// A session of the scripted agent in `ws` (folder `cwd`), and its
    /// walkthrough of the change request, published as the agent would.
    async fn publish(&self, ui: &Client, ws: &WorkspaceInfo, cwd: &Path) -> Walkthrough {
        let session = ui
            .request::<agm::Create>(CreateSessionParams {
                provider: "fake".into(),
                cwd: cwd.to_str().unwrap().to_owned(),
                workspace: Some(ws.id.0.clone()),
                title: Some("Walkthrough of #7".into()),
                mode: None,
                from: None,
            })
            .await
            .unwrap()
            .id
            .0;
        let agent = self.agent(ws, &session).await;
        agent
            .request::<wtm::Create>(CreateParams {
                workspace: ws.id.clone(),
                session,
                walkthrough: draft(&self.merge_base, &self.head),
            })
            .await
            .unwrap()
    }

    fn stop(self) {
        self.ctx.shutdown.cancel();
    }
}

/// The skill's walkthrough of the change: scope `pr`, merge base to head,
/// anchored to the head's lines.
fn draft(base: &str, head: &str) -> Value {
    json!({
        "title": "Volume discount",
        "summary": "Orders of 100 units or more are discounted.",
        "scope": { "kind": "pr", "base": base, "head": head },
        "steps": [{
            "id": "price",
            "title": "The price takes the discount off",
            "kind": "entry_point",
            "anchors": [{ "path": "src/price.rs", "start_line": 2, "end_line": 2, "text": "discount(units)" }],
            "what": "The price subtracts the discount.",
            "why": "One place computes the price.",
        }, {
            "id": "rule",
            "title": "The threshold",
            "kind": "logic",
            "anchors": [{ "path": "src/price.rs", "start_line": 5, "end_line": 11, "text": "units >= 100" }],
            "what": "100 units or more.",
            "why": "The rule from the issue.",
        }],
    })
}

#[test]
fn committed_walkthroughs_are_json_files_in_the_folder() {
    assert!(is_committed_walkthrough(COMMITTED));
    assert!(!is_committed_walkthrough(".coqo/walkthroughs/.json"));
    assert!(!is_committed_walkthrough(".coqo/walkthroughs/a/b.json"));
    assert!(!is_committed_walkthrough(".coqo/walkthroughs/notes.md"));
    assert!(!is_committed_walkthrough("src/walkthroughs/a.json"));
}

#[tokio::test]
async fn a_walkthrough_published_in_the_worktree_is_linked_found_and_goes_out_of_date() {
    let env = Env::new().await;
    let ui = env.ui().await;
    assert_eq!(env.find(&ui).await, PrWalkthrough::None);

    let checkout = env.checkout(&ui).await;
    let ws = ui
        .request::<wsm::Get>(wsm::WorkspaceParams {
            id: checkout.worktree.workspace.clone(),
        })
        .await
        .unwrap();
    let w = env
        .publish(&ui, &ws, Path::new(&checkout.worktree.path))
        .await;
    // Linked on publish: the change request and the head it was made for.
    let link = w.pr.clone().expect("linked to the change request");
    assert_eq!(link.id, id());
    assert_eq!(link.head_sha, env.head);
    assert_eq!(w.scope.kind, ScopeKind::Pr);
    // The coverage guard checked the change request's diff: every hunk.
    let coverage = w.coverage.clone().unwrap();
    assert!(coverage.total > 0, "{coverage:?}");
    assert!(coverage.is_complete(), "{coverage:?}");

    // Found as stored, for the head it was made for.
    let lists = |env: &Env| {
        env.host
            .calls()
            .iter()
            .filter(|c| **c == Call::Files)
            .count()
    };
    let listed = lists(&env);
    assert_eq!(
        env.find(&ui).await,
        PrWalkthrough::Stored {
            id: w.id.clone(),
            workspace: ws.id.clone(),
            head_sha: env.head.clone(),
            outdated: false,
        }
    );
    // A stored one needs no file list: nothing committed is looked for.
    assert_eq!(lists(&env), listed);

    // The author pushes again: the walkthrough is for an older version.
    env.host.script().details[0].summary.head_sha = "f".repeat(40);
    match env.find(&ui).await {
        PrWalkthrough::Stored {
            id: found,
            head_sha,
            outdated,
            ..
        } => {
            assert_eq!(found, w.id);
            assert_eq!(head_sha, env.head);
            assert!(outdated, "the head moved");
        }
        other => panic!("expected the stored walkthrough, got {other:?}"),
    }
    env.stop();
}

#[tokio::test]
async fn a_walkthrough_published_elsewhere_is_not_linked() {
    let env = Env::new().await;
    let ui = env.ui().await;
    let ws = env.open(&ui, &env.seed).await;
    let w = env.publish(&ui, &ws, &env.seed).await;
    assert_eq!(w.pr, None, "not a change request's worktree");
    assert_eq!(env.find(&ui).await, PrWalkthrough::None);
    env.stop();
}

#[tokio::test]
async fn a_committed_walkthrough_is_found_at_the_head_and_imported() {
    let env = Env::new().await;
    let ui = env.ui().await;
    // The author published one in their own clone and committed its file.
    let theirs = env.open(&ui, &env.seed).await;
    let mut doc = env.publish(&ui, &theirs, &env.seed).await;
    doc.step_states.clear();
    let text = serde_json::to_string_pretty(&doc).unwrap();
    {
        let mut s = env.host.script();
        s.files.get_mut(&7).unwrap().push(ChangedFile {
            path: COMMITTED.into(),
            previous_path: None,
            status: FileStatus::Added,
            additions: 40,
            deletions: 0,
            patch: Some("@@".into()),
        });
        s.contents
            .insert((COMMITTED.into(), env.head.clone()), text.into_bytes());
    }

    // Found through the host, read at the head, with no checkout.
    assert_eq!(
        env.find(&ui).await,
        PrWalkthrough::Committed {
            path: COMMITTED.into(),
            head_sha: env.head.clone(),
            title: "Volume discount".into(),
            steps: 2,
        }
    );
    assert!(
        env.host
            .file_reads()
            .contains(&(COMMITTED.to_owned(), env.head.clone()))
    );
    assert!(!env.app.join(".git/worktrees").exists(), "no checkout");

    // Importing needs the code.
    let params = ImportParams {
        id: id(),
        path: COMMITTED.into(),
    };
    let err = ui
        .request::<ImportWalkthrough>(params.clone())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, ProtocolError::Rpc(e) if e.code == codes::PR_NO_WORKTREE),
        "{err:?}"
    );

    let checkout = env.checkout(&ui).await;
    let imported = ui
        .request::<ImportWalkthrough>(params.clone())
        .await
        .unwrap();
    assert_eq!(imported.workspace, checkout.worktree.workspace);
    // The author's copy keeps its id; the import has its own.
    assert_ne!(imported.id, doc.id);
    let w = ui
        .request::<wtm::Get>(WalkthroughParams {
            id: imported.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(w.workspace, checkout.worktree.workspace);
    assert_eq!(w.scope.kind, ScopeKind::Pr);
    assert_eq!(
        w.scope.base_commit.as_deref(),
        Some(env.merge_base.as_str())
    );
    assert_eq!(w.scope.head_commit.as_deref(), Some(env.head.as_str()));
    assert_eq!(w.storage.mode, StorageMode::Committed);
    assert_eq!(w.storage.path.as_deref(), Some(COMMITTED));
    assert_eq!(w.pr.as_ref().map(|p| &p.head_sha), Some(&env.head));
    // Its anchors land on the worktree's lines.
    for (step, line) in [(0, 1), (1, 4)] {
        let a = &w.steps[step].anchors[0];
        let r = a.resolution.unwrap();
        assert_eq!(r.status, AnchorStatus::Exact, "step {step}");
        assert_eq!(r.range.unwrap().start.line, line, "step {step}");
    }
    // Its coverage is the change request's diff's.
    assert!(
        w.coverage.as_ref().unwrap().is_complete(),
        "{:?}",
        w.coverage
    );

    // Now it is the change request's stored walkthrough.
    assert_eq!(
        env.find(&ui).await,
        PrWalkthrough::Stored {
            id: imported.id.clone(),
            workspace: checkout.worktree.workspace.clone(),
            head_sha: env.head.clone(),
            outdated: false,
        }
    );
    // Importing again updates the same one.
    let again = ui.request::<ImportWalkthrough>(params).await.unwrap();
    assert_eq!(again.id, imported.id);
    env.stop();
}
