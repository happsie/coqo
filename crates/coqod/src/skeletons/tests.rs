// SPDX-License-Identifier: Apache-2.0

//! `skeletons/*` against the real router (ADR 0064): a draft with problems
//! refused in full with nothing stored, one test per refusal, the graph
//! Coqo computes, revisions with their delta and the answers carried over,
//! the approval gate (open decisions only), the session's `needs_input`,
//! its alert and transcript, the resolve hooks running before anyone hears
//! of the outcome. Then feedback, sending back and the responses it needs,
//! approving with notes (nothing written), what the agent receives, the
//! approved record, rows of an older Coqo, and abandoning. The bridge's
//! `propose_skeleton` is tested end to end in `mcp_tools::bridge_tests`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coqo_agents::model::{
    self as agm, AgentState, CreateSessionParams, SessionParams, SessionUpdate,
};
use coqo_agents::testing::ScriptedProvider;
use coqo_protocol::methods::alerts::{self as alm, AlertKind, AlertTarget};
use coqo_protocol::methods::codes;
use coqo_protocol::methods::skeletons::{
    self as skm, AnswerDecisionParams, BoxChange, BoxField, BoxOrigin, FeedbackAction, FeedbackOp,
    FeedbackParams, FeedbackState, GraphEnd, GraphRole, LinkKind, ReviewGaps, Skeleton, SkeletonId,
    SkeletonListParams, SkeletonOutcome, SkeletonParams, SkeletonProblems, SkeletonState,
    SkeletonVerdict, StepCall, Target, WatchSkeletonParams,
};
use coqo_protocol::methods::workspace::{self as wsm, WorkspaceInfo};
use coqo_protocol::{
    Client, ClientConfig, ErrorObject, ProtocolError, Server, ServerConfig, SessionToken,
};
use futures_util::StreamExt as _;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Notify;

use super::test_hook::{TestResolve, TestResolveParams};
use super::{ResolveHook, SkeletonService, validate};
use crate::daemon::DaemonContext;
use crate::routes;
use crate::walkthroughs::validate::Problems;
use crate::workspace::WorkspaceService;

const TIMEOUT: Duration = Duration::from_secs(10);

const ORDERS_RS: &str = "\
pub struct Order {
    paid: u64,
}

impl Order {
    pub fn paid(&self) -> u64 {
        self.paid
    }
}

pub fn process_refund(order: &Order, amount: u64) -> Result<(), String> {
    let paid = order.paid();
    audit(amount);
    if amount > paid {
        return Err(\"too much\".into());
    }
    Ok(())
}

pub fn audit(amount: u64) {
    let _ = amount;
}

pub fn check(amount: u64) -> bool {
    amount > 0
}
";

const API_RS: &str = "\
use crate::orders::{process_refund, Order};

pub fn handle(order: &Order) {
    let _ = process_refund(order, 1);
}

pub fn check(order: &Order) -> bool {
    order.paid() > 0
}
";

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
    write(dir.path(), "src/api.rs", API_RS);
    write(dir.path(), "src/lib.rs", "pub mod orders;\npub mod api;\n");
    write(dir.path(), "src/legacy.rs", "pub fn record_partial() {}\n");
    write(dir.path(), "build.gradle", "plugins { id 'java' }\n");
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

/// An agent session in `ws`.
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
    id.0
}

