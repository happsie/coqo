// SPDX-License-Identifier: Apache-2.0

//! The orchestrator's read-only tools through the real router, called the
//! way a session's bridge calls them (`mcp/tools`, `mcp/call` with the
//! session's own token): a Home chat reaches every project, a project's
//! chat its own project, a folder's chat its folder, and a child none of
//! the tools; a session out of reach is answered as if it didn't exist.

use std::path::Path;
use std::sync::Arc;

use coqo_agents::model::{
    self as agm, CreateSessionParams, CriterionEvidence, CriterionInput, CriterionStatus,
    SessionId, SetCriteriaParams, SetStatusParams,
};
use coqo_agents::testing::ScriptedProvider;
use coqo_protocol::methods::mcp::{self as mcpm, CallParams, CallResult, ToolsParams};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo};
use coqo_protocol::{Client, ClientConfig, Server, ServerConfig, SessionToken};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::daemon::DaemonContext;
use crate::routes;

const TOOLS: [&str; 3] = ["agent_status", "list_agents", "list_projects"];

struct Harness {
    dir: TempDir,
    ctx: DaemonContext,
    server: Server,
    ui: Client,
}

impl Harness {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ctx = routes::tests::context_with(dir.path(), ScriptedProvider::new());
        let mut config = ServerConfig::new("coqod", "test");
        config.authenticator = Some(Arc::new(ctx.auth.clone()));
        let server = Server::new(routes::router(&ctx).unwrap(), config);
        let ui = connect(&server, ctx.auth.daemon_token()).await;
        Self {
            dir,
            ctx,
            server,
            ui,
        }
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
