// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*` against the real router: a draft with problems refused in
//! full with nothing stored, revisions and supersede with the review
//! carried over for unchanged elements only, the approval gate, the
//! session's `needs_input`, its alert and transcript, flow anchors resolved
//! after an edit, and the resolve hooks running before anyone hears of the
//! outcome. The bridge's `propose_skeleton` and `await_skeleton` are tested
//! end to end in `mcp_tools::bridge_tests`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coqo_agents::model::{
    self as agm, AgentState, CreateSessionParams, SessionParams, SessionUpdate,
};
use coqo_agents::testing::ScriptedProvider;
use coqo_protocol::methods::alerts::{self as alm, AlertKind, AlertTarget};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::questions::AnchorStatus;
use coqo_protocol::methods::skeletons::{
    self as skm, AnswerDecisionParams, MarkSeenParams, ReviewGaps, ShapeChange, Skeleton,
    SkeletonId, SkeletonListParams, SkeletonOutcome, SkeletonParams, SkeletonProblems,
    SkeletonState, SkeletonVerdict, WatchSkeletonParams, WrittenFile,
};
use coqo_protocol::methods::workspace::{self as wsm, RootId, WorkspaceInfo};
use coqo_protocol::{
    Client, ClientConfig, ErrorObject, ProtocolError, Server, ServerConfig, SessionToken,
};
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Notify;

use super::test_hook::{TestResolve, TestResolveParams};
use super::{ResolveHook, SkeletonService};
use crate::buffers::{BufferConfig, BufferService};
use crate::daemon::DaemonContext;
use crate::routes;
use crate::workspace::WorkspaceService;

const TIMEOUT: Duration = Duration::from_secs(10);

const ORDERS_RS: &str = "pub fn process_refund(order: &Order, amount: u64) -> Result<(), Error> {\n    let paid = order.paid();\n    let refunded = order.refunded();\n    order.record_refund(amount)?;\n    Ok(())\n}\n";

struct Daemon {
    ctx: DaemonContext,
    server: Server,
}

impl Daemon {
    async fn start(dir: &Path) -> Self {
        let ctx = routes::tests::context_with(dir, ScriptedProvider::new());
        ctx.mods.start().await;
        let mut config = ServerConfig::new("coqod", "test");
        config.authenticator = Some(Arc::new(ctx.auth.clone()));
        let server = Server::new(routes::router(&ctx).unwrap(), config);
        Self { ctx, server }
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

    async fn stop(self) {
        self.ctx.shutdown.cancel();
        self.ctx.mods.shutdown().await;
    }
}

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A project folder.
fn files() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "src/orders.rs", ORDERS_RS);
    write(dir.path(), "src/lib.rs", "pub mod orders;\n");
    write(dir.path(), "src/old.rs", "pub fn old() {}\n");
    dir
}

/// A project opened as a workspace.
async fn project(ui: &Client) -> (TempDir, WorkspaceInfo) {
    let dir = files();
    let info = ui
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    (dir, info)
}

/// An agent session in `ws`, with acceptance criterion AC1.
async fn session(ui: &Client, dir: &TempDir, ws: &WorkspaceInfo) -> String {
    let id = ui
        .request::<agm::Create>(CreateSessionParams {
            provider: "fake".into(),
            cwd: dir.path().to_str().unwrap().to_owned(),
            workspace: Some(ws.id.0.clone()),
            title: Some("Partial refunds".into()),
            mode: None,
            from: None,
        })
        .await
        .unwrap()
        .id;
    ui.request::<agm::SetCriteria>(agm::SetCriteriaParams {
        session: id.clone(),
        criteria: vec![agm::CriterionInput {
            text: Some("Partial refunds work".into()),
            ..agm::CriterionInput::default()
        }],
        replace: true,
    })
    .await
    .unwrap();
    id.0
}

