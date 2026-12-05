// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*` against the real router: a draft with problems refused in
//! full with nothing stored, revisions and supersede with the review
//! carried over for unchanged elements only, the approval gate, the
//! session's `needs_input`, its alert and transcript, flow anchors resolved
//! after an edit, and the resolve hooks running before anyone hears of the
//! outcome. Then approving (the gate, the mode switch while the agent's
//! tool call is open, the stubs written into files and open buffers, all
//! or none), sending back, draft edits and abandoning (#275). The bridge's `propose_skeleton` is tested end to end in `mcp_tools::bridge_tests`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coqo_agents::model::{
    self as agm, AgentState, CreateSessionParams, SessionParams, SessionUpdate,
};
use coqo_agents::testing::ScriptedProvider;
use coqo_protocol::methods::alerts::{self as alm, AlertKind, AlertTarget};
use coqo_protocol::methods::buffer as bufm;
use coqo_protocol::methods::codes;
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
        Self::start_with(dir, ScriptedProvider::new()).await
    }

    async fn start_with(dir: &Path, agent: ScriptedProvider) -> Self {
        let ctx = routes::tests::context_with(dir, agent);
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
            .issue_ticket(ws.id.0.clone(), session, crate::auth::TICKET_TTL)
            .unwrap();
        self.connect(token).await
    }

    async fn stop(self) {
        self.ctx.shutdown.cancel();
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
            parent: None,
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
            "id": "api", "role": "Refund amounts",
            "path": "src/refund.rs", "change": "add", "content": "/// A refund.\npub struct Refund;\n",
        }, {
            "id": "lib", "role": "Wire it",
            "path": "src/lib.rs", "change": "modify",
            "edits": [{ "old_text": "pub mod orders;\n", "new_text": "pub mod orders;\npub mod refund;\n" }],
        }, {
            "id": "checks", "role": "Guard the amount",
            "path": "src/orders.rs", "change": "modify",
            "edits": [{
                "old_text": "    let refunded = order.refunded();\n",
                "new_text": "    let refunded = order.refunded();\n    // TODO(skeleton): reject over-refunds\n",
            }, {
                "old_text": "    order.record_refund(amount)?;\n",
                "new_text": "    order.record_refund(amount)?;\n    // TODO(skeleton): record the partial refund\n",
            }],
        }],
        "decisions": [{
            "id": "d1", "question": "Allow refunds after 90 days?",
            "options": ["Yes", "No"], "element_refs": ["checks"],
            "at": "// TODO(skeleton): reject over-refunds",
        }],
    })
}

