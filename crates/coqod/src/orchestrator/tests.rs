// SPDX-License-Identifier: Apache-2.0

//! The orchestrator's read-only tools through the real router, called the
//! way a session's bridge calls them (`mcp/tools`, `mcp/call` with the
//! session's own token): a Home chat reaches every project, a project's
//! chat its own project, a folder's chat its folder, and a child none of
//! the tools; a session out of reach is answered as if it didn't exist.
//! And the tools that start and steer agents (#991): one card per start in
//! the caller's chat, the limit, and follow-ups to the caller's children.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use coqo_agents::model::{
    self as agm, CreateSessionParams, CriterionEvidence, CriterionInput, CriterionStatus,
    SessionId, SetCriteriaParams, SetStatusParams, StopReason,
};
use coqo_agents::testing::{ScriptedProvider, Step};
use coqo_protocol::methods::mcp::{self as mcpm, CallParams, CallResult, ToolsParams};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo};
use coqo_protocol::{Client, ClientConfig, Server, ServerConfig, SessionToken};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Notify;

use crate::daemon::DaemonContext;
use crate::routes;

const TOOLS: [&str; 8] = [
    "agent_status",
    "await_agent",
    "create_worktree",
    "list_agents",
    "list_projects",
    "remove_worktree",
    "send_to_agent",
    "start_agent",
];

struct Harness {
    dir: TempDir,
    ctx: DaemonContext,
    server: Server,
    ui: Client,
    /// The fake agent every session runs.
    agent: ScriptedProvider,
}

impl Harness {
    async fn start() -> Self {
        Self::start_with(ScriptedProvider::new()).await
    }

    async fn start_with(provider: ScriptedProvider) -> Self {
        Self::start_in(tempfile::tempdir().unwrap(), provider).await
    }

    async fn start_in(dir: TempDir, agent: ScriptedProvider) -> Self {
        let ctx = routes::tests::context_with(dir.path(), agent.clone());
        let mut config = ServerConfig::new("coqod", "test");
        config.authenticator = Some(Arc::new(ctx.auth.clone()));
        let server = Server::new(routes::router(&ctx).unwrap(), config);
        let ui = connect(&server, ctx.auth.daemon_token()).await;
        Self {
            dir,
            ctx,
            server,
            ui,
            agent,
        }
    }

    /// A new daemon over the same data, after this one stopped.
    async fn restart(mut self) -> Self {
        self.ctx.shutdown.cancel();
        let dir = std::mem::replace(&mut self.dir, tempfile::tempdir().unwrap());
        let agent = self.agent.clone();
        drop(self);
        Self::start_in(dir, agent).await
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }

    async fn open(&self, path: &Path) -> WorkspaceInfo {
        self.ui
            .request::<wsm::Open>(wsm::OpenParams {
                path: Some(path.to_str().unwrap().to_owned()),
                ..wsm::OpenParams::default()
            })
            .await
            .unwrap()
    }

    async fn home(&self) -> WorkspaceInfo {
        self.ui
            .request::<wsm::List>(())
            .await
            .unwrap()
            .workspaces
            .into_iter()
            .find(|w| w.home)
            .expect("the Home workspace")
    }

    /// A session in `ws`, started by `parent` if given.
    async fn session(&self, ws: &WorkspaceInfo, title: &str, parent: Option<&Agent>) -> Agent {
        let id = self
            .ui
            .request::<agm::Create>(CreateSessionParams {
                provider: "fake".into(),
                cwd: ws.roots[0].path.clone(),
                workspace: Some(ws.id.0.clone()),
                title: Some(title.into()),
                mode: None,
                from: None,
                parent: parent.map(|p| p.session.clone()),
            })
            .await
            .unwrap()
            .id;
        let token = self
            .ctx
            .auth
            .issue_ticket(ws.id.0.clone(), id.0.clone(), crate::auth::TICKET_TTL)
            .unwrap();
        Agent {
            client: connect(&self.server, token).await,
            workspace: ws.clone(),
            session: id,
        }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.ctx.shutdown.cancel();
    }
}

async fn connect(server: &Server, token: SessionToken) -> Client {
    let (client_io, server_io) = tokio::io::duplex(1 << 20);
    let server = server.clone();
    tokio::spawn(async move { server.serve(server_io).await });
    let mut config = ClientConfig::new("test", "test");
    config.token = Some(token);
    Client::connect(client_io, config).await.unwrap().0
}

/// An agent session, connected with its own session token.
struct Agent {
    client: Client,
    workspace: WorkspaceInfo,
    session: SessionId,
}

impl Agent {
    async fn tools(&self) -> Vec<String> {
        self.client
            .request::<mcpm::Tools>(ToolsParams {
                workspace: self.workspace.id.clone(),
            })
            .await
            .unwrap()
            .tools
            .into_iter()
            .map(|t| t.name)
            .collect()
    }