fn draft() -> Value {
    json!({
        "title": "Partial refunds",
        "summary": "Refunds may be partial, never above what was paid.",
        "criteria_refs": ["AC1"],
        "elements": [{
            "id": "api", "role": "Refund amounts", "kind": "shape",
            "shape": { "path": "src/refund.rs", "change": "add", "stub": "/// A refund.\npub struct Refund;\n" },
        }, {
            "id": "lib", "role": "Wire it", "kind": "shape",
            "shape": { "path": "src/lib.rs", "change": "modify", "stub": "pub mod orders;\npub mod refund;\n" },
        }, {
            "id": "checks", "role": "Guard the amount", "kind": "flow",
            "flow": {
                "anchor": { "path": "src/orders.rs", "start_line": 1, "end_line": 6, "text": "fn process_refund" },
                "steps": [
                    { "id": "s1", "text": "Reject over-refunds", "after_line": 3 },
                    { "id": "s2", "text": "Record the partial refund" },
                ],
            },
        }],
        "decisions": [{
            "id": "d1", "question": "Allow refunds after 90 days?",
            "options": ["Yes", "No"], "element_refs": ["checks"],
        }],
    })
}

async fn propose(
    agent: &Client,
    ws: &WorkspaceInfo,
    session: &str,
    draft: Value,
) -> Result<Skeleton, ProtocolError> {
    agent
        .request::<skm::Create>(skm::CreateSkeletonParams {
            workspace: ws.id.clone(),
            session: session.to_owned(),
            skeleton: draft,
        })
        .await
}

fn rpc<T: std::fmt::Debug>(r: Result<T, ProtocolError>) -> ErrorObject {
    r.unwrap_err().rpc().cloned().expect("an RPC error")
}

async fn list(ui: &Client, ws: &WorkspaceInfo, all_revisions: bool) -> Vec<skm::SkeletonSummary> {
    ui.request::<skm::List>(SkeletonListParams {
        workspace: ws.id.clone(),
        session: None,
        all_revisions,
    })
    .await
    .unwrap()
    .skeletons
}

async fn get(ui: &Client, id: &SkeletonId, revision: u32) -> Skeleton {
    ui.request::<skm::Get>(SkeletonParams {
        id: id.clone(),
        revision: Some(revision),
    })
    .await
    .unwrap()
}

async fn info(ui: &Client, session: &str) -> agm::SessionInfo {
    ui.request::<agm::Get>(SessionParams {
        session: agm::SessionId(session.to_owned()),
    })
    .await
    .unwrap()
    .info
}

async fn until<T>(what: &str, mut f: impl AsyncFnMut() -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        if let Some(t) = f().await {
            return t;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The session's standing skeleton alert, once the engine has it.
async fn skeleton_alert(ui: &Client, session: &str, revision: u32) -> alm::Alert {
    until("the skeleton alert", async || {
        ui.request::<alm::List>(alm::ListParams::default())
            .await
            .unwrap()
            .alerts
            .into_iter()
            .find(|a| {
                a.source == "agents.skeleton"
                    && a.key == session
                    && a.is_active()
                    && matches!(&a.target, Some(AlertTarget::Skeleton { revision: r, .. }) if *r == revision)
            })
    })
    .await
}

#[tokio::test]
async fn a_skeleton_with_problems_is_refused_whole_and_nothing_is_stored() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (_dir, ws) = project(&ui).await;
    let s = session(&ui, &_dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;

    let mut bad = draft();
    // Adding a file that is there, modifying one that is not, removing one
    // outside the workspace, a stale anchor, a criterion the session lacks.
    bad["elements"][0]["shape"]["path"] = json!("src/orders.rs");
    bad["elements"][1]["shape"]["path"] = json!("src/nope.rs");
    bad["elements"].as_array_mut().unwrap().push(json!({
        "id": "gone", "role": "Out", "kind": "shape",
        "shape": { "path": "../outside.rs", "change": "remove" },
    }));
    bad["elements"][2]["flow"]["anchor"]["text"] = json!("fn cancel_order");
    bad["criteria_refs"] = json!(["AC9"]);
    let e = rpc(propose(&agent, &ws, &s, bad).await);
    assert_eq!(e.code, codes::INVALID_SKELETON);
    assert!(
        e.message
            .starts_with("the skeleton was not proposed: 5 problems. Fix every one"),
        "{}",
        e.message
    );
    let problems: SkeletonProblems = serde_json::from_value(e.data.clone().unwrap()).unwrap();
    let at: Vec<&str> = problems.problems.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        at,
        [
            "criteria_refs[0]",
            "elements[0].shape.path",
            "elements[1].shape.path",
            "elements[3].shape.path",
            "elements[2].flow.anchor.text",
        ],
        "{problems:#?}"
    );
    for part in [
        "\n- criteria_refs[0]: no acceptance criterion `AC9`; this session's are AC1",
        "\n- elements[0].shape.path: src/orders.rs already exists in",
        "\n- elements[1].shape.path: there is no file src/nope.rs in",
        "\n- elements[3].shape.path: ../outside.rs is outside the workspace",
        "\n- elements[2].flow.anchor.text: `fn cancel_order` is not in lines 1-6 of src/orders.rs",
    ] {
        assert!(e.message.contains(part), "{part:?} in {}", e.message);
    }
    assert!(list(&ui, &ws, true).await.is_empty(), "nothing is stored");
    assert_ne!(info(&ui, &s).await.state, AgentState::NeedsInput);

    // Moving onto a file, two elements removing one, flow into a removed
    // file: each said once.
    let mut bad = draft();
    bad["elements"][0]["shape"] =
        json!({ "path": "src/lib.rs", "change": "move", "moved_from": "src/old.rs" });
    bad["elements"][1]["shape"] = json!({ "path": "src/orders.rs", "change": "remove" });
    bad["elements"].as_array_mut().unwrap().push(json!({
        "id": "again", "role": "Again", "kind": "shape",
        "shape": { "path": "src/orders.rs", "change": "remove" },
    }));
    let e = rpc(propose(&agent, &ws, &s, bad).await);
    let problems: SkeletonProblems = serde_json::from_value(e.data.clone().unwrap()).unwrap();
    let at: Vec<&str> = problems.problems.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        at,
        [
            "elements[0].shape.path",
            "elements[3].shape.path",
            "elements[2].flow.anchor.path",
        ],
        "{problems:#?}"
    );
    assert!(list(&ui, &ws, true).await.is_empty());
    daemon.stop().await;
}