/// What `draft()`'s `checks` element proposes for `src/orders.rs`.
const ORDERS_PROPOSED: &str = "pub fn process_refund(order: &Order, amount: u64) -> Result<(), Error> {\n    let paid = order.paid();\n    let refunded = order.refunded();\n    // TODO(skeleton): reject over-refunds\n    order.record_refund(amount)?;\n    // TODO(skeleton): record the partial refund\n    Ok(())\n}\n";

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
    // outside the workspace, an edit whose old text is not in its file, a
    // criterion the session lacks.
    bad["elements"][0]["path"] = json!("src/lib.rs");
    bad["elements"][1]["path"] = json!("src/nope.rs");
    bad["elements"].as_array_mut().unwrap().push(json!({
        "id": "gone", "role": "Out", "path": "../outside.rs", "change": "remove",
    }));
    bad["elements"][2]["edits"][0]["old_text"] = json!("fn cancel_order");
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
            "elements[0].path",
            "elements[1].path",
            "elements[2].edits[0].old_text",
            "elements[3].path",
        ],
        "{problems:#?}"
    );
    for part in [
        "\n- criteria_refs[0]: no acceptance criterion `AC9`; this session's are AC1",
        "\n- elements[0].path: src/lib.rs already exists in",
        "\n- elements[1].path: there is no file src/nope.rs in",
        "\n- elements[2].edits[0].old_text: is not in src/orders.rs; quote it exactly as it is now",
        "\n- elements[3].path: ../outside.rs is outside the workspace",
    ] {
        assert!(e.message.contains(part), "{part:?} in {}", e.message);
    }
    assert!(list(&ui, &ws, true).await.is_empty(), "nothing is stored");
    assert_ne!(info(&ui, &s).await.state, AgentState::NeedsInput);

    // Moving onto a file, two elements removing one and a third changing
    // it: each said once. Two elements changing one file are refused too.
    let mut bad = draft();
    bad["elements"][0] = json!({
        "id": "api", "role": "Moved", "path": "src/lib.rs", "change": "move", "moved_from": "src/old.rs",
    });
    bad["elements"][1] =
        json!({ "id": "lib", "role": "Gone", "path": "src/orders.rs", "change": "remove" });
    bad["elements"].as_array_mut().unwrap().push(json!({
        "id": "again", "role": "Again", "path": "src/orders.rs", "change": "remove",
    }));
    let e = rpc(propose(&agent, &ws, &s, bad).await);
    let problems: SkeletonProblems = serde_json::from_value(e.data.clone().unwrap()).unwrap();
    let at: Vec<&str> = problems.problems.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        at,
        ["elements[0].path", "elements[2].path", "elements[3].path"],
        "{problems:#?}"
    );
    let mut bad = draft();
    bad["elements"][1]["path"] = json!("src/orders.rs");
    bad["elements"][1]["edits"][0] = json!({ "old_text": "    Ok(())\n", "new_text": "    // TODO(skeleton): log it\n    Ok(())\n" });
    let e = rpc(propose(&agent, &ws, &s, bad).await);
    let problems: SkeletonProblems = serde_json::from_value(e.data.clone().unwrap()).unwrap();
    assert_eq!(problems.problems.len(), 1, "{problems:#?}");
    assert_eq!(
        problems.problems[0].message,
        "src/orders.rs is also in elements[1]; a file has one element: put all its edits in one"
    );

    // A decision's `at` must be a line of its element's code, once.
    let mut bad = draft();
    bad["decisions"][0]["at"] = json!("Ok(())");
    bad["decisions"].as_array_mut().unwrap().push(json!({
        "id": "d2", "question": "Which?", "element_refs": ["checks"], "at": "// TODO(skeleton)",
    }));
    let e = rpc(propose(&agent, &ws, &s, bad).await);
    let problems: SkeletonProblems = serde_json::from_value(e.data.clone().unwrap()).unwrap();
    let said: Vec<String> = problems
        .problems
        .iter()
        .map(|p| format!("{}: {}", p.path, p.message))
        .collect();
    assert_eq!(
        said,
        [
            "decisions[1].at: matches 2 lines of element `checks`'s code (src/orders.rs); quote one that occurs once",
        ],
        "`Ok(())` is a line of the code, once: {said:#?}"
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
    // Every element is a file with its whole proposed text (ADR 0054):
    // the new file, or the edits applied to the file as it is now.
    assert!(one.elements.iter().all(|e| e.flow.is_none()));
    assert_eq!(
        one.elements[0].shape.as_ref().unwrap().stub.as_deref(),
        Some("/// A refund.\npub struct Refund;\n")
    );
    assert_eq!(
        lib.stub.as_deref(),
        Some("pub mod orders;\npub mod refund;\n")
    );
    let checks = one.elements[2].shape.as_ref().unwrap();
    assert_eq!(checks.change, ShapeChange::Modify);
    assert_eq!(checks.stub.as_deref(), Some(ORDERS_PROPOSED));
    assert_eq!(
        one.decisions[0].at.as_deref(),
        Some("// TODO(skeleton): reject over-refunds")
    );
    // A revision in the text form of an older Coqo (a new file with no
    // code) is never approved.
    let mut text_form = one.clone();
    text_form.elements[0].shape.as_mut().unwrap().stub = None;
    let e = super::check_code_form(&text_form).unwrap_err();
    assert!(
        e.message.contains("text form of an older Coqo"),
        "{}",
        e.message
    );
    assert!(super::check_code_form(&one).is_ok());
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
    // The user clears a mark by hand, and sets it again (#752).
    let summary = ui
        .request::<skm::UnmarkSeen>(seen(&["checks"], 1))
        .await
        .unwrap();
    assert_eq!(summary.seen, 1);
    let e = rpc(ui.request::<skm::UnmarkSeen>(seen(&["nope"], 1)).await);
    assert_eq!(e.code, coqo_protocol::codes::INVALID_PARAMS);
    let summary = ui
        .request::<skm::MarkSeen>(seen(&["checks"], 1))
        .await
        .unwrap();
    assert_eq!(summary.seen, 2);
    let e = rpc(ui.request::<skm::Answer>(answer("Maybe", 1)).await);
    assert!(
        e.message
            .contains("has no option `Maybe` (its options: Yes, No)"),
        "{}",
        e.message
    );
    ui.request::<skm::Answer>(answer("No", 1)).await.unwrap();
    // No option and no words clears the answer (#610), and it can be given again.
    let clear = AnswerDecisionParams {
        option: None,
        ..answer("No", 1)
    };
    let summary = ui.request::<skm::Answer>(clear).await.unwrap();
    assert_eq!(summary.answered, 0);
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

    // Revision 2 changes the checks' code: revision 1 is superseded; the
    // other files stay seen, the checks and the decision on them are
    // reviewed again.
    let mut next = draft();
    next["elements"][2]["edits"][1]["new_text"] = json!(
        "    order.record_refund(amount)?;\n    // TODO(skeleton): record it with its currency\n"
    );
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
    // Back to revision 1's code: changed from revision 2, so unseen.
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

// ---- approving, sending back, draft edits, abandoning (#275) ----------------------

/// Every file under `dir` and its bytes: the worktree, to compare byte for
/// byte.
fn snapshot(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn read(dir: &Path, path: &str) -> String {
    std::fs::read_to_string(dir.join(path)).unwrap()
}

/// Everything seen and every decision answered.
async fn review_all(ui: &Client, s: &Skeleton) {
    ui.request::<skm::MarkSeen>(MarkSeenParams {
        id: s.id.clone(),
        revision: s.revision,
        elements: s.elements.iter().map(|e| e.id.clone()).collect(),
    })
    .await
    .unwrap();
    for d in &s.decisions {
        ui.request::<skm::Answer>(AnswerDecisionParams {
            id: s.id.clone(),
            revision: s.revision,
            decision: d.id.clone(),
            option: d.options.first().cloned(),
            text: Some("as you see fit".into()),
        })
        .await
        .unwrap();
    }
}

fn approve(s: &Skeleton) -> skm::ApproveSkeletonParams {
    skm::ApproveSkeletonParams {
        id: s.id.clone(),
        revision: s.revision,
        mode: None,
        note: None,
    }
}

type BufferChanges = coqo_protocol::Subscription<bufm::Changes>;

async fn open_buffer(
    ui: &Client,
    ws: &WorkspaceInfo,
    path: &str,
) -> (bufm::OpenResult, BufferChanges) {
    let open = ui
        .request::<bufm::Open>(bufm::OpenParams {
            workspace: ws.id.clone(),
            root: ws.roots[0].id,
            path: path.to_owned(),
            replica: None,
        })
        .await
        .unwrap();
    let changes = ui
        .subscribe::<bufm::Changes>(
            bufm::ChangesParams {
                buffer: open.buffer,
            },
            Some(open.rev),
        )
        .await
        .unwrap();
    (open, changes)
}

async fn next_change(changes: &mut BufferChanges) -> bufm::BufferChange {
    tokio::time::timeout(TIMEOUT, changes.next())
        .await
        .expect("a buffer change in time")
        .unwrap()
        .unwrap()
        .event
}

async fn reopen(ui: &Client, ws: &WorkspaceInfo, path: &str) -> bufm::OpenResult {
    ui.request::<bufm::Open>(bufm::OpenParams {
        workspace: ws.id.clone(),
        root: ws.roots[0].id,
        path: path.to_owned(),
        replica: None,
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn approving_needs_the_review_then_writes_the_stubs_into_files_and_open_buffers() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    let (lib, mut lib_changes) = open_buffer(&ui, &ws, "src/lib.rs").await;
    let before = snapshot(dir.path());

    // Nothing reviewed: refused with what is left, nothing written.
    let e = rpc(ui.request::<skm::Approve>(approve(&one)).await);
    assert_eq!(e.code, codes::SKELETON_NOT_REVIEWED);
    let gaps: ReviewGaps = serde_json::from_value(e.data.unwrap()).unwrap();
    assert_eq!(gaps.unanswered, ["d1"]);
    assert_eq!(gaps.unseen, ["api", "lib", "checks"]);
    // Every decision answered, one element not seen: still refused.
    ui.request::<skm::MarkSeen>(MarkSeenParams {
        id: one.id.clone(),
        revision: 1,
        elements: vec!["api".into(), "lib".into()],
    })
    .await
    .unwrap();
    ui.request::<skm::Answer>(AnswerDecisionParams {
        id: one.id.clone(),
        revision: 1,
        decision: "d1".into(),
        option: Some("No".into()),
        text: None,
    })
    .await
    .unwrap();
    let e = rpc(ui.request::<skm::Approve>(approve(&one)).await);
    assert_eq!(e.code, codes::SKELETON_NOT_REVIEWED);
    let gaps: ReviewGaps = serde_json::from_value(e.data.unwrap()).unwrap();
    assert!(gaps.unanswered.is_empty());
    assert_eq!(gaps.unseen, ["checks"]);
    assert_eq!(
        snapshot(dir.path()),
        before,
        "nothing written while refused"
    );

    // Seen and answered: approved, and the stubs are in the files.
    review_all(&ui, &one).await;
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    let outcome = done.outcome.clone().unwrap();
    assert_eq!(outcome.verdict, SkeletonVerdict::Approved);
    let root = ws.roots[0].id;
    assert_eq!(
        outcome.written,
        [
            WrittenFile {
                root,
                path: "src/refund.rs".into(),
                change: ShapeChange::Add
            },
            WrittenFile {
                root,
                path: "src/lib.rs".into(),
                change: ShapeChange::Modify
            },
            WrittenFile {
                root,
                path: "src/orders.rs".into(),
                change: ShapeChange::Modify
            },
        ]
    );
    // The fake session never started, so it has no modes to leave.
    assert_eq!(outcome.mode, None);
    assert_eq!(
        read(dir.path(), "src/refund.rs"),
        "/// A refund.\npub struct Refund;\n"
    );
    assert_eq!(
        read(dir.path(), "src/lib.rs"),
        "pub mod orders;\npub mod refund;\n"
    );
    // The pseudo-code blocks are in the file, where the build fills them
    // in (ADR 0054).
    assert_eq!(read(dir.path(), "src/orders.rs"), ORDERS_PROPOSED);

    // The open buffer has it as the session's change, saved.
    let change = next_change(&mut lib_changes).await;
    assert_eq!(change.origin, bufm::Origin::agent(s.clone()));
    let saved = next_change(&mut lib_changes).await;
    assert_eq!(saved.origin.kind, bufm::OriginKind::Save);
    assert!(!saved.dirty);
    let reopened = reopen(&ui, &ws, "src/lib.rs").await;
    assert_eq!(reopened.buffer, lib.buffer);
    assert_eq!(reopened.text, "pub mod orders;\npub mod refund;\n");
    assert!(!reopened.dirty);

    // Who changed them: the session, on the user's approval.
    until("provenance of the stubs", async || {
        let by = ui
            .request::<agm::ChangedBy>(agm::ChangedByParams {
                workspace: ws.id.clone(),
                root,
                paths: vec!["src/lib.rs".into(), "src/refund.rs".into()],
            })
            .await
            .unwrap();
        by.sessions
            .iter()
            .any(|c| c.session.0 == s && c.paths.len() == 2)
            .then_some(())
    })
    .await;

    // Once only.
    let e = rpc(ui.request::<skm::Approve>(approve(&one)).await);
    assert_eq!(e.code, codes::SKELETON_CLOSED);
    assert_ne!(info(&ui, &s).await.state, AgentState::NeedsInput);
    daemon.stop().await;
}

#[tokio::test]
async fn approval_switches_the_mode_while_the_tool_call_is_open_then_writes_then_answers() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use coqo_agents::AgentUpdate;
    use coqo_agents::testing::{Call, Step};

    let mode = |id: &str| agm::SessionMode {
        id: id.into(),
        name: id.into(),
        description: None,
    };
    let tool_open = Arc::new(Notify::new());
    let worktree: Arc<Mutex<Option<std::path::PathBuf>>> = Arc::default();
    let heard = Arc::new(AtomicBool::new(false));
    // What had happened when the agent got `session/set_mode`: the mode,
    // whether a stub was on disk, whether the tool result was out.
    let at_set_mode: Arc<Mutex<Vec<(String, bool, bool)>>> = Arc::default();
    let provider = {
        let (worktree, heard, at) = (
            Arc::clone(&worktree),
            Arc::clone(&heard),
            Arc::clone(&at_set_mode),
        );
        ScriptedProvider::new()
            .on_start([AgentUpdate::Modes(agm::SessionModes {
                current_mode_id: "plan".into(),
                available_modes: vec![mode("default"), mode("acceptEdits"), mode("plan")],
            })])
            .turn([
                Step::Update(AgentUpdate::ToolCall(agm::ToolCall {
                    id: agm::ToolCallId("t1".into()),
                    title: "propose_skeleton".into(),
                    name: Some("propose_skeleton".into()),
                    kind: agm::ToolKind::default(),
                    status: agm::ToolCallStatus::InProgress,
                    content: vec![],
                    locations: vec![],
                    raw_input: None,
                    raw_output: None,
                    ..Default::default()
                })),
                // The tool call stays open until the test says.
                Step::Wait(Arc::clone(&tool_open)),
                Step::Stop(agm::StopReason::EndTurn),
            ])
            .on_set_mode(move |m| {
                let written = worktree
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|d| d.join("src/refund.rs").exists());
                at.lock()
                    .unwrap()
                    .push((m.to_owned(), written, heard.load(Ordering::SeqCst)));
            })
    };
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start_with(data.path(), provider.clone()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    *worktree.lock().unwrap() = Some(dir.path().to_path_buf());
    let s = session(&ui, &dir, &ws).await;
    let sid = agm::SessionId(s.clone());
    ui.request::<agm::Prompt>(agm::PromptParams {
        session: sid.clone(),
        content: vec![agm::ContentBlock::text("Partial refunds, please")],
    })
    .await
    .unwrap();
    until("the turn to run in plan mode", async || {
        let snap = ui
            .request::<agm::Get>(SessionParams {
                session: sid.clone(),
            })
            .await
            .unwrap();
        (snap.running && snap.modes.is_some_and(|m| m.current_mode_id == "plan")).then_some(())
    })
    .await;
    let agent = daemon.agent(&ws, &s).await;
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    assert_eq!(one.session_mode.as_deref(), Some("plan"));

    // The agent's tool call waits on the revision.
    let mut wait = agent
        .subscribe::<skm::Watch>(
            WatchSkeletonParams {
                workspace: ws.id.clone(),
                session: s.clone(),
                id: one.id.clone(),
                revision: Some(1),
            },
            None,
        )
        .await
        .unwrap();
    let now = tokio::time::timeout(TIMEOUT, wait.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(now.event.state, SkeletonState::Proposed);
    let listening = {
        let (heard, provider, dir) = (
            Arc::clone(&heard),
            provider.clone(),
            dir.path().to_path_buf(),
        );
        tokio::spawn(async move {
            // The review's changes come first; the outcome ends the wait.
            let ended = loop {
                let s = tokio::time::timeout(TIMEOUT, wait.next())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap()
                    .event;
                if !s.state.is_open() {
                    break s;
                }
            };
            heard.store(true, Ordering::SeqCst);
            // When the tool result goes out, the mode is switched and the
            // stubs are there.
            let switched = provider
                .calls()
                .contains(&Call::SetMode("acceptEdits".into()));
            (ended, switched, dir.join("src/refund.rs").exists())
        })
    };

    review_all(&ui, &one).await;
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(
        done.outcome.as_ref().unwrap().mode.as_deref(),
        Some("acceptEdits")
    );
    let (ended, switched, written) = listening.await.unwrap();
    assert_eq!(ended.state, SkeletonState::Approved);
    assert!(switched && written, "the result goes out after both");
    assert_eq!(
        *at_set_mode.lock().unwrap(),
        [("acceptEdits".to_owned(), false, false)],
        "set_mode came first: before the stubs and before the tool result"
    );
    // ... while the tool call was open: the turn still runs, never
    // cancelled, now in acceptEdits.
    let snap = ui
        .request::<agm::Get>(SessionParams {
            session: sid.clone(),
        })
        .await
        .unwrap();
    assert!(snap.running);
    assert_eq!(snap.info.mode.as_deref(), Some("acceptEdits"));
    assert!(!provider.calls().contains(&Call::Cancel));
    tool_open.notify_one();
    daemon.stop().await;
}

#[tokio::test]
async fn a_file_changed_since_the_proposal_refuses_the_approval_and_writes_nothing() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    review_all(&ui, &one).await;

    // Meanwhile the user changes lib.rs, and someone adds refund.rs.
    write(
        dir.path(),
        "src/lib.rs",
        "pub mod orders;\npub mod billing;\n",
    );
    write(dir.path(), "src/refund.rs", "// mine\n");
    let before = snapshot(dir.path());
    let e = rpc(ui.request::<skm::Approve>(approve(&one)).await);
    assert_eq!(e.code, codes::SKELETON_CONFLICT);
    assert!(e.message.contains("nothing was written"), "{}", e.message);
    let conflicts: skm::SkeletonConflicts = serde_json::from_value(e.data.unwrap()).unwrap();
    let files: Vec<(&str, &str)> = conflicts
        .files
        .iter()
        .map(|c| (c.path.as_str(), c.reason.as_str()))
        .collect();
    assert_eq!(
        files,
        [
            ("src/refund.rs", "it exists now; it did not when proposed"),
            ("src/lib.rs", "it changed since the proposal"),
        ]
    );
    assert_eq!(snapshot(dir.path()), before, "byte for byte as it was");
    assert_eq!(get(&ui, &one.id, 1).await.state, SkeletonState::Proposed);

    // Put back as proposed: the approval goes through.
    write(dir.path(), "src/lib.rs", "pub mod orders;\n");
    std::fs::remove_file(dir.path().join("src/refund.rs")).unwrap();
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    assert_eq!(
        read(dir.path(), "src/lib.rs"),
        "pub mod orders;\npub mod refund;\n"
    );
    daemon.stop().await;
}

#[tokio::test]
async fn a_write_that_fails_puts_back_every_file_written_before_it() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    write(dir.path(), "src/legacy.rs", "pub fn legacy() {}\n");
    let s = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;
    let file = |id: &str, file: Value| {
        let mut e = json!({ "id": id, "role": "A piece" });
        for (k, v) in file.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    };
    let d = json!({
        "title": "Reshape",
        "summary": "Many files at once.",
        "elements": [
            file("lib", json!({ "path": "src/lib.rs", "change": "modify", "edits": [{ "old_text": "pub mod orders;\n", "new_text": "pub mod orders;\npub mod sub;\n" }] })),
            file("new", json!({ "path": "src/sub/mod.rs", "change": "add", "content": "//! New.\n" })),
            file("old", json!({ "path": "src/old.rs", "change": "remove" })),
            file("mv", json!({ "path": "src/moved/legacy.rs", "change": "move", "moved_from": "src/legacy.rs", "edits": [{ "old_text": "pub fn legacy() {}", "new_text": "pub fn legacy() { todo!() }" }] })),
            file("last", json!({ "path": "blocked/last.rs", "change": "add", "content": "//! Last.\n" })),
        ],
    });
    let one = propose(&agent, &ws, &s, d).await.unwrap();
    review_all(&ui, &one).await;
    let (_lib, mut lib_changes) = open_buffer(&ui, &ws, "src/lib.rs").await;
    // The last write cannot happen: a file is where its folder must go.
    write(dir.path(), "blocked", "not a folder\n");
    let before = snapshot(dir.path());

    let e = rpc(ui.request::<skm::Approve>(approve(&one)).await);
    assert!(
        e.message
            .starts_with("the approved stubs could not be written, so none were"),
        "{}",
        e.message
    );
    assert_eq!(
        snapshot(dir.path()),
        before,
        "every file put back, byte for byte"
    );
    assert!(
        !dir.path().join("src/sub").exists(),
        "the folder made for it went too"
    );
    assert!(!dir.path().join("src/moved").exists());
    assert_eq!(get(&ui, &one.id, 1).await.state, SkeletonState::Proposed);
    // The open buffer got the stub and then its text back, saved each time.
    let changes = [
        next_change(&mut lib_changes).await,
        next_change(&mut lib_changes).await,
        next_change(&mut lib_changes).await,
        next_change(&mut lib_changes).await,
    ];
    let kinds: Vec<bufm::OriginKind> = changes.iter().map(|c| c.origin.kind).collect();
    assert_eq!(
        kinds,
        [
            bufm::OriginKind::Agent,
            bufm::OriginKind::Save,
            bufm::OriginKind::Agent,
            bufm::OriginKind::Save
        ]
    );
    assert!(!changes[3].dirty);
    assert_eq!(
        reopen(&ui, &ws, "src/lib.rs").await.text,
        "pub mod orders;\n"
    );

    // Out of the way: all of it is written.
    std::fs::remove_file(dir.path().join("blocked")).unwrap();
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    let written: Vec<(&str, ShapeChange)> = done
        .outcome
        .as_ref()
        .unwrap()
        .written
        .iter()
        .map(|w| (w.path.as_str(), w.change))
        .collect();
    assert_eq!(
        written,
        [
            ("src/lib.rs", ShapeChange::Modify),
            ("src/sub/mod.rs", ShapeChange::Add),
            ("src/old.rs", ShapeChange::Remove),
            ("src/moved/legacy.rs", ShapeChange::Move),
            ("blocked/last.rs", ShapeChange::Add),
        ]
    );
    assert!(!dir.path().join("src/old.rs").exists());
    assert!(!dir.path().join("src/legacy.rs").exists());
    assert_eq!(
        read(dir.path(), "src/moved/legacy.rs"),
        "pub fn legacy() { todo!() }\n"
    );
    assert_eq!(read(dir.path(), "blocked/last.rs"), "//! Last.\n");
    daemon.stop().await;
}

fn edit(s: &Skeleton, element: &str) -> skm::EditSkeletonParams {
    skm::EditSkeletonParams {
        id: s.id.clone(),
        revision: s.revision,
        element: element.into(),
        stub: None,
        steps: None,
    }
}

fn step(id: Option<&str>, text: &str, after_line: Option<u32>) -> skm::StepEdit {
    skm::StepEdit {
        id: id.map(str::to_owned),
        text: text.into(),
        after_line,
    }
}

#[tokio::test]
async fn draft_edits_show_in_get_mark_the_element_seen_and_are_written_on_approval() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    let before = snapshot(dir.path());
    let partial = "/// A partial refund.\npub struct PartialRefund;\n";

    // A stub edit: in `get`, not on disk, and the element is seen.
    let edited = ui
        .request::<skm::Edit>(skm::EditSkeletonParams {
            stub: Some(partial.into()),
            ..edit(&one, "api")
        })
        .await
        .unwrap();
    let api = |s: &Skeleton| s.elements[0].shape.as_ref().unwrap().stub.clone().unwrap();
    assert_eq!(api(&edited), partial);
    assert_eq!(edited.review.edited, ["api"]);
    assert_eq!(edited.review.seen, ["api"]);
    assert_eq!(get(&ui, &one.id, 1).await, edited);
    assert_eq!(snapshot(dir.path()), before, "a draft is never written");

    // The checks' code edited: a pseudo-code block reworded.
    let checks_edited = ORDERS_PROPOSED.replace(
        "// TODO(skeleton): reject over-refunds",
        "// TODO(skeleton): reject refunds above what is left",
    );
    let edited = ui
        .request::<skm::Edit>(skm::EditSkeletonParams {
            stub: Some(checks_edited.clone()),
            ..edit(&one, "checks")
        })
        .await
        .unwrap();
    assert_eq!(
        edited.elements[2].shape.as_ref().unwrap().stub.as_deref(),
        Some(checks_edited.as_str())
    );
    assert_eq!(edited.review.edited, ["api", "checks"]);
    assert_eq!(edited.review.seen, ["api", "checks"]);

    // What is refused: steps for a code element, an unknown element, and
    // (below) a revision no longer under review.
    for (bad, says) in [
        (
            skm::EditSkeletonParams {
                steps: Some(vec![step(None, "x", None)]),
                ..edit(&one, "api")
            },
            "is a shape",
        ),
        (
            skm::EditSkeletonParams {
                stub: Some("x".into()),
                ..edit(&one, "nope")
            },
            "has no element `nope`",
        ),
    ] {
        let e = rpc(ui.request::<skm::Edit>(bad).await);
        assert!(e.message.contains(says), "{says:?} in {}", e.message);
    }

    // An edit is replaced by the next one; neither stub nor steps drops it.
    let lib = ui
        .request::<skm::Edit>(skm::EditSkeletonParams {
            stub: Some("pub mod orders;\npub mod refunds;\n".into()),
            ..edit(&one, "lib")
        })
        .await
        .unwrap();
    assert_eq!(lib.review.edited, ["api", "lib", "checks"]);
    let lib = ui.request::<skm::Edit>(edit(&one, "lib")).await.unwrap();
    assert_eq!(lib.review.edited, ["api", "checks"]);
    assert_eq!(
        lib.elements[1].shape.as_ref().unwrap().stub.as_deref(),
        Some("pub mod orders;\npub mod refund;\n")
    );
    // Still seen: it was looked at.
    assert_eq!(lib.review.seen, ["api", "lib", "checks"]);

    // Approved: the edited stub is what is written, and the edits go to
    // the agent as diffs against the proposal.
    review_all(&ui, &one).await;
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(read(dir.path(), "src/refund.rs"), partial);
    assert_eq!(api(&done), partial);
    let edits = &done.outcome.as_ref().unwrap().edits;
    assert_eq!(
        edits.iter().map(|e| e.element.as_str()).collect::<Vec<_>>(),
        ["api", "checks"]
    );
    assert!(
        edits[0]
            .diff
            .starts_with("--- a/src/refund.rs\n+++ b/src/refund.rs\n"),
        "{}",
        edits[0].diff
    );
    assert!(
        edits[0].diff.contains(
            "-/// A refund.\n-pub struct Refund;\n+/// A partial refund.\n+pub struct PartialRefund;\n"
        ),
        "{}",
        edits[0].diff
    );
    assert!(
        edits[1].diff.contains(
            "-    // TODO(skeleton): reject over-refunds\n+    // TODO(skeleton): reject refunds above what is left\n"
        ),
        "{}",
        edits[1].diff
    );
    assert_eq!(read(dir.path(), "src/orders.rs"), checks_edited);
    let e = rpc(ui
        .request::<skm::Edit>(skm::EditSkeletonParams {
            stub: Some("x".into()),
            ..edit(&one, "api")
        })
        .await);
    assert_eq!(e.code, codes::SKELETON_CLOSED);
    daemon.stop().await;
}

#[tokio::test]
async fn sending_back_returns_the_comments_and_edits_and_leaves_the_worktree() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &s).await;
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    let (lib, _changes) = open_buffer(&ui, &ws, "src/lib.rs").await;
    let before = snapshot(dir.path());
    ui.request::<skm::Edit>(skm::EditSkeletonParams {
        stub: Some("pub mod orders;\npub mod refunds;\n".into()),
        ..edit(&one, "lib")
    })
    .await
    .unwrap();

    // Nothing reviewed, and yet it can be sent back.
    let comment = |element: Option<&str>, step: Option<&str>, text: &str| skm::SkeletonComment {
        element: element.map(str::to_owned),
        step: step.map(str::to_owned),
        lines: None,
        text: text.into(),
    };
    let e = rpc(ui
        .request::<skm::SendBack>(skm::SendBackSkeletonParams {
            id: one.id.clone(),
            revision: 1,
            note: None,
            comments: vec![comment(Some("api"), Some("s9"), "?")],
        })
        .await);
    assert!(e.message.contains("no step `s9`"), "{}", e.message);
    let back = ui
        .request::<skm::SendBack>(skm::SendBackSkeletonParams {
            id: one.id.clone(),
            revision: 1,
            note: Some("  Split the checks  ".into()),
            comments: vec![
                skm::SkeletonComment {
                    lines: Some(coqo_protocol::methods::editor::LineRange { start: 3, end: 3 }),
                    ..comment(Some("checks"), None, "Before the load, not after")
                },
                comment(None, None, "Fine otherwise"),
            ],
        })
        .await
        .unwrap();
    assert_eq!(back.state, SkeletonState::ChangesRequested);
    let o = back.outcome.unwrap();
    assert_eq!(o.verdict, SkeletonVerdict::ChangesRequested);
    assert_eq!(o.note.as_deref(), Some("Split the checks"));
    assert_eq!(o.comments.len(), 2);
    assert_eq!(
        o.comments[0].lines,
        Some(coqo_protocol::methods::editor::LineRange { start: 3, end: 3 })
    );
    assert_eq!(o.edits.len(), 1);
    assert_eq!(o.edits[0].element, "lib");
    assert!(
        o.edits[0]
            .diff
            .contains("-pub mod refund;\n+pub mod refunds;\n"),
        "{}",
        o.edits[0].diff
    );
    assert!(o.written.is_empty() && o.mode.is_none());
    assert_eq!(snapshot(dir.path()), before, "byte for byte as it was");
    let reopened = reopen(&ui, &ws, "src/lib.rs").await;
    assert_eq!((reopened.rev, reopened.dirty), (lib.rev, false));
    assert_ne!(info(&ui, &s).await.state, AgentState::NeedsInput);
    daemon.stop().await;
}