    async fn call(&self, name: &str, arguments: Value) -> Result<CallResult, String> {
        let Value::Object(arguments) = arguments else {
            panic!("arguments are an object")
        };
        self.client
            .request::<mcpm::Call>(CallParams {
                workspace: self.workspace.id.clone(),
                session: self.session.0.clone(),
                name: name.into(),
                arguments,
            })
            .await
            .map_err(|e| e.to_string())
    }

    async fn ok(&self, name: &str, arguments: Value) -> (String, Value) {
        let r = self.call(name, arguments).await.unwrap();
        assert!(!r.is_error, "{name}: {}", r.text);
        (r.text, r.structured.unwrap_or_default())
    }

    /// A call that succeeded but removed nothing: its reason.
    async fn kept(&self, name: &str, arguments: Value) -> String {
        let (text, v) = self.ok(name, arguments).await;
        assert_eq!(v["removed"], false, "{text}");
        v["reason"].as_str().unwrap().to_owned()
    }

    async fn refused(&self, name: &str, arguments: Value) -> String {
        let r = self.call(name, arguments).await.unwrap();
        assert!(r.is_error, "{name} answered: {}", r.text);
        r.text
    }
}

fn git(dir: &Path, args: &[&str]) {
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
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A repository at `dir` with one commit on `main`.
fn repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("README.md"), "# Demo\n").unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "first"]);
}

/// Two repositories: `alpha` with worktrees `alpha-feature` (open, with a
/// child of the Home chat) and `alpha-spare` (not open in Coqo), and
/// `beta`. A session in each, and one in Home.
struct Team {
    h: Harness,
    home: Agent,
    alpha: Agent,
    child: Agent,
    beta: Agent,
}

async fn team() -> Team {
    let h = Harness::start().await;
    let (alpha, beta) = (h.path("alpha"), h.path("beta"));
    repo(&alpha);
    repo(&beta);
    git(
        &alpha,
        &["worktree", "add", "-q", "-b", "feature", "../alpha-feature"],
    );
    git(
        &alpha,
        &["worktree", "add", "-q", "-b", "spare", "../alpha-spare"],
    );
    std::fs::write(h.path("alpha-feature").join("new.txt"), "new\n").unwrap();
    let alpha_ws = h.open(&alpha).await;
    let feature_ws = h.open(&h.path("alpha-feature")).await;
    let beta_ws = h.open(&beta).await;
    assert_eq!(alpha_ws.project, feature_ws.project);
    let home = h.session(&h.home().await, "Release prep", None).await;
    let alpha = h.session(&alpha_ws, "Alpha docs", None).await;
    let child = h
        .session(&feature_ws, "Split the parser", Some(&home))
        .await;
    let beta = h.session(&beta_ws, "Beta fix", None).await;
    Team {
        h,
        home,
        alpha,
        child,
        beta,
    }
}