#[tokio::test]
async fn revisions_supersede_and_keep_the_review_of_what_did_not_change() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;

    // Revision 1: stored, anchored, the session waiting on the user.
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    assert_eq!(one.revision, 1);
    assert!(one.id.0.starts_with("partial-refunds-"), "{}", one.id);
    assert_eq!(one.state, SkeletonState::Proposed);
    assert_eq!(one.created_by.session.0, s);
    let lib = one.elements[1].shape.as_ref().unwrap();
    assert_eq!(
        lib.base_hash.as_deref(),
        Some(coqo_anchors::text_hash("pub mod orders;\n").as_str())
    );
    let flow = one.elements[2].flow.as_ref().unwrap();
    assert_eq!(flow.anchor.anchor.range.start.line, 0);
    // To the start of the line after the last.
    assert_eq!(flow.anchor.anchor.range.end.line, 6);
    // s1 after line 3, s2 where s1 goes.
    assert_eq!(
        flow.steps[0].after.anchor.text,
        "    let refunded = order.refunded();\n"
    );
    assert_eq!(flow.steps[1].after.anchor.range.start.line, 2);
    let state = info(&ui, &s).await;
    assert_eq!(state.state, AgentState::NeedsInput);
    assert_eq!(
        state.state_reason.as_deref(),
        Some(
            "Waiting for your review of the skeleton \u{201c}Partial refunds\u{201d} (revision 1)"
        )
    );

    // No UI is attached: the proposal waits, and the alert engine raises a
    // new, unread needs-you occurrence: what desktop notifications (#77)
    // follow (ADR 0019).
    let alert = skeleton_alert(&ui, &s, 1).await;
    assert_eq!(alert.kind, AlertKind::NeedsYou);
    assert!(alert.is_unread());
    assert_eq!(alert.title, "Fake agent proposed a skeleton");
    assert_eq!(alert.body.as_deref(), Some("Partial refunds"));
    assert_eq!(
        alert.target,
        Some(AlertTarget::Skeleton {
            session: agm::SessionId(s.clone()),
            skeleton: one.id.clone(),
            revision: 1,
        })
    );

    // The review: approval waits for every answer and every element.
    let seen = |elements: &[&str], revision| MarkSeenParams {
        id: one.id.clone(),
        revision,
        elements: elements.iter().map(|e| (*e).to_owned()).collect(),
    };
    let answer = |option: &str, revision| AnswerDecisionParams {
        id: one.id.clone(),
        revision,
        decision: "d1".into(),
        option: Some(option.into()),
        text: None,
    };
    let summary = ui
        .request::<skm::MarkSeen>(seen(&["api", "checks"], 1))
        .await
        .unwrap();
    assert_eq!((summary.seen, summary.answered), (2, 0));
    let e = rpc(ui.request::<skm::MarkSeen>(seen(&["nope"], 1)).await);
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    let e = rpc(ui.request::<skm::Answer>(answer("Maybe", 1)).await);
    assert!(
        e.message
            .contains("has no option `Maybe` (its options: Yes, No)"),
        "{}",
        e.message
    );
    ui.request::<skm::Answer>(answer("No", 1)).await.unwrap();
    let approve = |revision| TestResolveParams {
        id: one.id.clone(),
        revision,
        outcome: SkeletonOutcome::new(SkeletonVerdict::Approved, 1),
    };
    let e = rpc(ui.request::<TestResolve>(approve(1)).await);
    assert_eq!(e.code, codes::SKELETON_NOT_REVIEWED);
    assert!(
        e.message
            .ends_with("cannot be approved yet: 1 element not seen (lib)"),
        "{}",
        e.message
    );
    let gaps: ReviewGaps = serde_json::from_value(e.data.unwrap()).unwrap();
    assert_eq!(gaps.unseen, ["lib"]);
    assert!(gaps.unanswered.is_empty());

    // Revision 2 changes the flow's steps: revision 1 is superseded; the
    // shapes stay seen, the flow and the decision on it are reviewed again.
    let mut next = draft();
    next["elements"][2]["flow"]["steps"][0]["text"] = json!("Reject refunds above what is left");
    let two = propose(&agent, &ws, &s, next).await.unwrap();
    assert_eq!((two.id.clone(), two.revision), (one.id.clone(), 2));
    assert_eq!(two.review.seen, ["api"]);
    assert_eq!(two.review.changed, ["checks"]);
    assert!(two.decisions[0].answer.is_none());
    let old = get(&ui, &one.id, 1).await;
    assert_eq!(old.state, SkeletonState::Superseded);
    let outcome = old.outcome.unwrap();
    assert_eq!(
        (outcome.verdict, outcome.superseded_by),
        (SkeletonVerdict::Superseded, Some(2))
    );
    let e = rpc(ui.request::<skm::MarkSeen>(seen(&["lib"], 1)).await);
    assert_eq!(e.code, codes::SKELETON_CLOSED);
    let alert = skeleton_alert(&ui, &s, 2).await;
    assert_eq!(alert.title, "Fake agent proposed revision 2 of a skeleton");
    let latest = list(&ui, &ws, false).await;
    assert_eq!(latest.len(), 1);
    assert_eq!(
        (latest[0].revision, latest[0].state),
        (2, SkeletonState::Proposed)
    );
    assert_eq!(list(&ui, &ws, true).await.len(), 2);

    // Lines added above the flow: its anchors resolve where the code is now.
    write(
        dir.path(),
        "src/orders.rs",
        &format!("use crate::Order;\n\n{ORDERS_RS}"),
    );
    let now = get(&ui, &one.id, 2).await;
    let flow = now.elements[2].flow.as_ref().unwrap();
    let r = flow.anchor.resolution.as_ref().unwrap();
    assert_eq!(r.status, AnchorStatus::Moved);
    assert_eq!(r.range.unwrap().start.line, 2);
    assert_eq!(
        flow.steps[0]
            .after
            .resolution
            .as_ref()
            .unwrap()
            .range
            .unwrap()
            .start
            .line,
        4
    );

    // Sent back: the session stops waiting, the alert goes, and the next
    // proposal leaves the sent-back revision as it was.
    ui.request::<skm::MarkSeen>(seen(&["lib", "checks"], 2))
        .await
        .unwrap();
    ui.request::<skm::Answer>(answer("Yes", 2)).await.unwrap();
    let mut back = SkeletonOutcome::new(SkeletonVerdict::ChangesRequested, 2);
    back.note = Some("Split the checks".into());
    let sent = ui
        .request::<TestResolve>(TestResolveParams {
            id: one.id.clone(),
            revision: 2,
            outcome: back,
        })
        .await
        .unwrap();
    assert_eq!(sent.state, SkeletonState::ChangesRequested);
    assert_ne!(info(&ui, &s).await.state, AgentState::NeedsInput);
    until("the alert to resolve", async || {
        let alerts = ui
            .request::<alm::List>(alm::ListParams::default())
            .await
            .unwrap()
            .alerts;
        (!alerts
            .iter()
            .any(|a| a.source == "agents.skeleton" && a.is_active()))
        .then_some(())
    })
    .await;
    let three = propose(&agent, &ws, &s, draft()).await.unwrap();
    assert_eq!(three.revision, 3);
    assert_eq!(
        get(&ui, &one.id, 2).await.state,
        SkeletonState::ChangesRequested
    );
    // Back to revision 1's steps: changed from revision 2, so unseen.
    assert_eq!(three.review.changed, ["checks"]);
    assert_eq!(three.review.seen, ["api", "lib"]);

    // The transcript has each proposal and each ending.
    let mut updates = ui
        .subscribe::<agm::Updates>(
            SessionParams {
                session: agm::SessionId(s.clone()),
            },
            Some(0),
        )
        .await
        .unwrap();
    let mut seen_updates = Vec::new();
    while seen_updates.len() < 5 {
        let u = tokio::time::timeout(TIMEOUT, updates.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let SessionUpdate::Skeleton(k) = u.event {
            seen_updates.push((k.revision, k.state));
        }
    }
    assert_eq!(
        seen_updates,
        [
            (1, SkeletonState::Proposed),
            (1, SkeletonState::Superseded),
            (2, SkeletonState::Proposed),
            (2, SkeletonState::ChangesRequested),
            (3, SkeletonState::Proposed),
        ]
    );
    daemon.stop().await;
}