/// The text of each prompt the agent got, in order.
fn prompts(provider: &ScriptedProvider) -> Vec<String> {
    use coqo_agents::testing::Call;

    provider
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Prompt(content) => Some(
                content
                    .iter()
                    .filter_map(|b| match b {
                        agm::ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            ),
            _ => None,
        })
        .collect()
}

/// What the user said in each of the session's turns (the transcript).
async fn user_messages(ui: &Client, session: &agm::SessionId) -> Vec<String> {
    let mut feed = ui
        .subscribe::<agm::Updates>(
            SessionParams {
                session: session.clone(),
            },
            Some(0),
        )
        .await
        .unwrap();
    let head = ui
        .request::<agm::Get>(SessionParams {
            session: session.clone(),
        })
        .await
        .unwrap()
        .head;
    let mut said = Vec::new();
    while let Ok(Some(Ok(u))) = tokio::time::timeout(TIMEOUT, feed.next()).await {
        if let SessionUpdate::UserMessage { content, .. } = &u.event {
            for b in content {
                if let agm::ContentBlock::Text { text } = b {
                    said.push(text.clone());
                }
            }
        }
        if u.seq >= head {
            break;
        }
    }
    said
}

/// Wait until `session`'s turn has ended and it waits on the user again.
async fn waiting_again(ui: &Client, session: &agm::SessionId) {
    until("the session to wait for the review again", async || {
        let snap = ui
            .request::<agm::Get>(SessionParams {
                session: session.clone(),
            })
            .await
            .unwrap();
        (!snap.running && snap.info.state == AgentState::NeedsInput).then_some(())
    })
    .await;
}