fn names(v: &Value, list: &str, key: &str) -> Vec<String> {
    let mut names: Vec<String> = v[list]
        .as_array()
        .unwrap_or_else(|| panic!("no {list} in {v}"))
        .iter()
        .map(|p| p[key].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_home_chat_reaches_every_project_and_a_project_chat_only_its_own() {
    let t = team().await;

    let (text, v) = t.home.ok("list_projects", json!({})).await;
    assert_eq!(names(&v, "projects", "name"), ["alpha", "beta"], "{text}");
    let alpha = &v["projects"][0];
    assert_eq!(alpha["kind"], "repository");
    let worktrees = alpha["worktrees"].as_array().unwrap();
    let branches: Vec<&str> = worktrees
        .iter()
        .map(|w| w["branch"].as_str().unwrap())
        .collect();
    assert_eq!(branches, ["main", "feature", "spare"], "{text}");
    assert_eq!(worktrees[0]["main"], true);
    assert_eq!(worktrees[0]["changes"], 0);
    assert_eq!(worktrees[0]["sessions"][0]["title"], "Alpha docs");
    // The feature worktree: one new file, the child working in it.
    assert_eq!(worktrees[1]["changes"], 1, "{text}");
    assert_eq!(
        worktrees[1]["sessions"][0]["session"],
        t.child.session.0.as_str()
    );
    assert_eq!(worktrees[1]["sessions"][0]["state"], "idle");
    // A worktree with no workspace is listed too.
    assert!(worktrees[2].get("workspace").is_none(), "{text}");
    assert!(worktrees[1]["workspace"].is_string());
    assert!(text.contains("not open in Coqo"), "{text}");
    assert!(text.contains("Split the parser"), "{text}");

    // A project's chat: its own project, every worktree of it.
    let (text, v) = t.alpha.ok("list_projects", json!({})).await;
    assert_eq!(names(&v, "projects", "name"), ["alpha"], "{text}");
    assert_eq!(v["projects"][0]["worktrees"].as_array().unwrap().len(), 3);

    // Agents: everyone in reach but the caller; `mine`, its children.
    let (text, v) = t.home.ok("list_agents", json!({})).await;
    assert_eq!(
        names(&v, "agents", "title"),
        ["Alpha docs", "Beta fix", "Split the parser"],
        "{text}"
    );
    let (_, v) = t.home.ok("list_agents", json!({ "mine": true })).await;
    let agents = v["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1, "{v}");
    assert_eq!(agents[0]["session"], t.child.session.0.as_str());
    assert_eq!(agents[0]["parent"], t.home.session.0.as_str());
    assert_eq!(agents[0]["project"], "alpha");
    assert_eq!(agents[0]["branch"], "feature");
    let (text, v) = t.alpha.ok("list_agents", json!({})).await;
    assert_eq!(names(&v, "agents", "title"), ["Split the parser"], "{text}");
    let (text, _) = t.beta.ok("list_agents", json!({ "mine": true })).await;
    assert!(text.contains("no agents"), "{text}");
}

#[tokio::test]
async fn a_child_is_offered_none_of_the_tools() {
    let t = team().await;
    for agent in [&t.home, &t.alpha, &t.beta] {
        let tools = agent.tools().await;
        for tool in TOOLS {
            assert!(tools.iter().any(|t| t == tool), "{tool}: {tools:?}");
        }
    }
    let tools = t.child.tools().await;
    assert!(
        !tools.iter().any(|t| TOOLS.contains(&t.as_str())),
        "{tools:?}"
    );
    // The other daemon tools stay.
    assert!(tools.iter().any(|t| t == "lsp_definition"), "{tools:?}");
    for tool in TOOLS {
        let err = t
            .child
            .call(tool, json!({ "session": t.alpha.session.0 }))
            .await
            .unwrap_err();
        assert!(err.contains("no MCP tool named"), "{tool}: {err}");
    }
}

#[tokio::test]
async fn agent_status_shows_one_agent_and_refuses_sessions_out_of_reach() {
    let t = team().await;
    let child = t.child.session.clone();
    t.h.ui
        .request::<agm::SetStatus>(SetStatusParams {
            session: child.clone(),
            status: "Moving the lexer".into(),
            state: None,
            progress: None,
        })
        .await
        .unwrap();
    t.h.ui
        .request::<agm::SetCriteria>(SetCriteriaParams {
            session: child.clone(),
            criteria: vec![
                CriterionInput {
                    id: Some("AC1".into()),
                    text: Some("The lexer has its own module".into()),
                    status: Some(CriterionStatus::Met),
                    evidence: Some(vec![CriterionEvidence {
                        text: "src/lexer.rs exists".into(),
                        path: None,
                        line: None,
                    }]),
                },
                CriterionInput {
                    id: Some("AC2".into()),
                    text: Some("Tests pass".into()),
                    status: None,
                    evidence: None,
                },
            ],
            replace: true,
        })
        .await
        .unwrap();

    for caller in [&t.home, &t.alpha] {
        let (text, v) = caller
            .ok("agent_status", json!({ "session": child.0 }))
            .await;
        assert_eq!(v["title"], "Split the parser", "{text}");
        assert_eq!(v["branch"], "feature");
        assert_eq!(v["parent"], t.home.session.0.as_str());
        assert_eq!(v["status"]["text"], "Moving the lexer");
        assert_eq!(
            v["criteria"][0]["evidence"][0]["text"],
            "src/lexer.rs exists"
        );
        assert_eq!(v["changedFiles"], 1);
        assert!(text.contains("Criteria: 1 of 2 met"), "{text}");
        assert!(text.contains("Moving the lexer"), "{text}");
    }

    // Beta is out of alpha's reach: refused exactly like a session that
    // doesn't exist, and Home is in nobody's reach.
    let out_of_reach = t
        .alpha
        .refused("agent_status", json!({ "session": t.beta.session.0 }))
        .await;
    let missing = t
        .alpha
        .refused("agent_status", json!({ "session": "nope" }))
        .await;
    assert_eq!(
        out_of_reach.replace(&t.beta.session.0, "X"),
        missing.replace("nope", "X")
    );
    t.alpha
        .refused("agent_status", json!({ "session": t.home.session.0 }))
        .await;
    t.home
        .ok("agent_status", json!({ "session": t.beta.session.0 }))
        .await;
}

#[tokio::test]
async fn a_folder_chat_reaches_its_folder_only() {
    let h = Harness::start().await;
    let notes = h.path("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let alpha = h.path("alpha");
    repo(&alpha);
    let notes_ws = h.open(&notes).await;
    assert!(notes_ws.project.is_none());
    let alpha_ws = h.open(&alpha).await;
    let folder = h.session(&notes_ws, "Notes", None).await;
    let home = h.session(&h.home().await, "Home", None).await;
    let other = h.session(&alpha_ws, "Alpha", None).await;

    let (text, v) = folder.ok("list_projects", json!({})).await;
    assert_eq!(names(&v, "projects", "name"), ["notes"], "{text}");
    assert_eq!(v["projects"][0]["kind"], "folder");
    assert_eq!(v["projects"][0]["id"], notes_ws.id.0.as_str());
    let worktrees = v["projects"][0]["worktrees"].as_array().unwrap();
    assert_eq!(worktrees.len(), 1, "{text}");
    assert_eq!(worktrees[0]["sessions"][0]["title"], "Notes");
    folder
        .refused("agent_status", json!({ "session": other.session.0 }))
        .await;

    let (_, v) = home.ok("list_projects", json!({})).await;
    assert_eq!(names(&v, "projects", "name"), ["alpha", "notes"]);
    let (_, v) = other.ok("list_projects", json!({})).await;
    assert_eq!(names(&v, "projects", "name"), ["alpha"]);
}

// ---- create_worktree and remove_worktree (#990) ------------------------------

/// When each workspace was last opened, by id.
async fn opened(h: &Harness) -> std::collections::BTreeMap<String, i64> {
    h.ui.request::<wsm::List>(())
        .await
        .unwrap()
        .workspaces
        .into_iter()
        .map(|w| (w.id.0, w.last_opened_at))
        .collect()
}

#[tokio::test]
async fn a_home_chat_creates_worktrees_in_the_background() {
    let t = team().await;
    let before = opened(&t.h).await;

    // A Home chat must say which project.
    let err = t
        .home
        .refused("create_worktree", json!({ "branch": "x" }))
        .await;
    assert!(err.contains("name the project"), "{err}");
    let err = t
        .home
        .refused(
            "create_worktree",
            json!({ "project": "nope", "branch": "x" }),
        )
        .await;
    assert!(err.contains("no project `nope`"), "{err}");

    // By name in one project, by id in another.
    let (text, a) = t
        .home
        .ok(
            "create_worktree",
            json!({ "project": "alpha", "branch": "from-home" }),
        )
        .await;
    let (_, v) = t.home.ok("list_projects", json!({})).await;
    let beta_id = v["projects"][1]["id"].as_str().unwrap().to_owned();
    let (_, b) = t
        .home
        .ok(
            "create_worktree",
            json!({ "project": beta_id, "branch": "beta-work", "base": "main" }),
        )
        .await;
    for (v, branch) in [(&a, "from-home"), (&b, "beta-work")] {
        let path = v["path"].as_str().unwrap();
        assert!(Path::new(path).join("README.md").is_file(), "{text}");
        assert_eq!(v["branch"], branch);
    }

    // The workspaces exist and count as never opened: every project's most
    // recently opened workspace is as before.
    let after = opened(&t.h).await;
    for (id, at) in &before {
        assert_eq!(after.get(id), Some(at), "{id} was bumped");
    }
    for v in [&a, &b] {
        let id = v["workspace"].as_str().unwrap();
        assert_eq!(after.get(id), Some(&0), "{id}");
    }
    let (_, v) = t.home.ok("list_projects", json!({})).await;
    let alpha = v["projects"][0]["worktrees"].as_array().unwrap();
    assert!(
        alpha.iter().any(|w| w["branch"] == "from-home"),
        "{alpha:?}"
    );
}

#[tokio::test]
async fn a_project_chat_creates_worktrees_in_its_own_project_only() {
    let t = team().await;
    let (_, v) = t
        .alpha
        .ok("create_worktree", json!({ "branch": "mine" }))
        .await;
    assert!(v["path"].as_str().unwrap().contains("mine"), "{v}");
    assert_eq!(v["project"], "alpha");
    t.alpha
        .ok(
            "create_worktree",
            json!({ "project": "alpha", "branch": "mine-too" }),
        )
        .await;
    let err = t
        .alpha
        .refused(
            "create_worktree",
            json!({ "project": "beta", "branch": "nope" }),
        )
        .await;
    assert!(err.contains("no project `beta`"), "{err}");
    let err = t
        .alpha
        .refused(
            "remove_worktree",
            json!({ "project": "beta", "branch": "main" }),
        )
        .await;
    assert!(err.contains("no project `beta`"), "{err}");
}

#[tokio::test]
async fn remove_worktree_never_risks_work() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let h = Harness::start_with(
        ScriptedProvider::new().turn([coqo_agents::testing::Step::Wait(gate.clone())]),
    )
    .await;
    let alpha = h.path("alpha");
    repo(&alpha);
    for (branch, dir) in [
        ("busy", "../alpha-busy"),
        ("dirty", "../alpha-dirty"),
        ("ahead", "../alpha-ahead"),
        ("locked", "../alpha-locked"),
        ("clean", "../alpha-clean"),
    ] {
        git(&alpha, &["worktree", "add", "-q", "-b", branch, dir]);
    }
    git(&alpha, &["worktree", "lock", "../alpha-locked"]);
    std::fs::write(h.path("alpha-dirty").join("wip.txt"), "wip\n").unwrap();
    std::fs::write(h.path("alpha-ahead").join("more.txt"), "more\n").unwrap();
    git(&h.path("alpha-ahead"), &["add", "."]);
    git(&h.path("alpha-ahead"), &["commit", "-q", "-m", "ahead"]);
    let alpha_ws = h.open(&alpha).await;
    let busy_ws = h.open(&h.path("alpha-busy")).await;
    let home = h.session(&h.home().await, "Home", None).await;
    let chat = h.session(&alpha_ws, "Alpha chat", None).await;
    let worker = h.session(&busy_ws, "Busy", Some(&home)).await;
    h.ui.request::<agm::Prompt>(agm::PromptParams {
        session: worker.session.clone(),
        content: vec![agm::ContentBlock::text("go")],
    })
    .await
    .unwrap();

    // A session works in it.
    let r = home
        .kept(
            "remove_worktree",
            json!({ "project": "alpha", "branch": "busy" }),
        )
        .await;
    assert!(r.contains("agent session"), "{r}");
    assert!(h.path("alpha-busy").is_dir());

    // Uncommitted changes, unpushed commits: the reason, nothing removed.
    let r = home
        .kept(
            "remove_worktree",
            json!({ "project": "alpha", "branch": "dirty" }),
        )
        .await;
    assert!(r.contains("uncommitted"), "{r}");
    assert!(h.path("alpha-dirty").join("wip.txt").is_file());
    let r = chat
        .kept("remove_worktree", json!({ "branch": "ahead" }))
        .await;
    assert!(r.contains("unpushed"), "{r}");
    assert!(h.path("alpha-ahead").is_dir());

    // The main worktree, and a locked one.
    let r = home
        .kept(
            "remove_worktree",
            json!({ "project": "alpha", "branch": "main" }),
        )
        .await;
    assert!(r.contains("main worktree"), "{r}");
    let locked = h.path("alpha-locked");
    let err = home
        .refused(
            "remove_worktree",
            json!({ "project": "alpha", "path": locked.to_str().unwrap() }),
        )
        .await;
    assert!(err.contains("locked"), "{err}");
    assert!(locked.is_dir());

    // A clean one goes, by branch; the branch stays.
    let (text, v) = home
        .ok(
            "remove_worktree",
            json!({ "project": "alpha", "branch": "clean" }),
        )
        .await;
    assert_eq!(v["removed"], true, "{text}");
    assert!(!h.path("alpha-clean").exists());
    let branches = std::process::Command::new("git")
        .arg("-C")
        .arg(&alpha)
        .args(["branch", "--list", "clean"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&branches.stdout).contains("clean"));
    gate.notify_waiters();
}

// ---- start_agent and send_to_agent (#991) ----------------------------------

const TIMEOUT: Duration = Duration::from_secs(10);

/// A session's head, the seq of its last update.
async fn head(h: &Harness, session: &SessionId) -> u64 {
    h.ui.request::<agm::Get>(agm::SessionParams {
        session: session.clone(),
    })
    .await
    .unwrap()
    .head
}

async fn session_info(h: &Harness, session: &SessionId) -> agm::SessionInfo {
    h.ui.request::<agm::Get>(agm::SessionParams {
        session: session.clone(),
    })
    .await
    .unwrap()
    .info
}

/// `session`'s transcript after `since`, followed live.
async fn updates(
    h: &Harness,
    session: &SessionId,
    since: u64,
) -> coqo_protocol::Subscription<agm::Updates> {
    h.ui.subscribe::<agm::Updates>(
        agm::SessionParams {
            session: session.clone(),
        },
        Some(since),
    )
    .await
    .unwrap()
}

/// Waits for the next card in `session`'s chat after `since`, and answers
/// it with `option`. Returns the card.
async fn answer(
    h: &Harness,
    session: &SessionId,
    since: u64,
    option: &str,
) -> agm::PermissionRequest {
    let mut updates = updates(h, session, since).await;
    let request = tokio::time::timeout(TIMEOUT, async {
        loop {
            let update = updates.next().await.unwrap().unwrap();
            if let agm::SessionUpdate::PermissionRequested(r) = update.event {
                return r;
            }
        }
    })
    .await
    .expect("no card");
    h.ui.request::<agm::RespondPermission>(agm::RespondPermissionParams {
        session: session.clone(),
        request_id: request.id,
        outcome: agm::PermissionOutcome::Selected {
            option_id: option.into(),
        },
        remember: false,
    })
    .await
    .unwrap();
    request
}

/// The text of the first prompt in `session`'s transcript after `since`.
async fn prompt_after(h: &Harness, session: &SessionId, since: u64) -> String {
    let mut updates = updates(h, session, since).await;
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let update = updates.next().await.unwrap().unwrap();
            if let agm::SessionUpdate::UserMessage { content, .. } = update.event {
                return content
                    .iter()
                    .filter_map(|c| match c {
                        agm::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
            }
        }
    })
    .await
    .expect("no prompt")
}

fn started(v: &Value) -> SessionId {
    SessionId(v["session"].as_str().expect("a session").to_owned())
}

/// A turn that runs until `release`.
fn working(release: &Arc<Notify>) -> [Step; 2] {
    [
        Step::Wait(Arc::clone(release)),
        Step::Stop(StopReason::EndTurn),
    ]
}

#[tokio::test]
async fn a_home_chat_starts_agents_after_one_card_and_up_to_the_limit() {
    let t = team().await;
    let home = &t.home.session;
    let releases: Vec<Arc<Notify>> = (0..4).map(|_| Arc::new(Notify::new())).collect();
    for r in &releases {
        t.h.agent.push_turn(working(r));
    }

    // In alpha, by project and branch: one card, in the Home chat.
    let since = head(&t.h, home).await;
    let alpha_id = t.alpha.workspace.project.as_ref().unwrap().id.clone();
    let (result, card) = tokio::join!(
        t.home.call(
            "start_agent",
            json!({
                "worktree": { "project": alpha_id, "branch": "feature" },
                "prompt": "Move the lexer into src/lexer.rs.",
                "title": "Split the lexer",
            }),
        ),
        answer(&t.h, home, since, "allow_always"),
    );
    let result = result.unwrap();
    assert!(!result.is_error, "{}", result.text);
    assert_eq!(card.title, "Start an agent in alpha · feature");
    let detail = card.detail.expect("the card's detail");
    assert_eq!(detail.subject.as_deref(), Some("alpha · feature"));
    assert_eq!(detail.text.as_deref(), Some("Split the lexer"));
    assert_eq!(
        detail.body.as_deref(),
        Some("Move the lexer into src/lexer.rs.")
    );
    let names: Vec<&str> = card.options.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["Allow once", "Allow for this chat", "Deny"]);
    let first = started(&result.structured.unwrap());
    let info = session_info(&t.h, &first).await;
    assert_eq!(info.parent.as_ref(), Some(home));
    assert_eq!(info.workspace, Some(t.child.workspace.id.0.clone()));
    assert_eq!(info.cwd, t.child.workspace.roots[0].path);
    assert_eq!(info.title.as_deref(), Some("Split the lexer"));
    let got = prompt_after(&t.h, &first, 0).await;
    assert!(got.contains("Move the lexer into src/lexer.rs."), "{got}");

    // In beta, by path: "Allow for this chat" asks nothing more, so the
    // Home chat's transcript doesn't change.
    let before = head(&t.h, home).await;
    let beta_path = t.beta.workspace.roots[0].path.clone();
    let (_, v) = t
        .home
        .ok(
            "start_agent",
            json!({ "worktree": beta_path, "prompt": "Fix the flaky test." }),
        )
        .await;
    assert_eq!(head(&t.h, home).await, before, "no second card");
    let second = started(&v);
    let info = session_info(&t.h, &second).await;
    assert_eq!(info.parent.as_ref(), Some(home));
    assert_eq!(info.workspace, Some(t.beta.workspace.id.0.clone()));
    assert_eq!(info.cwd, beta_path);
    let got = prompt_after(&t.h, &second, 0).await;
    assert!(got.contains("Fix the flaky test."), "{got}");

    // The team's own child, these two and one more, in a worktree just
    // made, make four: the fifth is refused, with no card.
    let (_, made) = t
        .home
        .ok(
            "create_worktree",
            json!({ "project": "beta", "branch": "docs" }),
        )
        .await;
    let (_, v) = t
        .home
        .ok(
            "start_agent",
            json!({ "worktree": { "project": "beta", "branch": "docs" }, "prompt": "Write the docs." }),
        )
        .await;
    let info = session_info(&t.h, &started(&v)).await;
    assert_eq!(info.workspace.as_deref(), made["workspace"].as_str());
    let before = head(&t.h, home).await;
    let refused = t
        .home
        .refused(
            "start_agent",
            json!({ "worktree": { "project": "beta" }, "prompt": "One too many." }),
        )
        .await;
    assert!(refused.contains("agents.max_children"), "{refused}");
    assert_eq!(head(&t.h, home).await, before, "no card over the limit");

    // A child that is done no longer counts.
    let mut changes =
        t.h.ui
            .subscribe::<agm::Changes>(agm::ChangesParams::default(), None)
            .await
            .unwrap();
    releases[0].notify_one();
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let info = changes.next().await.unwrap().unwrap().event;
            if info.id == first && info.state == agm::AgentState::Done {
                return;
            }
        }
    })
    .await
    .expect("the first child is done");
    t.home
        .ok(
            "start_agent",
            json!({ "worktree": { "project": "beta" }, "prompt": "Now there is room." }),
        )
        .await;
    for r in &releases {
        r.notify_one();
    }
}

