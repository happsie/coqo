// SPDX-License-Identifier: Apache-2.0

//! End-to-end tests: a scripted provider drives sessions through the session
//! manager, over the Coqo Protocol on an in-memory duplex.

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use coqo_agents::model::*;
use coqo_agents::testing::{Call, ScriptedProvider, Step};
use coqo_agents::{
    ActionRequest, AgentUpdate, KeepAlive, ManagerOptions, McpServer, PermissionAsk, ProviderError,
    SessionEvents, SessionManager, SessionStore, StaticProviders, WorkspaceContext, rpc,
};
use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind};
use coqo_protocol::methods::codes as app_codes;
use coqo_protocol::{
    Client, ClientConfig, ProtocolError, Router, Sequenced, Server, ServerConfig, Subscription,
    codes,
};
use futures_util::StreamExt;
use tokio::sync::Notify;

const TIMEOUT: Duration = Duration::from_secs(10);

/// Counts held keep-alive guards.
#[derive(Default)]
struct Busy(Arc<AtomicUsize>);

impl Busy {
    fn held(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

struct Guard(Arc<AtomicUsize>);
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl KeepAlive for Busy {
    fn hold(&self, _reason: String) -> Box<dyn Any + Send + Sync> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::new(Guard(Arc::clone(&self.0)))
    }
}

struct Daemon {
    manager: SessionManager,
    server: Server,
    busy: Arc<Busy>,
}

fn daemon(store: SessionStore, provider: &ScriptedProvider) -> Daemon {
    daemon_with(store, provider, None)
}

fn daemon_with(
    store: SessionStore,
    provider: &ScriptedProvider,
    skeleton_default: Option<coqo_agents::SkeletonDefault>,
) -> Daemon {
    daemon_with_modes(store, provider, skeleton_default, None)
}

fn daemon_with_modes(
    store: SessionStore,
    provider: &ScriptedProvider,
    skeleton_default: Option<coqo_agents::SkeletonDefault>,
    walkthrough_default: Option<coqo_agents::WalkthroughDefault>,
) -> Daemon {
    let info = AgentProviderInfo {
        id: "fake".parse().unwrap(),
        name: "Fake".into(),
        kind: AgentProviderKind::Acp,
        description: None,
    };
    let providers = StaticProviders::new().with(info, Arc::new(provider.clone()));
    let busy = Arc::new(Busy::default());
    let options = ManagerOptions {
        keep_alive: Some(Arc::clone(&busy) as Arc<dyn KeepAlive>),
        effort_default: None,
        observer: None,
        skeleton_default,
        walkthrough_default,
        mcp_servers: Some(Arc::new(|_: &SessionInfo| {
            vec![McpServer {
                name: "coqo-editor".into(),
                command: "/usr/bin/coqod".into(),
                args: vec!["mcp".into()],
                env: vec![],
            }]
        })),
    };
    let manager = SessionManager::open(store, Arc::new(providers), options).unwrap();
    let router = rpc::register(Router::new(), manager.clone());
    let server = Server::new(router, ServerConfig::new("coqod", "test"));
    Daemon {
        manager,
        server,
        busy,
    }
}

impl Daemon {
    /// Stops the daemon as coqod does before a restart: once this returns
    /// the manager writes nothing more, so a new daemon on the same
    /// database reads what this one left. Dropping it alone doesn't wait:
    /// a turn's end is broadcast before its state is saved, and a daemon
    /// opened in between finds the turn still running (#1247).
    async fn stop(self) {
        self.manager.shutdown().await;
    }