#[tokio::test]
async fn a_session_token_watches_only_its_own_skeleton() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let other = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;
    let theirs = daemon.agent(&ws, &other).await;
    let mine = propose(&agent, &ws, &s, draft()).await.unwrap();

    // The other session's token, claiming its own session: as if there
    // were no such skeleton.
    let watch = |session: &str| WatchSkeletonParams {
        workspace: ws.id.clone(),
        session: session.to_owned(),
        id: mine.id.clone(),
        revision: None,
    };
    let e = theirs.subscribe::<skm::Watch>(watch(&other), None).await;
    assert_eq!(rpc(e).code, codes::UNKNOWN_SKELETON);
    let e = theirs.subscribe::<skm::Watch>(watch(&s), None).await;
    assert_eq!(rpc(e).code, coqo_protocol::codes::FORBIDDEN);
    // Its own: the revision now first.
    let mut feed = agent
        .subscribe::<skm::Watch>(watch(&s), None)
        .await
        .unwrap();
    let first = tokio::time::timeout(TIMEOUT, feed.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.event, mine);
    daemon.stop().await;
}

/// Holds approvals until released, and says what it wrote.
struct Hold {
    started: Notify,
    release: Notify,
    fail: bool,
    calls: Mutex<Vec<(u32, SkeletonVerdict)>>,
}