#[tokio::test]
async fn start_agent_picks_the_provider_and_refuses_an_unknown_one_with_the_list() {
    let t = team().await;
    let home = &t.home.session;
    let second = ScriptedProvider::new();
    let cx =
        t.h.ctx
            .registries
            .registrar("test.second-agent".parse().unwrap());
    coqo_agents::register_provider(
        &cx,
        coqo_kernel::contrib::AgentProviderInfo {
            id: "second".parse().unwrap(),
            name: "Second".into(),
            kind: coqo_kernel::contrib::AgentProviderKind::Native,
            description: None,
        },
        Arc::new(second),
    )
    .unwrap();

    // The providers are listed with their names.
    let (text, v) = t.home.ok("list_projects", json!({})).await;
    let mut ids = names(&v, "providers", "id");
    ids.sort();
    assert_eq!(ids, ["claude-acp", "codex-acp", "fake", "second"], "{text}");
    assert_eq!(v["providers"][0]["available"], false, "{text}");
    assert!(text.contains("`second` Second"), "{text}");

    // Without `provider`, the default; "Allow for this chat" once.
    let since = head(&t.h, home).await;
    let (result, card) = tokio::join!(
        t.home.call(
            "start_agent",
            json!({ "worktree": { "project": "beta" }, "prompt": "Default." }),
        ),
        answer(&t.h, home, since, "allow_always"),
    );
    let v = result.unwrap().structured.unwrap();
    let default = v["provider"].as_str().unwrap().to_owned();
    assert_eq!(card.title, "Start an agent in beta · main");
    assert_eq!(session_info(&t.h, &started(&v)).await.provider, default);

    // An unknown provider is refused with the ones that can be used.
    let refused = t
        .home
        .refused(
            "start_agent",
            json!({ "worktree": { "project": "beta" }, "prompt": "X.", "provider": "nope" }),
        )
        .await;
    assert!(refused.contains("`nope`"), "{refused}");
    assert!(refused.contains("`fake` (Fake agent)"), "{refused}");
    assert!(refused.contains("`second` (Second)"), "{refused}");

    // The other provider starts the child on it.
    let other = if default == "fake" { "second" } else { "fake" };
    let (_, v) = t
        .home
        .ok(
            "start_agent",
            json!({ "worktree": { "project": "beta" }, "prompt": "Other.", "provider": other }),
        )
        .await;
    assert_eq!(session_info(&t.h, &started(&v)).await.provider, other);
}

