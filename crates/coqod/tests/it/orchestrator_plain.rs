// SPDX-License-Identifier: Apache-2.0

//! The orchestrator with a plain ACP agent (#1051): the scripted fake ACP
//! agent with `FAKE_ACP_PLAIN=1` (none of the Claude adapter's `_meta`)
//! through the ACP host, in an in-process daemon with the real router. A
//! parent in Home asks for `start_agent` in its own words, so its request
//! is a card like any MCP tool's; the daemon's own card follows; the child
//! starts on the same agent, and the parent gets a wake note when it is
//! done. No network.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use coqo_acp_host::{AcpOptions, AcpProvider, AgentCommand};
use coqo_agents::model::{self as agm, CreateSessionParams, SessionId};
use coqo_client::DaemonPaths;
use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind};
use coqo_protocol::methods::mcp::{self as mcpm, CallParams, CallResult};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo};
use coqo_protocol::{Client, ClientConfig, Server, ServerConfig, SessionToken, Subscription};
use coqo_storage::DataDirs;
use coqod::DaemonContext;
use coqod::auth::{Auth, TICKET_TTL};
use coqod::lifecycle::{Activity, IdlePolicy};
use futures_util::StreamExt as _;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

const FAKE: &str = env!("CARGO_BIN_EXE_coqod-fake-acp-agent");
const TIMEOUT: Duration = Duration::from_secs(20);
const PLAIN: &str = "fake-plain";

/// An in-process daemon whose only agent is the plain fake ACP agent.
fn context(dir: &Path) -> DaemonContext {
    let data = dir.join("data");
    let agent_fs = coqo_acp_host::FsHandle::new();
    let agent_terminals = coqo_acp_host::TerminalHandle::new();
    // Not the other ACP harnesses: one installed on this machine would be
    // the default agent.
    let settings = [(
        coqo_agent_acp::LIST_SETTING.to_owned(),
        serde_json::Value::Bool(false),
    )]
    .into();
    let registries =
        coqod::builtins::registries(&DataDirs::at(&data), &agent_fs, &agent_terminals, &settings);
    let mut options = AcpOptions::new("fake-acp-plain");
    options.start_timeout = TIMEOUT;
    options.request_timeout = TIMEOUT;
    let command = AgentCommand::new(FAKE).env("FAKE_ACP_PLAIN", "1");
    let info = AgentProviderInfo {
        id: PLAIN.parse().unwrap(),
        name: "Plain ACP agent".into(),
        kind: AgentProviderKind::Acp,
        description: None,
    };
    coqo_agents::register_provider(
        &registries.registrar("test.fake-acp-plain".parse().unwrap()),
        info,
        Arc::new(AcpProvider::command(command, options)),
    )
    .unwrap();
    let activity = Activity::new();
    DaemonContext {
        paths: DaemonPaths::at(dir.join("run")),
        data: DataDirs::at(&data),
        idle: activity.idle_phase(),
        activity,
        idle_policy: IdlePolicy::default(),
        shutdown: CancellationToken::new(),
        started_at: SystemTime::now(),
        started: tokio::time::Instant::now(),
        registries,
        auth: Auth::generate().unwrap(),
        agent_fs,
        agent_terminals,
        trash: coqod::workspace::Trash::Folder(dir.join("trash")),
        updates: coqod::updates::UpdatesConfig::Off(
            coqo_protocol::methods::update::OffReason::DevBuild,
        ),
        config_dir: dir.join("config"),
        secrets: coqo_secrets::Secrets::memory(),
        code_hosts: coqo_host_auth::CodeHosts::open(
            coqo_secrets::Secrets::memory(),
            coqod::code_hosts::in_process_config(&dir.join("config")),
        ),
        git_hosts: Default::default(),
        mod_host: coqod::mods::HostConfig::default(),
        exit_work: coqod::ExitWork::default(),
        mod_api: coqod::mods::ApiServer::default(),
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

/// The next card on `feed`.
async fn next_card(feed: &mut Subscription<agm::Updates>) -> agm::PermissionRequest {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            if let agm::SessionUpdate::PermissionRequested(r) =
                feed.next().await.unwrap().unwrap().event
            {
                return r;
            }
        }
    })
    .await
    .expect("a card")
}