/// A map: `process_refund` changed, `record_partial` added in a new file,
/// one planned link between them, a decision at a step.
fn draft() -> Value {
    json!({
        "title": "Partial refunds",
        "summary": "Refunds may be partial, never above what was paid.",
        "boxes": [{
            "id": "b1",
            "touches": { "path": "src/orders.rs", "name": "process_refund" },
            "note": "Allow partial refunds",
            "steps": [
                { "id": "s1", "text": "Log the request", "call": { "symbol": { "path": "src/orders.rs", "name": "audit" } } },
                { "id": "s2", "text": "Refuse an amount above what is left", "steps": [
                    { "id": "s3", "text": "Return OverRefund" },
                ] },
                { "id": "s4", "text": "Record the partial refund", "call": "l1" },
            ],
            "failures": [{ "id": "e1", "when": "amount > left", "then": "OverRefund", "step": "s2" }],
        }, {
            "id": "b2",
            "new": { "path": "src/refund.rs", "name": "record_partial_refund", "kind": "function" },
            "signature": "pub fn record_partial_refund(order: &Order, amount: u64) -> Result<(), String>",
            "note": "Store the partial refund",
            "steps": [{ "id": "s5", "text": "Write the ledger row" }],
        }],
        "links": [{ "id": "l1", "kind": "planned", "from": { "box": "b1" }, "to": { "box": "b2" } }],
        "decisions": [{
            "id": "d1", "question": "Allow refunds after 90 days?",
            "options": ["Yes", "No"], "box": "b1", "step": "s2",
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

/// The problems of a refused proposal, as "path: message".
fn problems(e: &ErrorObject) -> Vec<String> {
    assert_eq!(e.code, codes::INVALID_SKELETON, "{}", e.message);
    let p: SkeletonProblems = serde_json::from_value(e.data.clone().unwrap()).unwrap();
    p.problems
        .iter()
        .map(|p| format!("{}: {}", p.path, p.message))
        .collect()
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

/// A daemon with a project and an agent session, for proposals.
struct Setup {
    daemon: Daemon,
    ui: Client,
    agent: Client,
    dir: TempDir,
    ws: WorkspaceInfo,
    session: String,
    _data: TempDir,
}

async fn setup() -> Setup {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let session = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &session).await;
    Setup {
        daemon,
        ui,
        agent,
        dir,
        ws,
        session,
        _data: data,
    }
}

/// What proposing `draft` is refused with, as "path: message"; nothing is
/// stored.
async fn refused(draft: Value) -> Vec<String> {
    let t = setup().await;
    let e = rpc(propose(&t.agent, &t.ws, &t.session, draft).await);
    assert!(
        list(&t.ui, &t.ws, true).await.is_empty(),
        "nothing is stored"
    );
    t.daemon.stop().await;
    problems(&e)
}

/// The draft's problems from the checks that need no workspace: parse and
/// check, with `sent` the items the revision before was sent back with.
fn checked_with(draft: &Value, sent: &[skm::FeedbackItem]) -> Vec<String> {
    let mut pr = Problems::default();
    let (d, broken) = validate::parse(draft, &mut pr);
    validate::check(&d, &broken, sent, (!sent.is_empty()).then_some(1), &mut pr);
    validate::problems(pr)
        .into_iter()
        .map(|p| format!("{}: {}", p.path, p.message))
        .collect()
}

fn checked(draft: &Value) -> Vec<String> {
    checked_with(draft, &[])
}

fn answer_all_params(s: &Skeleton) -> Vec<AnswerDecisionParams> {
    s.decisions
        .iter()
        .map(|d| AnswerDecisionParams {
            id: s.id.clone(),
            revision: s.revision,
            decision: d.id.clone(),
            option: d.options.first().cloned(),
            text: Some("as you see fit".into()),
        })
        .collect()
}

/// Every decision answered.
async fn answer_all(ui: &Client, s: &Skeleton) {
    for p in answer_all_params(s) {
        ui.request::<skm::Answer>(p).await.unwrap();
    }
}

fn approve(s: &Skeleton) -> skm::ApproveSkeletonParams {
    skm::ApproveSkeletonParams {
        id: s.id.clone(),
        revision: s.revision,
        mode: None,
        note: None,
        with_notes: false,
    }
}

fn send_back(s: &Skeleton, note: Option<&str>) -> skm::SendBackSkeletonParams {
    skm::SendBackSkeletonParams {
        id: s.id.clone(),
        revision: s.revision,
        note: note.map(str::to_owned),
    }
}

fn add(s: &Skeleton, target: Target, action: FeedbackAction) -> FeedbackParams {
    FeedbackParams {
        id: s.id.clone(),
        revision: s.revision,
        op: FeedbackOp::Add,
        item: None,
        target: Some(target),
        action: Some(action),
    }
}

fn comment(text: &str) -> FeedbackAction {
    FeedbackAction::Comment { text: text.into() }
}

fn edit(text: &str) -> FeedbackAction {
    FeedbackAction::Edit { text: text.into() }
}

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

// ---- refusals without the workspace (ADR 0064 §4), one test each -----------------

#[test]
fn the_draft_in_full_passes_the_checks() {
    assert_eq!(checked(&draft()), Vec::<String>::new());
}

#[test]
fn refuses_a_box_with_both_touches_and_new() {
    let mut d = draft();
    d["boxes"][0]["new"] = json!({ "path": "src/x.rs", "name": "x", "kind": "type" });
    assert_eq!(
        checked(&d),
        [
            "boxes[0]: Give either `touches` (an existing symbol) or `new` (one the change adds), not both."
        ]
    );
}

#[test]
fn refuses_a_box_with_neither_touches_nor_new() {
    let mut d = draft();
    d["boxes"][1].as_object_mut().unwrap().remove("new");
    d["boxes"][1].as_object_mut().unwrap().remove("signature");
    assert_eq!(
        checked(&d),
        [
            "boxes[1]: Give either `touches` (an existing symbol) or `new` (one the change adds), not both."
        ]
    );
}

#[test]
fn refuses_members_on_a_box_that_is_not_a_new_type() {
    let mut d = draft();
    d["boxes"][1]["members"] = json!([{ "name": "amount", "text": "u64" }]);
    assert_eq!(
        checked(&d),
        ["boxes[1].members: Only a new type lists `members`."]
    );
    // A new type takes them.
    d["boxes"][1]["new"]["kind"] = json!("type");
    assert!(checked(&d).is_empty(), "{:?}", checked(&d));
}

#[test]
fn refuses_a_new_function_without_a_signature() {
    let mut d = draft();
    d["boxes"][1].as_object_mut().unwrap().remove("signature");
    assert_eq!(
        checked(&d),
        ["boxes[1].signature: A new function needs its `signature`."]
    );
    d["boxes"][1]["new"]["kind"] = json!("method");
    assert_eq!(
        checked(&d),
        ["boxes[1].signature: A new method needs its `signature`."]
    );
}

#[test]
fn refuses_a_change_on_a_new_box() {
    let mut d = draft();
    d["boxes"][1]["change"] = json!("modify");
    assert_eq!(
        checked(&d),
        ["boxes[1].change: `change` goes with `touches`: a new box is added. Leave it out."]
    );
}

#[test]
fn refuses_steps_and_parts_on_one_box() {
    let mut d = draft();
    d["boxes"][1]["parts"] = json!([{ "id": "p1", "title": "One", "summary": "The one", "steps": [{ "id": "s9", "text": "Do it" }] }]);
    assert_eq!(
        checked(&d),
        ["boxes[1]: Give `steps` or `parts`, not both."]
    );
}

fn steps(prefix: &str, n: usize) -> Value {
    Value::Array(
        (1..=n)
            .map(|i| json!({ "id": format!("{prefix}{i}"), "text": format!("Step {i}") }))
            .collect(),
    )
}

#[test]
fn refuses_more_than_seven_steps_at_a_box_top_level() {
    let mut d = draft();
    d["boxes"][1]["steps"] = steps("t", 12);
    assert_eq!(
        checked(&d),
        [
            "boxes[1].steps: Box `b2` has 12 steps at its top level: group them into `parts` of at most 7, each with a title and a one-line summary."
        ]
    );
    d["boxes"][1]["steps"] = steps("t", 7);
    assert!(checked(&d).is_empty());
}

#[test]
fn refuses_more_than_seven_steps_in_a_part() {
    let mut d = draft();
    d["boxes"][1].as_object_mut().unwrap().remove("steps");
    d["boxes"][1]["parts"] =
        json!([{ "id": "p1", "title": "One", "summary": "The one", "steps": steps("t", 8) }]);
    assert_eq!(
        checked(&d),
        [
            "boxes[1].parts[0].steps: Part `p1` of box `b2` has 8 steps: at most 7. Split it into two parts."
        ]
    );
}

#[test]
fn refuses_more_than_seven_parts() {
    let mut d = draft();
    d["boxes"][1].as_object_mut().unwrap().remove("steps");
    d["boxes"][1]["parts"] = Value::Array(
        (1..=8)
            .map(|i| json!({ "id": format!("p{i}"), "title": "T", "summary": "S", "steps": [{ "id": format!("t{i}"), "text": "Do" }] }))
            .collect(),
    );
    assert_eq!(
        checked(&d),
        ["boxes[1].parts: Box `b2` has 8 parts: at most 7. Split the box into boxes of their own."]
    );
}

#[test]
fn refuses_more_than_seven_branches_of_a_step() {
    let mut d = draft();
    d["boxes"][1]["steps"][0]["steps"] = steps("t", 8);
    assert_eq!(
        checked(&d),
        [
            "boxes[1].steps[0].steps: Step `s5` has 8 branches: at most 7. Group them, or make the inner logic a part."
        ]
    );
}

#[test]
fn refuses_branches_deeper_than_three_levels() {
    let mut d = draft();
    d["boxes"][1]["steps"][0]["steps"] = json!([{ "id": "t1", "text": "Two", "steps": [
        { "id": "t2", "text": "Three", "steps": [{ "id": "t3", "text": "Four" }] },
    ] }]);
    assert_eq!(
        checked(&d),
        [
            "boxes[1].steps[0].steps[0].steps[0].steps[0]: Step `t3` nests 4 levels deep: at most 3. Make the inner logic a part, or a box of its own."
        ]
    );
}

#[test]
fn refuses_more_than_sixty_steps_in_a_box() {
    let mut d = draft();
    d["boxes"][1].as_object_mut().unwrap().remove("steps");
    d["boxes"][1]["parts"] = Value::Array(
        (1..=7)
            .map(|p| {
                let steps: Vec<Value> = (1..=5)
                    .map(|i| json!({ "id": format!("t{p}-{i}"), "text": "Do", "steps": steps(&format!("u{p}-{i}-"), 1) }))
                    .collect();
                json!({ "id": format!("p{p}"), "title": "T", "summary": "S", "steps": steps })
            })
            .collect(),
    );
    assert_eq!(
        checked(&d),
        ["boxes[1]: Box `b2` has 70 steps: at most 60. Split it into boxes of their own."]
    );
}

#[test]
fn refuses_a_step_longer_than_one_line() {
    let mut d = draft();
    d["boxes"][1]["steps"][0]["text"] = json!("Write the ledger row\nand then the audit");
    assert_eq!(
        checked(&d),
        [
            "boxes[1].steps[0].text: Step `s5` is longer than one line: split it, or nest the detail as branches."
        ]
    );
    d["boxes"][1]["steps"][0]["text"] = json!("x".repeat(301));
    assert_eq!(checked(&d).len(), 1);
}

#[test]
fn refuses_a_failure_at_a_step_not_in_its_box() {
    let mut d = draft();
    d["boxes"][0]["failures"][0]["step"] = json!("s5");
    assert_eq!(
        checked(&d),
        ["boxes[0].failures[0].step: Failure `e1` is at step `s5`, which is not in box `b1`."]
    );
}

#[test]
fn refuses_a_decision_on_a_box_or_step_that_is_not_there() {
    let mut d = draft();
    d["decisions"][0]["step"] = json!("s5");
    assert_eq!(
        checked(&d),
        ["decisions[0].step: Decision `d1` is at step `s5`, which is not in box `b1`."]
    );
    d["decisions"][0]["box"] = json!("b9");
    assert_eq!(
        checked(&d),
        [
            "decisions[0].box: Decision `d1` is about box `b9`, which does not exist. The box ids are b1, b2."
        ]
    );
}

#[test]
fn refuses_one_option_too_many_options_or_a_repeated_one() {
    let mut d = draft();
    d["decisions"][0]["options"] = json!(["Yes"]);
    assert_eq!(
        checked(&d),
        ["decisions[0].options: has 1 option; give none (a free-text answer) or 2 to 6"]
    );
    d["decisions"][0]["options"] = json!(["1", "2", "3", "4", "5", "6", "7"]);
    assert_eq!(
        checked(&d),
        ["decisions[0].options: has 7 options; give none (a free-text answer) or 2 to 6"]
    );
    d["decisions"][0]["options"] = json!(["Yes", "Yes"]);
    assert_eq!(
        checked(&d),
        ["decisions[0].options[1]: `Yes` is offered twice"]
    );
    d["decisions"][0]["options"] = json!([]);
    assert!(checked(&d).is_empty(), "a free-text decision");
}

#[test]
fn refuses_a_step_calling_a_link_that_is_not_there() {
    let mut d = draft();
    d["boxes"][0]["steps"][2]["call"] = json!("l9");
    let got = checked(&d);
    assert!(
        got.contains(
            &"boxes[0].steps[2].call: Step `s4` calls `l9`, which does not exist.".to_owned()
        ),
        "{got:#?}"
    );
}

#[test]
fn refuses_a_step_calling_a_link_of_another_box() {
    let mut d = draft();
    d["links"][0]["from"] = json!({ "box": "b2" });
    let got = checked(&d);
    assert_eq!(
        got,
        [
            "boxes[0].steps[2].call: Step `s4` is in box `b1` but link `l1` starts at `b2`.",
            "links[0]: Link `l1` (record_partial_refund → record_partial_refund) is not named by any step of `b2`: add `call: \"l1\"` to the step that makes the call, or drop the link.",
        ],
    );
}

#[test]
fn refuses_a_planned_link_no_step_names() {
    let mut d = draft();
    d["boxes"][0]["steps"][2]
        .as_object_mut()
        .unwrap()
        .remove("call");
    assert_eq!(
        checked(&d),
        [
            "links[0]: Link `l1` (process_refund → record_partial_refund) is not named by any step of `b1`: add `call: \"l1\"` to the step that makes the call, or drop the link."
        ]
    );
}

#[test]
fn refuses_a_link_from_a_symbol_the_change_does_not_touch() {
    let mut d = draft();
    d["links"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "l7", "kind": "removed", "from": { "symbol": { "path": "src/api.rs", "name": "handle" } }, "to": { "box": "b1" } }));
    assert_eq!(
        checked(&d),
        [
            "links[1].from: Link `l7` removes a call from `handle`, which is not a box of the change: add it as a touched box, or drop the link."
        ]
    );
}

#[test]
fn refuses_a_link_to_a_box_that_is_not_there() {
    let mut d = draft();
    d["links"][0]["to"] = json!({ "box": "b9" });
    assert_eq!(
        checked(&d),
        [
            "links[0].to: Link `l1` goes to `b9`, which is neither a box nor a known symbol. Name an existing symbol as `{ \"symbol\": … }`."
        ]
    );
}

#[test]
fn refuses_malformed_and_repeated_ids() {
    let mut d = draft();
    // b2's step reuses b1's `s1`: fine, step ids are per box.
    d["boxes"][1]["steps"][0]["id"] = json!("s1");
    assert_eq!(checked(&d), Vec::<String>::new());
    // Twice in one box, a part and a step alike; a link named like a box;
    // a malformed decision id.
    d["boxes"][1]["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "s1", "text": "Again" }));
    d["links"][0]["id"] = json!("b2");
    d["boxes"][0]["steps"][2]["call"] = json!("b2");
    d["decisions"][0]["id"] = json!("D 1");
    assert_eq!(
        checked(&d),
        [
            "links[0].id: Id `b2` is used twice (box `b2` and link `b2`): box, link and decision ids are unique across the skeleton.",
            "decisions[0].id: Id `D 1` is not valid: use 1 to 32 lowercase letters, digits and `-`, starting with a letter or digit (`s5`, `refund-partial`).",
            "boxes[1].steps[1].id: Id `s1` is used twice in box `b2` (a step and a step): part, step and failure ids are unique within their box.",
        ]
    );
}

#[test]
fn a_failure_is_named_within_its_box() {
    let mut d = draft();
    // b2 has a failure `e1` too, at its own `s1`.
    d["boxes"][1]["steps"][0]["id"] = json!("s1");
    d["boxes"][1]["failures"] =
        json!([{ "id": "e1", "when": "the row exists", "then": "Duplicate", "step": "s1" }]);
    assert_eq!(checked(&d), Vec::<String>::new());
    // A failure and a step of one box share its ids.
    d["boxes"][1]["failures"][0]["id"] = json!("s1");
    assert_eq!(
        checked(&d),
        [
            "boxes[1].failures[0].id: Id `s1` is used twice in box `b2` (a step and a failure): part, step and failure ids are unique within their box."
        ]
    );
}

#[test]
fn a_draft_wrapped_in_a_sole_skeleton_key_is_unwrapped() {
    // The first real eval run's java and php proposals.
    let wrapped = json!({ "skeleton": draft() });
    assert_eq!(checked(&wrapped), Vec::<String>::new());
    let mut pr = Problems::default();
    let (d, _) = validate::parse(&wrapped, &mut pr);
    assert_eq!(d.title, "Partial refunds");
    assert_eq!(d.boxes.len(), 2);
    // Not when it is beside other fields, or not an object.
    let beside = json!({ "skeleton": draft(), "title": "x" });
    assert!(
        checked(&beside).iter().any(|p| p.starts_with("skeleton: ")),
        "{:?}",
        checked(&beside)
    );
    let not_an_object = json!({ "skeleton": "draft" });
    assert!(
        checked(&not_an_object)
            .iter()
            .any(|p| p.starts_with("boxes: ")),
        "{:?}",
        checked(&not_an_object)
    );
}

#[test]
fn a_signature_inside_new_is_the_boxs() {
    // The first real eval run's rust and kotlin proposals.
    let mut d = draft();
    let sig = d["boxes"][1]["signature"].take();
    d["boxes"][1].as_object_mut().unwrap().remove("signature");
    d["boxes"][1]["new"]["signature"] = sig.clone();
    assert_eq!(checked(&d), Vec::<String>::new());
    let mut pr = Problems::default();
    let (parsed, _) = validate::parse(&d, &mut pr);
    assert_eq!(
        parsed.boxes[1].signature.as_deref(),
        sig.as_str(),
        "it is the box's"
    );
    assert_eq!(parsed.boxes[1].new.as_ref().unwrap().signature, None);
    // Both, the same: fine.
    d["boxes"][1]["signature"] = sig;
    assert_eq!(checked(&d), Vec::<String>::new());
    // Both, different: refused.
    d["boxes"][1]["new"]["signature"] = json!("pub fn record_partial_refund(order: &Order)");
    assert_eq!(
        checked(&d),
        [
            "boxes[1].new.signature: differs from the box's `signature`: give the signature once, as the box's `signature`."
        ]
    );
}

#[test]
fn refuses_the_same_symbol_in_two_boxes() {
    let mut d = draft();
    let again = json!({ "id": "b3", "touches": { "path": "src/orders.rs", "name": "process_refund" }, "note": "Again" });
    d["boxes"].as_array_mut().unwrap().push(again);
    assert_eq!(
        checked(&d),
        [
            "boxes[2].touches: `process_refund` is already box `b1`: put everything about it in one box."
        ]
    );
}

#[test]
fn refuses_unknown_and_filled_in_fields() {
    let mut d = draft();
    d["elements"] = json!([]);
    d["revision"] = json!(2);
    d["boxes"][0]["content"] = json!("fn x() {}");
    let got = checked(&d);
    assert!(got.iter().any(|p| p.starts_with("elements: ")), "{got:#?}");
    assert!(
        got.contains(&"revision: is filled in by Coqo; leave it out (each proposal in this session is the next revision of its skeleton)".to_owned()),
        "{got:#?}"
    );
    assert!(
        got.iter().any(|p| p.starts_with("boxes[0].content: ")),
        "{got:#?}"
    );
}

#[test]
fn refuses_a_draft_in_the_old_code_form() {
    // No special refusal (the maintainer, 2026-12-13): the normal ones.
    let old = json!({
        "title": "Partial refunds",
        "elements": [{ "id": "api", "role": "Refund", "path": "src/refund.rs", "change": "add", "content": "pub struct Refund;\n" }],
    });
    let got = checked(&old);
    assert!(got.iter().any(|p| p.starts_with("boxes: ")), "{got:#?}");
    assert!(got.iter().any(|p| p.starts_with("elements: ")), "{got:#?}");
}

fn sent_item(id: &str, target: Target, action: FeedbackAction) -> skm::FeedbackItem {
    skm::FeedbackItem {
        id: id.into(),
        target,
        action,
        state: FeedbackState::Sent,
        revision: 1,
        created_at: 1,
    }
}

#[test]
fn refuses_a_revision_without_a_response_to_every_item_sent_back() {
    let sent = [
        sent_item(
            "f1",
            Target::of_step("b1", "s2"),
            comment("Why not the remaining amount?"),
        ),
        sent_item("f2", Target::of_link("l1"), FeedbackAction::Remove),
    ];
    let mut d = draft();
    d["responses"] =
        json!([{ "feedback": "f2", "outcome": "declined", "note": "The ledger needs it" }]);
    assert_eq!(
        checked_with(&d, &sent),
        [
            "responses: The user's feedback `f1` (comment on step `b1/s2`: \u{201c}Why not the remaining amount?\u{201d}) has no response: add one to `responses` with done, done_differently or declined and a one-line note."
        ]
    );
    d["responses"].as_array_mut().unwrap().push(
        json!({ "feedback": "f1", "outcome": "done", "note": "Checked against what is left" }),
    );
    assert!(checked_with(&d, &sent).is_empty());
}

#[test]
fn refuses_a_response_to_an_item_that_was_not_sent() {
    let mut d = draft();
    d["responses"] = json!([{ "feedback": "f4", "outcome": "done", "note": "Done" }]);
    assert_eq!(
        checked(&d),
        [
            "responses[0].feedback: `f4` is not a feedback item the user sent back: no feedback was sent back with the revision before; leave `responses` out."
        ]
    );
    let sent = [sent_item("f1", Target::of_box("b1"), comment("Hm"))];
    d["responses"] = json!([
        { "feedback": "f1", "outcome": "done", "note": "Done" },
        { "feedback": "f1", "outcome": "declined", "note": "No" },
    ]);
    assert_eq!(
        checked_with(&d, &sent),
        [
            "responses[1].feedback: The user's feedback `f1` has another response already: give one per item."
        ]
    );
}

// ---- refusals against the workspace and the index, one test each -----------------

#[tokio::test]
async fn refuses_a_touched_symbol_the_index_does_not_know_with_the_nearest_names() {
    let mut d = draft();
    d["boxes"][0]["touches"]["name"] = json!("process_refnd");
    assert_eq!(
        refused(d).await,
        [
            "boxes[0].touches.name: `process_refnd` is not a symbol in src/orders.rs. Did you mean `process_refund` (line 11)? Use the graph tool (`map_symbols`) to find the symbol."
        ]
    );
}

#[tokio::test]
async fn refuses_a_touched_name_with_several_definitions_and_no_line() {
    let mut d = draft();
    d["boxes"].as_array_mut().unwrap().push(json!({
        "id": "b3", "touches": { "path": "src/api.rs", "name": "check" }, "note": "Check twice",
    }));
    // A second `check` in api.rs, inside a module.
    let t = setup().await;
    write(
        t.dir.path(),
        "src/api.rs",
        &format!("{API_RS}\npub mod inner {{\n    pub fn check() {{}}\n}}\n"),
    );
    // The name alone matches the top-level one and `inner.check`.
    d["boxes"][2]["touches"]["name"] = json!("check");
    let e = rpc(propose(&t.agent, &t.ws, &t.session, d.clone()).await);
    assert_eq!(
        problems(&e),
        [
            "boxes[2].touches.name: `check` has 2 definitions in src/api.rs (lines 7, 12): add `line` to say which."
        ]
    );
    // `line` says which.
    d["boxes"][2]["touches"]["line"] = json!(7);
    let s = propose(&t.agent, &t.ws, &t.session, d).await.unwrap();
    assert!(matches!(&s.boxes[2].origin, BoxOrigin::Existing { symbol } if symbol.start_line == 6));
    t.daemon.stop().await;
}

#[tokio::test]
async fn refuses_a_touched_file_that_is_not_there_or_outside_the_workspace() {
    let mut d = draft();
    d["boxes"][0]["touches"]["path"] = json!("src/nope.rs");
    d["boxes"][1]["new"]["path"] = json!("../outside.rs");
    let got = refused(d).await;
    assert_eq!(got.len(), 2, "{got:#?}");
    assert!(
        got[0].starts_with("boxes[0].touches.path: There is no file src/nope.rs in root "),
        "{got:#?}"
    );
    assert!(
        got[1].starts_with("boxes[1].new.path: ../outside.rs is outside the workspace"),
        "{got:#?}"
    );
}

#[tokio::test]
async fn refuses_a_new_box_named_like_a_symbol_in_its_container() {
    let mut d = draft();
    d["boxes"][1]["new"] = json!({ "path": "src/orders.rs", "name": "audit", "kind": "function" });
    d["boxes"][1]["signature"] = json!("pub fn audit(amount: u64, why: &str)");
    assert_eq!(
        refused(d).await,
        [
            "boxes[1].new.name: `audit` already exists at src/orders.rs:20. To change it, put it in `touches`; to add another, give it another name."
        ]
    );
}

#[tokio::test]
async fn refuses_a_signature_that_is_the_one_it_has_now() {
    let mut d = draft();
    d["boxes"][0]["signature"] =
        json!("pub fn process_refund(order: &Order,   amount: u64) -> Result<(), String>");
    assert_eq!(
        refused(d).await,
        [
            "boxes[0].signature: This signature is the one it has now: leave `signature` out unless it changes."
        ]
    );
}

#[tokio::test]
async fn refuses_a_link_to_a_symbol_the_index_does_not_know() {
    let mut d = draft();
    d["links"][0]["to"] = json!({ "symbol": { "path": "src/orders.rs", "name": "audt" } });
    let got = refused(d).await;
    assert_eq!(
        got,
        [
            "links[0].to.symbol.name: Link `l1` goes to `audt`, which is neither a box nor a known symbol. `audt` is not a symbol in src/orders.rs. Did you mean `audit` (line 20)? Use the graph tool (`map_symbols`) to find the symbol."
        ]
    );
}

#[tokio::test]
async fn refuses_a_step_calling_a_symbol_its_box_does_not_call_today() {
    let mut d = draft();
    d["boxes"][0]["steps"][0]["call"] =
        json!({ "symbol": { "path": "src/orders.rs", "name": "check" } });
    assert_eq!(
        refused(d).await,
        [
            "boxes[0].steps[0].call: Step `s1` calls `check`, which `process_refund` does not call today: add a planned link for it and name that."
        ]
    );
}

#[tokio::test]
async fn refuses_while_the_index_is_still_being_built() {
    let data = tempfile::tempdir().unwrap();
    let ctx = routes::tests::context_with(data.path(), ScriptedProvider::new());
    let dirs = ctx.data.clone();
    let workspaces = Arc::new(WorkspaceService::open(dirs.clone()).unwrap());
    let buffers = crate::buffers::BufferService::new(
        Arc::clone(&workspaces),
        dirs.clone(),
        crate::buffers::BufferConfig::default(),
    );
    let symbols = crate::symbols::SymbolService::new(
        Arc::clone(&workspaces),
        buffers,
        Some(dirs.clone()),
        ctx.shutdown.clone(),
    );
    symbols.hold_index(true);
    let git = crate::git::GitService::new(Arc::clone(&workspaces), ctx.registries.clone());
    let maps = crate::change_map::ChangeMaps::new(git, Arc::clone(&symbols), None);
    let svc =
        SkeletonService::open(&dirs.global_db(), Arc::clone(&workspaces), None, None).unwrap();
    svc.link_graph(maps);
    svc.set_index_wait(Duration::from_millis(50));
    let dir = files();
    let ws = workspaces
        .open_workspace(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
    let params = skm::CreateSkeletonParams {
        workspace: ws.id.clone(),
        session: "s-1".into(),
        skeleton: draft(),
    };
    let e = svc.create(params.clone()).await.unwrap_err();
    assert_eq!(
        problems(&e),
        [": The symbol index is still being built; call propose_skeleton again in a few seconds."]
    );
    // Once it is built, the same draft is proposed.
    symbols.hold_index(false);
    svc.set_index_wait(TIMEOUT);
    let s = svc.create(params).await.unwrap();
    assert_eq!(s.boxes.len(), 2);
    ctx.shutdown.cancel();
}

// ---- warnings and what is stored -------------------------------------------------

#[tokio::test]
async fn an_unmapped_language_is_unchecked_and_warned_not_refused() {
    let t = setup().await;
    let mut d = draft();
    d["boxes"].as_array_mut().unwrap().push(json!({
        "id": "b3", "touches": { "path": "build.gradle", "name": "plugins" }, "note": "Add the ledger plugin",
    }));
    let s = propose(&t.agent, &t.ws, &t.session, d).await.unwrap();
    let b3 = s.map_box("b3").unwrap();
    assert!(b3.unchecked.is_some(), "{b3:#?}");
    assert!(
        s.warnings
            .iter()
            .any(|w| w.starts_with("Box `b3`: ") && w.contains("is not mapped")),
        "{:#?}",
        s.warnings
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn warnings_name_a_new_box_defined_elsewhere_a_note_only_box_and_a_duplicated_call() {
    let t = setup().await;
    let mut d = draft();
    // `record_partial` is in src/legacy.rs already.
    d["boxes"][1]["new"]["name"] = json!("record_partial");
    d["boxes"][1]["signature"] = json!("pub fn record_partial(order: &Order, amount: u64)");
    // A note-only box, and a planned link the graph already has.
    d["boxes"].as_array_mut().unwrap().push(json!({
        "id": "b3", "touches": { "path": "src/api.rs", "name": "handle" }, "note": "Pass the amount",
    }));
    d["links"].as_array_mut().unwrap().push(json!({
        "id": "l2", "kind": "planned", "from": { "box": "b3" }, "to": { "box": "b1" },
    }));
    let s = propose(&t.agent, &t.ws, &t.session, d).await.unwrap();
    assert_eq!(
        s.warnings,
        [
            "`record_partial` is also defined in src/legacy.rs.",
            "`handle` already calls `process_refund`: a step can name the computed call instead of link `l2`.",
            "Box `b3` (`handle`) has a note only: no steps and no signature change. That is fine for a small change, but often means steps were left out.",
        ]
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn the_proposal_stores_the_computed_graph_with_callers_and_callees() {
    let t = setup().await;
    let s = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    // The boxes as stored.
    let BoxOrigin::Existing { symbol } = &s.boxes[0].origin else {
        panic!("{:#?}", s.boxes[0]);
    };
    assert_eq!(
        (symbol.path.as_str(), symbol.name.as_str()),
        ("src/orders.rs", "process_refund")
    );
    assert_eq!(symbol.start_line, 10);
    assert_eq!(
        symbol.signature.as_deref(),
        Some("pub fn process_refund(order: &Order, amount: u64) -> Result<(), String>")
    );
    assert_eq!(s.boxes[0].change, BoxChange::Modify);
    assert!(matches!(
        &s.boxes[1].origin,
        BoxOrigin::New { new_file: true, name, .. } if name == "record_partial_refund"
    ));
    assert_eq!(s.boxes[1].change, BoxChange::Add);
    assert_eq!(s.links[0].from, GraphEnd::Box("b1".into()));
    assert_eq!(s.links[0].to, GraphEnd::Box("b2".into()));
    // `proposedGraph`: who calls the touched box, and what it calls.
    let g = s.proposed_graph.as_ref().expect("the computed graph");
    let caller = g
        .nodes
        .iter()
        .find(|n| n.symbol.name == "handle")
        .expect("handle calls process_refund");
    assert_eq!(caller.role, GraphRole::Caller);
    let callee = g
        .nodes
        .iter()
        .find(|n| n.symbol.name == "audit")
        .expect("process_refund calls audit");
    assert_eq!(callee.role, GraphRole::Callee);
    assert!(g.edges.iter().any(
        |e| e.from == GraphEnd::Node(caller.key.clone()) && e.to == GraphEnd::Box("b1".into())
    ));
    assert!(g.edges.iter().any(
        |e| e.from == GraphEnd::Box("b1".into()) && e.to == GraphEnd::Node(callee.key.clone())
    ));
    assert!(!g.sources.is_empty(), "{g:#?}");
    // A step's call of a computed callee points at its node.
    let steps = s.boxes[0].body.numbered();
    assert_eq!(
        steps[0].1.call,
        Some(StepCall::Computed(callee.key.clone()))
    );
    assert_eq!(steps[3].1.call, Some(StepCall::Link("l1".into())));
    let numbers: Vec<&str> = steps.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(numbers, ["1", "2", "2.1", "3"]);
    // A removed link records how the graph knows the call today.
    let mut d = draft();
    d["links"].as_array_mut().unwrap().push(json!({
        "id": "l2", "kind": "removed", "from": { "box": "b1" },
        "to": { "symbol": { "path": "src/orders.rs", "name": "audit" } },
    }));
    d["boxes"][0]["steps"][0]
        .as_object_mut()
        .unwrap()
        .remove("call");
    let two = propose(&t.agent, &t.ws, &t.session, d).await.unwrap();
    let l2 = two.links.iter().find(|l| l.id == "l2").unwrap();
    assert_eq!(l2.kind, LinkKind::Removed);
    assert!(l2.on_graph.is_some(), "{l2:#?}");
    t.daemon.stop().await;
}

// ---- revisions, the gate, the session and its alert ------------------------------

#[tokio::test]
async fn revisions_supersede_carry_answers_and_compute_the_delta() {
    let t = setup().await;
    let (ui, agent, ws, s) = (&t.ui, &t.agent, &t.ws, t.session.as_str());

    // Revision 1: stored, the session waiting on the user.
    let one = propose(agent, ws, s, draft()).await.unwrap();
    assert_eq!(one.revision, 1);
    assert!(one.id.0.starts_with("partial-refunds-"), "{}", one.id);
    assert_eq!(one.state, SkeletonState::Proposed);
    assert_eq!(one.created_by.session.0, s);
    assert!(one.delta.is_none());
    let state = info(ui, s).await;
    assert_eq!(state.state, AgentState::NeedsInput);
    assert_eq!(
        state.state_reason.as_deref(),
        Some(
            "Waiting for your review of the skeleton \u{201c}Partial refunds\u{201d} (revision 1)"
        )
    );
    // The alert engine raises a needs-you occurrence (ADR 0019).
    let alert = skeleton_alert(ui, s, 1).await;
    assert_eq!(alert.kind, AlertKind::NeedsYou);
    assert!(alert.is_unread());
    assert_eq!(alert.title, "Fake agent proposed a skeleton");
    assert_eq!(alert.body.as_deref(), Some("Partial refunds"));

    // Answers: an option of the decision only; none clears it (#610).
    let answer = |option: Option<&str>, revision| AnswerDecisionParams {
        id: one.id.clone(),
        revision,
        decision: "d1".into(),
        option: option.map(str::to_owned),
        text: None,
    };
    let e = rpc(ui.request::<skm::Answer>(answer(Some("Maybe"), 1)).await);
    assert!(
        e.message
            .contains("has no option `Maybe` (its options: Yes, No)"),
        "{}",
        e.message
    );
    let summary = ui
        .request::<skm::Answer>(answer(Some("No"), 1))
        .await
        .unwrap();
    assert_eq!((summary.boxes, summary.steps, summary.answered), (2, 5, 1));
    let summary = ui.request::<skm::Answer>(answer(None, 1)).await.unwrap();
    assert_eq!(summary.answered, 0);
    ui.request::<skm::Answer>(answer(Some("No"), 1))
        .await
        .unwrap();

    // Revision 2 rewords s3 (the branch under the decision's step) and
    // drops b2's step: the delta says so by id; the decision at s2 keeps
    // its answer (s2 itself is unchanged).
    let mut next = draft();
    next["boxes"][0]["steps"][1]["steps"][0]["text"] = json!("Return OverRefund with what is left");
    next["boxes"][1]["steps"] = json!([{ "id": "s6", "text": "Insert the ledger row" }]);
    let two = propose(agent, ws, s, next).await.unwrap();
    assert_eq!((two.id.clone(), two.revision), (one.id.clone(), 2));
    let delta = two.delta.as_ref().unwrap();
    assert_eq!(delta.against, 1);
    assert_eq!(delta.changed, [Target::of_step("b1", "s3")]);
    assert_eq!(delta.added, [Target::of_step("b2", "s6")]);
    assert_eq!(delta.removed, [Target::of_step("b2", "s5")]);
    assert_eq!(
        two.decisions[0].answer.as_ref().unwrap().option.as_deref(),
        Some("No")
    );
    let old = get(ui, &one.id, 1).await;
    assert_eq!(old.state, SkeletonState::Superseded);
    let outcome = old.outcome.unwrap();
    assert_eq!(
        (outcome.verdict, outcome.superseded_by),
        (SkeletonVerdict::Superseded, Some(2))
    );
    let e = rpc(ui.request::<skm::Answer>(answer(Some("Yes"), 1)).await);
    assert_eq!(e.code, codes::SKELETON_CLOSED);
    let alert = skeleton_alert(ui, s, 2).await;
    assert_eq!(alert.title, "Fake agent proposed revision 2 of a skeleton");
    let latest = list(ui, ws, false).await;
    assert_eq!(latest.len(), 1);
    assert_eq!(
        (latest[0].revision, latest[0].state),
        (2, SkeletonState::Proposed)
    );
    assert_eq!(list(ui, ws, true).await.len(), 2);

    // Revision 3 changes the decision's step: the answer is open again.
    let mut next = draft();
    next["boxes"][0]["steps"][1]["text"] = json!("Refuse an amount above what was paid");
    let three = propose(agent, ws, s, next).await.unwrap();
    assert!(three.decisions[0].answer.is_none());
    assert!(
        three
            .delta
            .as_ref()
            .unwrap()
            .changed
            .contains(&Target::of_step("b1", "s2"))
    );

    // Sent back: the session stops waiting, the alert goes.
    let sent = ui
        .request::<skm::SendBack>(send_back(&three, Some("Split the checks")))
        .await
        .unwrap();
    assert_eq!(sent.state, SkeletonState::ChangesRequested);
    assert_ne!(info(ui, s).await.state, AgentState::NeedsInput);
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

    // The transcript has each proposal and each ending.
    let mut updates = ui
        .subscribe::<agm::Updates>(
            SessionParams {
                session: agm::SessionId(s.to_owned()),
            },
            Some(0),
        )
        .await
        .unwrap();
    let mut seen_updates = Vec::new();
    while seen_updates.len() < 6 {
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
            (2, SkeletonState::Superseded),
            (3, SkeletonState::Proposed),
            (3, SkeletonState::ChangesRequested),
        ]
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn approval_waits_for_open_decisions_only() {
    let t = setup().await;
    let one = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    // Nothing opened, nothing seen: only the decision stands in the way.
    let e = rpc(t.ui.request::<skm::Approve>(approve(&one)).await);
    assert_eq!(e.code, codes::SKELETON_NOT_REVIEWED);
    assert!(
        e.message
            .ends_with("cannot be approved yet: 1 decision not answered (d1)"),
        "{}",
        e.message
    );
    let gaps: ReviewGaps = serde_json::from_value(e.data.unwrap()).unwrap();
    assert_eq!(gaps.unanswered, ["d1"]);
    answer_all(&t.ui, &one).await;
    let done = t.ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    t.daemon.stop().await;
}

#[tokio::test]
async fn a_row_of_an_older_coqo_loads_and_cannot_be_approved() {
    let t = setup().await;
    // A code revision as an older Coqo stored it: its fields are ignored.
    let old: Skeleton = serde_json::from_value(json!({
        "id": "old-1", "revision": 1, "workspace": t.ws.id.0, "title": "Old",
        "summary": "", "elements": [{ "id": "api", "kind": "shape" }],
        "review": { "seen": ["api"] }, "form": "code",
        "decisions": [], "state": "proposed",
        "createdBy": { "session": t.session, "agent": "fake" }, "createdAt": 1,
    }))
    .unwrap();
    assert!(old.boxes.is_empty());
    {
        let store = super::store::Store::open(&t.daemon.ctx.data.global_db()).unwrap();
        store.insert(&old).unwrap();
    }
    let got = get(&t.ui, &old.id, 1).await;
    assert!(got.boxes.is_empty());
    let e = rpc(t.ui.request::<skm::Approve>(approve(&got)).await);
    assert_eq!(
        e.message,
        "skeleton old-1 revision 1 has no boxes (it is from an older Coqo): send it back for a new revision"
    );
    // Sending it back works, and asks for a map.
    let back =
        t.ui.request::<skm::SendBack>(send_back(&got, None))
            .await
            .unwrap();
    assert_eq!(back.state, SkeletonState::ChangesRequested);
    let text = coqo_mcp::tools::skeleton::outcome_text(&back, None);
    assert!(
        text.contains("propose the skeleton again as a map"),
        "{text}"
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn a_session_token_watches_only_its_own_skeleton() {
    let t = setup().await;
    let other = session(&t.ui, &t.dir, &t.ws).await;
    let theirs = t.daemon.agent(&t.ws, &other).await;
    let mine = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();

    // The other session's token, claiming its own session: as if there
    // were no such skeleton.
    let watch = |session: &str| WatchSkeletonParams {
        workspace: t.ws.id.clone(),
        session: session.to_owned(),
        id: mine.id.clone(),
        revision: None,
    };
    let e = theirs.subscribe::<skm::Watch>(watch(&other), None).await;
    assert_eq!(rpc(e).code, codes::UNKNOWN_SKELETON);
    let e = theirs
        .subscribe::<skm::Watch>(watch(&t.session), None)
        .await;
    assert_eq!(rpc(e).code, coqo_protocol::codes::FORBIDDEN);
    // Its own: the revision now first.
    let mut feed = t
        .agent
        .subscribe::<skm::Watch>(watch(&t.session), None)
        .await
        .unwrap();
    let first = tokio::time::timeout(TIMEOUT, feed.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.event, mine);
    t.daemon.stop().await;
}

/// Holds approvals until released.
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
                    "the mode could not be switched",
                ));
            }
            outcome.mode = Some("acceptEdits".into());
            Ok(())
        })
    }
}

#[tokio::test]
async fn resolve_hooks_run_before_the_outcome_is_stored_or_heard() {
    let t = setup().await;
    let s = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    answer_all(&t.ui, &s).await;
    // A second service over the same store, with hooks of the test's.
    let open = || {
        let workspaces = Arc::new(WorkspaceService::open(t.daemon.ctx.data.clone()).unwrap());
        SkeletonService::open(&t.daemon.ctx.data.global_db(), workspaces, None, None).unwrap()
    };
    let watch_params = WatchSkeletonParams {
        workspace: t.ws.id.clone(),
        session: t.session.clone(),
        id: s.id.clone(),
        revision: Some(1),
    };

    // A hook that fails: the revision stays under review.
    let svc = open();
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
    assert_eq!(e.message, "the mode could not be switched");
    assert_eq!(get(&t.ui, &s.id, 1).await.state, SkeletonState::Proposed);

    // Hooks run in order; while one runs, nothing is stored or sent to the
    // agent's wait. What it adds is part of the outcome.
    let svc2 = open();
    let hold = Arc::new(Hold {
        started: Notify::new(),
        release: Notify::new(),
        fail: false,
        calls: Mutex::default(),
    });
    svc2.on_resolved(Arc::clone(&hold) as Arc<dyn ResolveHook>);
    let mut watch = svc2.watch(watch_params).await.unwrap();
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
    assert_eq!(get(&t.ui, &s.id, 1).await.state, SkeletonState::Proposed);
    hold.release.notify_one();
    let done = resolving.await.unwrap().unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    let heard = tokio::time::timeout(TIMEOUT, watch.events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(heard.event, done);
    assert_eq!(done.outcome.unwrap().mode.as_deref(), Some("acceptEdits"));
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
    t.daemon.stop().await;
}

// ---- feedback, sending back, responses, approving (#1267) ------------------------

#[tokio::test]
async fn feedback_is_added_changed_discarded_and_kept_with_its_revision() {
    let t = setup().await;
    let one = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    let ui = &t.ui;
    let s = ui
        .request::<skm::Feedback>(add(
            &one,
            Target::of_step("b1", "s2"),
            comment("Why not what is left?"),
        ))
        .await
        .unwrap();
    assert_eq!(s.feedback.len(), 1);
    let f1 = &s.feedback[0];
    assert_eq!(
        (f1.id.as_str(), f1.state, f1.revision),
        ("f1", FeedbackState::Pending, 1)
    );
    let s = ui
        .request::<skm::Feedback>(add(
            &one,
            Target::of_step("b1", "s4"),
            edit("Record it in the ledger"),
        ))
        .await
        .unwrap();
    assert_eq!(s.feedback[1].id, "f2");
    assert_eq!(s.summary().feedback, 2);
    // Update and discard.
    let s = ui
        .request::<skm::Feedback>(FeedbackParams {
            op: FeedbackOp::Update,
            item: Some("f1".into()),
            target: None,
            action: Some(comment("Why not the amount left?")),
            ..add(&one, Target::default(), FeedbackAction::Remove)
        })
        .await
        .unwrap();
    assert_eq!(s.feedback[0].action, comment("Why not the amount left?"));
    let s = ui
        .request::<skm::Feedback>(FeedbackParams {
            op: FeedbackOp::Discard,
            item: Some("f2".into()),
            target: None,
            action: None,
            ..add(&one, Target::default(), FeedbackAction::Remove)
        })
        .await
        .unwrap();
    assert_eq!(s.feedback.len(), 1);
    // A decision takes comments only; targets must exist; a step's edit is
    // one line.
    let e = rpc(ui
        .request::<skm::Feedback>(add(&one, Target::of_decision("d1"), edit("Yes")))
        .await);
    assert_eq!(
        e.message,
        "decision `d1` takes comments only: answer it to choose"
    );
    let e = rpc(ui
        .request::<skm::Feedback>(add(
            &one,
            Target::of_step("b2", "s2"),
            FeedbackAction::Remove,
        ))
        .await);
    assert_eq!(e.message, "box `b2` has no step `s2`");
    let e = rpc(ui
        .request::<skm::Feedback>(add(&one, Target::of_step("b1", "s2"), edit("Two\nlines")))
        .await);
    assert_eq!(e.message, "a step is one line of at most 300 characters");
    let e = rpc(ui
        .request::<skm::Feedback>(add(&one, Target::of_link("l1"), edit("src/orders.rs:nope")))
        .await);
    assert!(
        e.message
            .starts_with("link `l1` cannot end at `nope` is not a symbol in src/orders.rs"),
        "{}",
        e.message
    );
    ui.request::<skm::Feedback>(add(
        &one,
        Target::of_decision("d1"),
        comment("None of these: ask finance"),
    ))
    .await
    .unwrap();
    // It is stored: a new connection reads it back.
    let again = get(ui, &one.id, 1).await;
    assert_eq!(again.feedback.len(), 2);
    // A discarded item never left the review: its id is free again.
    assert_eq!(again.feedback[1].id, "f2");
    t.daemon.stop().await;
}

#[tokio::test]
async fn sending_back_sends_the_items_and_the_next_revision_answers_each() {
    let t = setup().await;
    let (ui, agent, ws, s) = (&t.ui, &t.agent, &t.ws, t.session.as_str());
    let one = propose(agent, ws, s, draft()).await.unwrap();
    for (target, action) in [
        (
            Target::of_step("b1", "s2"),
            comment("Why not what is left?"),
        ),
        (Target::of_link("l1"), FeedbackAction::Remove),
    ] {
        ui.request::<skm::Feedback>(add(&one, target, action))
            .await
            .unwrap();
    }
    let back = ui
        .request::<skm::SendBack>(send_back(&one, Some("Close, but")))
        .await
        .unwrap();
    assert!(back.feedback.iter().all(|f| f.state == FeedbackState::Sent));
    let outcome = back.outcome.as_ref().unwrap();
    assert_eq!(outcome.feedback.len(), 2);
    // Sent items cannot change.
    let e = rpc(ui
        .request::<skm::Feedback>(FeedbackParams {
            op: FeedbackOp::Discard,
            item: Some("f1".into()),
            target: None,
            action: None,
            ..add(&one, Target::default(), FeedbackAction::Remove)
        })
        .await);
    assert_eq!(e.code, codes::SKELETON_CLOSED);

    // What the agent reads: each item with its id, its target and its words.
    let text = coqo_mcp::tools::skeleton::outcome_text(&back, None);
    for part in [
        "The user sent skeleton",
        "Keep every id that still names the same thing",
        "The user's note:\nClose, but",
        "- `f1` on step `b1/s2` (now: \u{201c}Refuse an amount above what is left\u{201d}): comment: Why not what is left?",
        "- `f2` on link `l1` (now: \u{201c}process_refund \u{2192} record_partial_refund\u{201d}): remove it",
        "answer every one in `responses`",
    ] {
        assert!(text.contains(part), "{part:?} in {text}");
    }

    // The next revision must answer every item.
    let e = rpc(propose(agent, ws, s, draft()).await);
    let got = problems(&e);
    assert_eq!(got.len(), 2, "{got:#?}");
    assert!(
        got[0].starts_with("responses: The user's feedback `f1` (comment on step `b1/s2`"),
        "{got:#?}"
    );
    let mut next = draft();
    next["responses"] = json!([
        { "feedback": "f1", "outcome": "done_differently", "note": "Checked against what is left" },
        { "feedback": "f2", "outcome": "declined", "note": "The ledger needs it" },
    ]);
    let two = propose(agent, ws, s, next).await.unwrap();
    assert_eq!(two.responses.len(), 2);
    assert_eq!(
        two.responses[0].outcome,
        skm::ResponseOutcome::DoneDifferently
    );
    // New items on revision 2 go on from the last id.
    let two = ui
        .request::<skm::Feedback>(add(&two, Target::of_box("b2"), comment("Name it better")))
        .await
        .unwrap();
    assert_eq!(two.feedback[0].id, "f3");
    t.daemon.stop().await;
}

#[tokio::test]
async fn the_same_step_id_in_two_boxes_stays_distinct_through_feedback_and_approval() {
    let t = setup().await;
    let (ui, agent, ws, s) = (&t.ui, &t.agent, &t.ws, t.session.as_str());
    // b2 numbers its one step `s1`, as b1 does.
    let mut d = draft();
    d["boxes"][1]["steps"][0]["id"] = json!("s1");
    let one = propose(agent, ws, s, d).await.unwrap();
    answer_all(ui, &one).await;
    // An edit of b2's s1 and a comment on b1's s1.
    ui.request::<skm::Feedback>(add(
        &one,
        Target::of_step("b2", "s1"),
        edit("Write the ledger row in one transaction"),
    ))
    .await
    .unwrap();
    ui.request::<skm::Feedback>(add(
        &one,
        Target::of_step("b1", "s1"),
        comment("Audit before anything else"),
    ))
    .await
    .unwrap();
    let done = ui
        .request::<skm::Approve>(skm::ApproveSkeletonParams {
            with_notes: true,
            ..approve(&one)
        })
        .await
        .unwrap();
    let record = done.outcome.as_ref().unwrap().approved.as_deref().unwrap();
    let first = |id: &str| {
        let b = record.boxes.iter().find(|b| b.id == id).unwrap();
        b.body.numbered()[0].1.text.clone()
    };
    assert_eq!(first("b1"), "Log the request", "b1's s1 is not edited");
    assert_eq!(first("b2"), "Write the ledger row in one transaction");
    assert_eq!(record.edited, [Target::of_step("b2", "s1")]);
    let text = coqo_mcp::tools::skeleton::outcome_text(&done, Some(ws));
    for part in [
        "1. Log the request (`b1/s1`)",
        "1. Write the ledger row in one transaction (`b2/s1`)",
        "- `f2` on step `b1/s1`: Audit before anything else",
        "- the user rewrote step `b2/s1`: \u{201c}Write the ledger row in one transaction\u{201d}",
    ] {
        assert!(text.contains(part), "{part:?} in {text}");
    }
    t.daemon.stop().await;
}

#[tokio::test]
async fn approving_with_notes_applies_edits_and_removals_writes_nothing_and_tells_the_agent() {
    let t = setup().await;
    let (ui, agent, ws, s) = (&t.ui, &t.agent, &t.ws, t.session.as_str());
    let before = snapshot(t.dir.path());
    let one = propose(agent, ws, s, draft()).await.unwrap();
    answer_all(ui, &one).await;
    for (target, action) in [
        (
            Target::of_step("b1", "s4"),
            edit("Record the partial refund in the ledger"),
        ),
        (
            Target {
                field: Some(BoxField::Signature),
                ..Target::of_box("b2")
            },
            edit("pub fn record_partial_refund(order: &Order, amount: u64)"),
        ),
        (Target::of_step("b1", "s2"), FeedbackAction::Remove),
        (Target::of_box("b1"), comment("Keep the audit first")),
    ] {
        ui.request::<skm::Feedback>(add(&one, target, action))
            .await
            .unwrap();
    }
    // Pending items go along only when the user says so.
    let e = rpc(ui.request::<skm::Approve>(approve(&one)).await);
    assert!(
        e.message.ends_with("has 4 feedback items not sent yet: approve `withNotes` to take them along, or discard them"),
        "{}",
        e.message
    );
    let done = ui
        .request::<skm::Approve>(skm::ApproveSkeletonParams {
            with_notes: true,
            ..approve(&one)
        })
        .await
        .unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    assert!(
        done.feedback
            .iter()
            .all(|f| f.state == FeedbackState::Applied)
    );
    let outcome = done.outcome.as_ref().unwrap();
    let record = outcome.approved.as_deref().unwrap();
    assert_eq!(record.revision, 1);
    let b1 = record.boxes.iter().find(|b| b.id == "b1").unwrap();
    let texts: Vec<&str> = b1
        .body
        .numbered()
        .iter()
        .map(|(_, s)| s.text.as_str())
        .collect();
    assert_eq!(
        texts,
        ["Log the request", "Record the partial refund in the ledger"],
        "s2 went with its branch"
    );
    assert!(b1.failures.is_empty(), "the failure at s2 went with it");
    assert_eq!(record.decisions[0].step, None, "d1 is about the box now");
    let b2 = record.boxes.iter().find(|b| b.id == "b2").unwrap();
    assert_eq!(
        b2.signature.as_deref(),
        Some("pub fn record_partial_refund(order: &Order, amount: u64)")
    );
    assert_eq!(record.notes.len(), 1);
    assert_eq!(record.edited.len(), 3);
    // The revision as reviewed stays as it was.
    assert_eq!(done.boxes[0].body.numbered().len(), 4);
    assert_eq!(snapshot(t.dir.path()), before, "approving writes nothing");

    // What the agent receives.
    let text = coqo_mcp::tools::skeleton::outcome_text(&done, Some(ws));
    for part in [
        "The user approved skeleton",
        "## Box `b1`: `process_refund` in ",
        "1. Log the request (`b1/s1`) [keeps calling `audit`]",
        "2. Record the partial refund in the ledger (`b1/s4`) [calls `record_partial_refund`, link `l1`]",
        "## Box `b2`: `record_partial_refund` in ",
        "(add a new function in a new file)",
        "Signature: `pub fn record_partial_refund(order: &Order, amount: u64)`",
        "- `l1`: add the call process_refund \u{2192} record_partial_refund",
        "Decisions, as the user answered them:\n- `d1` (Allow refunds after 90 days?, box `b1`): Yes (as you see fit)",
        "The user's notes, approved with: follow each, or say why not:\n- `f4` on box `b1`: Keep the audit first",
        "- the user rewrote step `b1/s4`: \u{201c}Record the partial refund in the ledger\u{201d}",
        "- the user removed step `b1/s2`",
    ] {
        assert!(text.contains(part), "{part:?} in {text}");
    }
    assert!(
        text.ends_with(coqo_mcp::tools::skeleton::APPROVED_END),
        "{text}"
    );

    // The approved record, for the agent's resource.
    let approved = agent
        .request::<skm::Approved>(skm::ApprovedParams {
            workspace: ws.id.clone(),
            session: s.to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(approved.skeleton.unwrap(), done);
    // Another session's token reads only its own.
    let other = session(ui, &t.dir, ws).await;
    let theirs = t.daemon.agent(ws, &other).await;
    let e = rpc(theirs
        .request::<skm::Approved>(skm::ApprovedParams {
            workspace: ws.id.clone(),
            session: s.to_owned(),
        })
        .await);
    assert_eq!(e.code, coqo_protocol::codes::FORBIDDEN);
    let none = theirs
        .request::<skm::Approved>(skm::ApprovedParams {
            workspace: ws.id.clone(),
            session: other,
        })
        .await
        .unwrap();
    assert!(none.skeleton.is_none());
    t.daemon.stop().await;
}

#[tokio::test]
async fn removing_a_box_drops_its_links_and_decisions_and_a_link_edit_moves_its_end() {
    let t = setup().await;
    let (ui, agent, ws, s) = (&t.ui, &t.agent, &t.ws, t.session.as_str());
    let mut d = draft();
    d["boxes"].as_array_mut().unwrap().push(json!({
        "id": "b3", "touches": { "path": "src/api.rs", "name": "handle" }, "note": "Pass the amount",
        "steps": [{ "id": "s7", "text": "Pass the amount", "call": "l2" }],
    }));
    d["links"].as_array_mut().unwrap().push(json!({
        "id": "l2", "kind": "planned", "from": { "box": "b3" }, "to": { "box": "b2" },
    }));
    d["decisions"].as_array_mut().unwrap().push(json!({
        "id": "d2", "question": "Which amount?", "box": "b2",
    }));
    let one = propose(agent, ws, s, d).await.unwrap();
    answer_all(ui, &one).await;
    ui.request::<skm::Feedback>(add(&one, Target::of_box("b2"), FeedbackAction::Remove))
        .await
        .unwrap();
    ui.request::<skm::Feedback>(add(
        &one,
        Target::of_link("l2"),
        edit("src/orders.rs:audit"),
    ))
    .await
    .unwrap();
    let done = ui
        .request::<skm::Approve>(skm::ApproveSkeletonParams {
            with_notes: true,
            ..approve(&one)
        })
        .await
        .unwrap();
    let record = done.outcome.unwrap().approved.unwrap();
    let ids: Vec<&str> = record.boxes.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(ids, ["b1", "b3"]);
    // l1 ended at b2: gone, and s4 calls nothing now. l2 was moved to an
    // existing symbol before b2 went, so it stays.
    let links: Vec<&str> = record.links.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(links, ["l2"]);
    let l2 = &record.links[0];
    let GraphEnd::Node(k) = &l2.to else {
        panic!("{l2:#?}")
    };
    assert_eq!(record.graph.node(k).unwrap().symbol.name, "audit");
    let b1 = &record.boxes[0];
    assert!(
        b1.body
            .numbered()
            .iter()
            .all(|(_, st)| st.call != Some(StepCall::Link("l1".into())))
    );
    let decisions: Vec<&str> = record.decisions.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(decisions, ["d1"]);
    t.daemon.stop().await;
}

#[tokio::test]
async fn approval_switches_the_mode_while_the_tool_call_is_open_then_answers() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use coqo_agents::AgentUpdate;
    use coqo_agents::testing::{Call, Step};

    let mode = |id: &str| agm::SessionMode {
        id: id.into(),
        name: id.into(),
        description: None,
    };
    let tool_open = Arc::new(Notify::new());
    let heard = Arc::new(AtomicBool::new(false));
    // What had happened when the agent got `session/set_mode`: the mode,
    // whether the tool result was out.
    let at_set_mode: Arc<Mutex<Vec<(String, bool)>>> = Arc::default();
    let provider = {
        let (heard, at) = (Arc::clone(&heard), Arc::clone(&at_set_mode));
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
                at.lock()
                    .unwrap()
                    .push((m.to_owned(), heard.load(Ordering::SeqCst)));
            })
    };
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start_with(data.path(), provider.clone()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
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
        let (heard, provider) = (Arc::clone(&heard), provider.clone());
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
            // When the tool result goes out, the mode is switched.
            let switched = provider
                .calls()
                .contains(&Call::SetMode("acceptEdits".into()));
            (ended, switched)
        })
    };

    answer_all(&ui, &one).await;
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(
        done.outcome.as_ref().unwrap().mode.as_deref(),
        Some("acceptEdits")
    );
    let (ended, switched) = listening.await.unwrap();
    assert_eq!(ended.state, SkeletonState::Approved);
    assert!(switched, "the result goes out after the switch");
    assert_eq!(
        *at_set_mode.lock().unwrap(),
        [("acceptEdits".to_owned(), false)],
        "set_mode came first: before the tool result"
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
async fn the_test_hook_resolves_without_the_side_effects() {
    let t = setup().await;
    let one = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    let mut back = SkeletonOutcome::new(SkeletonVerdict::ChangesRequested, 2);
    back.note = Some("Split the checks".into());
    let sent =
        t.ui.request::<TestResolve>(TestResolveParams {
            id: one.id.clone(),
            revision: 1,
            outcome: back,
        })
        .await
        .unwrap();
    assert_eq!(sent.state, SkeletonState::ChangesRequested);
    t.daemon.stop().await;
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
/// skeleton stays under review, the user can still approve it, and the
/// outcome reaches the agent as its next turn.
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

    // Approving still works, and the idle session's next turn carries the
    // outcome as the tool result would have said it.
    answer_all(&ui, &one).await;
    let done = ui.request::<skm::Approve>(approve(&one)).await.unwrap();
    assert_eq!(done.state, SkeletonState::Approved);
    let told = until("the outcome to reach the agent", async || {
        let p = prompts(&provider);
        (p.len() == 3).then(|| p[2].clone())
    })
    .await;
    assert!(told.contains("The user approved skeleton"), "{told}");
    assert!(
        told.contains("Nothing was written. Write the code now."),
        "{told}"
    );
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

// The drift check (ADR 0064 §8), in its own file.
#[path = "drift_tests.rs"]
mod drift_tests;

// skeletons/refreshGraph (ADR 0064 §3, #1268).

async fn refresh(t: &Setup, s: &Skeleton, apply: bool) -> skm::GraphRefresh {
    t.ui.request::<skm::RefreshGraph>(skm::RefreshGraphParams {
        id: s.id.clone(),
        revision: s.revision,
        apply,
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn refresh_graph_says_what_changed_and_applying_keeps_the_proposed_graph() {
    let t = setup().await;
    let s = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    // Nothing changed: nothing to announce, nothing stored.
    let r = refresh(&t, &s, false).await;
    assert!(r.changes.is_empty(), "{:#?}", r.changes);
    assert!(r.skeleton.is_none());
    // A new caller of the touched box.
    write(
        t.dir.path(),
        "src/more.rs",
        "use crate::orders::{process_refund, Order};\n\npub fn again(order: &Order) {\n    let _ = process_refund(order, 2);\n}\n",
    );
    write(
        t.dir.path(),
        "src/lib.rs",
        "pub mod orders;\npub mod api;\npub mod more;\n",
    );
    let r = until("the new caller", async || {
        let r = refresh(&t, &s, false).await;
        (r.changes.callers_added > 0).then_some(r)
    })
    .await;
    assert_eq!(r.changes.describe(), "1 more caller", "{:#?}", r.changes);
    assert!(r.changes.gone.is_empty());
    assert_eq!(get(&t.ui, &s.id, 1).await.graph, None, "only computed");
    // Applied: stored as `graph`, the proposed one as it was.
    let r = refresh(&t, &s, true).await;
    let stored = r.skeleton.expect("the revision");
    let g = stored.graph.as_ref().expect("the refreshed graph");
    assert!(g.nodes.iter().any(|n| n.symbol.name == "again"), "{g:#?}");
    assert_eq!(stored.proposed_graph, s.proposed_graph);
    assert_eq!(get(&t.ui, &s.id, 1).await, *stored);
    assert_eq!(stored.shown_graph(), Some(g));
    // Compared with the graph shown now: nothing more.
    assert!(refresh(&t, &s, false).await.changes.is_empty());
    t.daemon.stop().await;
}

#[tokio::test]
async fn refresh_graph_names_a_touched_symbol_that_is_gone() {
    let t = setup().await;
    let s = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    write(
        t.dir.path(),
        "src/orders.rs",
        &ORDERS_RS.replace("pub fn process_refund(", "pub fn refund_order("),
    );
    let r = until("the box's symbol gone", async || {
        let r = refresh(&t, &s, false).await;
        (!r.changes.gone.is_empty()).then_some(r)
    })
    .await;
    assert_eq!(r.changes.gone, [Target::of_box("b1")]);
    assert!(
        r.changes
            .describe()
            .ends_with("1 box no longer in the code"),
        "{}",
        r.changes.describe()
    );
    // Stored, the graph carries what is gone for the review to mark.
    let stored = refresh(&t, &s, true).await.skeleton.unwrap();
    assert_eq!(stored.graph.unwrap().gone, [Target::of_box("b1")]);
    t.daemon.stop().await;
}

#[tokio::test]
async fn refresh_graph_refuses_a_revision_no_longer_under_review() {
    let t = setup().await;
    let s = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    answer_all(&t.ui, &s).await;
    let approved = t.ui.request::<skm::Approve>(approve(&s)).await.unwrap();
    let e = rpc(t
        .ui
        .request::<skm::RefreshGraph>(skm::RefreshGraphParams {
            id: approved.id.clone(),
            revision: approved.revision,
            apply: true,
        })
        .await);
    assert!(!e.message.is_empty());
    assert_eq!(
        get(&t.ui, &s.id, 1).await.graph,
        None,
        "approval keeps the graph seen"
    );
    t.daemon.stop().await;
}

// Questions in place on a step (ADR 0064 §7, #1277).

#[tokio::test]
async fn the_user_asks_about_a_step_and_the_prompt_names_it_with_no_code_attached() {
    use coqo_agents::testing::Call;
    use coqo_protocol::methods::agents::ContentBlock;
    use coqo_protocol::methods::questions::{self as qm, AskParams, SkeletonPlace};

    let data = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new();
    let daemon = Daemon::start_with(data.path(), provider.clone()).await;
    let ui = daemon.ui().await;
    let (dir, ws) = project(&ui).await;
    let session = session(&ui, &dir, &ws).await;
    let agent = daemon.agent(&ws, &session).await;
    let s = propose(&agent, &ws, &session, draft()).await.unwrap();
    let idle = async || {
        until("the turn to end", async || {
            (!ui.request::<agm::Get>(SessionParams {
                session: agm::SessionId(session.clone()),
            })
            .await
            .unwrap()
            .running)
                .then_some(())
        })
        .await
    };
    let place = |target: Target| SkeletonPlace {
        skeleton: s.id.clone(),
        revision: s.revision,
        target,
    };
    let step = place(Target {
        step: Some("s3".into()),
        ..Target::of_box("b1")
    });
    let ask = |on: SkeletonPlace, anchors: Vec<qm::NewAnchor>| AskParams {
        workspace: ws.id.clone(),
        session: agm::SessionId(session.clone()),
        body: "Why OverRefund and not a partial refund?".into(),
        anchors,
        skeleton: Some(on),
    };

    let q = ui
        .request::<qm::Ask>(ask(step.clone(), vec![]))
        .await
        .unwrap();
    assert_eq!(q.skeleton.as_ref(), Some(&step));
    assert!(q.anchors.is_empty());
    assert_eq!(q.author, qm::QuestionAuthor::User);
    assert_eq!(q.thread.len(), 1);
    // The prompt names the step and its box in their current words, says
    // the skeleton is under review and nothing is written; no code. The
    // turn runs in its own task, so the provider has it once the turn ended.
    idle().await;
    let prompt = provider
        .calls()
        .into_iter()
        .find_map(|c| match c {
            Call::Prompt(content) => Some(content),
            _ => None,
        })
        .expect("the session was prompted");
    // (The review's own note comes first, as with every prompt meanwhile.)
    assert!(
        prompt
            .iter()
            .all(|b| matches!(b, ContentBlock::Text { .. })),
        "{prompt:?}"
    );
    let ContentBlock::Text { text } = prompt.last().unwrap() else {
        panic!("{prompt:?}")
    };
    assert!(
        text.starts_with(
            "I'm asking about step 2.1 \"Return OverRefund\" in box process_refund of the skeleton \"Partial refunds\" (r1)"
        ),
        "{text}"
    );
    assert!(
        text.contains("still under review and nothing is written"),
        "{text}"
    );
    assert!(
        text.ends_with("Why OverRefund and not a partial refund?"),
        "{text}"
    );
    // Listed with the workspace's questions, on the skeleton.
    let listed = ui
        .request::<qm::List>(qm::ListParams {
            workspace: ws.id.clone(),
            root: None,
            path: None,
            session: None,
            include_closed: false,
        })
        .await
        .unwrap();
    assert!(
        listed
            .questions
            .iter()
            .any(|l| l.id == q.id && l.skeleton.as_ref() == Some(&step))
    );

    // Code and a skeleton at once, a link, a step that isn't there: refused.
    let code = qm::NewAnchor {
        root: ws.roots[0].id,
        path: "src/orders.rs".into(),
        lines: coqo_protocol::methods::editor::LineRange { start: 0, end: 0 },
    };
    for (on, anchors) in [
        (step.clone(), vec![code]),
        (place(Target::of_link("l1")), vec![]),
        (
            place(Target {
                step: Some("s99".into()),
                ..Target::of_box("b1")
            }),
            vec![],
        ),
    ] {
        let e = rpc(ui.request::<qm::Ask>(ask(on, anchors)).await);
        assert_eq!(
            e.code,
            coqo_protocol::codes::INVALID_PARAMS,
            "{}",
            e.message
        );
    }

    // An open thread never blocks Approve, and is no feedback.
    answer_all(&ui, &s).await;
    let approved = ui.request::<skm::Approve>(approve(&s)).await.unwrap();
    assert_eq!(approved.state, SkeletonState::Approved);
    assert!(approved.feedback.is_empty());
    // A revision no longer under review takes no new thread.
    idle().await;
    let e = rpc(ui.request::<qm::Ask>(ask(step, vec![])).await);
    assert!(
        e.message.contains("no longer under review"),
        "{}",
        e.message
    );
    daemon.stop().await;
}