#[tokio::test]
async fn the_card_names_a_provider_that_isnt_the_default() {
    let t = team().await;
    let home = &t.home.session;
    let cx =
        t.h.ctx
            .registries
            .registrar("test.second-agent".parse().unwrap());
    coqo_agents::register_provider(
        &cx,
        coqo_kernel::contrib::AgentProviderInfo {
            id: "zzz".parse().unwrap(),
            name: "Other".into(),
            kind: coqo_kernel::contrib::AgentProviderKind::Native,
            description: None,
        },
        Arc::new(ScriptedProvider::new()),
    )
    .unwrap();
    let since = head(&t.h, home).await;
    let (result, card) = tokio::join!(
        t.home.call(
            "start_agent",
            json!({ "worktree": { "project": "beta" }, "prompt": "Hi.", "provider": "zzz" }),
        ),
        answer(&t.h, home, since, "allow_once"),
    );
    assert!(!result.unwrap().is_error);
    assert_eq!(card.title, "Start an Other agent in beta · main");
}

#[tokio::test]
async fn denying_the_card_starts_nothing_and_a_project_chat_reaches_its_own_project_only() {
    let t = team().await;
    let alpha = &t.alpha.session;
    let since = head(&t.h, alpha).await;
    let feature = t.child.workspace.roots[0].path.clone();
    let (result, card) = tokio::join!(
        t.alpha.call(
            "start_agent",
            json!({ "worktree": feature, "prompt": "Rename the module." }),
        ),
        answer(&t.h, alpha, since, "reject_once"),
    );
    assert_eq!(card.title, "Start an agent in alpha · feature");
    let result = result.unwrap();
    assert!(result.is_error);
    assert!(result.text.contains("denied"), "{}", result.text);
    let (_, v) = t.alpha.ok("list_agents", json!({ "mine": true })).await;
    assert_eq!(v["agents"].as_array().unwrap().len(), 0, "no child: {v}");

    // Beta is out of alpha's reach, like a project that doesn't exist.
    let refused = t
        .alpha
        .refused(
            "start_agent",
            json!({ "worktree": { "project": "beta" }, "prompt": "Nope." }),
        )
        .await;
    assert!(refused.contains("no project `beta`"), "{refused}");
}