impl ResolveHook for Hold {
    fn before_resolve<'a>(
        &'a self,
        skeleton: &'a Skeleton,
        outcome: &'a mut SkeletonOutcome,
    ) -> BoxFuture<'a, Result<(), ErrorObject>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push((skeleton.revision, outcome.verdict));
            assert_eq!(
                skeleton.state,
                SkeletonState::Proposed,
                "still open in the hook"
            );
            self.started.notify_one();
            self.release.notified().await;
            if self.fail {
                return Err(ErrorObject::new(
                    codes::STORAGE_ERROR,
                    "the stubs could not be written",
                ));
            }
            outcome.written.push(WrittenFile {
                root: RootId(0),
                path: "src/refund.rs".into(),
                change: ShapeChange::Add,
            });
            Ok(())
        })
    }
}

#[tokio::test]
async fn resolve_hooks_run_before_the_outcome_is_stored_or_heard() {
    let data = tempfile::tempdir().unwrap();
    let ctx = routes::tests::context_with(data.path(), ScriptedProvider::new());
    let workspaces = Arc::new(WorkspaceService::open(ctx.data.clone()).unwrap());
    let buffers = BufferService::new(
        Arc::clone(&workspaces),
        ctx.data.clone(),
        BufferConfig::default(),
    );
    let svc = SkeletonService::open(
        &ctx.data.global_db(),
        Arc::clone(&workspaces),
        buffers,
        None,
        None,
    )
    .unwrap();
    let dir = files();
    let ws = workspaces
        .open_workspace(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    let mut d = draft();
    d["criteria_refs"] = json!([]);
    let s = svc
        .create(skm::CreateSkeletonParams {
            workspace: ws.id.clone(),
            session: "s-1".into(),
            skeleton: d,
        })
        .await
        .unwrap();
    for e in ["api", "lib", "checks"] {
        svc.mark_seen(MarkSeenParams {
            id: s.id.clone(),
            revision: 1,
            elements: vec![e.into()],
        })
        .unwrap();
    }
    svc.answer(AnswerDecisionParams {
        id: s.id.clone(),
        revision: 1,
        decision: "d1".into(),
        option: None,
        text: Some("Only with a manager's note".into()),
    })
    .unwrap();
    let mut watch = svc
        .watch(WatchSkeletonParams {
            workspace: ws.id.clone(),
            session: "s-1".into(),
            id: s.id.clone(),
            revision: Some(1),
        })
        .await
        .unwrap();
    let now = tokio::time::timeout(TIMEOUT, watch.events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(now.event.state, SkeletonState::Proposed);
    assert!(now.event.review_gaps().is_empty());

    // A hook that fails: the revision stays under review.
    let failing = Arc::new(Hold {
        started: Notify::new(),
        release: Notify::new(),
        fail: true,
        calls: Mutex::default(),
    });
    svc.on_resolved(Arc::clone(&failing) as Arc<dyn ResolveHook>);
    let resolving = {
        let svc = Arc::clone(&svc);
        let id = s.id.clone();
        tokio::spawn(async move {
            svc.resolve(&id, 1, SkeletonOutcome::new(SkeletonVerdict::Approved, 9))
                .await
        })
    };
    failing.started.notified().await;
    failing.release.notify_one();
    let e = resolving.await.unwrap().unwrap_err();
    assert_eq!(e.message, "the stubs could not be written");
    assert_eq!(
        svc.get(SkeletonParams {
            id: s.id.clone(),
            revision: Some(1)
        })
        .await
        .unwrap()
        .state,
        SkeletonState::Proposed
    );

    // Hooks run in order; while one runs, nothing is stored or sent to the
    // agent's wait. What it adds is part of the outcome.
    let svc2 = {
        let workspaces = Arc::clone(&workspaces);
        let buffers = BufferService::new(
            Arc::clone(&workspaces),
            ctx.data.clone(),
            BufferConfig::default(),
        );
        SkeletonService::open(&ctx.data.global_db(), workspaces, buffers, None, None).unwrap()
    };
    let hold = Arc::new(Hold {
        started: Notify::new(),
        release: Notify::new(),
        fail: false,
        calls: Mutex::default(),
    });
    svc2.on_resolved(Arc::clone(&hold) as Arc<dyn ResolveHook>);
    let mut watch = svc2
        .watch(WatchSkeletonParams {
            workspace: ws.id.clone(),
            session: "s-1".into(),
            id: s.id.clone(),
            revision: Some(1),
        })
        .await
        .unwrap();
    tokio::time::timeout(TIMEOUT, watch.events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let resolving = {
        let svc = Arc::clone(&svc2);
        let id = s.id.clone();
        tokio::spawn(async move {
            svc.resolve(&id, 1, SkeletonOutcome::new(SkeletonVerdict::Approved, 9))
                .await
        })
    };
    hold.started.notified().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), watch.events.next())
            .await
            .is_err(),
        "the wait hears nothing while the hook runs"
    );
    assert_eq!(
        svc2.get(SkeletonParams {
            id: s.id.clone(),
            revision: Some(1)
        })
        .await
        .unwrap()
        .state,
        SkeletonState::Proposed
    );
    hold.release.notify_one();
    let done = resolving.await.unwrap().unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    let heard = tokio::time::timeout(TIMEOUT, watch.events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(heard.event, done);
    let outcome = done.outcome.unwrap();
    assert_eq!(outcome.written[0].path, "src/refund.rs");
    assert_eq!(
        *hold.calls.lock().unwrap(),
        [(1, SkeletonVerdict::Approved)]
    );
    // Resolved once only.
    let e = svc2
        .resolve(
            &s.id,
            1,
            SkeletonOutcome::new(SkeletonVerdict::Abandoned, 10),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, codes::SKELETON_CLOSED);
    ctx.shutdown.cancel();
}