async fn allow(ui: &Client, session: &SessionId, card: &agm::PermissionRequest) {
    let allow = card
        .options
        .iter()
        .find(|o| o.kind == agm::PermissionOptionKind::AllowOnce)
        .unwrap();
    ui.request::<agm::RespondPermission>(agm::RespondPermissionParams {
        session: session.clone(),
        request_id: card.id,
        outcome: agm::PermissionOutcome::Selected {
            option_id: allow.id.clone(),
        },
        remember: false,
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_acp_parent_gets_its_own_card_then_the_daemons_and_a_wake_note() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir_all(&app).unwrap();
    let ctx = context(dir.path());
    let mut config = ServerConfig::new("coqod", "test");
    config.authenticator = Some(Arc::new(ctx.auth.clone()));
    let server = Server::new(coqod::routes::router(&ctx).unwrap(), config);
    let ui = connect(&server, ctx.auth.daemon_token()).await;

    let opened: WorkspaceInfo = ui
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(app.to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    let home = ui
        .request::<wsm::List>(())
        .await
        .unwrap()
        .workspaces
        .into_iter()
        .find(|w| w.home)
        .expect("the Home workspace");
    let parent = ui
        .request::<agm::Create>(CreateSessionParams {
            provider: PLAIN.into(),
            cwd: home.roots[0].path.clone(),
            workspace: Some(home.id.0.clone()),
            title: Some("Release prep".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
        .id;
    let token = ctx
        .auth
        .issue_ticket(home.id.0.clone(), parent.0.clone(), TICKET_TTL)
        .unwrap();
    let agent = connect(&server, token).await;
    let mut feed = ui
        .subscribe::<agm::Updates>(
            agm::SessionParams {
                session: parent.clone(),
            },
            Some(0),
        )
        .await
        .unwrap();

    // The agent asks for `start_agent` in its own words: Coqo can't tell
    // it from any MCP tool, so it is asked, never allowed by a guess.
    ui.request::<agm::Prompt>(agm::PromptParams {
        session: parent.clone(),
        content: vec![agm::ContentBlock::text("mcp coqo-editor start_agent")],
    })
    .await
    .unwrap();
    let own = next_card(&mut feed).await;
    assert_eq!(own.title, "start_agent");
    assert_eq!(own.detail, None);
    assert_eq!(own.tool_call.as_ref().and_then(|t| t.mcp.clone()), None);
    allow(&ui, &parent, &own).await;
    // The fake agent doesn't call the tool itself, so its turn ends here;
    // a turn's end takes back the cards still open in it. A real agent's
    // turn waits for the tool, so the test calls it once the turn ended.
    tokio::time::timeout(TIMEOUT, async {
        while !matches!(
            feed.next().await.unwrap().unwrap().event,
            agm::SessionUpdate::TurnEnded { .. }
        ) {}
    })
    .await
    .expect("the turn ends");

    // Then it calls the tool, as its MCP client would: the daemon's card.
    let Value::Object(arguments) = json!({
        "worktree": opened.roots[0].path,
        "prompt": "say on it",
        "title": "Split the parser",
    }) else {
        unreachable!()
    };
    let params = CallParams {
        workspace: home.id.clone(),
        session: parent.0.clone(),
        name: "start_agent".into(),
        arguments,
    };
    let call = tokio::spawn(async move { agent.request::<mcpm::Call>(params).await });
    let daemons = next_card(&mut feed).await;
    assert!(daemons.detail.is_some(), "{daemons:?}");
    assert!(
        daemons.title.starts_with("Start an agent in"),
        "{daemons:?}"
    );
    allow(&ui, &parent, &daemons).await;
    let started: CallResult = tokio::time::timeout(TIMEOUT, call)
        .await
        .expect("start_agent answers")
        .unwrap()
        .unwrap();
    assert!(!started.is_error, "{}", started.text);
    let child = SessionId(
        started.structured.unwrap()["session"]
            .as_str()
            .unwrap()
            .to_owned(),
    );
    let info = ui
        .request::<agm::Get>(agm::SessionParams {
            session: child.clone(),
        })
        .await
        .unwrap()
        .info;
    assert_eq!(info.provider, PLAIN);
    assert_eq!(info.parent.as_ref(), Some(&parent));

    // Done: the parent hears it as a prompt from Coqo, and saw two cards.
    ui.request::<agm::SetStatus>(agm::SetStatusParams {
        session: child.clone(),
        status: "Split into three modules.".into(),
        state: Some(agm::StatusState::Done),
        progress: None,
    })
    .await
    .unwrap();
    let notes = tokio::time::timeout(TIMEOUT, async {
        loop {
            match feed.next().await.unwrap().unwrap().event {
                agm::SessionUpdate::UserMessage {
                    from: Some(agm::PromptSource::Child { notes }),
                    ..
                } => return notes,
                agm::SessionUpdate::PermissionRequested(r) => panic!("a third card: {r:?}"),
                _ => {}
            }
        }
    })
    .await
    .expect("a wake note");
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].session, child);
    ctx.shutdown.cancel();
}