#[tokio::test]
async fn send_to_agent_reaches_only_the_callers_children_and_queues_during_a_turn() {
    let t = team().await;
    let child = &t.child.session;

    // Someone else's session is refused like one that doesn't exist, and
    // so is another chat's child.
    let refused = t
        .home
        .refused(
            "send_to_agent",
            json!({ "session": t.alpha.session.0, "message": "Hi" }),
        )
        .await;
    let missing = t
        .home
        .refused(
            "send_to_agent",
            json!({ "session": "nope", "message": "Hi" }),
        )
        .await;
    assert_eq!(
        refused.replace(&t.alpha.session.0, "X"),
        missing.replace("nope", "X")
    );
    t.alpha
        .refused(
            "send_to_agent",
            json!({ "session": child.0, "message": "Hi" }),
        )
        .await;

    // To its own idle child: sent now.
    let release = Arc::new(Notify::new());
    t.h.agent.push_turn(working(&release));
    let (_, v) = t
        .home
        .ok(
            "send_to_agent",
            json!({ "session": child.0, "message": "Start with the lexer." }),
        )
        .await;
    assert_eq!(v["sent"], "now");
    let got = prompt_after(&t.h, child, 0).await;
    assert!(got.contains("Start with the lexer."), "{got}");

    // While its turn runs: refused, unless queued; queued, it goes once
    // the turn ends.
    let busy = t
        .home
        .refused(
            "send_to_agent",
            json!({ "session": child.0, "message": "Then the parser." }),
        )
        .await;
    assert!(busy.contains("queue: true"), "{busy}");
    let since = head(&t.h, child).await;
    let mut feed = updates(&t.h, child, since).await;
    let (_, v) = t
        .home
        .ok(
            "send_to_agent",
            json!({ "session": child.0, "message": "Then the parser.", "queue": true }),
        )
        .await;
    assert_eq!(v["sent"], "queued");
    release.notify_one();
    let mut ended = false;
    let sent = tokio::time::timeout(TIMEOUT, async {
        loop {
            match feed.next().await.unwrap().unwrap().event {
                agm::SessionUpdate::TurnEnded { .. } => ended = true,
                agm::SessionUpdate::UserMessage { content, .. } => return content,
                _ => {}
            }
        }
    })
    .await
    .expect("the queued message is sent");
    assert!(ended, "sent once the turn ended");
    assert!(
        sent.iter().any(|c| matches!(
            c,
            agm::ContentBlock::Text { text } if text == "Then the parser."
        )),
        "{sent:?}"
    );
}