    async fn connect(&self) -> Client {
        let (client_io, server_io) = tokio::io::duplex(1 << 20);
        let server = self.server.clone();
        tokio::spawn(async move { server.serve(server_io).await });
        let (client, _notifications) =
            Client::connect(client_io, ClientConfig::new("test", "test"))
                .await
                .unwrap();
        client
    }
}

fn text(t: &str) -> ContentBlock {
    ContentBlock::text(t)
}

fn chunk(t: &str) -> Step {
    Step::Update(AgentUpdate::AgentMessageChunk(text(t)))
}

fn ask(title: &str) -> PermissionAsk {
    PermissionAsk {
        title: title.into(),
        tool_call: Some(ToolCallUpdate {
            id: ToolCallId("t1".into()),
            ..ToolCallUpdate::default()
        }),
        options: vec![
            PermissionOption {
                id: "allow-once".into(),
                name: "Allow".into(),
                kind: PermissionOptionKind::AllowOnce,
            },
            PermissionOption {
                id: "reject".into(),
                name: "Reject".into(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ],
        questions: Vec::new(),
    }
}

async fn create(client: &Client) -> SessionInfo {
    client
        .request::<Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: "/work/app".into(),
            workspace: Some("ws-1".into()),
            title: Some("Test".into()),
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
}

async fn prompt(client: &Client, id: &SessionId, t: &str) -> Result<PromptResult, ProtocolError> {
    client
        .request::<Prompt>(PromptParams {
            session: id.clone(),
            content: vec![text(t)],
        })
        .await
}

async fn subscribe(client: &Client, id: &SessionId, since: Option<u64>) -> Subscription<Updates> {
    client
        .subscribe::<Updates>(
            SessionParams {
                session: id.clone(),
            },
            since,
        )
        .await
        .unwrap()
}

/// Collects updates up to and including the first that matches `stop`.
async fn until(
    sub: &mut Subscription<Updates>,
    stop: impl Fn(&SessionUpdate) -> bool,
) -> Vec<Sequenced<SessionUpdate>> {
    let mut out = Vec::new();
    tokio::time::timeout(TIMEOUT, async {
        while let Some(item) = sub.next().await {
            let item = item.unwrap();
            let done = stop(&item.event);
            out.push(item);
            if done {
                return;
            }
        }
        panic!("subscription ended early: {out:?}");
    })
    .await
    .unwrap_or_else(|_| panic!("timed out; got {out:?}"));
    out
}

fn turn_ended(u: &SessionUpdate) -> bool {
    matches!(u, SessionUpdate::TurnEnded { .. })
}

fn kind(u: &SessionUpdate) -> String {
    serde_json::to_value(u).unwrap()["update"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn app_error(e: ProtocolError) -> i64 {
    e.rpc().expect("an rpc error").code
}

async fn snapshot(client: &Client, id: &SessionId) -> SessionSnapshot {
    client
        .request::<Get>(SessionParams {
            session: id.clone(),
        })
        .await
        .unwrap()
}

/// Polls `sessions/get` until `pred` holds.
async fn wait_for(
    client: &Client,
    id: &SessionId,
    pred: impl Fn(&SessionSnapshot) -> bool,
) -> SessionSnapshot {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let s = snapshot(client, id).await;
            if pred(&s) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for the session")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fake_provider_drives_a_session_end_to_end() {
    let diff = ToolCall {
        id: ToolCallId("t1".into()),
        title: "Write pong.txt".into(),
        name: None,
        kind: ToolKind::Edit,
        status: ToolCallStatus::Pending,
        content: vec![ToolCallContent::Diff {
            path: "/work/app/pong.txt".into(),
            old_text: None,
            new_text: "pong\n".into(),
        }],
        locations: vec![ToolCallLocation {
            path: "/work/app/pong.txt".into(),
            line: None,
        }],
        raw_input: None,
        raw_output: None,
        ..Default::default()
    };
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::AgentThoughtChunk(text("thinking"))),
        Step::Update(AgentUpdate::ToolCall(diff)),
        Step::Permission(ask("Write pong.txt")),
        Step::Update(AgentUpdate::ToolCallUpdate(ToolCallUpdate {
            id: ToolCallId("t1".into()),
            status: Some(ToolCallStatus::Completed),
            ..ToolCallUpdate::default()
        })),
        Step::Update(AgentUpdate::Plan(vec![PlanEntry {
            content: "write pong".into(),
            priority: PlanPriority::High,
            status: PlanEntryStatus::Completed,
        }])),
        chunk("Wrote "),
        chunk("pong.txt"),
        Step::Update(AgentUpdate::Usage(Usage {
            used_tokens: Some(1200),
            context_size: Some(200_000),
            ..Usage::default()
        })),
        Step::Update(AgentUpdate::AuthStatus(AuthStatus {
            kind: AuthKind::Account,
            label: Some("Claude Max".into()),
            plan: Some("max".into()),
        })),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;

    let providers = client.request::<Providers>(()).await.unwrap();
    assert_eq!(providers.len(), 1);
    assert!(providers[0].available);
    assert_eq!(providers[0].kind, ProviderKind::Acp);
    assert!(providers[0].capabilities.unwrap().resume);

    let info = create(&client).await;
    assert_eq!(info.state, AgentState::Idle);
    assert_eq!(info.mode.as_deref(), Some("default"));
    assert_eq!(
        provider.calls(),
        [Call::Start {
            cwd: "/work/app".into(),
            mcp_servers: vec!["coqo-editor".into()],
        }]
    );
    let id = info.id.clone();
    let mut sub = subscribe(&client, &id, Some(0)).await;

    let started = prompt(&client, &id, "write pong").await.unwrap();
    assert_eq!(started.turn, 1);
    let events = until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let SessionUpdate::PermissionRequested(request) = &events.last().unwrap().event else {
        unreachable!()
    };

    // The turn waits for the answer; the session says so.
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::NeedsPermission);
    assert!(snap.running);
    assert_eq!(snap.pending_permissions, std::slice::from_ref(request));
    assert_eq!(d.busy.held(), 1);
    let busy = prompt(&client, &id, "again").await.unwrap_err();
    assert_eq!(app_error(busy), app_codes::SESSION_BUSY);
    let bad = client
        .request::<RespondPermission>(RespondPermissionParams {
            session: id.clone(),
            request_id: request.id,
            outcome: PermissionOutcome::Selected {
                option_id: "nope".into(),
            },
            remember: false,
        })
        .await
        .unwrap_err();
    assert_eq!(app_error(bad), app_codes::UNKNOWN_PERMISSION_REQUEST);

    client
        .request::<RespondPermission>(RespondPermissionParams {
            session: id.clone(),
            request_id: request.id,
            outcome: PermissionOutcome::Selected {
                option_id: "allow-once".into(),
            },
            remember: false,
        })
        .await
        .unwrap();
    let rest = until(&mut sub, |u| {
        matches!(
            u,
            SessionUpdate::State {
                state: AgentState::Done,
                ..
            }
        )
    })
    .await;

    let all: Vec<_> = events.iter().chain(&rest).collect();
    // Seqs are contiguous from 1.
    for (i, e) in all.iter().enumerate() {
        assert_eq!(e.seq, i as u64 + 1);
    }
    let kinds: Vec<_> = all.iter().map(|e| kind(&e.event)).collect();
    assert_eq!(
        kinds,
        [
            "modes",
            "user_message",
            "turn_started",
            "state",
            "agent_thought_chunk",
            "tool_call",
            "permission_requested",
            "state",
            "permission_resolved",
            "state",
            "tool_call_update",
            "plan",
            "agent_message_chunk",
            "agent_message_chunk",
            "usage",
            "auth_status",
            "turn_ended",
            "state",
        ]
    );
    assert_eq!(
        provider.outcomes(),
        [PermissionOutcome::Selected {
            option_id: "allow-once".into()
        }]
    );

    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::Done);
    assert!(!snap.running);
    assert_eq!(snap.head, all.len() as u64);
    assert_eq!(snap.turns, 1);
    assert_eq!(snap.plan.len(), 1);
    assert_eq!(snap.usage.unwrap().used_tokens, Some(1200));
    assert_eq!(snap.auth.unwrap().kind, AuthKind::Account);
    assert_eq!(d.busy.held(), 0);

    // Modes.
    client
        .request::<SetMode>(SetModeParams {
            session: id.clone(),
            mode_id: "plan".into(),
        })
        .await
        .unwrap();
    let bad = client
        .request::<SetMode>(SetModeParams {
            session: id.clone(),
            mode_id: "nope".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(app_error(bad), codes::INVALID_PARAMS);
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.mode.as_deref(), Some("plan"));
    assert_eq!(snap.modes.unwrap().current_mode_id, "plan");

    // The sidebar list and its change feed.
    let list = client
        .request::<List>(ListSessionsParams::default())
        .await
        .unwrap();
    assert_eq!(list.sessions, std::slice::from_ref(&snap.info));
    let mut changes = client
        .subscribe::<Changes>(ChangesParams::default(), Some(0))
        .await
        .unwrap();
    let latest = changes.next().await.unwrap().unwrap();
    assert_eq!(latest.seq, list.seq);
    assert_eq!(latest.event, snap.info);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_the_ui_mid_turn_does_not_interrupt_the_agent() {
    let gate = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        chunk("first half"),
        Step::Wait(Arc::clone(&gate)),
        chunk("second half"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);

    let ui = d.connect().await;
    let id = create(&ui).await.id;
    let mut sub = subscribe(&ui, &id, Some(0)).await;
    prompt(&ui, &id, "go").await.unwrap();
    let seen = until(&mut sub, |u| {
        matches!(u, SessionUpdate::AgentMessageChunk { .. })
    })
    .await;
    let last_seen = seen.last().unwrap().seq;
    assert_eq!(d.busy.held(), 1, "a running turn keeps the daemon alive");

    // The UI goes away mid-turn.
    drop(sub);
    drop(ui);
    gate.notify_one();

    // A new UI reattaches: snapshot, then replay from the last seq it saw.
    let ui = d.connect().await;
    let snap = wait_for(&ui, &id, |s| s.info.state == AgentState::Done).await;
    assert!(!snap.running);
    assert_eq!(d.busy.held(), 0);
    let mut sub = subscribe(&ui, &id, Some(last_seen)).await;
    assert_eq!(sub.head(), snap.head);
    let rest = until(&mut sub, |u| {
        matches!(
            u,
            SessionUpdate::State {
                state: AgentState::Done,
                ..
            }
        )
    })
    .await;
    assert_eq!(rest[0].seq, last_seen + 1);
    assert_eq!(
        rest[0].event,
        SessionUpdate::AgentMessageChunk {
            content: text("second half")
        }
    );
    assert!(rest.iter().any(|e| matches!(
        e.event,
        SessionUpdate::TurnEnded {
            stop_reason: StopReason::EndTurn,
            ..
        }
    )));
    assert_eq!(rest.last().unwrap().seq, snap.head);

    // Resuming from the head replays nothing and continues live.
    let mut live = subscribe(&ui, &id, Some(snap.head)).await;
    prompt(&ui, &id, "more").await.unwrap();
    let next = until(&mut live, turn_ended).await;
    assert_eq!(next[0].seq, snap.head + 1);
    assert_eq!(kind(&next[0].event), "user_message");

    // Resuming ahead of the session is a gap: take a fresh snapshot.
    let err = ui
        .subscribe::<Updates>(
            SessionParams {
                session: id.clone(),
            },
            Some(10_000),
        )
        .await
        .unwrap_err();
    assert_eq!(app_error(err), codes::RESUME_GAP);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_resolves_pending_permissions_and_ends_the_turn() {
    let provider = ScriptedProvider::new()
        .turn([
            Step::Permission(ask("Run rm")),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([
            Step::Wait(Arc::new(Notify::new())),
            Step::Stop(StopReason::EndTurn),
        ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, None).await;

    // Cancel while a permission request waits.
    prompt(&client, &id, "clean up").await.unwrap();
    until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let session = SessionParams {
        session: id.clone(),
    };
    assert!(client.request::<Cancel>(session.clone()).await.unwrap());
    let events = until(&mut sub, |u| {
        matches!(
            u,
            SessionUpdate::State {
                state: AgentState::Idle,
                ..
            }
        )
    })
    .await;
    assert!(events.iter().any(|e| e.event
        == SessionUpdate::PermissionResolved {
            request_id: PermissionRequestId(1),
            outcome: PermissionOutcome::Cancelled,
            by_rule: None,
            remembered: None,
        }));
    assert!(events.iter().any(|e| matches!(
        e.event,
        SessionUpdate::TurnEnded {
            stop_reason: StopReason::Cancelled,
            ..
        }
    )));
    assert_eq!(provider.outcomes(), [PermissionOutcome::Cancelled]);
    assert!(
        !client.request::<Cancel>(session.clone()).await.unwrap(),
        "nothing left to cancel"
    );

    // Cancel a turn that is busy working.
    prompt(&client, &id, "wait").await.unwrap();
    until(&mut sub, |u| {
        matches!(
            u,
            SessionUpdate::State {
                state: AgentState::Working,
                ..
            }
        )
    })
    .await;
    // The agent has the prompt (a turn cancelled before that never
    // reaches it).
    let prompts = || {
        let calls = provider.calls();
        calls
            .iter()
            .filter(|c| matches!(c, Call::Prompt(_)))
            .count()
    };
    wait_for(&client, &id, |_| prompts() == 2).await;
    assert!(client.request::<Cancel>(session.clone()).await.unwrap());
    let snap = wait_for(&client, &id, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::Idle);
    assert_eq!(
        provider
            .calls()
            .iter()
            .filter(|c| **c == Call::Cancel)
            .count(),
        2
    );
    assert_eq!(d.busy.held(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcripts_survive_a_daemon_restart_and_sessions_resume() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");

    let first = ScriptedProvider::new().turn([chunk("hello"), Step::Stop(StopReason::EndTurn)]);
    let (id, transcript) = {
        let d = daemon(SessionStore::open(&db).unwrap(), &first);
        let client = d.connect().await;
        let id = create(&client).await.id;
        let mut sub = subscribe(&client, &id, Some(0)).await;
        prompt(&client, &id, "hi").await.unwrap();
        let transcript = until(&mut sub, |u| {
            matches!(
                u,
                SessionUpdate::State {
                    state: AgentState::Done,
                    ..
                }
            )
        })
        .await;
        d.stop().await;
        (id, transcript)
    };

    // A new daemon on the same database. The provider replays history on
    // resume, which Coqo already has.
    let second = ScriptedProvider::new()
        .on_resume([AgentUpdate::AgentMessageChunk(text("replayed history"))])
        .turn([chunk("welcome back"), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open(&db).unwrap(), &second);
    let client = d.connect().await;

    let list = client
        .request::<List>(ListSessionsParams {
            workspace: Some("ws-1".into()),
            include_closed: false,
        })
        .await
        .unwrap();
    assert_eq!(list.sessions.len(), 1);
    assert_eq!(list.sessions[0].id, id);
    assert_eq!(list.sessions[0].state, AgentState::Done);

    let mut sub = subscribe(&client, &id, Some(0)).await;
    let replayed = until(&mut sub, |u| {
        matches!(
            u,
            SessionUpdate::State {
                state: AgentState::Done,
                ..
            }
        )
    })
    .await;
    assert_eq!(replayed, transcript);

    let next = prompt(&client, &id, "again").await.unwrap();
    assert_eq!(next.turn, 2);
    assert_eq!(next.seq, transcript.last().unwrap().seq + 1);
    let more = until(&mut sub, turn_ended).await;
    assert_eq!(
        second.calls()[..2],
        [
            Call::Resume("fake-1".into()),
            Call::Prompt(vec![text("again")])
        ]
    );
    assert!(
        !more.iter().any(|e| e.event
            == SessionUpdate::AgentMessageChunk {
                content: text("replayed history")
            }),
        "history replayed on resume is not recorded twice"
    );
    assert!(more.iter().any(|e| e.event
        == SessionUpdate::AgentMessageChunk {
            content: text("welcome back")
        }));
}

#[test]
fn a_turn_cut_off_by_a_crash_is_marked_interrupted() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let gate = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        chunk("working on it"),
        Step::Wait(Arc::clone(&gate)),
        Step::Stop(StopReason::EndTurn),
    ]);

    // The daemon dies mid-turn: dropping the runtime drops the turn's task.
    let id = {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let d = daemon(SessionStore::open(&db).unwrap(), &provider);
            let client = d.connect().await;
            let id = create(&client).await.id;
            let mut sub = subscribe(&client, &id, None).await;
            prompt(&client, &id, "go").await.unwrap();
            until(&mut sub, |u| {
                matches!(u, SessionUpdate::AgentMessageChunk { .. })
            })
            .await;
            id
        })
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let restarted = ScriptedProvider::new();
        let d = daemon(SessionStore::open(&db).unwrap(), &restarted);
        let client = d.connect().await;
        let snap = snapshot(&client, &id).await;
        assert_eq!(snap.info.state, AgentState::Error);
        assert!(snap.info.state_reason.unwrap().contains("interrupted"));
        assert!(!snap.running);
        assert_eq!(d.busy.held(), 0);

        let mut sub = subscribe(&client, &id, Some(snap.head - 2)).await;
        let tail = until(&mut sub, |u| matches!(u, SessionUpdate::State { .. })).await;
        assert!(matches!(
            tail[0].event,
            SessionUpdate::TurnEnded {
                turn: 1,
                stop_reason: StopReason::Interrupted,
                ..
            }
        ));

        // The session carries on with a resumed provider session.
        prompt(&client, &id, "try again").await.unwrap();
        until(&mut sub, turn_ended).await;
        assert_eq!(restarted.calls()[0], Call::Resume("fake-1".into()));
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_session_mid_turn_keeps_its_transcript() {
    let provider = ScriptedProvider::new().turn([
        chunk("started"),
        Step::Wait(Arc::new(Notify::new())),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "go").await.unwrap();
    until(&mut sub, |u| {
        matches!(u, SessionUpdate::AgentMessageChunk { .. })
    })
    .await;

    let session = SessionParams {
        session: id.clone(),
    };
    assert!(client.request::<Close>(session.clone()).await.unwrap());
    let tail = until(&mut sub, |u| *u == SessionUpdate::Closed).await;
    assert!(tail.iter().any(|e| matches!(
        e.event,
        SessionUpdate::TurnEnded {
            stop_reason: StopReason::Cancelled,
            ..
        }
    )));
    assert!(!client.request::<Close>(session.clone()).await.unwrap());
    assert!(provider.calls().contains(&Call::Close));
    assert_eq!(d.busy.held(), 0);

    let err = prompt(&client, &id, "more").await.unwrap_err();
    assert_eq!(app_error(err), app_codes::SESSION_CLOSED);
    let snap = snapshot(&client, &id).await;
    assert!(snap.info.closed);
    assert_eq!(snap.info.state, AgentState::Idle);
    let open = client
        .request::<List>(ListSessionsParams::default())
        .await
        .unwrap();
    assert!(open.sessions.is_empty());
}

/// A client that sees a turn's `turn_ended` can prompt at once: the turn
/// stops counting as running before the update goes out, and a prompt
/// refused as busy means the turn's end hasn't been sent yet (#1139).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_sent_on_turn_ended_is_not_busy() {
    let provider = ScriptedProvider::new()
        .turn([chunk("one")])
        .turn([chunk("two")])
        .turn([chunk("three")]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    for t in ["one", "two", "three"] {
        prompt(&client, &id, t).await.unwrap();
        until(&mut sub, turn_ended).await;
    }
    // A turn still running refuses a prompt as busy.
    let wait = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        Step::Wait(Arc::clone(&wait)),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "go").await.unwrap();
    let err = prompt(&client, &id, "more").await.unwrap_err();
    assert_eq!(app_error(err), app_codes::SESSION_BUSY);
    wait.notify_one();
    until(&mut sub, turn_ended).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_reported_states_and_failures() {
    let provider = ScriptedProvider::new()
        .turn([
            Step::State(AgentState::NeedsInput, Some("which file?".into())),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([Step::Fail("adapter crashed".into())]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;

    prompt(&client, &id, "edit it").await.unwrap();
    let snap = wait_for(&client, &id, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::NeedsInput);
    assert_eq!(snap.info.state_reason.as_deref(), Some("which file?"));

    prompt(&client, &id, "main.rs").await.unwrap();
    let snap = wait_for(&client, &id, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::Error);
    assert_eq!(snap.info.state_reason.as_deref(), Some("adapter crashed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_that_cannot_start_fails_create() {
    let provider = ScriptedProvider::new().fail_start(ProviderError::AuthRequired(
        "run `claude` and `/login`".into(),
    ));
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;

    let err = client
        .request::<Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: "/work/app".into(),
            workspace: None,
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap_err();
    assert_eq!(app_error(err), app_codes::AUTH_REQUIRED);
    let all = client
        .request::<List>(ListSessionsParams {
            workspace: None,
            include_closed: true,
        })
        .await
        .unwrap();
    assert_eq!(all.sessions.len(), 1);
    assert!(all.sessions[0].closed);
    assert_eq!(all.sessions[0].state, AgentState::Error);

    for (provider, cwd, code) in [
        ("nope", "/work/app", app_codes::UNKNOWN_PROVIDER),
        ("fake", "relative", codes::INVALID_PARAMS),
    ] {
        let err = client
            .request::<Create>(CreateSessionParams {
                provider: provider.into(),
                cwd: cwd.into(),
                workspace: None,
                title: None,
                mode: None,
                from: None,
                parent: None,
            })
            .await
            .unwrap_err();
        assert_eq!(app_error(err), code);
    }
    let err = client
        .request::<Get>(SessionParams {
            session: SessionId("missing".into()),
        })
        .await
        .unwrap_err();
    assert_eq!(app_error(err), app_codes::UNKNOWN_SESSION);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manager_shutdown_interrupts_running_turns() {
    let provider = ScriptedProvider::new().turn([
        Step::Wait(Arc::new(Notify::new())),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    prompt(&client, &id, "go").await.unwrap();
    assert_eq!(d.busy.held(), 1);
    d.manager.shutdown().await;
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::Error);
    assert!(!snap.running);
    assert_eq!(d.busy.held(), 0);
}

/// #293: an idle session's provider can still report after shutdown (an
/// ACP agent's `available_commands_update` follows `session/new`). Once
/// `shutdown` returns nothing is recorded, so a new daemon on the same
/// database does not hand out a seq the old one also wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_recorded_after_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let first = ScriptedProvider::new();
    let d = daemon(SessionStore::open(&db).unwrap(), &first);
    let client = d.connect().await;
    let id = create(&client).await.id;
    d.manager.shutdown().await;

    // The next daemon reads the head while the old agent is still talking.
    let second = ScriptedProvider::new();
    let next = daemon(SessionStore::open(&db).unwrap(), &second);
    let head = next.manager.snapshot(&id).unwrap().head;
    let late = first.events().pop().unwrap();
    late.update(AgentUpdate::AgentMessageChunk(text("late")));
    late.report_state(AgentState::Working, None);
    assert_eq!(d.manager.snapshot(&id).unwrap().head, head);

    let next_client = next.connect().await;
    let result = prompt(&next_client, &id, "again").await.unwrap();
    assert_eq!(result.seq, head + 1);
}

/// Workspace `ws-rules` with one root, as the workspace service stores it.
fn add_workspace(db: &std::path::Path, root: &std::path::Path) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute(
        "INSERT INTO workspaces (id, name, created_at, last_opened_at)
         VALUES ('ws-rules', 'app', 0, 0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO workspace_roots (workspace, root_id, position, path, name)
         VALUES ('ws-rules', 1, 0, ?1, 'app')",
        [root.to_string_lossy()],
    )
    .unwrap();
}

/// A permission request to run `command`, as an ACP agent sends it.
fn run(id: &str, command: &str) -> Step {
    Step::Permission(PermissionAsk {
        title: format!("`{command}`"),
        tool_call: Some(ToolCallUpdate {
            id: ToolCallId(id.into()),
            kind: Some(ToolKind::Execute),
            raw_input: Some(serde_json::json!({ "command": command })),
            ..ToolCallUpdate::default()
        }),
        options: ask("").options,
        questions: Vec::new(),
    })
}

async fn create_in(client: &Client, root: &std::path::Path) -> SessionId {
    client
        .request::<Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: root.to_string_lossy().into_owned(),
            workspace: Some("ws-rules".into()),
            title: None,
            mode: None,
            from: None,
            parent: None,
        })
        .await
        .unwrap()
        .id
}

async fn rules_of(client: &Client) -> Vec<PermissionRule> {
    client
        .request::<PermissionRules>(WorkspaceRulesParams {
            workspace: "ws-rules".into(),
        })
        .await
        .unwrap()
}

fn allow_once() -> PermissionOutcome {
    PermissionOutcome::Selected {
        option_id: "allow-once".into(),
    }
}

fn reject() -> PermissionOutcome {
    PermissionOutcome::Selected {
        option_id: "reject".into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remembered_rules_answer_matching_requests_and_survive_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let db = tmp.path().join("coqo.db");
    let store = SessionStore::open(&db).unwrap();
    add_workspace(&db, &root);

    let stop = || Step::Stop(StopReason::EndTurn);
    let provider = ScriptedProvider::new()
        .turn([run("t1", "cargo test -p shop"), stop()])
        .turn([run("t2", "cargo test"), stop()])
        .turn([run("t3", "cargo build"), stop()])
        .turn([run("t4", "cargo test; rm -rf /"), stop()]);
    let rule = {
        let d = daemon(store, &provider);
        let client = d.connect().await;
        let id = create_in(&client, &root).await;
        let mut sub = subscribe(&client, &id, Some(0)).await;

        // Asked, with the rule "remember" would create.
        prompt(&client, &id, "test").await.unwrap();
        let events = until(&mut sub, |u| {
            matches!(u, SessionUpdate::PermissionRequested(_))
        })
        .await;
        let SessionUpdate::PermissionRequested(request) = &events.last().unwrap().event else {
            unreachable!()
        };
        assert_eq!(
            request.suggested_rule,
            Some(PermissionRuleSpec {
                tool: ToolKind::Execute,
                pattern: "cargo test".into(),
            })
        );
        wait_for(&client, &id, |s| {
            s.info.state == AgentState::NeedsPermission
        })
        .await;
        client
            .request::<RespondPermission>(RespondPermissionParams {
                session: id.clone(),
                request_id: request.id,
                outcome: allow_once(),
                remember: true,
            })
            .await
            .unwrap();
        let events = until(&mut sub, turn_ended).await;
        let remembered = events
            .iter()
            .find_map(|e| match &e.event {
                SessionUpdate::PermissionResolved { remembered, .. } => remembered.clone(),
                _ => None,
            })
            .expect("the answer says which rule it created");
        assert_eq!(
            (
                remembered.tool,
                remembered.pattern.as_str(),
                remembered.decision
            ),
            (ToolKind::Execute, "cargo test", RuleDecision::Allow)
        );
        assert_eq!(rules_of(&client).await, std::slice::from_ref(&remembered));

        // The next matching request is answered by the rule: never pending.
        prompt(&client, &id, "test again").await.unwrap();
        let events = until(&mut sub, turn_ended).await;
        let kinds: Vec<_> = events.iter().map(|e| kind(&e.event)).collect();
        assert!(
            kinds
                .windows(2)
                .any(|w| w == ["permission_requested", "permission_resolved"]),
            "{kinds:?}"
        );
        assert!(events.iter().any(|e| matches!(
            &e.event,
            SessionUpdate::PermissionResolved { by_rule: Some(r), outcome, .. }
                if r.id == remembered.id && *outcome == allow_once()
        )));
        assert!(
            !events.iter().any(|e| matches!(
                e.event,
                SessionUpdate::State {
                    state: AgentState::NeedsPermission,
                    ..
                }
            )),
            "no needs_permission for a rule's answer"
        );

        // Anything else is still asked: another command, or one a rule may
        // not answer (which has no suggestion either).
        for command in ["cargo build", "cargo test; rm -rf /"] {
            prompt(&client, &id, command).await.unwrap();
            let events = until(&mut sub, |u| {
                matches!(u, SessionUpdate::PermissionRequested(_))
            })
            .await;
            let SessionUpdate::PermissionRequested(request) = &events.last().unwrap().event else {
                unreachable!()
            };
            assert_eq!(
                request.suggested_rule.is_some(),
                command == "cargo build",
                "{command}"
            );
            wait_for(&client, &id, |s| {
                s.info.state == AgentState::NeedsPermission
            })
            .await;
            let bad = client
                .request::<RespondPermission>(RespondPermissionParams {
                    session: id.clone(),
                    request_id: request.id,
                    outcome: PermissionOutcome::Cancelled,
                    remember: true,
                })
                .await
                .unwrap_err();
            assert_eq!(app_error(bad), codes::INVALID_PARAMS);
            client
                .request::<RespondPermission>(RespondPermissionParams {
                    session: id.clone(),
                    request_id: request.id,
                    outcome: reject(),
                    remember: false,
                })
                .await
                .unwrap();
            until(&mut sub, turn_ended).await;
        }
        assert_eq!(
            provider.outcomes(),
            [allow_once(), allow_once(), reject(), reject()]
        );
        remembered
    };

    // A new daemon on the same database still has the rule.
    let provider = ScriptedProvider::new()
        .turn([run("t1", "cargo test --release"), stop()])
        .turn([run("t2", "cargo test"), stop()]);
    let d = daemon(SessionStore::open(&db).unwrap(), &provider);
    let client = d.connect().await;
    assert_eq!(rules_of(&client).await, std::slice::from_ref(&rule));
    let id = create_in(&client, &root).await;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "test").await.unwrap();
    until(&mut sub, turn_ended).await;
    assert_eq!(provider.outcomes(), [allow_once()]);

    // Deleted, it asks again.
    let deleted = client
        .request::<DeletePermissionRule>(RuleParams { id: rule.id })
        .await
        .unwrap();
    assert!(deleted);
    assert!(rules_of(&client).await.is_empty());
    prompt(&client, &id, "test").await.unwrap();
    wait_for(&client, &id, |s| {
        s.info.state == AgentState::NeedsPermission
    })
    .await;
}

/// A permission request for the `coqo-editor` tool `tool`, as an agent
/// whose provider says which MCP tool a call is to sends it (Claude Code's,
/// #1051): the call says it, the request refers to the call.
fn mcp_call(id: &str, tool: &str) -> [Step; 2] {
    let mcp = McpToolRef {
        server: "coqo-editor".into(),
        tool: tool.into(),
    };
    let call = ToolCall {
        id: ToolCallId(id.into()),
        title: tool.into(),
        name: Some(tool.into()),
        mcp: Some(mcp),
        kind: ToolKind::Other,
        ..ToolCall::default()
    };
    let mut ask = ask(tool);
    ask.tool_call = Some(ToolCallUpdate {
        id: ToolCallId(id.into()),
        ..ToolCallUpdate::default()
    });
    [
        Step::Update(AgentUpdate::ToolCall(call)),
        Step::Permission(ask),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_orchestrators_read_only_tools_are_allowed_without_asking() {
    // ADR 0057: reading the team never asks, and neither does the harness
    // for the two tools that ask the user themselves (#991); every other
    // MCP tool does.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let db = tmp.path().join("coqo.db");
    let store = SessionStore::open(&db).unwrap();
    add_workspace(&db, &root);
    let stop = || Step::Stop(StopReason::EndTurn);
    let mut read = Vec::new();
    let tools = [
        "list_projects",
        "list_agents",
        "agent_status",
        "start_agent",
        "send_to_agent",
    ];
    for (i, tool) in tools.into_iter().enumerate() {
        read.extend(mcp_call(&format!("r{i}"), tool));
    }
    read.push(stop());
    let provider = ScriptedProvider::new().turn(read).turn(
        mcp_call("w1", "create_worktree")
            .into_iter()
            .chain([stop()]),
    );
    let d = daemon(store, &provider);
    let client = d.connect().await;
    let id = create_in(&client, &root).await;
    let mut sub = subscribe(&client, &id, Some(0)).await;

    prompt(&client, &id, "who is working?").await.unwrap();
    let events = until(&mut sub, turn_ended).await;
    assert!(
        !events.iter().any(|e| matches!(
            e.event,
            SessionUpdate::PermissionRequested(_)
                | SessionUpdate::State {
                    state: AgentState::NeedsPermission,
                    ..
                }
        )),
        "no card and no needs_permission: {:?}",
        events.iter().map(|e| kind(&e.event)).collect::<Vec<_>>()
    );
    assert_eq!(provider.outcomes(), vec![allow_once(); tools.len()]);

    prompt(&client, &id, "make a worktree").await.unwrap();
    wait_for(&client, &id, |s| {
        s.info.state == AgentState::NeedsPermission
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_doesnt_say_which_mcp_tool_it_calls_is_asked() {
    // #1051: a plain ACP agent's request for `start_agent` names the tool
    // only in its own words, so it is asked like any MCP tool (the daemon's
    // own card comes after it).
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let db = tmp.path().join("coqo.db");
    let store = SessionStore::open(&db).unwrap();
    add_workspace(&db, &root);
    let [Step::Update(AgentUpdate::ToolCall(mut call)), ask] = mcp_call("p1", "start_agent") else {
        unreachable!()
    };
    call.mcp = None;
    call.name = Some("coqo-editor__start_agent".into());
    let provider = ScriptedProvider::new().turn([Step::Update(AgentUpdate::ToolCall(call)), ask]);
    let d = daemon(store, &provider);
    let client = d.connect().await;
    let id = create_in(&client, &root).await;
    prompt(&client, &id, "start one").await.unwrap();
    let waiting = wait_for(&client, &id, |s| {
        s.info.state == AgentState::NeedsPermission
    })
    .await;
    assert_eq!(waiting.pending_permissions.len(), 1);
}

/// The options a daemon card offers in these tests.
fn daemon_ask() -> PermissionAsk {
    let option = |id: &str, kind| PermissionOption {
        id: id.into(),
        name: id.into(),
        kind,
    };
    PermissionAsk {
        title: "Start an agent in app · main".into(),
        tool_call: None,
        options: vec![
            option("allow_once", PermissionOptionKind::AllowOnce),
            option("reject_once", PermissionOptionKind::RejectOnce),
        ],
        questions: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_asks_in_a_chat_like_an_agent_does() {
    // ADR 0057 (#991): `SessionManager::ask` shows a permission card in the
    // chat, the session waits, and the answer comes back to the daemon.
    let provider = ScriptedProvider::new();
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    let detail = PermissionDetail {
        subject: Some("app · main".into()),
        text: Some("Split the parser".into()),
        body: Some("Move the lexer into its own module.".into()),
    };

    let manager = d.manager.clone();
    let (asked_id, asked_detail) = (id.clone(), detail.clone());
    let asking = tokio::spawn(async move {
        manager
            .ask(&asked_id, daemon_ask(), Some(asked_detail))
            .await
    });
    let events = until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let Some(SessionUpdate::PermissionRequested(request)) = events.last().map(|e| &e.event) else {
        panic!("no card: {events:?}");
    };
    assert_eq!(request.title, "Start an agent in app · main");
    assert_eq!(request.detail.as_ref(), Some(&detail));
    assert_eq!(request.suggested_rule, None, "never remembered as a rule");
    let waiting = wait_for(&client, &id, |s| {
        s.info.state == AgentState::NeedsPermission
    })
    .await;
    assert_eq!(waiting.pending_permissions.len(), 1);
    client
        .request::<RespondPermission>(RespondPermissionParams {
            session: id.clone(),
            request_id: request.id,
            outcome: PermissionOutcome::Selected {
                option_id: "allow_once".into(),
            },
            remember: false,
        })
        .await
        .unwrap();
    let outcome = tokio::time::timeout(TIMEOUT, asking)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        outcome,
        PermissionOutcome::Selected {
            option_id: "allow_once".into()
        }
    );
    // Outside a turn, the session is back where it was, not `working`.
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Idle);
    assert!(provider.outcomes().is_empty(), "the agent was never asked");

    // Taken back when the asker gives up: the card closes, the wait ends.
    let manager = d.manager.clone();
    let asked_id = id.clone();
    let asking = tokio::spawn(async move { manager.ask(&asked_id, daemon_ask(), None).await });
    until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    asking.abort();
    until(&mut sub, |u| {
        matches!(
            u,
            SessionUpdate::PermissionResolved {
                outcome: PermissionOutcome::Cancelled,
                ..
            }
        )
    })
    .await;
    let after = wait_for(&client, &id, |s| s.info.state == AgentState::Idle).await;
    assert!(after.pending_permissions.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_status_and_actions_over_the_protocol() {
    let install = ProviderAction {
        id: "install".into(),
        label: "Install the adapter".into(),
        description: None,
        run: ProviderActionRun::Daemon,
    };
    let sign_in = ProviderAction {
        id: "sign-in".into(),
        label: "Open `claude` in a terminal".into(),
        description: None,
        run: ProviderActionRun::Terminal {
            program: "/usr/bin/claude".into(),
            args: vec![],
        },
    };
    let provider = ScriptedProvider::new()
        .status(ProviderStatus {
            ready: false,
            message: Some("The adapter isn't installed".into()),
            actions: vec![install],
            sign_in: Some(sign_in.clone()),
        })
        .action(
            "install",
            Some(ProviderStatus {
                sign_in: Some(sign_in),
                ..ProviderStatus::ready()
            }),
        );
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;

    let listed = client.request::<Providers>(()).await.unwrap();
    assert!(!listed[0].available, "not set up: not available");
    assert_eq!(listed[0].status.as_ref().unwrap().actions[0].id, "install");

    let info = client
        .request::<RunAction>(RunActionParams::setup("fake", "install"))
        .await
        .unwrap();
    assert!(info.available);
    assert!(info.status.unwrap().ready);
    assert_eq!(
        provider.calls(),
        [Call::RunAction(ActionRequest::new("install"))]
    );
    assert_eq!(d.busy.held(), 0);

    for (provider, action, code) in [
        ("fake", "nope", app_codes::UNSUPPORTED),
        ("nope", "install", app_codes::UNKNOWN_PROVIDER),
    ] {
        let err = client
            .request::<RunAction>(RunActionParams::setup(provider, action))
            .await
            .unwrap_err();
        assert_eq!(app_error(err), code);
    }
}

async fn set_status(
    client: &Client,
    id: &SessionId,
    status: &str,
    state: Option<StatusState>,
    progress: Option<(u64, u64)>,
) -> Result<SessionInfo, ProtocolError> {
    client
        .request::<SetStatus>(SetStatusParams {
            session: id.clone(),
            status: status.into(),
            state,
            progress: progress.map(|(current, total)| StatusProgress { current, total }),
        })
        .await
}

/// The next `sessions/changes` event of session `id`.
async fn next_change(changes: &mut Subscription<Changes>, id: &SessionId) -> SessionInfo {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let change = changes.next().await.expect("open").expect("ok").event;
            if &change.id == id {
                return change;
            }
        }
    })
    .await
    .expect("a change in time")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agents_status_follows_its_turns() {
    let go = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([Step::Wait(Arc::clone(&go)), Step::Stop(StopReason::EndTurn)])
        .turn([
            Step::Wait(Arc::clone(&resume)),
            Step::Stop(StopReason::EndTurn),
        ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let created = create(&client).await;
    let id = created.id.clone();
    assert_eq!(created.state_since, Some(created.created_at));
    assert!(created.status.is_none());
    let head = client
        .request::<List>(ListSessionsParams::default())
        .await
        .unwrap()
        .seq;
    let mut changes = client
        .subscribe::<Changes>(ChangesParams::default(), Some(head))
        .await
        .unwrap();

    // Between turns a status is just text; the state stays.
    let info = set_status(&client, &id, "  Reading\nthe code ", None, None)
        .await
        .unwrap();
    assert_eq!(info.state, AgentState::Idle);
    let status = info.status.clone().unwrap();
    assert_eq!(status.text, "Reading the code");
    assert_eq!((status.turn, status.progress), (None, None));
    assert_eq!(next_change(&mut changes, &id).await, info);

    // A turn clears it; during the turn the agent reports progress.
    prompt(&client, &id, "fix the tests").await.unwrap();
    let working = next_change(&mut changes, &id).await;
    assert_eq!(working.state, AgentState::Working);
    assert!(working.status.is_none(), "{working:?}");
    assert!(working.state_since >= created.state_since);
    let info = set_status(&client, &id, "Running the tests", None, Some((7, 5)))
        .await
        .unwrap();
    let status = info.status.clone().unwrap();
    assert_eq!(
        status.progress,
        Some(StatusProgress {
            current: 5,
            total: 5
        }),
        "current is capped"
    );
    assert_eq!(status.turn, Some(1));
    assert_eq!(next_change(&mut changes, &id).await, info);
    // The same again changes nothing and keeps its time.
    let again = set_status(&client, &id, "Running the tests", None, Some((5, 5)))
        .await
        .unwrap();
    assert_eq!(again, info);
    // Blocked: the status is the reason, recorded in the transcript too.
    let blocked = set_status(
        &client,
        &id,
        "Need DATABASE_URL",
        Some(StatusState::Blocked),
        None,
    )
    .await
    .unwrap();
    assert_eq!(blocked.state, AgentState::Blocked);
    assert_eq!(blocked.state_reason.as_deref(), Some("Need DATABASE_URL"));
    assert!(blocked.state_since >= working.state_since);
    assert_eq!(next_change(&mut changes, &id).await, blocked);
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info, blocked);
    let mut sub = subscribe(&client, &id, Some(snap.head - 1)).await;
    let last = until(&mut sub, |_| true).await;
    assert_eq!(
        last[0].event,
        SessionUpdate::State {
            state: AgentState::Blocked,
            reason: Some("Need DATABASE_URL".into())
        }
    );
    // Working again, then done: the turn still runs, so it works.
    let info = set_status(&client, &id, "Retrying", Some(StatusState::Working), None)
        .await
        .unwrap();
    assert_eq!((info.state, info.state_reason), (AgentState::Working, None));
    let info = set_status(
        &client,
        &id,
        "All 12 tests pass",
        Some(StatusState::Done),
        None,
    )
    .await
    .unwrap();
    assert_eq!(info.state, AgentState::Working);
    go.notify_one();
    // The turn ends done, keeping the outcome.
    let snap = wait_for(&client, &id, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::Done);
    assert_eq!(
        snap.info.status.as_ref().map(|s| s.text.as_str()),
        Some("All 12 tests pass")
    );

    // A plain status does not outlive its turn.
    prompt(&client, &id, "and the docs").await.unwrap();
    wait_for(&client, &id, |s| s.running).await;
    set_status(&client, &id, "Editing README.md", None, Some((1, 3)))
        .await
        .unwrap();
    resume.notify_one();
    let snap = wait_for(&client, &id, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::Done);
    assert!(snap.info.status.is_none(), "{:?}", snap.info.status);

    // A daemon feature's report (a question, #73).
    let asked = d
        .manager
        .report_state(&id, AgentState::NeedsInput, Some("Which DB?".into()))
        .unwrap();
    assert_eq!(asked.state, AgentState::NeedsInput);
    assert_eq!(asked.state_reason.as_deref(), Some("Which DB?"));

    // Bad statuses.
    for (status, progress) in [(" \n", None), ("ok", Some((0, 0)))] {
        let err = set_status(&client, &id, status, None, progress)
            .await
            .unwrap_err();
        assert_eq!(app_error(err), codes::INVALID_PARAMS, "{status:?}");
    }
    let err = set_status(&client, &SessionId("nope".into()), "x", None, None)
        .await
        .unwrap_err();
    assert_eq!(app_error(err), app_codes::UNKNOWN_SESSION);
    client
        .request::<Close>(SessionParams {
            session: id.clone(),
        })
        .await
        .unwrap();
    let err = set_status(&client, &id, "x", None, None).await.unwrap_err();
    assert_eq!(app_error(err), app_codes::SESSION_CLOSED);
    assert_eq!(d.busy.held(), 0);
}

fn current(snap: &SessionSnapshot, id: &str) -> ConfigValue {
    snap.config_options
        .iter()
        .find(|o| o.id == id)
        .unwrap_or_else(|| panic!("no option {id}: {:?}", snap.config_options))
        .value()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_options_are_set_and_kept_across_a_daemon_restart() {
    use coqo_agents::testing::{test_config_options, test_modes};

    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let set = |id: &SessionId, config_id: &str, value: ConfigValue| SetConfigOptionParams {
        session: id.clone(),
        config_id: config_id.into(),
        value,
    };
    let start = [
        AgentUpdate::Modes(test_modes()),
        AgentUpdate::ConfigOptions(test_config_options()),
    ];
    let first = ScriptedProvider::new().on_start(start.clone());
    let id = {
        let d = daemon(SessionStore::open(&db).unwrap(), &first);
        let client = d.connect().await;
        let id = create(&client).await.id;
        let snap = snapshot(&client, &id).await;
        let ids: Vec<_> = snap.config_options.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["model", "effort", "fast"], "the agent's order");

        for (config_id, value) in [
            ("model", ConfigValue::Value("sonnet".into())),
            ("effort", ConfigValue::Value("high".into())),
            ("fast", ConfigValue::Boolean(true)),
        ] {
            client
                .request::<SetConfigOption>(set(&id, config_id, value))
                .await
                .unwrap();
        }
        let snap = snapshot(&client, &id).await;
        assert_eq!(current(&snap, "model"), ConfigValue::Value("sonnet".into()));
        assert_eq!(current(&snap, "effort"), ConfigValue::Value("high".into()));
        assert_eq!(current(&snap, "fast"), ConfigValue::Boolean(true));
        assert!(first.calls().contains(&Call::SetConfigOption(
            "effort".into(),
            ConfigValue::Value("high".into())
        )));

        // Unknown options, values the option doesn't take and the wrong
        // type are refused before they reach the agent.
        for (config_id, value) in [
            ("nope", ConfigValue::Boolean(true)),
            ("model", ConfigValue::Value("gpt".into())),
            ("fast", ConfigValue::Value("on".into())),
        ] {
            let err = client
                .request::<SetConfigOption>(set(&id, config_id, value))
                .await
                .unwrap_err();
            assert_eq!(app_error(err), codes::INVALID_PARAMS);
        }
        let sets = first
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::SetConfigOption(..)))
            .count();
        assert_eq!(sets, 3);
        id
    };

    // A new daemon: the resume carries the chosen values, and an agent
    // that kept them changes nothing.
    let second = ScriptedProvider::new().on_start(start);
    let d = daemon(SessionStore::open(&db).unwrap(), &second);
    let client = d.connect().await;
    let head = snapshot(&client, &id).await.head;
    prompt(&client, &id, "hi").await.unwrap();
    let snap = wait_for(&client, &id, |s| s.info.state == AgentState::Done).await;
    let resumed = second.resume_options();
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0], snap.config_options);
    assert_eq!(current(&snap, "effort"), ConfigValue::Value("high".into()));
    let mut sub = subscribe(&client, &id, Some(head)).await;
    let after = until(&mut sub, turn_ended).await;
    assert!(
        !after
            .iter()
            .any(|u| matches!(u.event, SessionUpdate::ConfigOptions { .. })),
        "{after:?}"
    );
}

async fn rename(
    client: &Client,
    id: &SessionId,
    title: &str,
) -> Result<SessionInfo, ProtocolError> {
    client
        .request::<Rename>(RenameParams {
            session: id.clone(),
            title: title.into(),
        })
        .await
}

async fn listed_title(client: &Client, id: &SessionId) -> Option<String> {
    let list = client
        .request::<List>(ListSessionsParams {
            workspace: Some("ws-1".into()),
            include_closed: true,
        })
        .await
        .unwrap();
    list.sessions
        .into_iter()
        .find(|s| &s.id == id)
        .expect("listed")
        .title
}

/// Prompts and waits for the turn to end.
async fn turn(client: &Client, sub: &mut Subscription<Updates>, id: &SessionId, t: &str) {
    prompt(client, id, t).await.unwrap();
    until(sub, turn_ended).await;
}

/// Waits for a `sessions/changes` event of session `id` with title `title`.
async fn titled(changes: &mut Subscription<Changes>, id: &SessionId, title: &str) {
    while next_change(changes, id).await.title.as_deref() != Some(title) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn titles_come_from_the_first_prompt_the_agent_and_the_user() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let title = |t: &str| Step::Update(AgentUpdate::Title(t.into()));
    let first = ScriptedProvider::new()
        .turn([chunk("on it"), Step::Stop(StopReason::EndTurn)])
        .turn([title("  Flaky\nIT fix "), Step::Stop(StopReason::EndTurn)])
        .turn([
            title("The agent's later title"),
            Step::Stop(StopReason::EndTurn),
        ]);
    let id = {
        let d = daemon(SessionStore::open(&db).unwrap(), &first);
        let client = d.connect().await;
        let created = client
            .request::<Create>(CreateSessionParams {
                provider: "fake".into(),
                cwd: "/work/app".into(),
                workspace: Some("ws-1".into()),
                title: None,
                mode: None,
                from: None,
                parent: None,
            })
            .await
            .unwrap();
        let id = created.id;
        assert_eq!(created.title, None, "untitled until the first prompt");
        let mut changes = client
            .subscribe::<Changes>(ChangesParams::default(), None)
            .await
            .unwrap();
        let mut sub = subscribe(&client, &id, Some(0)).await;

        // The first prompt titles it, on `sessions/changes` too (the sidebar
        // shows it without opening the chat).
        turn(
            &client,
            &mut sub,
            &id,
            "## Fix the **flaky** OrderControllerIT\n\nIt fails on CI about once a day.",
        )
        .await;
        let derived = "Fix the flaky OrderControllerIT";
        assert_eq!(listed_title(&client, &id).await.as_deref(), Some(derived));
        titled(&mut changes, &id, derived).await;

        // The agent's own title replaces the derived one; it is not part of
        // the transcript.
        turn(&client, &mut sub, &id, "and the other one").await;
        assert_eq!(
            listed_title(&client, &id).await.as_deref(),
            Some("Flaky IT fix")
        );
        let transcript = until(&mut subscribe(&client, &id, Some(0)).await, |u| {
            matches!(u, SessionUpdate::TurnEnded { turn: 2, .. })
        })
        .await;
        assert!(transcript.iter().all(|u| kind(&u.event) != "title"));

        // The user's title wins over the agent's, from then on.
        let renamed = rename(&client, &id, "  Volume\n discount ").await.unwrap();
        assert_eq!(renamed.title.as_deref(), Some("Volume discount"));
        titled(&mut changes, &id, "Volume discount").await;
        turn(&client, &mut sub, &id, "one more").await;
        assert_eq!(
            listed_title(&client, &id).await.as_deref(),
            Some("Volume discount")
        );

        let bad = rename(&client, &id, " \n ").await.unwrap_err();
        assert_eq!(app_error(bad), codes::INVALID_PARAMS);
        let unknown = rename(&client, &SessionId("nope".into()), "x")
            .await
            .unwrap_err();
        assert_eq!(app_error(unknown), app_codes::UNKNOWN_SESSION);
        d.stop().await;
        id
    };

    // After a restart the user's title is kept, even when the resumed agent
    // reports its own again.
    let second = ScriptedProvider::new()
        .on_resume([AgentUpdate::Title("Resumed title".into())])
        .turn([Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open(&db).unwrap(), &second);
    let client = d.connect().await;
    assert_eq!(
        listed_title(&client, &id).await.as_deref(),
        Some("Volume discount")
    );
    let mut sub = subscribe(&client, &id, None).await;
    turn(&client, &mut sub, &id, "back again").await;
    assert_eq!(second.calls()[0], Call::Resume("fake-1".into()));
    assert_eq!(
        listed_title(&client, &id).await.as_deref(),
        Some("Volume discount")
    );

    // A closed chat can be renamed too.
    client
        .request::<Close>(SessionParams {
            session: id.clone(),
        })
        .await
        .unwrap();
    let renamed = rename(&client, &id, "Volume discount, done").await.unwrap();
    assert!(renamed.closed);
    assert_eq!(
        listed_title(&client, &id).await.as_deref(),
        Some("Volume discount, done")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_title_given_at_create_is_the_users() {
    let provider = ScriptedProvider::new().turn([
        Step::Update(AgentUpdate::Title("Agent title".into())),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    turn(&client, &mut sub, &id, "Something else entirely").await;
    assert_eq!(listed_title(&client, &id).await.as_deref(), Some("Test"));
}

// ---- resume, new chats with context, forks, retry, reopen (#67) -------------------

/// A session with one finished turn ("first" → "one"), on a daemon over
/// `db` that is then dropped (a daemon restart).
async fn one_turn(db: &std::path::Path) -> SessionId {
    let first = ScriptedProvider::new().turn([chunk("one"), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open(db).unwrap(), &first);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    turn(&client, &mut sub, &id, "first").await;
    d.stop().await;
    id
}

/// The whole transcript of `id`.
async fn transcript(client: &Client, id: &SessionId) -> Vec<SessionUpdate> {
    let head = snapshot(client, id).await.head;
    let mut sub = subscribe(client, id, Some(0)).await;
    let mut out = Vec::new();
    while (out.len() as u64) < head {
        let item = tokio::time::timeout(TIMEOUT, sub.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        out.push(item.event);
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_the_agent_cant_resume_is_ended_not_restarted() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let id = one_turn(&db).await;

    // The agent can't be reached: the prompt fails, and the next one tries
    // again.
    let down = ScriptedProvider::new().fail_resume(ProviderError::Failed("spawn failed".into()));
    {
        let d = daemon(SessionStore::open(&db).unwrap(), &down);
        let client = d.connect().await;
        let e = prompt(&client, &id, "second").await.unwrap_err();
        assert_eq!(app_error(e), app_codes::PROVIDER_ERROR);
        assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Done);
        d.stop().await;
    }
    assert_eq!(down.calls(), [Call::Resume("fake-1".into())]);

    // The agent no longer has the session: it ends, rather than start a
    // new agent session that knows nothing of the transcript.
    let lost =
        ScriptedProvider::new().fail_resume(ProviderError::SessionLost("Session not found".into()));
    let d = daemon(SessionStore::open(&db).unwrap(), &lost);
    let client = d.connect().await;
    let mut changes = client
        .subscribe::<Changes>(ChangesParams { workspace: None }, None)
        .await
        .unwrap();
    let e = prompt(&client, &id, "second").await.unwrap_err();
    assert_eq!(app_error(e), app_codes::SESSION_ENDED);
    assert_eq!(lost.calls(), [Call::Resume("fake-1".into())]);
    // The resume first said the editor tools are not connected yet.
    let mut info = next_change(&mut changes, &id).await;
    if info.state != AgentState::Error {
        assert_eq!(
            info.editor_tools,
            Some(EditorTools::Disconnected),
            "{info:?}"
        );
        info = next_change(&mut changes, &id).await;
    }
    assert_eq!(info.state, AgentState::Error);
    assert_eq!(
        info.state_reason.as_deref(),
        Some("Can't resume: Session not found")
    );
    let all = transcript(&client, &id).await;
    assert!(all.contains(&SessionUpdate::Ended {
        reason: "Session not found".into()
    }));
    assert!(
        !all.iter().any(
            |u| matches!(u, SessionUpdate::UserMessage { content, .. } if content == &[text("second")])
        ),
        "the refused prompt is not recorded"
    );

    // Ended for good: no more attempts.
    let e = prompt(&client, &id, "third").await.unwrap_err();
    assert_eq!(app_error(e), app_codes::SESSION_ENDED);
    assert_eq!(lost.calls().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_without_resume_ends_a_session_with_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let id = one_turn(&db).await;
    let plain = ScriptedProvider::new().capabilities(ProviderCapabilities::default());
    let d = daemon(SessionStore::open(&db).unwrap(), &plain);
    let client = d.connect().await;
    let e = prompt(&client, &id, "second").await.unwrap_err();
    assert_eq!(app_error(e), app_codes::SESSION_ENDED);
    assert!(plain.calls().is_empty(), "{:?}", plain.calls());
    // A session without turns just starts afresh.
    let fresh = create(&client).await.id;
    assert_eq!(snapshot(&client, &fresh).await.info.state, AgentState::Idle);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_chat_and_a_fork_carry_the_transcript_as_context() {
    let provider = ScriptedProvider::new()
        .turn([chunk("Looking at it."), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("Fixed."), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("ok"), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("ok"), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("ok"), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let source = create(&client).await.id;
    rename(&client, &source, "Flaky test").await.unwrap();
    let mut sub = subscribe(&client, &source, Some(0)).await;
    turn(&client, &mut sub, &source, "Fix the flaky test").await;
    let second = prompt(&client, &source, "Now run it").await.unwrap();
    // The turn's end, and the state it leaves (recorded after it): a chat
    // started in between takes the transcript through the turn's end only.
    until(&mut sub, turn_ended).await;
    until(&mut sub, |u| {
        matches!(
            u,
            SessionUpdate::State {
                state: AgentState::Done,
                ..
            }
        )
    })
    .await;

    let start = |through: Option<u64>| CreateSessionParams {
        provider: "fake".into(),
        cwd: "/work/app".into(),
        workspace: Some("ws-1".into()),
        title: None,
        mode: None,
        from: Some(StartFrom {
            session: source.clone(),
            through,
        }),
        parent: None,
    };
    let prompts = |p: &ScriptedProvider| -> Vec<Vec<ContentBlock>> {
        p.calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Prompt(content) => Some(content),
                _ => None,
            })
            .collect()
    };

    // All of it: the new chat takes the title, and its first prompt (only)
    // carries the transcript.
    let new = client.request::<Create>(start(None)).await.unwrap();
    assert_eq!(new.title.as_deref(), Some("Flaky test"));
    let head = snapshot(&client, &source).await.head;
    assert_eq!(
        transcript(&client, &new.id).await[0],
        SessionUpdate::StartedFrom(SessionOrigin {
            session: source.clone(),
            title: Some("Flaky test".into()),
            through: head,
        })
    );
    let mut sub = subscribe(&client, &new.id, Some(1)).await;
    turn(&client, &mut sub, &new.id, "And the other one?").await;
    turn(&client, &mut sub, &new.id, "Thanks").await;
    let sent = prompts(&provider);
    let [context, asked] = &sent[2][..] else {
        panic!("{:?}", sent[2]);
    };
    assert_eq!(asked, &text("And the other one?"));
    let ContentBlock::Text { text: context } = context else {
        panic!("{context:?}");
    };
    assert!(context.starts_with("This chat continues an earlier one (\"Flaky test\")."));
    assert!(context.contains(
        "User: Fix the flaky test\n\nAssistant: Looking at it.\n\nUser: Now run it\n\nAssistant: Fixed."
    ));
    assert_eq!(sent[3], [text("Thanks")], "only the first prompt");
    // Its own transcript has the user's prompt, without the context.
    assert!(
        transcript(&client, &new.id)
            .await
            .contains(&SessionUpdate::UserMessage {
                content: vec![text("And the other one?")],
                from: None,
            })
    );

    // A fork before the second prompt leaves it out.
    let fork = client
        .request::<Create>(start(Some(second.seq - 1)))
        .await
        .unwrap();
    let mut sub = subscribe(&client, &fork.id, Some(1)).await;
    turn(&client, &mut sub, &fork.id, "Run it twice").await;
    let ContentBlock::Text { text: context } = &prompts(&provider)[4][0] else {
        panic!()
    };
    assert!(context.contains("Assistant: Looking at it.\n</earlier-chat>"));
    assert!(!context.contains("Now run it"));

    // From a session that doesn't exist: nothing is created.
    let mut bad = start(None);
    bad.from = Some(StartFrom {
        session: SessionId("nope".into()),
        through: None,
    });
    let e = client.request::<Create>(bad).await.unwrap_err();
    assert_eq!(app_error(e), app_codes::UNKNOWN_SESSION);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_sends_the_last_prompt_again() {
    let provider = ScriptedProvider::new()
        .turn([Step::Fail("overloaded".into())])
        .turn([chunk("done"), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let retry = |id: &SessionId| {
        client.request::<Retry>(SessionParams {
            session: id.clone(),
        })
    };
    let e = retry(&id).await.unwrap_err();
    assert_eq!(e.rpc().unwrap().code, codes::INVALID_PARAMS);

    let mut sub = subscribe(&client, &id, Some(0)).await;
    turn(&client, &mut sub, &id, "Fix it").await;
    let again = retry(&id).await.unwrap();
    assert_eq!(again.turn, 2);
    until(&mut sub, turn_ended).await;
    let prompts: Vec<_> = provider
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Prompt(_)))
        .collect();
    assert_eq!(
        prompts,
        [
            Call::Prompt(vec![text("Fix it")]),
            Call::Prompt(vec![text("Fix it")])
        ]
    );
}

/// A session started by another (a Home chat's child, ADR 0057) records
/// that parent: `sessions/create`, `list`, `get` and `changes` carry it,
/// and it is still there after a daemon restart. An unknown parent is
/// refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_childs_parent_is_kept_across_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let child_params = |parent: &SessionId| CreateSessionParams {
        provider: "fake".into(),
        cwd: "/work/app-feature".into(),
        workspace: Some("ws-2".into()),
        title: Some("Split the parser".into()),
        mode: None,
        from: None,
        parent: Some(parent.clone()),
    };
    let (parent, child) = {
        let d = daemon(SessionStore::open(&db).unwrap(), &ScriptedProvider::new());
        let client = d.connect().await;
        let parent = create(&client).await;
        assert_eq!(parent.parent, None);
        let mut changes = client
            .subscribe::<Changes>(ChangesParams::default(), None)
            .await
            .unwrap();
        let child = client
            .request::<Create>(child_params(&parent.id))
            .await
            .unwrap();
        assert_eq!(child.parent.as_ref(), Some(&parent.id));
        assert_eq!(
            next_change(&mut changes, &child.id).await.parent.as_ref(),
            Some(&parent.id)
        );
        assert_eq!(
            snapshot(&client, &child.id).await.info.parent.as_ref(),
            Some(&parent.id)
        );

        let unknown = client
            .request::<Create>(child_params(&SessionId("no-such-session".into())))
            .await
            .unwrap_err();
        assert_eq!(app_error(unknown), app_codes::UNKNOWN_SESSION);
        (parent.id, child.id)
    };

    let d = daemon(SessionStore::open(&db).unwrap(), &ScriptedProvider::new());
    let client = d.connect().await;
    let list = client
        .request::<List>(ListSessionsParams::default())
        .await
        .unwrap();
    // Both may have been updated in the same millisecond: compare as a set.
    let parents: std::collections::BTreeMap<_, _> = list
        .sessions
        .iter()
        .map(|s| (s.id.0.clone(), s.parent.clone()))
        .collect();
    assert_eq!(
        parents,
        [
            (child.0.clone(), Some(parent.clone())),
            (parent.0.clone(), None)
        ]
        .into()
    );
    assert_eq!(snapshot(&client, &child).await.info.parent, Some(parent));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_session_reopens_and_resumes() {
    let provider = ScriptedProvider::new()
        .turn([chunk("one"), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("two"), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    turn(&client, &mut sub, &id, "first").await;
    client
        .request::<Close>(SessionParams {
            session: id.clone(),
        })
        .await
        .unwrap();
    let e = prompt(&client, &id, "second").await.unwrap_err();
    assert_eq!(app_error(e), app_codes::SESSION_CLOSED);

    let reopen = || {
        client.request::<Reopen>(SessionParams {
            session: id.clone(),
        })
    };
    let info = reopen().await.unwrap();
    assert!(!info.closed);
    assert_eq!(listed_title(&client, &id).await.as_deref(), Some("Test"));
    let info = reopen().await.unwrap();
    assert!(!info.closed, "reopening an open session changes nothing");
    let all = transcript(&client, &id).await;
    assert_eq!(
        all.iter()
            .filter(|u| **u == SessionUpdate::Reopened)
            .count(),
        1
    );

    turn(&client, &mut sub, &id, "second").await;
    let calls = provider.calls();
    assert_eq!(
        calls[calls.len() - 2..],
        [
            Call::Resume("fake-1".into()),
            Call::Prompt(vec![text("second")])
        ]
    );
}

/// A question request, as the ACP host makes of an `AskUserQuestion` form.
fn question(text: &str, kind: AgentQuestionKind, required: bool) -> PermissionAsk {
    PermissionAsk {
        title: "Question".into(),
        tool_call: Some(ToolCallUpdate {
            id: ToolCallId("q1".into()),
            ..ToolCallUpdate::default()
        }),
        options: Vec::new(),
        questions: vec![AgentQuestion {
            id: "question_0".into(),
            header: Some("Colour".into()),
            question: text.into(),
            kind,
            options: ["Red", "Blue"]
                .iter()
                .map(|v| QuestionChoice {
                    value: (*v).into(),
                    label: (*v).into(),
                    description: None,
                    preview: None,
                })
                .collect(),
            other: true,
            required,
            anchor: None,
        }],
    }
}

async fn respond(
    client: &Client,
    id: &SessionId,
    request: PermissionRequestId,
    outcome: PermissionOutcome,
) -> Result<(), ProtocolError> {
    client
        .request::<RespondPermission>(RespondPermissionParams {
            session: id.clone(),
            request_id: request,
            outcome,
            remember: false,
        })
        .await
        .map(|_| ())
}

fn answers(picks: &[&str], text: Option<&str>) -> PermissionOutcome {
    PermissionOutcome::Answered {
        answers: vec![QuestionAnswer {
            id: "question_0".into(),
            picks: picks.iter().map(|p| (*p).to_owned()).collect(),
            text: text.map(str::to_owned),
        }],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn questions_wait_for_input_and_take_only_valid_answers() {
    let provider = ScriptedProvider::new().turn([
        Step::Permission(question(
            "Which colour?\nPick one.",
            AgentQuestionKind::Single,
            true,
        )),
        Step::Permission(question("Which colours?", AgentQuestionKind::Multi, false)),
        Step::Permission(ask("Run rm")),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, None).await;
    prompt(&client, &id, "ask me").await.unwrap();

    // A question waits for input, with the question as the reason, and keeps
    // its questions; no rule is suggested for it.
    let got = until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let SessionUpdate::PermissionRequested(single) = got.last().unwrap().event.clone() else {
        unreachable!()
    };
    assert!(single.is_question());
    assert!(single.suggested_rule.is_none());
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::NeedsInput);
    assert_eq!(
        snap.info.state_reason.as_deref(),
        Some("Waiting for your answer: Which colour?")
    );

    // Answers that don't fit the question are refused, and it still waits.
    for bad in [
        answers(&["Green"], None),
        answers(&["Red", "Blue"], None),
        answers(&[], None),
        PermissionOutcome::Answered { answers: vec![] },
        PermissionOutcome::Answered {
            answers: vec![QuestionAnswer {
                id: "question_9".into(),
                ..QuestionAnswer::default()
            }],
        },
    ] {
        let err = respond(&client, &id, single.id, bad.clone()).await;
        assert_eq!(
            app_error(err.unwrap_err()),
            codes::INVALID_PARAMS,
            "{bad:?}"
        );
    }
    let option = PermissionOutcome::Selected {
        option_id: "allow-once".into(),
    };
    assert!(respond(&client, &id, single.id, option).await.is_err());
    assert_eq!(
        snapshot(&client, &id).await.info.state,
        AgentState::NeedsInput
    );
    respond(&client, &id, single.id, answers(&["Red"], None))
        .await
        .unwrap();

    // A multi-select takes several picks and an "Other" text.
    let got = until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let SessionUpdate::PermissionRequested(multi) = got.last().unwrap().event.clone() else {
        unreachable!()
    };
    respond(
        &client,
        &id,
        multi.id,
        answers(&["Red", "Blue"], Some("Teal")),
    )
    .await
    .unwrap();

    // A plain permission can't be declined like a question.
    let got = until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let SessionUpdate::PermissionRequested(perm) = got.last().unwrap().event.clone() else {
        unreachable!()
    };
    assert_eq!(
        snapshot(&client, &id).await.info.state,
        AgentState::NeedsPermission
    );
    let err = respond(&client, &id, perm.id, PermissionOutcome::Declined).await;
    assert_eq!(app_error(err.unwrap_err()), codes::INVALID_PARAMS);
    respond(&client, &id, perm.id, allow_once()).await.unwrap();
    until(&mut sub, turn_ended).await;

    assert_eq!(
        provider.outcomes(),
        [
            answers(&["Red"], None),
            answers(&["Red", "Blue"], Some("Teal")),
            allow_once()
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_can_be_declined_or_withdrawn_by_the_agent() {
    let gate = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        Step::Permission(question("Which colour?", AgentQuestionKind::Single, false)),
        Step::AskUntil(
            question("Still there?", AgentQuestionKind::Single, false),
            Arc::clone(&gate),
        ),
        chunk("moving on"),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, None).await;
    prompt(&client, &id, "ask me").await.unwrap();

    let got = until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let SessionUpdate::PermissionRequested(first) = got.last().unwrap().event.clone() else {
        unreachable!()
    };
    respond(&client, &id, first.id, PermissionOutcome::Declined)
        .await
        .unwrap();

    // The agent takes its second question back: it resolves as cancelled and
    // the session works again.
    let got = until(&mut sub, |u| {
        matches!(u, SessionUpdate::PermissionRequested(_))
    })
    .await;
    let SessionUpdate::PermissionRequested(second) = got.last().unwrap().event.clone() else {
        unreachable!()
    };
    assert_eq!(
        snapshot(&client, &id).await.info.state,
        AgentState::NeedsInput
    );
    gate.notify_one();
    let rest = until(&mut sub, turn_ended).await;
    let events: Vec<_> = rest.iter().map(|e| e.event.clone()).collect();
    let resolved = events
        .iter()
        .position(|e| {
            *e == SessionUpdate::PermissionResolved {
                request_id: second.id,
                outcome: PermissionOutcome::Cancelled,
                by_rule: None,
                remembered: None,
            }
        })
        .expect("resolved as cancelled");
    assert!(matches!(
        events[resolved + 1],
        SessionUpdate::State {
            state: AgentState::Working,
            ..
        }
    ));
    let err = respond(&client, &id, second.id, answers(&["Red"], None)).await;
    assert!(err.is_err(), "a withdrawn question takes no answer");
    assert_eq!(
        provider.outcomes(),
        [PermissionOutcome::Declined, PermissionOutcome::Cancelled]
    );
}

#[test]
fn a_question_cut_off_by_a_restart_is_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coqo.db");
    let provider = ScriptedProvider::new()
        .turn([
            Step::State(AgentState::NeedsInput, Some("Tell me more".into())),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([
            Step::Permission(question("Which colour?", AgentQuestionKind::Single, false)),
            Step::Stop(StopReason::EndTurn),
        ]);
    let (asked, id) = {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let d = daemon(SessionStore::open(&db).unwrap(), &provider);
            let client = d.connect().await;
            // The agent says it needs input, after its turn ended.
            let asked = create(&client).await.id;
            let mut sub = subscribe(&client, &asked, None).await;
            prompt(&client, &asked, "hi").await.unwrap();
            until(&mut sub, turn_ended).await;
            let snap = snapshot(&client, &asked).await;
            assert_eq!(snap.info.state, AgentState::NeedsInput);
            // A question waits mid-turn.
            let id = create(&client).await.id;
            let mut sub = subscribe(&client, &id, None).await;
            prompt(&client, &id, "ask me").await.unwrap();
            until(&mut sub, |u| {
                matches!(u, SessionUpdate::PermissionRequested(_))
            })
            .await;
            (asked, id)
        })
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let d = daemon(SessionStore::open(&db).unwrap(), &ScriptedProvider::new());
        let client = d.connect().await;
        let snap = snapshot(&client, &asked).await;
        assert_eq!(snap.info.state, AgentState::NeedsInput, "left as it was");
        assert_eq!(snap.info.state_reason.as_deref(), Some("Tell me more"));
        let snap = snapshot(&client, &id).await;
        assert_eq!(snap.info.state, AgentState::Error);
        assert!(
            snap.pending_permissions.is_empty(),
            "{:?}",
            snap.pending_permissions
        );
        let mut sub = subscribe(&client, &id, Some(0)).await;
        let all = until(&mut sub, turn_ended).await;
        assert!(all.iter().any(|e| matches!(
            e.event,
            SessionUpdate::PermissionResolved {
                outcome: PermissionOutcome::Cancelled,
                ..
            }
        )));
    });
}

// ---- skeleton.mode (#280) ---------------------------------------------------

mod skeleton_mode {
    use super::*;
    use coqo_protocol::methods::skeletons::{
        SkeletonId, SkeletonMode, SkeletonState, SkeletonSummary,
    };

    fn setting(mode: SkeletonMode) -> Option<coqo_agents::SkeletonDefault> {
        Some(Arc::new(move |_| mode))
    }

    fn memory() -> SessionStore {
        SessionStore::open_in_memory().unwrap()
    }

    /// A permission request to change a file, as Claude Code sends it.
    fn edit(id: &str, kind: ToolKind) -> Step {
        Step::Permission(PermissionAsk {
            title: "Edit src/lib.rs".into(),
            tool_call: Some(ToolCallUpdate {
                id: ToolCallId(id.into()),
                kind: Some(kind),
                ..ToolCallUpdate::default()
            }),
            options: ask("").options,
            questions: Vec::new(),
        })
    }

    fn summary(session: &SessionId, state: SkeletonState) -> SkeletonSummary {
        SkeletonSummary {
            id: SkeletonId("sk-1".into()),
            revision: 1,
            workspace: coqo_protocol::methods::workspace::WorkspaceId("ws-1".into()),
            session: session.clone(),
            title: "A change".into(),
            state,
            boxes: 1,
            steps: 0,
            decisions: 0,
            answered: 0,
            feedback: 0,
            verdict: None,
            created_at: 1,
            resolved_at: None,
        }
    }

    fn set_modes(provider: &ScriptedProvider) -> Vec<String> {
        provider
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::SetMode(m) => Some(m),
                _ => None,
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn always_starts_a_session_in_plan_mode_and_the_setting_decides() {
        let provider = ScriptedProvider::new();
        let d = daemon_with(memory(), &provider, setting(SkeletonMode::Always));
        let client = d.connect().await;
        let info = create(&client).await;
        assert_eq!(set_modes(&provider), ["plan"]);
        assert_eq!(info.mode.as_deref(), Some("plan"));

        // `auto` and `never` leave the mode alone.
        for mode in [SkeletonMode::Auto, SkeletonMode::Never] {
            let provider = ScriptedProvider::new();
            let d = daemon_with(memory(), &provider, setting(mode));
            create(&d.connect().await).await;
            assert!(set_modes(&provider).is_empty(), "{mode:?}");
        }

        // An explicit starting mode wins.
        let provider = ScriptedProvider::new();
        let d = daemon_with(memory(), &provider, setting(SkeletonMode::Always));
        d.connect()
            .await
            .request::<Create>(CreateSessionParams {
                provider: "fake".into(),
                cwd: "/work/app".into(),
                workspace: Some("ws-1".into()),
                title: None,
                mode: Some("default".into()),
                from: None,
                parent: None,
            })
            .await
            .unwrap();
        assert!(set_modes(&provider).is_empty());
    }

    /// The plan mode is the one the provider names (#640), never an id
    /// Coqo knows: reached through a `mode` config option when the agent
    /// has no session modes, and left alone when the provider names none.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn always_starts_in_the_plan_mode_the_provider_names() {
        let modes = |current: &str| SessionConfigOption {
            id: "persona".into(),
            name: "Mode".into(),
            description: None,
            category: Some(config_category::MODE.into()),
            kind: ConfigOptionKind::Select {
                current_value: current.into(),
                options: ["ask", "architect"]
                    .map(|v| ConfigOptionValue {
                        value: v.into(),
                        name: v.into(),
                        description: None,
                        group: None,
                    })
                    .to_vec(),
            },
        };
        let named = ProviderRoles {
            plan_mode: Some("architect".into()),
            ..ProviderRoles::default()
        };
        let provider = ScriptedProvider::new()
            .roles(named)
            .on_start([AgentUpdate::ConfigOptions(vec![modes("ask")])]);
        let d = daemon_with(memory(), &provider, setting(SkeletonMode::Always));
        let client = d.connect().await;
        let id = create(&client).await.id;
        assert!(set_modes(&provider).is_empty());
        assert!(provider.calls().contains(&Call::SetConfigOption(
            "persona".into(),
            ConfigValue::Value("architect".into())
        )));
        let snap = snapshot(&client, &id).await;
        assert_eq!(
            current_mode(snap.modes.as_ref(), &snap.config_options),
            Some("architect")
        );

        // A provider that names no plan mode keeps its mode, even one
        // called `plan`.
        let provider = ScriptedProvider::new().roles(ProviderRoles::default());
        let d = daemon_with(memory(), &provider, setting(SkeletonMode::Always));
        let info = create(&d.connect().await).await;
        assert!(set_modes(&provider).is_empty());
        assert_eq!(info.mode.as_deref(), Some("default"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_sessions_own_choice_beats_the_setting_and_is_stored() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("coqo.db");
        let provider = ScriptedProvider::new();
        let id = {
            let d = daemon_with(
                SessionStore::open(&db).unwrap(),
                &provider,
                setting(SkeletonMode::Auto),
            );
            let client = d.connect().await;
            let id = create(&client).await.id;
            assert_eq!(d.manager.skeleton_mode(&id).unwrap(), SkeletonMode::Auto);
            assert!(set_modes(&provider).is_empty());

            // Not begun yet: switching to always starts it in plan mode.
            d.manager
                .set_skeleton_mode(&id, Some(SkeletonMode::Always))
                .await
                .unwrap();
            assert_eq!(d.manager.skeleton_mode(&id).unwrap(), SkeletonMode::Always);
            assert_eq!(set_modes(&provider), ["plan"]);
            let info = snapshot(&client, &id).await.info;
            assert_eq!(info.skeleton_mode, Some(SkeletonMode::Always));

            d.manager
                .set_skeleton_mode(&id, Some(SkeletonMode::Never))
                .await
                .unwrap();
            id
        };
        // After a restart, with a different setting.
        let d = daemon_with(
            SessionStore::open(&db).unwrap(),
            &provider,
            setting(SkeletonMode::Auto),
        );
        assert_eq!(d.manager.skeleton_mode(&id).unwrap(), SkeletonMode::Never);
        d.manager.set_skeleton_mode(&id, None).await.unwrap();
        assert_eq!(d.manager.skeleton_mode(&id).unwrap(), SkeletonMode::Auto);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn always_denies_edits_until_a_skeleton_is_approved() {
        let provider = ScriptedProvider::new();
        let stop = || Step::Stop(StopReason::EndTurn);
        provider.push_turn([edit("e1", ToolKind::Edit), stop()]);
        let d = daemon_with(memory(), &provider, setting(SkeletonMode::Always));
        let client = d.connect().await;
        let id = create(&client).await.id;
        let mut sub = subscribe(&client, &id, Some(0)).await;

        // Refused at once with a plain deny: the turn goes on and ends.
        prompt(&client, &id, "edit").await.unwrap();
        let events = until(&mut sub, turn_ended).await;
        assert_eq!(provider.outcomes(), [reject()]);
        let titles: Vec<_> = events
            .iter()
            .filter_map(|e| match &e.event {
                SessionUpdate::PermissionRequested(r) => Some(r.title.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(titles.len(), 1);
        assert!(titles[0].contains("Propose a skeleton first"), "{titles:?}");
        assert!(
            !events.iter().any(|e| matches!(
                e.event,
                SessionUpdate::State {
                    state: AgentState::NeedsPermission,
                    ..
                }
            )),
            "the user is not asked"
        );

        // A proposal that is still open does not lift it.
        d.manager
            .record_skeleton(&id, summary(&id, SkeletonState::Proposed))
            .unwrap();
        provider.push_turn([edit("e2", ToolKind::Edit), stop()]);
        prompt(&client, &id, "edit").await.unwrap();
        until(&mut sub, turn_ended).await;
        assert_eq!(provider.outcomes(), [reject(), reject()]);

        // Approved: the request goes to the user as usual.
        d.manager
            .record_skeleton(&id, summary(&id, SkeletonState::Approved))
            .unwrap();
        provider.push_turn([edit("e3", ToolKind::Edit), stop()]);
        prompt(&client, &id, "edit").await.unwrap();
        let waiting = wait_for(&client, &id, |s| {
            s.info.state == AgentState::NeedsPermission
        })
        .await;
        assert_eq!(waiting.pending_permissions.len(), 1);
        client
            .request::<RespondPermission>(RespondPermissionParams {
                session: id.clone(),
                request_id: waiting.pending_permissions[0].id,
                outcome: allow_once(),
                remember: false,
            })
            .await
            .unwrap();
        until(&mut sub, turn_ended).await;
        assert_eq!(provider.outcomes().last(), Some(&allow_once()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn auto_and_never_deny_nothing() {
        for mode in [SkeletonMode::Auto, SkeletonMode::Never] {
            let provider = ScriptedProvider::new();
            provider.push_turn([edit("e1", ToolKind::Edit), Step::Stop(StopReason::EndTurn)]);
            let d = daemon_with(memory(), &provider, setting(mode));
            let client = d.connect().await;
            let id = create(&client).await.id;
            prompt(&client, &id, "edit").await.unwrap();
            wait_for(&client, &id, |s| {
                s.info.state == AgentState::NeedsPermission
            })
            .await;
            assert!(provider.outcomes().is_empty(), "{mode:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exit_plan_mode_is_left_to_the_user() {
        let provider = ScriptedProvider::new();
        provider.push_turn([
            edit("plan1", ToolKind::SwitchMode),
            Step::Stop(StopReason::EndTurn),
        ]);
        let d = daemon_with(memory(), &provider, setting(SkeletonMode::Always));
        let client = d.connect().await;
        let id = create(&client).await.id;
        prompt(&client, &id, "plan").await.unwrap();
        let waiting = wait_for(&client, &id, |s| {
            s.info.state == AgentState::NeedsPermission
        })
        .await;
        // Waiting for the user, not answered by Coqo.
        assert!(provider.outcomes().is_empty());
        assert_eq!(waiting.pending_permissions.len(), 1);
    }
}

// ---- agents/tools and chat commands (#674, ADR 0050) ------------------------

fn tools_fixture() -> AgentTools {
    let daemon_action = |id: &str, label: &str| ProviderAction {
        id: id.into(),
        label: label.into(),
        description: None,
        run: ProviderActionRun::Daemon,
    };
    AgentTools {
        mcp_servers: Some(vec![McpServerRow {
            id: "docs".into(),
            name: "Team docs".into(),
            source: "user".into(),
            state: McpServerState::Failed,
            error: Some("connection refused".into()),
            detail: None,
            actions: vec![ProviderAction {
                id: "reconnect".into(),
                label: "Reconnect".into(),
                description: None,
                run: ProviderActionRun::ChatCommand {
                    text: "/reconnect docs".into(),
                    sessions: None,
                },
            }],
        }]),
        plugins: Some(vec![PluginRow {
            id: "fmt@builtin".into(),
            name: "Formatter".into(),
            summary: Some("Formats on save".into()),
            enabled: true,
            scope: "user".into(),
            detail: None,
            actions: vec![daemon_action("disable", "Disable")],
        }]),
        note: None,
    }
}

async fn tools(
    client: &Client,
    provider: &str,
    workspace: &str,
) -> Result<AgentTools, ProtocolError> {
    client
        .request::<Tools>(ToolsParams {
            provider: provider.into(),
            workspace: workspace.into(),
        })
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_without_tools_reports_nothing() {
    let provider = ScriptedProvider::new();
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let listed = tools(&client, "fake", "ws-1").await.unwrap();
    assert!(listed.reports_nothing());
    assert_eq!(listed, AgentTools::default());
    assert_eq!(
        provider.calls(),
        [Call::Tools(WorkspaceContext {
            workspace: "ws-1".into(),
            roots: vec![],
            sessions: vec![],
        })]
    );
    let e = tools(&client, "nope", "ws-1").await.unwrap_err();
    assert_eq!(app_error(e), app_codes::UNKNOWN_PROVIDER);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tools_and_row_actions_reach_the_provider_with_the_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let db = tmp.path().join("coqo.db");
    let store = SessionStore::open(&db).unwrap();
    add_workspace(&db, &root);
    let provider = ScriptedProvider::new()
        .tools(tools_fixture())
        .action("disable", None);
    let d = daemon(store, &provider);
    let client = d.connect().await;

    // Two open chats in the workspace, one closed, one elsewhere.
    let first = create_in(&client, &root).await;
    let second = create_in(&client, &root).await;
    let closed = create_in(&client, &root).await;
    client
        .request::<Close>(SessionParams {
            session: closed.clone(),
        })
        .await
        .unwrap();
    create(&client).await;

    let listed = tools(&client, "fake", "ws-rules").await.unwrap();
    assert_eq!(listed, tools_fixture());
    let Some(Call::Tools(cx)) = provider
        .calls()
        .into_iter()
        .find(|c| matches!(c, Call::Tools(_)))
    else {
        panic!("tools was asked");
    };
    assert_eq!(cx.workspace, "ws-rules");
    assert_eq!(cx.roots, std::slice::from_ref(&root));
    let mut open = cx.sessions.clone();
    open.sort();
    let mut expected = vec![first.clone(), second.clone()];
    expected.sort();
    assert_eq!(open, expected, "the open chats of the workspace only");

    // A row's daemon action carries its target and the workspace.
    let info = client
        .request::<RunAction>(RunActionParams {
            target: Some("fmt@builtin".into()),
            workspace: Some("ws-rules".into()),
            ..RunActionParams::setup("fake", "disable")
        })
        .await
        .unwrap();
    assert_eq!(info.id, "fake");
    let Some(Call::RunAction(request)) = provider.calls().into_iter().last() else {
        panic!("runAction reached the provider");
    };
    assert_eq!(request.action, "disable");
    assert_eq!(request.target.as_deref(), Some("fmt@builtin"));
    assert_eq!(request.workspace, Some(cx));
    assert_eq!(d.busy.held(), 0);
}

/// Adds a note to every prompt, as the skeleton and threads services do.
struct AlwaysNote(Arc<AtomicUsize>);

impl coqo_agents::PromptNotes for AlwaysNote {
    fn note(&self, _: &SessionId) -> Option<coqo_agents::PromptNote> {
        let sent = Arc::clone(&self.0);
        Some(coqo_agents::PromptNote {
            text: "A note".into(),
            sent: Box::new(move || {
                sent.fetch_add(1, Ordering::SeqCst);
            }),
        })
    }
}

async fn chat_command(
    client: &Client,
    text: &str,
    sessions: Option<Vec<SessionId>>,
) -> Result<ChatCommandResult, ProtocolError> {
    client
        .request::<ChatCommand>(ChatCommandParams {
            provider: "fake".into(),
            workspace: "ws-rules".into(),
            text: text.into(),
            sessions,
        })
        .await
}

fn from_settings(text: &str) -> SessionUpdate {
    SessionUpdate::UserMessage {
        content: vec![ContentBlock::text(text)],
        from: Some(PromptSource::Settings),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_command_goes_to_the_workspaces_open_chats_of_the_provider() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let db = tmp.path().join("coqo.db");
    let store = SessionStore::open(&db).unwrap();
    add_workspace(&db, &root);
    let provider = ScriptedProvider::new();
    let d = daemon(store, &provider);
    let notes_sent = Arc::new(AtomicUsize::new(0));
    let notes: Arc<dyn coqo_agents::PromptNotes> = Arc::new(AlwaysNote(Arc::clone(&notes_sent)));
    d.manager.add_prompt_notes(Arc::downgrade(&notes));
    let client = d.connect().await;

    let waiting = create_in(&client, &root).await;
    let idle = create_in(&client, &root).await;
    let busy = create_in(&client, &root).await;
    let closed = create_in(&client, &root).await;
    client
        .request::<Close>(SessionParams {
            session: closed.clone(),
        })
        .await
        .unwrap();
    let elsewhere = create(&client).await.id;

    // `waiting` says it is blocked; `busy` runs a turn.
    set_status(
        &client,
        &waiting,
        "Waiting for the API key",
        Some(StatusState::Blocked),
        None,
    )
    .await
    .unwrap();
    let release = Arc::new(Notify::new());
    provider.push_turn([
        Step::Wait(Arc::clone(&release)),
        Step::Stop(StopReason::EndTurn),
    ]);
    let mut busy_sub = subscribe(&client, &busy, Some(0)).await;
    prompt(&client, &busy, "Long job").await.unwrap();
    // The prompt has reached the agent (a turn's task sends it).
    wait_for(&client, &busy, |s| {
        s.running
            && provider
                .calls()
                .iter()
                .any(|c| matches!(c, Call::Prompt(_)))
    })
    .await;
    let before = provider.calls().len();

    let e = chat_command(&client, "  ", None).await.unwrap_err();
    assert_eq!(e.rpc().unwrap().code, codes::INVALID_PARAMS);

    let mut subs = Vec::new();
    for id in [&waiting, &idle] {
        subs.push(subscribe(&client, id, Some(0)).await);
    }
    let result = chat_command(&client, "/reconnect docs", None)
        .await
        .unwrap();
    let mut sent = result.sent.clone();
    sent.sort();
    let mut expected = vec![waiting.clone(), idle.clone()];
    expected.sort();
    assert_eq!(sent, expected, "the open, idle chats of the workspace");
    assert_eq!(result.skipped.len(), 1);
    assert_eq!(result.skipped[0].session, busy);
    for sub in &mut subs {
        until(sub, turn_ended).await;
    }

    // Sent verbatim: no note, no context.
    let prompts: Vec<_> = provider.calls()[before..]
        .iter()
        .filter(|c| matches!(c, Call::Prompt(_)))
        .cloned()
        .collect();
    assert_eq!(
        prompts,
        [
            Call::Prompt(vec![text("/reconnect docs")]),
            Call::Prompt(vec![text("/reconnect docs")])
        ]
    );
    assert_eq!(
        notes_sent.load(Ordering::SeqCst),
        1,
        "only the user's prompt took a note"
    );

    // Marked as from Settings, in those chats only.
    for id in [&waiting, &idle] {
        assert!(
            transcript(&client, id)
                .await
                .contains(&from_settings("/reconnect docs"))
        );
    }
    for id in [&closed, &elsewhere] {
        assert!(
            !transcript(&client, id)
                .await
                .iter()
                .any(|u| matches!(u, SessionUpdate::UserMessage { .. }))
        );
    }

    // The blocked chat is still blocked, with its status; nothing got a
    // title from the command, and there is no prompt to retry.
    let snap = wait_for(&client, &waiting, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::Blocked);
    assert_eq!(
        snap.info.state_reason.as_deref(),
        Some("Waiting for the API key")
    );
    assert_eq!(
        snap.info.status.map(|s| s.text).as_deref(),
        Some("Waiting for the API key")
    );
    assert_eq!(snap.info.title, None);
    let e = client
        .request::<Retry>(SessionParams {
            session: idle.clone(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.rpc().unwrap().code, codes::INVALID_PARAMS);

    // Narrowed by the provider: only the listed open chats of the
    // workspace, never another workspace's.
    release.notify_one();
    until(&mut busy_sub, turn_ended).await;
    let mut busy_after = subscribe(&client, &busy, None).await;
    let result = chat_command(
        &client,
        "/reconnect docs",
        Some(vec![busy.clone(), elsewhere.clone(), closed.clone()]),
    )
    .await
    .unwrap();
    assert_eq!(result.sent, std::slice::from_ref(&busy));
    assert!(result.skipped.is_empty());
    until(&mut busy_after, turn_ended).await;
    // A normal turn before it: the command leaves `done` as it was.
    let snap = wait_for(&client, &busy, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::Done);
    assert!(
        !transcript(&client, &elsewhere)
            .await
            .iter()
            .any(|u| matches!(u, SessionUpdate::UserMessage { .. }))
    );

    // An empty list goes nowhere.
    let result = chat_command(&client, "/reconnect docs", Some(vec![]))
        .await
        .unwrap();
    assert_eq!(result, ChatCommandResult::default());

    let e = client
        .request::<ChatCommand>(ChatCommandParams {
            provider: "nope".into(),
            workspace: "ws-rules".into(),
            text: "/x".into(),
            sessions: None,
        })
        .await
        .unwrap_err();
    assert_eq!(app_error(e), app_codes::UNKNOWN_PROVIDER);
    drop(notes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn notes_about_a_parents_children_are_a_normal_turn() {
    use coqo_protocol::methods::agents::ChildNote;
    let tmp = tempfile::tempdir().unwrap();
    let store = SessionStore::open(&tmp.path().join("coqo.db")).unwrap();
    let provider = ScriptedProvider::new();
    let d = daemon(store, &provider);
    let notes_sent = Arc::new(AtomicUsize::new(0));
    let notes: Arc<dyn coqo_agents::PromptNotes> = Arc::new(AlwaysNote(Arc::clone(&notes_sent)));
    d.manager.add_prompt_notes(Arc::downgrade(&notes));
    let client = d.connect().await;
    let parent = create(&client).await.id;
    set_status(
        &client,
        &parent,
        "Waiting for the API key",
        Some(StatusState::Blocked),
        None,
    )
    .await
    .unwrap();

    let note = ChildNote {
        session: SessionId("child".into()),
        title: "Split the parser".into(),
        place: "coqo · parser-split".into(),
        state: AgentState::Done,
        text: "is done.".into(),
    };
    let from = PromptSource::Child {
        notes: vec![note.clone()],
    };
    let mut sub = subscribe(&client, &parent, Some(0)).await;
    let before = provider.calls().len();
    d.manager
        .prompt_from(
            &parent,
            vec![ContentBlock::text(note.prompt())],
            Some(from.clone()),
        )
        .await
        .unwrap();
    until(&mut sub, turn_ended).await;

    // The agent gets the services' notes, as for the user's prompt.
    let prompts: Vec<_> = provider.calls()[before..]
        .iter()
        .filter(|c| matches!(c, Call::Prompt(_)))
        .cloned()
        .collect();
    assert_eq!(
        prompts,
        [Call::Prompt(vec![text("A note"), text(&note.prompt())])]
    );
    assert_eq!(notes_sent.load(Ordering::SeqCst), 1);
    assert!(
        transcript(&client, &parent)
            .await
            .contains(&SessionUpdate::UserMessage {
                content: vec![ContentBlock::text(note.prompt())],
                from: Some(from),
            })
    );
    // Its turn sets the state and the title as any; it isn't retried.
    let snap = wait_for(&client, &parent, |s| !s.running).await;
    assert_eq!(snap.info.state, AgentState::Done);
    assert!(snap.info.title.is_some());
    let e = client
        .request::<Retry>(SessionParams { session: parent })
        .await
        .unwrap_err();
    assert_eq!(e.rpc().unwrap().code, codes::INVALID_PARAMS);
    drop(notes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_started_from_another_sends_its_context_with_the_users_first_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("app");
    std::fs::create_dir_all(&root).unwrap();
    let db = tmp.path().join("coqo.db");
    let store = SessionStore::open(&db).unwrap();
    add_workspace(&db, &root);
    let provider = ScriptedProvider::new();
    let d = daemon(store, &provider);
    let client = d.connect().await;

    let old = create_in(&client, &root).await;
    let mut sub = subscribe(&client, &old, Some(0)).await;
    turn(&client, &mut sub, &old, "Fix the cart").await;
    let new = client
        .request::<Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: root.to_string_lossy().into_owned(),
            workspace: Some("ws-rules".into()),
            title: None,
            mode: None,
            from: Some(StartFrom {
                session: old.clone(),
                through: None,
            }),
            parent: None,
        })
        .await
        .unwrap()
        .id;
    let mut sub = subscribe(&client, &new, Some(0)).await;
    let result = chat_command(&client, "/reconnect docs", Some(vec![new.clone()]))
        .await
        .unwrap();
    assert_eq!(result.sent, std::slice::from_ref(&new));
    until(&mut sub, turn_ended).await;
    turn(&client, &mut sub, &new, "Go on").await;

    let prompts: Vec<Vec<ContentBlock>> = provider
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Prompt(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(prompts[1], [text("/reconnect docs")], "the command alone");
    assert_eq!(prompts[2].len(), 2, "the context, then the user's prompt");
    assert_eq!(prompts[2][1], text("Go on"));
}

// ---- moving a session to its agent's CLI and back (#1081) -------------------

/// What a [`FakeTerminals`] was asked to launch.
type Launch = (SessionId, coqo_agents::CliCommand, std::path::PathBuf);
/// How a [`FakeTerminals`] ends a CLI.
type Exit = (TerminalId, tokio::sync::oneshot::Sender<()>);

/// Daemon terminals for agents' CLIs: records launches and closes, and lets
/// the test end a CLI.
#[derive(Clone, Default)]
struct FakeTerminals {
    launched: Arc<std::sync::Mutex<Vec<Launch>>>,
    exits: Arc<std::sync::Mutex<Vec<Exit>>>,
    closed: Arc<std::sync::Mutex<Vec<TerminalId>>>,
}

impl FakeTerminals {
    fn launched(&self) -> Vec<Launch> {
        self.launched.lock().unwrap().clone()
    }

    /// The CLI in `terminal` exits.
    fn exit(&self, terminal: TerminalId) {
        let mut exits = self.exits.lock().unwrap();
        if let Some(i) = exits.iter().position(|(t, _)| *t == terminal) {
            let (_, tx) = exits.remove(i);
            let _ = tx.send(());
        }
    }
}

impl coqo_agents::CliTerminals for FakeTerminals {
    fn launch(
        &self,
        session: &SessionId,
        command: coqo_agents::CliCommand,
        cwd: std::path::PathBuf,
        _size: Option<TermSize>,
    ) -> Result<coqo_agents::CliRun, String> {
        let mut launched = self.launched.lock().unwrap();
        launched.push((session.clone(), command, cwd));
        let terminal = TerminalId(6 + launched.len() as u64);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.exits.lock().unwrap().push((terminal, tx));
        Ok(coqo_agents::CliRun {
            terminal,
            exited: Box::pin(async move {
                let _ = rx.await;
            }),
        })
    }

    fn close(&self, terminal: TerminalId) {
        self.closed.lock().unwrap().push(terminal);
        self.exit(terminal);
    }
}

use coqo_protocol::methods::terminal::{TermSize, TerminalId};

fn with_terminals(d: &Daemon) -> FakeTerminals {
    let terminals = FakeTerminals::default();
    d.manager
        .set_cli_terminals(Arc::new(terminals.clone()) as Arc<dyn coqo_agents::CliTerminals>);
    terminals
}

async fn open_in_terminal(client: &Client, id: &SessionId) -> Result<TerminalId, ProtocolError> {
    client
        .request::<OpenInTerminal>(OpenInTerminalParams {
            session: id.clone(),
            size: None,
        })
        .await
}

fn handoff(u: &SessionUpdate) -> Option<&Handoff> {
    match u {
        SessionUpdate::Handoff(h) => Some(h),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_moves_to_its_cli_and_back_with_what_the_cli_added() {
    let provider = ScriptedProvider::new()
        .cli("/usr/bin/fake-cli")
        .turn([chunk("hello"), Step::Stop(StopReason::EndTurn)])
        .turn([chunk("back in the chat"), Step::Stop(StopReason::EndTurn)]);
    provider.set_cursor(Some("m1"));
    provider.on_import(
        "m1",
        [
            AgentUpdate::UserMessageChunk(text("typed in the cli")),
            AgentUpdate::AgentMessageChunk(text("answered in the cli")),
        ],
    );
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let providers = client.request::<Providers>(()).await.unwrap();
    assert!(providers[0].capabilities.unwrap().terminal);

    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "hi").await.unwrap();
    until(&mut sub, turn_ended).await;

    let terminal = open_in_terminal(&client, &id).await.unwrap();
    let launched = terminals.launched();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].0, id);
    assert_eq!(
        launched[0].1.program,
        std::path::Path::new("/usr/bin/fake-cli")
    );
    assert_eq!(launched[0].1.args, ["--resume", "fake-1"]);
    assert_eq!(launched[0].1.title, "Fake agent: Test");
    assert_eq!(launched[0].2, std::path::Path::new("/work/app"));
    // The chat's agent let go of the session before the CLI started.
    assert!(provider.calls().contains(&Call::Close));
    let events = until(&mut sub, |u| handoff(u).is_some()).await;
    assert_eq!(
        events.last().unwrap().event,
        SessionUpdate::Handoff(Handoff::Terminal { terminal })
    );
    assert_eq!(snapshot(&client, &id).await.info.terminal, Some(terminal));

    // The chat takes no prompts meanwhile; asking again shows the same
    // terminal.
    let refused = prompt(&client, &id, "from the chat").await.unwrap_err();
    assert_eq!(app_error(refused), app_codes::SESSION_IN_TERMINAL);
    assert_eq!(open_in_terminal(&client, &id).await.unwrap(), terminal);
    assert_eq!(terminals.launched().len(), 1);

    // Quitting the CLI brings the session back, with what it added, then
    // says it is back.
    terminals.exit(terminal);
    let events = until(&mut sub, |u| *u == SessionUpdate::Handoff(Handoff::Chat)).await;
    let kinds: Vec<_> = events.iter().map(|e| e.event.clone()).collect();
    let n = kinds.len();
    assert_eq!(
        kinds[n - 3..],
        [
            SessionUpdate::UserMessageChunk {
                content: text("typed in the cli"),
            },
            SessionUpdate::AgentMessageChunk {
                content: text("answered in the cli"),
            },
            SessionUpdate::Handoff(Handoff::Chat),
        ]
    );
    assert!(provider.calls().contains(&Call::Import("m1".into())));
    let snap = wait_for(&client, &id, |s| s.info.terminal.is_none()).await;
    assert_eq!(snap.info.terminal, None);

    // And the chat goes on, without loading the session again.
    prompt(&client, &id, "and now?").await.unwrap();
    until(&mut sub, turn_ended).await;
    let imports = provider
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Import(_) | Call::Resume(_)))
        .count();
    assert_eq!(imports, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_moves_to_its_cli_only_between_turns() {
    let gate = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().cli("/usr/bin/fake-cli").turn([
        chunk("working"),
        Step::Wait(Arc::clone(&gate)),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "hi").await.unwrap();
    until(&mut sub, |u| {
        matches!(u, SessionUpdate::AgentMessageChunk { .. })
    })
    .await;

    let busy = open_in_terminal(&client, &id).await.unwrap_err();
    assert_eq!(app_error(busy), app_codes::SESSION_BUSY);
    assert!(terminals.launched().is_empty());

    gate.notify_one();
    until(&mut sub, turn_ended).await;
    open_in_terminal(&client, &id).await.unwrap();
    assert_eq!(terminals.launched().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn back_to_chat_ends_the_cli() {
    let provider = ScriptedProvider::new().cli("/usr/bin/fake-cli");
    provider.set_cursor(Some("m1"));
    provider.on_import("m1", []);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "hi").await.unwrap();
    until(&mut sub, turn_ended).await;
    let terminal = open_in_terminal(&client, &id).await.unwrap();

    let back = client
        .request::<BackToChat>(SessionParams {
            session: id.clone(),
        })
        .await
        .unwrap();
    assert!(back);
    assert_eq!(*terminals.closed.lock().unwrap(), [terminal]);
    assert_eq!(snapshot(&client, &id).await.info.terminal, None);
    until(&mut sub, |u| *u == SessionUpdate::Handoff(Handoff::Chat)).await;
    // Nothing to bring back a second time.
    let again = client
        .request::<BackToChat>(SessionParams {
            session: id.clone(),
        })
        .await
        .unwrap();
    assert!(!again);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_cli_added_is_reported_when_it_cant_be_imported() {
    // The agent's messages have no ids: Coqo can't tell where its
    // transcript ends in the agent's history.
    let provider = ScriptedProvider::new().cli("/usr/bin/fake-cli");
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "hi").await.unwrap();
    until(&mut sub, turn_ended).await;
    let terminal = open_in_terminal(&client, &id).await.unwrap();

    terminals.exit(terminal);
    let events = until(&mut sub, |u| *u == SessionUpdate::Handoff(Handoff::Chat)).await;
    let n = events.len();
    assert!(
        matches!(
            events[n - 2].event,
            SessionUpdate::Handoff(Handoff::NotImported { .. })
        ),
        "{events:?}"
    );
    // The usual resume, its replay dropped.
    wait_for(&client, &id, |_| {
        provider.calls().contains(&Call::Resume("fake-1".into()))
    })
    .await;
    assert!(
        !provider
            .calls()
            .iter()
            .any(|c| matches!(c, Call::Import(_)))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_without_a_cli_stays_in_the_chat() {
    let provider = ScriptedProvider::new();
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    prompt(&client, &id, "hi").await.unwrap();
    until(&mut sub, turn_ended).await;

    let refused = open_in_terminal(&client, &id).await.unwrap_err();
    assert_eq!(app_error(refused), app_codes::UNSUPPORTED);
    assert!(terminals.launched().is_empty());
    prompt(&client, &id, "still here").await.unwrap();
}

/// #1233: a chat with no turn moves to a CLI that can start a conversation.
/// The CLI starts one under an id it chose; coming back brings all of it
/// into the transcript, and the chat goes on in that conversation: the next
/// message and the next trip to the CLI are on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chat_with_no_turn_starts_its_conversation_in_the_cli() {
    let provider = ScriptedProvider::new()
        .cli_start("/usr/bin/fake-cli")
        .turn([chunk("in the chat"), Step::Stop(StopReason::EndTurn)]);
    provider.set_cursor(Some("m1"));
    provider.on_import_all([
        AgentUpdate::UserMessageChunk(text("typed in the cli")),
        AgentUpdate::AgentMessageChunk(text("answered in the cli")),
    ]);
    provider.on_import("m1", []);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let caps = client.request::<Providers>(()).await.unwrap()[0]
        .capabilities
        .unwrap();
    assert!(caps.terminal && caps.terminal_start);

    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    let terminal = open_in_terminal(&client, &id).await.unwrap();
    let launched = terminals.launched();
    assert_eq!(launched[0].1.args, ["--session-id", "cli-1"]);
    assert!(provider.calls().contains(&Call::Cli(None)));
    assert!(provider.calls().contains(&Call::Close));
    assert_eq!(snapshot(&client, &id).await.info.terminal, Some(terminal));

    terminals.exit(terminal);
    let events = until(&mut sub, |u| *u == SessionUpdate::Handoff(Handoff::Chat)).await;
    let kinds: Vec<_> = events.iter().map(|e| e.event.clone()).collect();
    let n = kinds.len();
    assert_eq!(
        kinds[n - 3..],
        [
            SessionUpdate::UserMessageChunk {
                content: text("typed in the cli"),
            },
            SessionUpdate::AgentMessageChunk {
                content: text("answered in the cli"),
            },
            SessionUpdate::Handoff(Handoff::Chat),
        ]
    );
    // The CLI's conversation is loaded, all of it.
    assert!(provider.calls().contains(&Call::Import("*".into())));
    wait_for(&client, &id, |s| s.info.terminal.is_none()).await;

    // The next message goes on in it, without loading it again.
    prompt(&client, &id, "and now?").await.unwrap();
    until(&mut sub, turn_ended).await;
    let loads = provider
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Import(_) | Call::Resume(_) | Call::Start { .. }))
        .count();
    assert_eq!(loads, 2, "the chat's first session, then the CLI's");

    // A later trip resumes that conversation, as after any turn.
    let terminal = open_in_terminal(&client, &id).await.unwrap();
    assert_eq!(terminals.launched()[1].1.args, ["--resume", "cli-1"]);
    terminals.exit(terminal);
    until(&mut sub, |u| *u == SessionUpdate::Handoff(Handoff::Chat)).await;
    assert!(provider.calls().contains(&Call::Import("m1".into())));
}

/// #1233: a CLI left before anything was said there started no
/// conversation. The chat is back with nothing to import, and its next
/// message starts a new session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cli_that_started_no_conversation_leaves_the_chat_as_it_was() {
    let provider = ScriptedProvider::new().cli_start("/usr/bin/fake-cli");
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let id = create(&client).await.id;
    let mut sub = subscribe(&client, &id, Some(0)).await;
    let terminal = open_in_terminal(&client, &id).await.unwrap();

    terminals.exit(terminal);
    let events = until(&mut sub, |u| *u == SessionUpdate::Handoff(Handoff::Chat)).await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.event, SessionUpdate::Handoff(Handoff::NotImported { .. }))),
        "{events:?}"
    );
    prompt(&client, &id, "hi").await.unwrap();
    until(&mut sub, turn_ended).await;
    let starts = provider
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Start { .. }))
        .count();
    assert_eq!(starts, 2);
    // Its first turn was in the chat: a trip now resumes that session.
    let _ = open_in_terminal(&client, &id).await.unwrap();
    assert_eq!(terminals.launched()[1].1.args, ["--resume", "fake-2"]);
}

/// A CLI that can only resume keeps a chat with no turn in the chat.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cli_that_only_resumes_waits_for_the_first_turn() {
    let provider = ScriptedProvider::new().cli("/usr/bin/fake-cli");
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let terminals = with_terminals(&d);
    let client = d.connect().await;
    let caps = client.request::<Providers>(()).await.unwrap()[0]
        .capabilities
        .unwrap();
    assert!(caps.terminal && !caps.terminal_start);
    let id = create(&client).await.id;

    let refused = open_in_terminal(&client, &id).await.unwrap_err();
    assert_eq!(app_error(refused), app_codes::UNSUPPORTED);
    assert!(terminals.launched().is_empty());
    prompt(&client, &id, "still here").await.unwrap();
}

// ---- a command's changes become diffs (ADR 0061, #1106) -----------------------

/// A shell command's tool call, as an agent that runs it itself reports it.
fn command(id: &str, line: &str) -> Step {
    Step::Update(AgentUpdate::ToolCall(ToolCall {
        id: ToolCallId(id.into()),
        title: line.into(),
        kind: ToolKind::Execute,
        status: ToolCallStatus::Pending,
        raw_input: Some(serde_json::json!({ "command": line })),
        ..ToolCall::default()
    }))
}

fn tool_update(id: &str, status: Option<ToolCallStatus>, content: Option<&str>) -> Step {
    Step::Update(AgentUpdate::ToolCallUpdate(ToolCallUpdate {
        id: ToolCallId(id.into()),
        status,
        content: content.map(|t| vec![ToolCallContent::Content { content: text(t) }]),
        ..ToolCallUpdate::default()
    }))
}

fn completed(id: &str, output: Option<&str>) -> Step {
    tool_update(id, Some(ToolCallStatus::Completed), output)
}

/// The content of an update of call `id` that has a diff.
fn diffed(u: &SessionUpdate, id: &str) -> Option<Vec<ToolCallContent>> {
    match u {
        SessionUpdate::ToolCallUpdate(u) if u.id.0 == id => u
            .content
            .clone()
            .filter(|c| c.iter().any(|c| matches!(c, ToolCallContent::Diff { .. }))),
        _ => None,
    }
}

/// Waits for call `id`'s diffs.
async fn diff_of(sub: &mut Subscription<Updates>, id: &str) -> Vec<ToolCallContent> {
    let events = until(sub, |u| diffed(u, id).is_some()).await;
    diffed(&events.last().unwrap().event, id).unwrap()
}

fn file_diff(
    repo: &coqo_git::testing::Fixture,
    rel: &str,
    old: Option<&str>,
    new: &str,
) -> ToolCallContent {
    ToolCallContent::Diff {
        path: repo.path().join(rel).to_str().unwrap().into(),
        old_text: old.map(str::to_owned),
        new_text: new.into(),
    }
}

fn fixture(dir: &tempfile::TempDir) -> coqo_git::testing::Fixture {
    let repo = coqo_git::testing::Fixture::init(&dir.path().join("repo"));
    repo.write("notes.txt", "one\n");
    repo.commit_all("first");
    repo
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_that_writes_files_gets_their_diffs() {
    let dir = tempfile::tempdir().unwrap();
    let repo = fixture(&dir);
    let run = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([
            command("c1", "printf 'hello\\n' > hello.txt"),
            Step::Wait(Arc::clone(&run)),
            completed("c1", Some("done")),
            Step::Wait(Arc::clone(&run)),
            // The agent reports the call's content once more.
            tool_update("c1", None, Some("done, again")),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create_in(&client, repo.path()).await;
    let mut sub = subscribe(&client, &id, Some(0)).await;

    // The user's own change, made before the turn, is not the command's.
    repo.write("mine.txt", "mine\n");
    prompt(&client, &id, "say hello").await.unwrap();
    until(&mut sub, |u| matches!(u, SessionUpdate::ToolCall(_))).await;
    // The command runs.
    repo.write("hello.txt", "hello\n");
    repo.write("notes.txt", "one\ntwo\n");
    run.notify_one();

    let expected = [
        file_diff(&repo, "hello.txt", None, "hello\n"),
        file_diff(&repo, "notes.txt", Some("one\n"), "one\ntwo\n"),
    ];
    let content = diff_of(&mut sub, "c1").await;
    assert_eq!(
        content[0],
        ToolCallContent::Content {
            content: text("done")
        }
    );
    assert_eq!(content[1..], expected);

    // Content the agent sends later keeps the diffs.
    run.notify_one();
    let content = diff_of(&mut sub, "c1").await;
    assert_eq!(
        content[0],
        ToolCallContent::Content {
            content: text("done, again")
        }
    );
    assert_eq!(content[1..], expected);
    until(&mut sub, turn_ended).await;

    // Recorded once, in the transcript.
    prompt(&client, &id, "thanks").await.unwrap();
    let rest = until(&mut sub, turn_ended).await;
    assert!(rest.iter().all(|u| diffed(&u.event, "c1").is_none()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_commands_share_no_change_and_an_edit_keeps_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let repo = fixture(&dir);
    let run = Arc::new(Notify::new());
    let edited = repo.path().join("edited.txt").to_str().unwrap().to_owned();
    let edit = ToolCall {
        id: ToolCallId("e1".into()),
        title: "Write edited.txt".into(),
        kind: ToolKind::Edit,
        status: ToolCallStatus::Pending,
        content: vec![ToolCallContent::Diff {
            path: edited.clone(),
            old_text: None,
            new_text: "by the edit tool\n".into(),
        }],
        ..ToolCall::default()
    };
    let provider = ScriptedProvider::new()
        .turn([
            command("c1", "make a"),
            command("c2", "make b"),
            Step::Update(AgentUpdate::ToolCall(edit)),
            Step::Wait(Arc::clone(&run)),
            completed("e1", None),
            completed("c1", None),
            Step::Wait(Arc::clone(&run)),
            completed("c2", None),
            Step::Stop(StopReason::EndTurn),
        ])
        .turn([Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create_in(&client, repo.path()).await;
    let mut sub = subscribe(&client, &id, Some(0)).await;

    prompt(&client, &id, "build").await.unwrap();
    until(
        &mut sub,
        |u| matches!(u, SessionUpdate::ToolCall(c) if c.id.0 == "e1"),
    )
    .await;
    repo.write("a.txt", "a\n");
    repo.write("edited.txt", "by the edit tool\n");
    run.notify_one();
    // What changed while both ran goes to the one that ended first, without
    // the file the edit tool reported itself.
    assert_eq!(
        diff_of(&mut sub, "c1").await,
        [file_diff(&repo, "a.txt", None, "a\n")]
    );
    repo.write("b.txt", "b\n");
    run.notify_one();
    // The other has only what changed since.
    assert_eq!(
        diff_of(&mut sub, "c2").await,
        [file_diff(&repo, "b.txt", None, "b\n")]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_with_its_own_diff_and_a_folder_outside_git_get_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let repo = fixture(&dir);
    let plain = dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    let run = Arc::new(Notify::new());
    let own = ToolCallContent::Diff {
        path: repo.path().join("own.txt").to_str().unwrap().into(),
        old_text: None,
        new_text: "the agent's diff\n".into(),
    };
    let script = |with_diff: bool| {
        let own = own.clone();
        [
            command("c1", "apply_patch"),
            Step::Wait(Arc::clone(&run)),
            Step::Update(AgentUpdate::ToolCallUpdate(ToolCallUpdate {
                id: ToolCallId("c1".into()),
                status: Some(ToolCallStatus::Completed),
                content: with_diff.then(|| vec![own]),
                ..ToolCallUpdate::default()
            })),
            Step::Stop(StopReason::EndTurn),
        ]
    };
    for (cwd, with_diff) in [(repo.path(), true), (plain.as_path(), false)] {
        let provider = ScriptedProvider::new()
            .turn(script(with_diff))
            .turn([Step::Stop(StopReason::EndTurn)]);
        let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
        let client = d.connect().await;
        let id = create_in(&client, cwd).await;
        let mut sub = subscribe(&client, &id, Some(0)).await;
        prompt(&client, &id, "go").await.unwrap();
        until(&mut sub, |u| matches!(u, SessionUpdate::ToolCall(_))).await;
        std::fs::write(cwd.join("own.txt"), "the agent's diff\n").unwrap();
        std::fs::write(cwd.join("other.txt"), "x\n").unwrap();
        run.notify_one();
        let mut events = until(&mut sub, turn_ended).await;
        // The next turn starts once the first one's commands are settled.
        prompt(&client, &id, "next").await.unwrap();
        events.extend(until(&mut sub, turn_ended).await);
        let updates: Vec<_> = events
            .iter()
            .filter_map(|u| match &u.event {
                SessionUpdate::ToolCallUpdate(u) => Some(u.content.clone()),
                _ => None,
            })
            .collect();
        let expected = with_diff.then(|| vec![own.clone()]);
        assert_eq!(updates, [expected], "in {}", cwd.display());
    }
}

/// Waits until the agent has the session's prompt: the turn's baseline is
/// taken by then.
async fn prompted(provider: &ScriptedProvider, prompts: usize) {
    tokio::time::timeout(TIMEOUT, async {
        while provider
            .calls()
            .iter()
            .filter(|c| matches!(c, Call::Prompt(_)))
            .count()
            < prompts
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the prompt reaches the agent");
}

/// #1356: a file someone else wrote after the turn's baseline, but before
/// the command started, is not the command's: only what changed while it
/// ran can be its.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_made_before_the_command_started_is_not_its() {
    let dir = tempfile::tempdir().unwrap();
    let repo = fixture(&dir);
    let run = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([
        Step::Wait(Arc::clone(&run)),
        command("c1", "make"),
        Step::Wait(Arc::clone(&run)),
        completed("c1", None),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let id = create_in(&client, repo.path()).await;
    let mut sub = subscribe(&client, &id, Some(0)).await;

    prompt(&client, &id, "build").await.unwrap();
    prompted(&provider, 1).await;
    // While the agent reads and thinks, another session writes a file.
    repo.write("theirs.txt", "a lot of\nsomeone else's\nwork\n");
    std::fs::File::options()
        .write(true)
        .open(repo.path().join("theirs.txt"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(30))
        .unwrap();
    run.notify_one();
    until(&mut sub, |u| matches!(u, SessionUpdate::ToolCall(_))).await;
    // The command runs.
    repo.write("mine.txt", "mine\n");
    run.notify_one();
    assert_eq!(
        diff_of(&mut sub, "c1").await,
        [file_diff(&repo, "mine.txt", None, "mine\n")]
    );
}

/// #1356: two chats in one work tree. What the other chat's edit tool
/// wrote while this chat's command ran is the other chat's, not the
/// command's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_chats_edit_while_a_command_runs_is_not_the_commands() {
    let dir = tempfile::tempdir().unwrap();
    let repo = fixture(&dir);
    let run = Arc::new(Notify::new());
    let theirs = repo.path().join("theirs.txt");
    let edit = ToolCall {
        id: ToolCallId("e1".into()),
        title: "Write theirs.txt".into(),
        kind: ToolKind::Edit,
        status: ToolCallStatus::Pending,
        content: vec![ToolCallContent::Diff {
            path: theirs.to_str().unwrap().into(),
            old_text: None,
            new_text: "their edit\n".into(),
        }],
        ..ToolCall::default()
    };
    let provider = ScriptedProvider::new()
        // This chat's turn: a long command.
        .turn([
            command("c1", "cargo test"),
            Step::Wait(Arc::clone(&run)),
            completed("c1", None),
            Step::Stop(StopReason::EndTurn),
        ])
        // The other chat's turn: an edit.
        .turn([
            Step::Update(AgentUpdate::ToolCall(edit)),
            completed("e1", None),
            Step::Stop(StopReason::EndTurn),
        ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let client = d.connect().await;
    let mine = create_in(&client, repo.path()).await;
    let other = create_in(&client, repo.path()).await;
    let mut sub = subscribe(&client, &mine, Some(0)).await;
    let mut other_sub = subscribe(&client, &other, Some(0)).await;

    prompt(&client, &mine, "test it").await.unwrap();
    until(&mut sub, |u| matches!(u, SessionUpdate::ToolCall(_))).await;
    // While the command runs, the other chat edits a file.
    std::fs::write(&theirs, "their edit\n").unwrap();
    prompt(&client, &other, "edit it").await.unwrap();
    until(&mut other_sub, turn_ended).await;
    // The command writes its own.
    repo.write("mine.txt", "mine\n");
    run.notify_one();
    assert_eq!(
        diff_of(&mut sub, "c1").await,
        [file_diff(&repo, "mine.txt", None, "mine\n")]
    );
}

// ---- the effort a new chat starts at (#1147) --------------------------------

mod default_effort {
    use std::sync::Mutex;

    use super::*;
    use coqo_agents::testing::test_config_options;

    /// What the manager asked the setting for: (provider, workspace).
    type Asked = Arc<Mutex<Vec<(String, Option<String>)>>>;

    /// A daemon whose `agents.<id>.effort` is `level`, recording what it
    /// was asked for.
    fn daemon_at(
        store: SessionStore,
        provider: &ScriptedProvider,
        level: Option<&'static str>,
    ) -> (Daemon, Asked) {
        let info = AgentProviderInfo {
            id: "fake".parse().unwrap(),
            name: "Fake".into(),
            kind: AgentProviderKind::Acp,
            description: None,
        };
        let providers = StaticProviders::new().with(info, Arc::new(provider.clone()));
        let asked = Asked::default();
        let seen = Arc::clone(&asked);
        let options = ManagerOptions {
            effort_default: Some(Arc::new(move |provider, workspace| {
                seen.lock()
                    .unwrap()
                    .push((provider.to_owned(), workspace.map(str::to_owned)));
                level.map(str::to_owned)
            })),
            ..ManagerOptions::default()
        };
        let manager = SessionManager::open(store, Arc::new(providers), options).unwrap();
        let router = rpc::register(Router::new(), manager.clone());
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        let d = Daemon {
            manager,
            server,
            busy: Arc::new(Busy::default()),
        };
        (d, asked)
    }

    /// A provider whose sessions start at effort `medium` of low, medium
    /// and high ([`test_config_options`]).
    fn agent() -> ScriptedProvider {
        ScriptedProvider::new().on_start([AgentUpdate::ConfigOptions(test_config_options())])
    }

    fn effort_sets(provider: &ScriptedProvider) -> Vec<ConfigValue> {
        provider
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::SetConfigOption(id, value) if id == "effort" => Some(value),
                _ => None,
            })
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_session_starts_at_the_setting_s_effort() {
        let provider = agent();
        let (d, asked) = daemon_at(
            SessionStore::open_in_memory().unwrap(),
            &provider,
            Some("high"),
        );
        let client = d.connect().await;
        let id = create(&client).await.id;
        let snap = snapshot(&client, &id).await;
        assert_eq!(current(&snap, "effort"), ConfigValue::Value("high".into()));
        assert_eq!(effort_sets(&provider), [ConfigValue::Value("high".into())]);
        // The agent's setting, for the session's workspace.
        assert_eq!(
            *asked.lock().unwrap(),
            [("fake".to_owned(), Some("ws-1".to_owned()))]
        );
    }

    /// Unset, `default`, already there or a level the model doesn't offer:
    /// the session starts as the agent started it, without an error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn otherwise_the_agent_s_effort_stays() {
        for level in [None, Some(""), Some("default"), Some("medium"), Some("max")] {
            let provider = agent();
            let (d, _) = daemon_at(SessionStore::open_in_memory().unwrap(), &provider, level);
            let client = d.connect().await;
            let id = create(&client).await.id;
            let snap = snapshot(&client, &id).await;
            assert_eq!(
                current(&snap, "effort"),
                ConfigValue::Value("medium".into()),
                "{level:?}"
            );
            assert!(effort_sets(&provider).is_empty(), "{level:?}");
        }
        // An agent with no effort option is left alone too.
        let provider = ScriptedProvider::new();
        let (d, _) = daemon_at(
            SessionStore::open_in_memory().unwrap(),
            &provider,
            Some("high"),
        );
        create(&d.connect().await).await;
        assert!(effort_sets(&provider).is_empty());
    }

    /// A resumed session keeps its effort, the user's choice included:
    /// the setting is for new sessions only.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_resumed_session_keeps_its_effort() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("coqo.db");
        let first = agent();
        let id = {
            let (d, _) = daemon_at(SessionStore::open(&db).unwrap(), &first, Some("high"));
            let client = d.connect().await;
            let id = create(&client).await.id;
            // The user picks another in the chat.
            client
                .request::<SetConfigOption>(SetConfigOptionParams {
                    session: id.clone(),
                    config_id: "effort".into(),
                    value: ConfigValue::Value("low".into()),
                })
                .await
                .unwrap();
            prompt(&client, &id, "hi").await.unwrap();
            wait_for(&client, &id, |s| s.info.state == AgentState::Done).await;
            d.stop().await;
            id
        };

        let second = agent();
        let (d, asked) = daemon_at(SessionStore::open(&db).unwrap(), &second, Some("high"));
        let client = d.connect().await;
        prompt(&client, &id, "again").await.unwrap();
        let snap = wait_for(&client, &id, |s| s.info.state == AgentState::Done).await;
        assert_eq!(second.calls()[0], Call::Resume("fake-1".into()));
        assert_eq!(current(&snap, "effort"), ConfigValue::Value("low".into()));
        assert!(effort_sets(&second).is_empty());
        assert!(asked.lock().unwrap().is_empty(), "the setting is not read");
    }
}

mod walkthrough_mode {
    use super::*;
    use coqo_agents::WALKTHROUGH_REMINDER;
    use coqo_protocol::methods::walkthroughs::{
        ScopeKind, StorageMode, WalkthroughId, WalkthroughMode, WalkthroughSummary,
    };

    fn setting(mode: WalkthroughMode) -> Option<coqo_agents::WalkthroughDefault> {
        Some(Arc::new(move |_| mode))
    }

    fn memory() -> SessionStore {
        SessionStore::open_in_memory().unwrap()
    }

    /// A finished edit of a file.
    fn edited(id: &str) -> Step {
        Step::Update(AgentUpdate::ToolCall(ToolCall {
            id: ToolCallId(id.into()),
            title: "Edit src/lib.rs".into(),
            kind: ToolKind::Edit,
            status: ToolCallStatus::Completed,
            ..Default::default()
        }))
    }

    fn stop() -> Step {
        Step::Stop(StopReason::EndTurn)
    }

    fn reminder(u: &SessionUpdate) -> bool {
        matches!(
            u,
            SessionUpdate::UserMessage {
                from: Some(PromptSource::WalkthroughReminder),
                ..
            }
        )
    }

    fn reminders(updates: &[Sequenced<SessionUpdate>]) -> usize {
        updates.iter().filter(|u| reminder(&u.event)).count()
    }

    /// What the agent was prompted with, in order.
    fn prompts(provider: &ScriptedProvider) -> Vec<Vec<ContentBlock>> {
        provider
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Prompt(content) => Some(content),
                _ => None,
            })
            .collect()
    }

    fn summary(session: &SessionId) -> WalkthroughSummary {
        WalkthroughSummary {
            id: WalkthroughId("a-change-0001".into()),
            workspace: coqo_protocol::methods::workspace::WorkspaceId("ws-1".into()),
            session: session.clone(),
            title: "A change".into(),
            scope: ScopeKind::Worktree,
            steps: 2,
            understood: 0,
            questions: 0,
            start: None,
            storage: StorageMode::Local,
            coverage: None,
            created_at: 1,
            revision: 0,
            drift: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn always_asks_for_the_walkthrough_of_a_change_once() {
        let provider = ScriptedProvider::new()
            .turn([edited("t1"), chunk("Done"), stop()])
            .turn([chunk("Nothing to walk through"), stop()])
            .turn([chunk("ok"), stop()])
            .turn([chunk("ok"), stop()]);
        // The setting decides for a session with no choice of its own.
        let d = daemon_with_modes(memory(), &provider, None, setting(WalkthroughMode::Always));
        let client = d.connect().await;
        let id = create(&client).await.id;
        let mut sub = subscribe(&client, &id, Some(0)).await;

        // The turn changed a file and published nothing: Coqo asks, as the
        // session's next turn.
        prompt(&client, &id, "Change it").await.unwrap();
        until(&mut sub, reminder).await;
        until(&mut sub, turn_ended).await;
        assert_eq!(
            prompts(&provider),
            [vec![text("Change it")], vec![text(WALKTHROUGH_REMINDER)]]
        );

        // It asked about that change: turns that change nothing more are
        // not followed by another reminder.
        prompt(&client, &id, "More").await.unwrap();
        let more = until(&mut sub, turn_ended).await;
        prompt(&client, &id, "Last").await.unwrap();
        let last = until(&mut sub, turn_ended).await;
        assert_eq!(reminders(&more) + reminders(&last), 0);
        assert_eq!(prompts(&provider).len(), 4);
        // The reminder is not what Retry sends.
        d.manager.retry(&id).await.unwrap();
        until(&mut sub, turn_ended).await;
        assert_eq!(prompts(&provider).last(), Some(&vec![text("Last")]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_published_walkthrough_or_another_mode_needs_no_reminder() {
        // `auto` (the default) never asks.
        let provider = ScriptedProvider::new()
            .turn([edited("t1"), stop()])
            .turn([chunk("ok"), stop()]);
        let d = daemon(memory(), &provider);
        let client = d.connect().await;
        let id = create(&client).await.id;
        let mut sub = subscribe(&client, &id, Some(0)).await;
        prompt(&client, &id, "Change it").await.unwrap();
        let first = until(&mut sub, turn_ended).await;
        prompt(&client, &id, "Next").await.unwrap();
        let second = until(&mut sub, turn_ended).await;
        assert_eq!(reminders(&first) + reminders(&second), 0);
        assert_eq!(prompts(&provider).len(), 2);

        // `always`, and the agent published its walkthrough in the turn.
        let gate = Arc::new(Notify::new());
        let provider = ScriptedProvider::new()
            .turn([edited("t1"), Step::Wait(gate.clone()), stop()])
            .turn([chunk("ok"), stop()]);
        let d = daemon(memory(), &provider);
        let client = d.connect().await;
        let id = create(&client).await.id;
        client
            .request::<SetWalkthroughMode>(SetWalkthroughModeParams {
                session: id.clone(),
                mode: Some(WalkthroughMode::Always),
            })
            .await
            .unwrap();
        let mut sub = subscribe(&client, &id, Some(0)).await;
        prompt(&client, &id, "Change it").await.unwrap();
        until(&mut sub, |u| matches!(u, SessionUpdate::ToolCall(_))).await;
        d.manager.record_walkthrough(&id, summary(&id)).unwrap();
        gate.notify_one();
        let first = until(&mut sub, turn_ended).await;
        prompt(&client, &id, "Next").await.unwrap();
        let second = until(&mut sub, turn_ended).await;
        assert_eq!(reminders(&first) + reminders(&second), 0);
        assert_eq!(prompts(&provider).len(), 2);

        // `always`, and the turn changed nothing.
        let provider = ScriptedProvider::new()
            .turn([chunk("Just an answer"), stop()])
            .turn([chunk("ok"), stop()]);
        let d = daemon_with_modes(memory(), &provider, None, setting(WalkthroughMode::Always));
        let client = d.connect().await;
        let id = create(&client).await.id;
        let mut sub = subscribe(&client, &id, Some(0)).await;
        prompt(&client, &id, "Why?").await.unwrap();
        let first = until(&mut sub, turn_ended).await;
        prompt(&client, &id, "Next").await.unwrap();
        let second = until(&mut sub, turn_ended).await;
        assert_eq!(reminders(&first) + reminders(&second), 0);
        assert_eq!(prompts(&provider).len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_mode_is_the_sessions_own_else_the_settings_and_is_stored() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("coqo.db");
        let provider = ScriptedProvider::new();
        let id = {
            let d = daemon_with_modes(
                SessionStore::open(&db).unwrap(),
                &provider,
                None,
                setting(WalkthroughMode::Never),
            );
            let client = d.connect().await;
            let info = create(&client).await;
            assert_eq!(info.walkthrough_mode, None);
            assert_eq!(
                d.manager.walkthrough_mode(&info.id).unwrap(),
                WalkthroughMode::Never,
                "the setting's"
            );
            let set = |mode| {
                client.request::<SetWalkthroughMode>(SetWalkthroughModeParams {
                    session: info.id.clone(),
                    mode,
                })
            };
            set(Some(WalkthroughMode::Always)).await.unwrap();
            assert_eq!(
                snapshot(&client, &info.id).await.info.walkthrough_mode,
                Some(WalkthroughMode::Always)
            );
            assert_eq!(
                d.manager.walkthrough_mode(&info.id).unwrap(),
                WalkthroughMode::Always
            );
            // Clearing it gives the setting back.
            set(None).await.unwrap();
            assert_eq!(
                d.manager.walkthrough_mode(&info.id).unwrap(),
                WalkthroughMode::Never
            );
            set(Some(WalkthroughMode::Always)).await.unwrap();
            info.id
        };

        // The session's own choice survives a restart; without a setting,
        // other sessions are `auto`.
        let d = daemon(SessionStore::open(&db).unwrap(), &provider);
        assert_eq!(
            d.manager.walkthrough_mode(&id).unwrap(),
            WalkthroughMode::Always
        );
        let other = create(&d.connect().await).await.id;
        assert_eq!(
            d.manager.walkthrough_mode(&other).unwrap(),
            WalkthroughMode::Auto
        );
    }
}

/// The usage an ACP agent reports while the model streams (`cost: None`),
/// or with a model cycle's result (the Claude adapter's, with the cost).
fn usage(cost: Option<f64>) -> AgentUpdate {
    AgentUpdate::Usage(Usage {
        used_tokens: Some(1200),
        context_size: Some(200_000),
        cost: cost.map(|amount| Cost {
            amount,
            currency: "USD".into(),
        }),
        ..Usage::default()
    })
}

/// A session whose one turn ended, and the agent's side of it.
async fn after_a_turn(
    d: &Daemon,
    provider: &ScriptedProvider,
) -> (Client, SessionId, SessionEvents) {
    let client = d.connect().await;
    let id = create(&client).await.id;
    prompt(&client, &id, "build the plan").await.unwrap();
    let snap = wait_for(&client, &id, |s| {
        !s.running && s.info.state == AgentState::Done
    })
    .await;
    assert_eq!(snap.turns, 1);
    assert_eq!(d.busy.held(), 0);
    let agent = provider.events().pop().unwrap();
    (client, id, agent)
}

/// #1354: Claude Code ends the prompt turn while a background task runs,
/// and when the task ends it runs a model cycle by itself, with no prompt
/// open. The session is working through that cycle, the status the agent
/// sets then never sits beside `done`, and the cycle's result ends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn work_after_the_turn_keeps_the_session_working_until_its_cycle_ends() {
    let provider = ScriptedProvider::new().turn([
        chunk("Step 1 runs in the background."),
        Step::Update(usage(Some(0.25))),
        Step::Stop(StopReason::EndTurn),
    ]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let (client, id, agent) = after_a_turn(&d, &provider).await;

    // A notice between turns is message text: no work.
    agent.update(AgentUpdate::AgentMessageChunk(text(
        "**MCP server failed**",
    )));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Done);

    // The task's notification wakes the model.
    agent.update(AgentUpdate::AgentThoughtChunk(text("Step 1 is built.")));
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::Working);
    assert!(!snap.running, "no prompt turn runs");
    assert_eq!(
        d.busy.held(),
        1,
        "the daemon stays up while the agent works"
    );

    let info = set_status(&client, &id, "Building step 2 of 3", None, Some((2, 3)))
        .await
        .unwrap();
    assert_eq!(info.state, AgentState::Working);
    // The model goes on; the usage it reports while it streams is not the
    // cycle's end.
    agent.update(AgentUpdate::AgentMessageChunk(text("Starting step 2.")));
    agent.update(usage(None));
    let snap = snapshot(&client, &id).await;
    assert_eq!(
        snap.info.state,
        AgentState::Working,
        "streaming usage ends nothing"
    );
    assert_eq!(
        snap.info.status.as_ref().map(|s| s.text.as_str()),
        Some("Building step 2 of 3")
    );

    // The cycle's result.
    agent.update(usage(Some(0.5)));
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::Done);
    assert!(
        snap.info.status.is_none(),
        "a step's status ends with the work: {:?}",
        snap.info.status
    );
    assert_eq!(d.busy.held(), 0);

    // A tool call the agent starts by itself is work too.
    agent.update(AgentUpdate::ToolCall(ToolCall {
        id: ToolCallId("bg-2".into()),
        title: "Agent".into(),
        kind: ToolKind::Think,
        status: ToolCallStatus::InProgress,
        ..ToolCall::default()
    }));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Working);
    agent.update(usage(Some(0.75)));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Done);

    // A late report of a call that finished starts nothing.
    agent.update(AgentUpdate::ToolCall(ToolCall {
        id: ToolCallId("late".into()),
        title: "Read".into(),
        status: ToolCallStatus::Completed,
        ..ToolCall::default()
    }));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Done);
}

/// #1354: the agent's own `done` status set while it works outside a turn
/// is kept at the cycle's end, as at a turn's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_done_status_outside_a_turn_lands_at_the_cycles_end() {
    let provider =
        ScriptedProvider::new().turn([chunk("Working."), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let (client, id, agent) = after_a_turn(&d, &provider).await;

    // A plan update between turns is not work by itself.
    agent.update(AgentUpdate::Plan(vec![PlanEntry {
        content: "Build step 3".into(),
        priority: PlanPriority::Medium,
        status: PlanEntryStatus::InProgress,
    }]));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Done);
    // The model calls `set_status`.
    agent.update(AgentUpdate::ToolCall(ToolCall {
        id: ToolCallId("status-1".into()),
        title: "set_status".into(),
        status: ToolCallStatus::Pending,
        ..ToolCall::default()
    }));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Working);
    let info = set_status(
        &client,
        &id,
        "Pull request opened",
        Some(StatusState::Done),
        None,
    )
    .await
    .unwrap();
    assert_eq!(info.state, AgentState::Working, "until the cycle ends");
    agent.update(usage(Some(1.0)));
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::Done);
    assert_eq!(
        snap.info.status.as_ref().map(|s| s.text.as_str()),
        Some("Pull request opened")
    );
}

/// #1354: Stop ends the work the agent does by itself, and the session is
/// idle at once; the stopped cycle's own result changes nothing after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_ends_the_work_the_agent_does_outside_a_turn() {
    let provider =
        ScriptedProvider::new().turn([chunk("Working."), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let (client, id, agent) = after_a_turn(&d, &provider).await;
    let session = SessionParams {
        session: id.clone(),
    };
    assert!(
        !client.request::<Cancel>(session.clone()).await.unwrap(),
        "nothing runs yet"
    );

    agent.update(AgentUpdate::AgentThoughtChunk(text("A task ended.")));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Working);
    assert!(client.request::<Cancel>(session.clone()).await.unwrap());
    assert!(provider.calls().contains(&Call::Cancel));
    let snap = snapshot(&client, &id).await;
    assert_eq!(snap.info.state, AgentState::Idle);
    assert_eq!(d.busy.held(), 0);

    agent.update(usage(Some(1.0)));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Idle);
}

/// #1354: a permission the agent asks for outside a turn is work: once it
/// is answered the session is working, not back at `done`, until the
/// cycle's end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_asked_outside_a_turn_is_work() {
    let provider =
        ScriptedProvider::new().turn([chunk("Working."), Step::Stop(StopReason::EndTurn)]);
    let d = daemon(SessionStore::open_in_memory().unwrap(), &provider);
    let (client, id, agent) = after_a_turn(&d, &provider).await;

    let answer = agent.request_permission(ask("Run the tests"));
    let snap = wait_for(&client, &id, |s| !s.pending_permissions.is_empty()).await;
    assert_eq!(snap.info.state, AgentState::NeedsPermission);
    let request = snap.pending_permissions[0].id;
    client
        .request::<RespondPermission>(RespondPermissionParams {
            session: id.clone(),
            request_id: request,
            outcome: allow_once(),
            remember: false,
        })
        .await
        .unwrap();
    assert_eq!(answer.await, allow_once());
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Working);
    agent.update(usage(Some(1.0)));
    assert_eq!(snapshot(&client, &id).await.info.state, AgentState::Done);
}
