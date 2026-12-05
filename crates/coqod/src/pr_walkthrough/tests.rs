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
            .issue_ticket(ws.id.0.clone(), session, crate::auth::TICKET_TTL)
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
        let session = self.session(ui, ws, cwd).await;
        self.publish_in(ws, &session).await
    }

    /// A session of the scripted agent in `ws` (folder `cwd`).
    async fn session(&self, ui: &Client, ws: &WorkspaceInfo, cwd: &Path) -> String {
        ui.request::<agm::Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: cwd.to_str().unwrap().to_owned(),
            workspace: Some(ws.id.0.clone()),
            title: Some("Walkthrough of #7".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
        .id
        .0
    }

    /// The walkthrough of the change request, published by `session`;
    /// published again by the same session, it replaces its earlier one.
    async fn publish_in(&self, ws: &WorkspaceInfo, session: &str) -> Walkthrough {
        let agent = self.agent(ws, session).await;
        agent
            .request::<wtm::Create>(CreateParams {
                workspace: ws.id.clone(),
                session: session.to_owned(),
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

#[tokio::test]
async fn a_committed_walkthrough_that_breaks_the_limits_is_not_offered_or_imported() {
    let env = Env::new().await;
    let ui = env.ui().await;
    let theirs = env.open(&ui, &env.seed).await;
    let mut doc = env.publish(&ui, &theirs, &env.seed).await;
    doc.step_states.clear();
    // Two steps with the same id: `walkthroughs/create` would refuse it.
    let first = doc.steps[0].id.clone();
    doc.steps[1].id = first;
    doc.steps[1].depends_on.clear();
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
    assert_eq!(env.find(&ui).await, PrWalkthrough::None);

    env.checkout(&ui).await;
    let err = ui
        .request::<ImportWalkthrough>(ImportParams {
            id: id(),
            path: COMMITTED.into(),
        })
        .await
        .unwrap_err();
    match err {
        ProtocolError::Rpc(e) => {
            assert_eq!(e.code, codes::INVALID_WALKTHROUGH);
            assert!(e.message.contains("two steps have the id"), "{}", e.message);
        }
        other => panic!("{other:?}"),
    }
    env.stop();
}

// ---- attached to the PR (#234) --------------------------------------------------

mod attached {
    use coqo_githost::{Comment, CommentId, TimelineEvent, TimelineItem};
    use coqo_protocol::methods::walkthroughs::{AttachParams, PR_CONFIRMED_STATE_KEY};
    use coqo_protocol::methods::workspace::SetStateParams;

    use super::*;
    use crate::pr_attach;
    use crate::pr_view::testing::user;

    /// The writes the host received.
    fn writes(env: &Env) -> Vec<Call> {
        env.host
            .calls()
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    Call::PostComment(_) | Call::EditComment(..) | Call::Other(_)
                )
            })
            .collect()
    }

    fn posts(env: &Env) -> usize {
        writes(env)
            .iter()
            .filter(|c| matches!(c, Call::PostComment(_)))
            .count()
    }

    fn edits(env: &Env) -> usize {
        writes(env)
            .iter()
            .filter(|c| matches!(c, Call::EditComment(..)))
            .count()
    }

    async fn opt_in(ui: &Client, ws: &WorkspaceInfo, mode: &str) {
        ui.request::<wsm::SetState>(SetStateParams {
            id: ws.id.clone(),
            key: wtm::STORAGE_STATE_KEY.into(),
            value: json!(mode),
        })
        .await
        .unwrap();
    }

    /// The change request's worktree workspace, checked out.
    async fn worktree(env: &Env, ui: &Client) -> (WorkspaceInfo, PathBuf) {
        let checkout = env.checkout(ui).await;
        let ws = ui
            .request::<wsm::Get>(wsm::WorkspaceParams {
                id: checkout.worktree.workspace.clone(),
            })
            .await
            .unwrap();
        (ws, PathBuf::from(checkout.worktree.path))
    }

    /// A comment on the change request, as its author left it.
    fn comment(env: &Env, body: &str) -> String {
        comment_by(env, "jonas-b", body)
    }

    /// A comment on the change request by `login`, after the others.
    fn comment_by(env: &Env, login: &str, body: &str) -> String {
        let mut s = env.host.script();
        let items = s.conversation.entry(7).or_default();
        let n = items.len() + 1;
        let url = format!("https://github.com/acme/app/pull/7#issuecomment-{n}");
        let c = Comment {
            id: CommentId(format!("theirs-{n}")),
            author: Some(user(login)),
            body: body.into(),
            created_at: 1_795_900_000_000 + n as i64,
            edited_at: None,
            url: url.clone(),
        };
        items.push(TimelineItem {
            id: c.id.0.clone(),
            actor: c.author.clone(),
            at: c.created_at,
            event: TimelineEvent::Comment(c),
        });
        url
    }

    /// The body of the one comment the host holds.
    fn posted_body(env: &Env) -> String {
        let s = env.host.script();
        let bodies: Vec<String> = s.conversation[&7]
            .iter()
            .filter_map(|i| match &i.event {
                TimelineEvent::Comment(c) => Some(c.body.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        bodies.into_iter().next().unwrap()
    }

    fn links(env: &Env) -> pr_attach::Links {
        pr_attach::Links {
            kind: ProviderKind::Github,
            web_url: "https://github.com".into(),
            repo: "acme/app".into(),
            head_sha: env.head.clone(),
        }
    }

    #[tokio::test]
    async fn with_the_opt_in_the_first_post_asks_then_one_comment_is_posted_and_updated() {
        let env = Env::new().await;
        let ui = env.ui().await;
        let (ws, dir) = worktree(&env, &ui).await;
        opt_in(&ui, &ws, "pr").await;

        // Opted in, but it is the repository's first post: nothing goes out
        // until the user confirms in the page.
        let session = env.session(&ui, &ws, &dir).await;
        let w = env.publish_in(&ws, &session).await;
        assert_eq!(w.storage.mode, StorageMode::Local);
        assert_eq!(w.storage.pending_pr, Some(id()));
        assert_eq!(w.storage.path, None);
        assert!(writes(&env).is_empty(), "{:?}", writes(&env));

        // An agent cannot confirm for the user.
        let agent = env.agent(&ws, &session).await;
        let denied = agent
            .request::<wtm::Attach>(AttachParams { id: w.id.clone() })
            .await
            .unwrap_err();
        assert!(matches!(denied, ProtocolError::Rpc(_)), "{denied:?}");
        assert!(writes(&env).is_empty());

        // The user confirms: one comment, whose URL is where it went.
        let attached = ui
            .request::<wtm::Attach>(AttachParams { id: w.id.clone() })
            .await
            .unwrap();
        assert_eq!(attached.storage.mode, StorageMode::Pr);
        assert_eq!(attached.storage.pending_pr, None);
        assert_eq!(attached.storage.error, None);
        let url = attached.storage.path.clone().expect("the comment's URL");
        assert!(url.starts_with("https://github.com/acme/app/pull/7#issuecomment-"));
        assert_eq!((posts(&env), edits(&env)), (1, 0));
        let state = ui
            .request::<wsm::GetState>(wsm::WorkspaceParams { id: ws.id.clone() })
            .await
            .unwrap();
        assert_eq!(state.entries[PR_CONFIRMED_STATE_KEY], json!(true));

        // The comment: the marker, the rendering, and the walkthrough.
        let body = posted_body(&env);
        assert!(body.starts_with(&pr_attach::marker(&w.id.0)), "{body}");
        assert!(body.contains("<details>") && body.contains("The price takes the discount off"));
        assert!(body.contains(&format!(
            "https://github.com/acme/app/blob/{}/src/price.rs#L2",
            env.head
        )));
        let parsed = pr_attach::parse(&body).unwrap().unwrap();
        assert_eq!(parsed, pr_attach::embedded(&w));

        // Published again (the agent fixed it): the same comment is edited,
        // with no second post and no new question.
        let again = env.publish_in(&ws, &session).await;
        assert_eq!(again.id, w.id);
        assert_eq!(again.revision, 1);
        assert_eq!(again.storage.mode, StorageMode::Pr);
        assert_eq!(again.storage.path.as_deref(), Some(url.as_str()));
        assert_eq!(again.storage.pending_pr, None);
        assert_eq!((posts(&env), edits(&env)), (1, 1));
        assert_eq!(
            pr_attach::parse(&posted_body(&env))
                .unwrap()
                .unwrap()
                .revision,
            1
        );
        env.stop();
    }

    #[tokio::test]
    async fn without_the_opt_in_nothing_is_posted() {
        let env = Env::new().await;
        let ui = env.ui().await;
        let (ws, dir) = worktree(&env, &ui).await;

        // Off by default, and the committed mode posts nothing either.
        let w = env.publish(&ui, &ws, &dir).await;
        assert_eq!(w.storage.mode, StorageMode::Local);
        assert_eq!(w.storage.pending_pr, None);
        opt_in(&ui, &ws, "committed").await;
        let w = env.publish(&ui, &ws, &dir).await;
        assert_eq!(w.storage.mode, StorageMode::Committed);
        assert_eq!(w.storage.pending_pr, None);
        assert!(writes(&env).is_empty(), "{:?}", writes(&env));

        // Asking to attach does not post without the opt-in.
        let err = ui
            .request::<wtm::Attach>(AttachParams { id: w.id.clone() })
            .await
            .unwrap_err();
        assert!(matches!(err, ProtocolError::Rpc(_)), "{err:?}");
        assert!(writes(&env).is_empty(), "{:?}", writes(&env));
        env.stop();
    }

    #[tokio::test]
    async fn a_walkthrough_that_is_not_of_a_change_request_is_not_posted() {
        let env = Env::new().await;
        let ui = env.ui().await;
        let ws = env.open(&ui, &env.seed).await;
        opt_in(&ui, &ws, "pr").await;
        let w = env.publish(&ui, &ws, &env.seed).await;
        assert_eq!(w.storage.mode, StorageMode::Local);
        assert_eq!(w.storage.pending_pr, None);
        assert!(writes(&env).is_empty());
        env.stop();
    }

    #[tokio::test]
    async fn an_attached_walkthrough_is_found_and_imported_with_exact_anchors() {
        let env = Env::new().await;
        let ui = env.ui().await;
        // The author's walkthrough, as their Coqo posted it.
        let theirs = env.open(&ui, &env.seed).await;
        let doc = env.publish(&ui, &theirs, &env.seed).await;
        let url = comment(&env, &pr_attach::render(&doc, &links(&env)).unwrap());
        // Someone else's remark is not a walkthrough.
        comment(&env, "Looks good to me");

        assert_eq!(
            env.find(&ui).await,
            PrWalkthrough::Attached {
                comment_url: url.clone(),
                head_sha: env.head.clone(),
                title: "Volume discount".into(),
                steps: 2,
                outdated: false,
            }
        );
        assert!(writes(&env).is_empty(), "reading posts nothing");

        // Importing needs the code.
        let params = ImportParams {
            id: id(),
            path: url.clone(),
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
        let w = ui
            .request::<wtm::Get>(WalkthroughParams {
                id: imported.id.clone(),
            })
            .await
            .unwrap();
        assert_eq!(w.scope.kind, ScopeKind::Pr);
        assert_eq!(w.storage.mode, StorageMode::Pr);
        assert_eq!(w.storage.path.as_deref(), Some(url.as_str()));
        assert_eq!(w.pr.as_ref().map(|p| &p.head_sha), Some(&env.head));
        for (step, line) in [(0, 1), (1, 4)] {
            let r = w.steps[step].anchors[0].resolution.unwrap();
            assert_eq!(r.status, AnchorStatus::Exact, "step {step}");
            assert_eq!(r.range.unwrap().start.line, line, "step {step}");
        }
        assert!(w.coverage.as_ref().unwrap().is_complete());
        // Importing it posts nothing, and again updates the same one.
        let again = ui.request::<ImportWalkthrough>(params).await.unwrap();
        assert_eq!(again.id, imported.id);
        assert!(writes(&env).is_empty());

        // Now it is the change request's stored walkthrough; the head moved
        // since, so it is outdated.
        env.host.script().details[0].summary.head_sha = "f".repeat(40);
        assert!(matches!(
            env.find(&ui).await,
            PrWalkthrough::Stored { outdated: true, .. }
        ));
        env.stop();
    }

    #[tokio::test]
    async fn an_attached_walkthrough_for_an_older_head_is_outdated() {
        let env = Env::new().await;
        let ui = env.ui().await;
        let theirs = env.open(&ui, &env.seed).await;
        let doc = env.publish(&ui, &theirs, &env.seed).await;
        comment(&env, &pr_attach::render(&doc, &links(&env)).unwrap());
        env.host.script().details[0].summary.head_sha = "f".repeat(40);
        match env.find(&ui).await {
            PrWalkthrough::Attached {
                outdated, head_sha, ..
            } => {
                assert!(outdated);
                assert_eq!(head_sha, env.head);
            }
            other => panic!("{other:?}"),
        }
        env.stop();
    }

    #[tokio::test]
    async fn a_tampered_comment_is_not_offered_and_importing_it_says_why() {
        let env = Env::new().await;
        let ui = env.ui().await;
        let theirs = env.open(&ui, &env.seed).await;
        let doc = env.publish(&ui, &theirs, &env.seed).await;
        let good = pr_attach::render(&doc, &links(&env)).unwrap();
        // The marker is edited to name another walkthrough.
        let forged = good.replacen(&doc.id.0, "someone-elses", 1);
        let url = comment(&env, &forged);
        assert_eq!(env.find(&ui).await, PrWalkthrough::None);

        env.checkout(&ui).await;
        let err = ui
            .request::<ImportWalkthrough>(ImportParams {
                id: id(),
                path: url.clone(),
            })
            .await
            .unwrap_err();
        match err {
            ProtocolError::Rpc(e) => {
                assert_eq!(e.code, codes::INVALID_WALKTHROUGH);
                assert!(e.message.contains("was changed"), "{}", e.message);
                assert!(e.message.contains(&url), "{}", e.message);
            }
            other => panic!("{other:?}"),
        }
        // A comment that is not there at all.
        let err = ui
            .request::<ImportWalkthrough>(ImportParams {
                id: id(),
                path: "https://github.com/acme/app/pull/7#issuecomment-99".into(),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ProtocolError::Rpc(e) if e.code == codes::NOT_FOUND),
            "{err:?}"
        );
        env.stop();
    }

    #[tokio::test]
    async fn a_walkthrough_comment_by_someone_else_is_not_offered_or_imported() {
        let env = Env::new().await;
        let ui = env.ui().await;
        let theirs = env.open(&ui, &env.seed).await;
        let doc = env.publish(&ui, &theirs, &env.seed).await;
        let authors = comment(&env, &pr_attach::render(&doc, &links(&env)).unwrap());
        // Anyone can comment: a valid walkthrough by another account, which
        // claims to be the newest, does not stand in for the author's.
        let mut other = doc.clone();
        other.id.0 = "drive-by-0a1b2c3d".into();
        other.title = "Not the author's".into();
        other.created_at = doc.created_at + 1_000_000_000;
        let drive_by = comment_by(
            &env,
            "someone-else",
            &pr_attach::render(&other, &links(&env)).unwrap(),
        );
        match env.find(&ui).await {
            PrWalkthrough::Attached { comment_url, .. } => assert_eq!(comment_url, authors),
            other => panic!("{other:?}"),
        }

        env.checkout(&ui).await;
        let err = ui
            .request::<ImportWalkthrough>(ImportParams {
                id: id(),
                path: drive_by,
            })
            .await
            .unwrap_err();
        match err {
            ProtocolError::Rpc(e) => {
                assert_eq!(e.code, codes::INVALID_WALKTHROUGH);
                assert!(e.message.contains("someone-else"), "{}", e.message);
            }
            other => panic!("{other:?}"),
        }
        env.stop();
    }

    #[tokio::test]
    async fn the_newest_comment_by_the_hosts_clock_wins_and_the_user_counts() {
        let env = Env::new().await;
        let ui = env.ui().await;
        let theirs = env.open(&ui, &env.seed).await;
        let mut first = env.publish(&ui, &theirs, &env.seed).await;
        // Its own data says it is newer; the host says it came first.
        first.created_at += 1_000_000_000;
        comment(&env, &pr_attach::render(&first, &links(&env)).unwrap());
        let mut second = first.clone();
        second.id.0 = "second-look-0a1b2c3d".into();
        second.title = "Second look".into();
        second.created_at = 0;
        // The signed-in user (the mock's `me`) posted the later one.
        let url = comment_by(
            &env,
            "me",
            &pr_attach::render(&second, &links(&env)).unwrap(),
        );
        match env.find(&ui).await {
            PrWalkthrough::Attached {
                comment_url, title, ..
            } => {
                assert_eq!(comment_url, url);
                assert_eq!(title, "Second look");
            }
            other => panic!("{other:?}"),
        }
        env.stop();
    }
}