/// The rule in `docs/design/chat.md` ("Agent neutrality", #1051): shared
/// code never recognises a tool by Claude Code's `mcp__<server>__<tool>`
/// name; the provider's ACP extension says which MCP tool a call is to
/// (`ToolCall.mcp`). Code only: comments, test modules and test files may
/// show Claude's shape.
#[test]
fn shared_code_never_reads_claudes_mcp_tool_names() {
    fn code(text: &str) -> &str {
        // An inline test module ends the file's code, by this repo's style.
        text.find("#[cfg(test)]\nmod tests {")
            .map_or(text, |end| &text[..end])
    }
    fn scan(dir: &Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" {
                    scan(&path, found);
                }
                continue;
            }
            let test_file =
                name == "tests.rs" || name == "testing.rs" || name.ends_with("_tests.rs");
            if !name.ends_with(".rs") || test_file {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (n, line) in code(&text).lines().enumerate() {
                if !line.trim_start().starts_with("//") && line.contains("mcp__") {
                    found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
                }
            }
        }
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = Vec::new();
    for dir in ["agents/src", "protocol/src", "coqod/src/orchestrator"] {
        let dir = crates.join(dir);
        assert!(dir.is_dir(), "{}", dir.display());
        scan(&dir, &mut found);
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// Waking the parent, and `await_agent` (#992).
mod rules;
mod wake;