/// #560: the user stops the turn while Claude waits on its skeleton. The
/// skeleton stays under review, the user can still approve it, the stubs
/// are written, and the outcome reaches the agent as its next turn.
#[tokio::test]
async fn a_stopped_turn_keeps_the_skeleton_and_the_next_turn_hears_the_outcome() {
    use coqo_agents::testing::Step;

    let running = Arc::new(Notify::new());
    let provider = ScriptedProvider::new().turn([Step::Wait(Arc::clone(&running))]);
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start_with(data.path(), provider.clone()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let sid = agm::SessionId(s.clone());
    ui.request::<agm::Prompt>(agm::PromptParams {
        session: sid.clone(),
        content: vec![agm::ContentBlock::text("Partial refunds")],
    })
    .await
    .unwrap();
    let agent = daemon.agent(&ws, &s).await;
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    // The agent's tool call waits on it, and is still subscribed when the
    // turn is stopped (as a cancelled MCP call may be).
    let _tool_call = agent
        .subscribe::<skm::Watch>(
            WatchSkeletonParams {
                workspace: ws.id.clone(),
                session: s.clone(),
                id: one.id.clone(),
                revision: Some(1),
            },
            None,
        )
        .await
        .unwrap();

    // Stop (or Escape in the composer) while the skeleton waits.
    ui.request::<agm::Cancel>(SessionParams {
        session: sid.clone(),
    })
    .await
    .unwrap();
    waiting_again(&ui, &sid).await;
    assert_eq!(get(&ui, &one.id, 1).await.state, SkeletonState::Proposed);
    assert!(
        info(&ui, &s)
            .await
            .state_reason
            .unwrap()
            .contains("skeleton")
    );

    // The user asks something meanwhile: the agent is told the skeleton
    // still waits, and the user's message is all the transcript shows.
    ui.request::<agm::Prompt>(agm::PromptParams {
        session: sid.clone(),
        content: vec![agm::ContentBlock::text("Why a new file?")],
    })
    .await
    .unwrap();
    waiting_again(&ui, &sid).await;
    let asked = prompts(&provider).pop().unwrap();
    assert!(asked.contains("is still under review"), "{asked}");
    assert!(asked.ends_with("Why a new file?"), "{asked}");
    assert_eq!(get(&ui, &one.id, 1).await.state, SkeletonState::Proposed);

    // Approving still writes the stubs, and the idle session's next turn
    // carries the outcome as the tool result would have said it.
    review_all(&ui, &one).await;
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    assert!(dir.path().join("src/refund.rs").exists());
    let told = until("the outcome to reach the agent", async || {
        let p = prompts(&provider);
        (p.len() == 3).then(|| p[2].clone())
    })
    .await;
    assert!(told.contains("The user approved skeleton"), "{told}");
    assert!(told.contains("Coqo wrote the approved skeleton"), "{told}");
    assert!(told.contains("src/refund.rs"), "{told}");
    until("the delivering turn to end", async || {
        let snap = ui
            .request::<agm::Get>(SessionParams {
                session: sid.clone(),
            })
            .await
            .unwrap();
        (!snap.running && snap.turns == 3).then_some(())
    })
    .await;
    let said = user_messages(&ui, &sid).await;
    assert_eq!(
        said.last().unwrap(),
        "I approved the skeleton \u{201c}Partial refunds\u{201d} (revision 1) in Coqo."
    );
    assert!(!said.iter().any(|m| m.contains("[Coqo]")), "{said:?}");

    // Once heard, the next prompt says nothing more of it.
    ui.request::<agm::Prompt>(agm::PromptParams {
        session: sid.clone(),
        content: vec![agm::ContentBlock::text("Thanks")],
    })
    .await
    .unwrap();
    let last = until("the fourth prompt", async || {
        let p = prompts(&provider);
        (p.len() == 4).then(|| p[3].clone())
    })
    .await;
    assert_eq!(last, "Thanks");
    daemon.stop().await;
}

/// #560: an outcome a waiting tool call of the running turn heard is not
/// sent again; one sent back while the agent's turn runs on without
/// waiting goes out when that turn ends.
#[tokio::test]
async fn an_outcome_goes_to_the_agent_once() {
    use coqo_agents::testing::Step;

    let first = Arc::new(Notify::new());
    let second = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([Step::Wait(Arc::clone(&first))])
        .turn([Step::Wait(Arc::clone(&second))]);
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start_with(data.path(), provider.clone()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let s = session(&ui, &dir, &ws).await;
    let sid = agm::SessionId(s.clone());
    let prompt = async |text: &str| {
        ui.request::<agm::Prompt>(agm::PromptParams {
            session: sid.clone(),
            content: vec![agm::ContentBlock::text(text)],
        })
        .await
        .unwrap()
    };
    let turn_ended = async |turns: u64| {
        until("the turn to end", async || {
            let snap = ui
                .request::<agm::Get>(SessionParams {
                    session: sid.clone(),
                })
                .await
                .unwrap();
            (!snap.running && snap.turns == turns).then_some(())
        })
        .await;
    };
    let agent = daemon.agent(&ws, &s).await;
    let watch = async |sk: &Skeleton| {
        agent
            .subscribe::<skm::Watch>(
                WatchSkeletonParams {
                    workspace: ws.id.clone(),
                    session: s.clone(),
                    id: sk.id.clone(),
                    revision: Some(sk.revision),
                },
                None,
            )
            .await
            .unwrap()
    };

    // Turn 1: the tool call waits and hears it sent back.
    prompt("Partial refunds").await;
    let one = propose(&agent, &ws, &s, draft()).await.unwrap();
    let mut tool_call = watch(&one).await;
    ui.request::<skm::SendBack>(skm::SendBackSkeletonParams {
        id: one.id.clone(),
        revision: 1,
        note: Some("Smaller, please".into()),
        comments: vec![],
    })
    .await
    .unwrap();
    let heard = until("the tool call to hear it", async || {
        let s = tokio::time::timeout(TIMEOUT, tool_call.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .event;
        (!s.state.is_open()).then_some(s)
    })
    .await;
    assert_eq!(heard.state, SkeletonState::ChangesRequested);
    first.notify_one();
    turn_ended(1).await;

    // Turn 2: r2 is proposed with `wait: false` (no tool call waits) and
    // sent back while the turn runs on: it goes out when the turn ends.
    prompt("Go on").await;
    let two = propose(&agent, &ws, &s, draft()).await.unwrap();
    assert_eq!(two.revision, 2);
    ui.request::<skm::SendBack>(skm::SendBackSkeletonParams {
        id: two.id.clone(),
        revision: 2,
        note: Some("Even smaller".into()),
        comments: vec![],
    })
    .await
    .unwrap();
    assert_eq!(prompts(&provider).len(), 2, "not while the turn runs");
    second.notify_one();
    let told = until("r2's outcome to reach the agent", async || {
        let p = prompts(&provider);
        (p.len() == 3).then(|| p[2].clone())
    })
    .await;
    assert!(told.contains("revision 2"), "{told}");
    assert!(told.contains("Even smaller"), "{told}");
    assert!(!told.contains("Smaller, please"), "r1 was heard: {told}");
    turn_ended(3).await;
    assert_eq!(prompts(&provider).len(), 3);
    daemon.stop().await;
}

#[tokio::test]
async fn a_closed_session_abandons_the_proposal() {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let before = snapshot(dir.path());

    // A session closed while its skeleton is under review (no turn ran).
    let other = session(&ui, &dir, &ws).await;
    let theirs = daemon.agent(&ws, &other).await;
    let two = propose(&theirs, &ws, &other, draft()).await.unwrap();
    ui.request::<agm::Close>(SessionParams {
        session: agm::SessionId(other.clone()),
    })
    .await
    .unwrap();
    let gone = until(
        "the closed session's skeleton to be abandoned",
        async || {
            let s = get(&ui, &two.id, 1).await;
            (s.state == SkeletonState::Abandoned).then_some(s)
        },
    )
    .await;
    assert!(gone.outcome.unwrap().note.unwrap().contains("closed"));
    assert_eq!(snapshot(dir.path()), before, "abandoning writes nothing");
    daemon.stop().await;
}
