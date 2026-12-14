// SPDX-License-Identifier: Apache-2.0

//! Skeleton maps for tests and screenshots: the boards' invented example,
//! partial refunds in a Kotlin payments service (docs/design/skeleton.md),
//! and a larger one for the compact map (#1279).

use coqo_protocol::methods::skeletons::Skeleton;
use coqo_ui::serde_json::{Value, json};

/// A symbol of `path` named `qualified` (`RefundService.refund`) at `line`.
fn symbol(path: &str, qualified: &str, line: u32) -> Value {
    let mut parts: Vec<&str> = qualified.split('.').collect();
    let name = parts.pop().unwrap();
    json!({
        "root": 0, "path": path, "name": name, "container": parts,
        "kind": "method", "language": "kotlin",
        "startLine": line, "endLine": line + 12,
    })
}

/// A computed node's key.
pub fn key(path: &str, qualified: &str, line: u32) -> String {
    format!("0:{path}:{qualified}:{line}")
}

fn node(path: &str, qualified: &str, line: u32, role: &str, test: bool) -> Value {
    json!({
        "key": key(path, qualified, line),
        "symbol": symbol(path, qualified, line),
        "role": role, "test": test,
    })
}

fn edge(from: Value, to: Value, confidence: &str) -> Value {
    json!({ "from": from, "to": to, "confidence": confidence, "sites": 1, "source": "index" })
}

fn b(id: &str) -> Value {
    json!({ "box": id })
}

fn n(path: &str, qualified: &str, line: u32) -> Value {
    json!({ "node": key(path, qualified, line) })
}

fn new_box(id: &str, path: &str, qualified: &str, kind: &str, new_file: bool) -> Value {
    let mut parts: Vec<&str> = qualified.split('.').collect();
    let name = parts.pop().unwrap();
    json!({
        "id": id,
        "origin": { "new": {
            "root": 0, "path": path, "container": parts, "name": name,
            "kind": kind, "newFile": new_file,
        }},
        "change": "add",
        "note": "",
    })
}

fn touched(id: &str, path: &str, qualified: &str, line: u32) -> Value {
    json!({
        "id": id,
        "origin": { "existing": { "symbol": symbol(path, qualified, line) } },
        "change": "modify",
        "note": "",
    })
}

fn with(mut v: Value, extra: Value) -> Value {
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn skeleton(
    title: &str,
    boxes: Vec<Value>,
    links: Vec<Value>,
    graph: Value,
    decisions: Value,
) -> Skeleton {
    coqo_ui::serde_json::from_value(json!({
        "id": "partial-refunds-3f2a9c1b",
        "revision": 1,
        "workspace": "ws",
        "title": title,
        "summary": "Refund part of a captured payment. `refund` keeps working and becomes a full-amount partial refund. The limits live in a new `RefundPolicy`.",
        "boxes": boxes,
        "links": links,
        "proposedGraph": graph,
        "decisions": decisions,
        "state": "proposed",
        "createdBy": { "session": "s-1", "agent": "claude-code" },
        "sessionMode": "plan",
        "createdAt": 1_765_000_000_000_i64,
    }))
    .expect("a skeleton")
}

const SERVICE: &str = "api/RefundService.kt";
const POLICY: &str = "policy/RefundPolicy.kt";
const PAYMENT: &str = "model/Payment.kt";

/// The boards' example: one touched method, three new boxes, three callers,
/// four callees, the four kinds of link, two decisions (one open).
/// `refundPartial` has 16 steps in 4 parts (board `SkelMap-Long`).
pub fn refunds() -> Skeleton {
    let boxes = vec![
        with(
            touched("refund", SERVICE, "RefundService.refund", 41),
            json!({ "note": "hands over to refundPartial with the full amount" }),
        ),
        with(
            new_box(
                "partial",
                SERVICE,
                "RefundService.refundPartial",
                "method",
                false,
            ),
            json!({
                "note": "Refunds part of a captured payment",
                "signature": "fun refundPartial(paymentId: PaymentId, amount: Money): RefundResult",
                "body": { "parts": [
                    { "id": "p1", "title": "Check the request", "summary": "the payment exists, the amount is allowed", "steps": [
                        { "id": "s1", "text": "Load the payment", "call": { "link": "l-save" } },
                        { "id": "s2", "text": "Reject it unless it is captured" },
                        { "id": "s3", "text": "Ask the policy whether the amount may be refunded", "call": { "link": "l-check" } },
                        { "id": "s4", "text": "Stop with the policy's reason when it says no" },
                    ]},
                    { "id": "p2", "title": "Refund at the PSP", "summary": "one call, or one per line item", "steps": [
                        { "id": "s5", "text": "Round the amount to the PSP's minor units" },
                        { "id": "s6", "text": "If the payment has line items:", "steps": [
                            { "id": "s6a", "text": "Split the amount over the items, largest first" },
                            { "id": "s6b", "text": "Refund each item at the PSP", "call": { "link": "l-psp" } },
                        ]},
                        { "id": "s7", "text": "Otherwise: refund the whole amount at the PSP", "call": { "link": "l-psp" } },
                    ]},
                    { "id": "p3", "title": "Record it", "summary": "the ledger and the payment", "steps": [
                        { "id": "s8", "text": "Post the refund to the ledger", "call": { "link": "l-ledger" } },
                        { "id": "s9", "text": "Add the amount to refundedAmount", "call": { "link": "l-amount" } },
                        { "id": "s10", "text": "Mark the payment refunded when nothing is left" },
                        { "id": "s11", "text": "Save the payment" },
                    ]},
                    { "id": "p4", "title": "Answer", "summary": "the result and the event", "steps": [
                        { "id": "s12", "text": "Build the result with what is left to refund" },
                        { "id": "s13", "text": "Publish the refund event after the commit" },
                        { "id": "s14", "text": "Return the result" },
                    ]},
                ]},
                "failures": [
                    { "id": "f-psp", "when": "The PSP times out", "then": "the payment is unchanged, the result is Pending", "step": "s7" },
                    { "id": "f-ledger", "when": "The ledger refuses the post", "then": "the PSP refund is reversed", "step": "s8" },
                    { "id": "f-race", "when": "Two refunds race", "then": "the second fails on the version check", "step": "s11" },
                ],
                "data": { "reads": ["capturedAmount", "refundedAmount"], "writes": ["refundedAmount", "status"] },
            }),
        ),
        with(
            new_box("check", POLICY, "RefundPolicy.check", "method", true),
            json!({
                "note": "Whether an amount may be refunded",
                "signature": "fun check(payment: Payment, amount: Money): PolicyResult",
                "body": { "steps": [
                    { "id": "c1", "text": "Refuse an amount of zero or less" },
                    { "id": "c2", "text": "Refuse more than is left to refund" },
                    { "id": "c3", "text": "Refuse a payment older than 180 days" },
                ]},
            }),
        ),
        with(
            new_box("amount", PAYMENT, "Payment.refundedAmount", "field", false),
            json!({ "note": "Money, starts at zero", "signature": "var refundedAmount: Money = Money.ZERO" }),
        ),
    ];
    let links = vec![
        json!({ "id": "l-hand", "kind": "planned", "from": b("refund"), "to": b("partial") }),
        json!({ "id": "l-psp", "kind": "planned", "from": b("partial"), "to": n("psp/PspGateway.kt", "PspGateway.refund", 20) }),
        json!({ "id": "l-ledger", "kind": "planned", "from": b("partial"), "to": n("ledger/LedgerClient.kt", "LedgerClient.post", 8) }),
        json!({ "id": "l-save", "kind": "planned", "from": b("partial"), "to": n("store/PaymentRepository.kt", "PaymentRepository.save", 30) }),
        json!({ "id": "l-check", "kind": "planned", "from": b("partial"), "to": b("check") }),
        json!({ "id": "l-amount", "kind": "planned", "from": b("partial"), "to": b("amount") }),
        json!({ "id": "l-check-amount", "kind": "planned", "from": b("check"), "to": b("amount") }),
        json!({ "id": "l-old-psp", "kind": "removed", "from": b("refund"), "to": n("psp/PspGateway.kt", "PspGateway.refund", 20), "onGraph": "certain" }),
        json!({ "id": "l-old-ledger", "kind": "removed", "from": b("refund"), "to": n("ledger/LedgerClient.kt", "LedgerClient.post", 8), "onGraph": "certain" }),
    ];
    let graph = json!({
        "nodes": [
            node("api/RefundController.kt", "RefundController.refund", 18, "caller", false),
            node("jobs/RefundJob.kt", "RefundJob.retryFailed", 55, "caller", false),
            node("test/RefundServiceTest.kt", "RefundServiceTest", 3, "caller", true),
            node("psp/PspGateway.kt", "PspGateway.refund", 20, "callee", false),
            node("ledger/LedgerClient.kt", "LedgerClient.post", 8, "callee", false),
            node("store/PaymentRepository.kt", "PaymentRepository.save", 30, "target", false),
            node("events/RefundEvents.kt", "RefundEvents.publish", 12, "callee", false),
        ],
        "edges": [
            edge(n("api/RefundController.kt", "RefundController.refund", 18), b("refund"), "certain"),
            edge(n("jobs/RefundJob.kt", "RefundJob.retryFailed", 55), b("refund"), "likely"),
            edge(n("test/RefundServiceTest.kt", "RefundServiceTest", 3), b("refund"), "certain"),
            edge(b("refund"), n("psp/PspGateway.kt", "PspGateway.refund", 20), "certain"),
            edge(b("refund"), n("ledger/LedgerClient.kt", "LedgerClient.post", 8), "certain"),
            edge(b("refund"), n("events/RefundEvents.kt", "RefundEvents.publish", 12), "likely"),
        ],
        "sources": [{ "language": "kotlin", "server": "loading", "used": "index" }],
        "computedAt": 1_765_000_000_000_i64,
    });
    let decisions = json!([
        { "id": "d-min", "question": "Below the PSP minimum: reject or refund all?",
          "options": ["Reject the refund and say why", "Refund the whole payment instead"],
          "box": "partial", "step": "s5" },
        { "id": "d-who", "question": "Who may refund more than once?",
          "options": ["Anyone with the refund role", "Only support leads"],
          "box": "check", "step": "c2",
          "answer": { "option": "Anyone with the refund role", "at": 1_765_000_100_000_i64 } },
    ]);
    skeleton("Partial refunds", boxes, links, graph, decisions)
}

/// Fourteen boxes in seven files, for the compact map (board
/// `SkelMap-Many`): five callers, six callees, two open decisions.
pub fn many() -> Skeleton {
    const CTRL: &str = "api/RefundController.kt";
    const LEDGER: &str = "ledger/LedgerEntry.kt";
    const JOB: &str = "jobs/RefundJob.kt";
    const EXPORT: &str = "export/RefundExport.kt";
    let step = |id: &str, text: &str, call: Option<&str>| match call {
        Some(l) => json!({ "id": id, "text": text, "call": { "link": l } }),
        None => json!({ "id": id, "text": text }),
    };
    let boxes = vec![
        with(
            touched("refund", SERVICE, "RefundService.refund", 41),
            json!({ "note": "hands over to refundPartial" }),
        ),
        with(
            new_box(
                "partial",
                SERVICE,
                "RefundService.refundPartial",
                "method",
                false,
            ),
            json!({
                "signature": "fun refundPartial(id: PaymentId, amount: Money): RefundResult",
                "body": { "steps": [
                    step("m1", "Ask the policy", Some("k-check")),
                    step("m2", "Refund at the PSP", Some("k-psp")),
                    step("m3", "Post to the ledger", Some("k-ledger")),
                    step("m4", "Refund each line", Some("k-line")),
                    step("m5", "Save the payment", Some("k-save")),
                    step("m6", "Publish the event", Some("k-events")),
                    step("m7", "Return the result", None),
                ]},
            }),
        ),
        with(
            new_box("line", SERVICE, "RefundService.refundLine", "method", false),
            json!({ "signature": "fun refundLine(line: LineItem, amount: Money)" }),
        ),
        with(
            new_box("check", POLICY, "RefundPolicy.check", "method", true),
            json!({ "signature": "fun check(p: Payment, a: Money): PolicyResult" }),
        ),
        with(
            new_box("minimum", POLICY, "RefundPolicy.minimumFor", "method", true),
            json!({ "signature": "fun minimumFor(c: Currency): Money" }),
        ),
        with(
            new_box(
                "refunded",
                PAYMENT,
                "Payment.refundedAmount",
                "field",
                false,
            ),
            json!({ "note": "Money, starts at zero", "signature": "var refundedAmount: Money" }),
        ),
        with(
            new_box("refundable", PAYMENT, "Payment.refundable", "method", false),
            json!({ "signature": "fun refundable(): Money" }),
        ),
        with(
            touched("status", PAYMENT, "Payment.status", 9),
            json!({ "note": "gains PartiallyRefunded" }),
        ),
        with(
            new_box(
                "endpoint",
                CTRL,
                "RefundController.partialRefund",
                "method",
                false,
            ),
            json!({
                "signature": "fun partialRefund(req: RefundRequest): Response",
                "body": { "steps": [ step("e1", "Refund part of it", Some("k-endpoint")) ] },
            }),
        ),
        with(
            new_box("request", CTRL, "RefundRequest", "type", false),
            json!({ "note": "The body of a partial refund" }),
        ),
        with(
            touched("entry", LEDGER, "LedgerEntry.kind", 4),
            json!({ "note": "gains Refund" }),
        ),
        with(
            new_box("entry-for", LEDGER, "LedgerEntry.refundOf", "method", false),
            json!({ "signature": "fun refundOf(p: Payment, a: Money): LedgerEntry" }),
        ),
        with(
            touched("retry", JOB, "RefundJob.retryFailed", 55),
            json!({ "note": "retries partial refunds too" }),
        ),
        with(
            touched("export", EXPORT, "RefundExport.row", 20),
            json!({ "note": "exports the refunded amount" }),
        ),
    ];
    let links = vec![
        json!({ "id": "k-check", "kind": "planned", "from": b("partial"), "to": b("check") }),
        json!({ "id": "k-psp", "kind": "planned", "from": b("partial"), "to": n("psp/PspGateway.kt", "PspGateway.refund", 20) }),
        json!({ "id": "k-ledger", "kind": "planned", "from": b("partial"), "to": n("ledger/LedgerClient.kt", "LedgerClient.post", 8) }),
        json!({ "id": "k-line", "kind": "planned", "from": b("partial"), "to": b("line") }),
        json!({ "id": "k-save", "kind": "planned", "from": b("partial"), "to": n("store/PaymentRepository.kt", "PaymentRepository.save", 30) }),
        json!({ "id": "k-events", "kind": "planned", "from": b("partial"), "to": n("events/RefundEvents.kt", "RefundEvents.publish", 12) }),
        json!({ "id": "k-endpoint", "kind": "planned", "from": b("endpoint"), "to": b("partial") }),
        json!({ "id": "k-hand", "kind": "planned", "from": b("refund"), "to": b("partial") }),
        json!({ "id": "k-min", "kind": "planned", "from": b("check"), "to": b("minimum") }),
        json!({ "id": "k-entry", "kind": "planned", "from": b("entry-for"), "to": n("util/Clock.kt", "Clock.now", 2) }),
        json!({ "id": "k-old", "kind": "removed", "from": b("refund"), "to": n("psp/PspGateway.kt", "PspGateway.refund", 20), "onGraph": "certain" }),
    ];
    let graph = json!({
        "nodes": [
            node(CTRL, "RefundController.refund", 18, "caller", false),
            node("admin/AdminRefundAction.kt", "AdminRefundAction.run", 7, "caller", false),
            node(JOB, "RefundJob.schedule", 12, "caller", false),
            node("test/RefundServiceTest.kt", "RefundServiceTest", 3, "caller", true),
            node("test/RefundApiTest.kt", "RefundApiTest", 3, "caller", true),
            node("psp/PspGateway.kt", "PspGateway.refund", 20, "callee", false),
            node("ledger/LedgerClient.kt", "LedgerClient.post", 8, "callee", false),
            node("store/PaymentRepository.kt", "PaymentRepository.find", 22, "callee", false),
            node("store/PaymentRepository.kt", "PaymentRepository.save", 30, "callee", false),
            node("events/RefundEvents.kt", "RefundEvents.publish", 12, "callee", false),
            node("util/Clock.kt", "Clock.now", 2, "target", false),
        ],
        "edges": [
            edge(n(CTRL, "RefundController.refund", 18), b("refund"), "certain"),
            edge(n("admin/AdminRefundAction.kt", "AdminRefundAction.run", 7), b("refund"), "certain"),
            edge(n(JOB, "RefundJob.schedule", 12), b("retry"), "likely"),
            edge(n("test/RefundServiceTest.kt", "RefundServiceTest", 3), b("refund"), "certain"),
            edge(n("test/RefundApiTest.kt", "RefundApiTest", 3), b("export"), "certain"),
            edge(b("refund"), n("psp/PspGateway.kt", "PspGateway.refund", 20), "certain"),
            edge(b("refund"), n("store/PaymentRepository.kt", "PaymentRepository.find", 22), "certain"),
            edge(b("retry"), n("store/PaymentRepository.kt", "PaymentRepository.find", 22), "certain"),
            edge(b("export"), n("store/PaymentRepository.kt", "PaymentRepository.find", 22), "likely"),
        ],
        "computedAt": 1_765_000_000_000_i64,
    });
    let decisions = json!([
        { "id": "d-min", "question": "Below the PSP minimum: reject or refund all?",
          "options": ["Reject", "Refund all"], "box": "partial", "step": "m2" },
        { "id": "d-who", "question": "Who may refund more than once?",
          "options": ["Anyone", "Support leads"], "box": "check",
          "answer": { "option": "Anyone", "at": 1_765_000_100_000_i64 } },
        { "id": "d-export", "question": "Export refunded amounts in the old column?",
          "options": ["Old column", "New column"], "box": "export" },
        { "id": "d-line", "question": "Round line refunds up or down?",
          "options": ["Up", "Down"], "box": "line",
          "answer": { "option": "Down", "at": 1_765_000_100_000_i64 } },
    ]);
    skeleton("Partial refunds", boxes, links, graph, decisions)
}

/// The Feedback board's items on `partial`: an edit, a comment, a removal.
pub fn pending_feedback() -> Vec<coqo_protocol::methods::skeletons::FeedbackItem> {
    use coqo_protocol::methods::skeletons::{FeedbackAction, FeedbackItem, FeedbackState, Target};
    let item = |id: &str, step: &str, action| FeedbackItem {
        id: id.into(),
        target: Target::of_step("partial", step),
        action,
        state: FeedbackState::Pending,
        revision: 1,
        created_at: 0,
    };
    vec![
        item(
            "f1",
            "s5",
            FeedbackAction::Edit {
                text: "Round to the currency's minor unit, half-up".into(),
            },
        ),
        item(
            "f2",
            "s6b",
            FeedbackAction::Comment {
                text: "Finance wants the remainder on the last item, not the largest.".into(),
            },
        ),
        item("f3", "s7", FeedbackAction::Remove),
    ]
}

/// The boards' example after **Refresh** (#1268): `RefundPolicy.check` and
/// the ledger client the agent planned to post to are no longer in the
/// code.
pub fn refreshed() -> Skeleton {
    use coqo_protocol::methods::skeletons::Target;
    let mut s = refunds();
    let mut g = s.proposed_graph.clone().unwrap_or_default();
    g.gone = vec![Target::of_box("refund"), Target::of_link("l-ledger")];
    s.graph = Some(g);
    s
}

/// What changed in the code graph since [`refunds`] was proposed: a
/// language server answers now, two more callers, a link confirmed.
pub fn graph_changes() -> coqo_protocol::methods::skeletons::GraphChanges {
    coqo_protocol::methods::skeletons::GraphChanges {
        callers_added: 2,
        confirmed: 1,
        servers_ready: vec!["kotlin".into()],
        ..Default::default()
    }
}

/// The user's thread on step s5 of [`refunds`] (#1277), and the reply to
/// its message so far (turn 4).
pub fn step_thread(
    done: bool,
) -> (
    coqo_protocol::methods::questions::Question,
    crate::questions::thread::TurnReply,
) {
    let q = coqo_ui::serde_json::from_value(json!({
        "id": 41,
        "workspace": "ws",
        "session": "s-1",
        "author": "user",
        "kind": "clarification",
        "body": "Why round here and not at the PSP?",
        "anchors": [],
        "skeleton": {
            "skeleton": "partial-refunds-3f2a9c1b",
            "revision": 1,
            "target": { "box": "partial", "step": "s5" },
        },
        "status": "open",
        "thread": [{ "text": "Why round here and not at the PSP?", "turn": 4, "at": 1_765_000_300_000i64 }],
        "createdAt": 1_765_000_300_000i64,
        "seq": 3,
    }))
    .expect("a thread");
    let reply = crate::questions::thread::TurnReply {
        text: "The PSP rejects amounts below its minor unit, so the policy has to check the rounded amount, not the raw one."
            .into(),
        done,
        error: None,
    };
    (q, reply)
}

/// The boards' example approved: every decision answered.
pub fn approved() -> Skeleton {
    let mut s = refunds();
    s.state = coqo_protocol::methods::skeletons::SkeletonState::Approved;
    s.session_mode = None;
    for d in &mut s.decisions {
        d.answer
            .get_or_insert(coqo_protocol::methods::skeletons::DecisionAnswer {
                option: d.options.first().cloned(),
                text: None,
                at: 1_765_000_200_000,
            });
    }
    s
}

/// A drift report on [`approved`] after the build (#1274): a signature
/// that changed (explained), an unplanned call, a planned call that can't
/// be confirmed, a helper that is no box, a change outside every box, and
/// one approved step no walkthrough step covers.
pub fn drift_report() -> coqo_protocol::methods::skeletons::DriftReport {
    let check = symbol(POLICY, "RefundPolicy.check", 12);
    coqo_ui::serde_json::from_value(json!({
        "skeleton": "partial-refunds-3f2a9c1b",
        "revision": 1,
        "scope": { "kind": "worktree", "root": 0, "base": "HEAD" },
        "walkthrough": "w-1",
        "computedAt": 1_765_000_900_000_i64,
        "items": [
            { "id": "d0000sig1", "kind": "signature_changed", "certainty": "differs",
              "target": { "box": "check" }, "symbol": check,
              "root": 0, "path": POLICY, "lines": { "start": 12, "end": 24 },
              "expected": "fun check(payment: Payment, amount: Money): PolicyResult",
              "actual": "fun check(payment: Payment, amount: Money, now: Instant): PolicyResult",
              "text": "Box `check` (RefundPolicy.check) has another signature than the one approved.",
              "explanation": "the 180-day rule needs the clock; passing it keeps the policy testable" },
            { "id": "d0000unp1", "kind": "link_unplanned", "certainty": "differs",
              "target": { "box": "partial" },
              "symbol": symbol("audit/AuditLog.kt", "AuditLog.write", 9),
              "root": 0, "path": SERVICE, "lines": { "start": 60, "end": 92 },
              "actual": "`RefundService.refundPartial` → `AuditLog.write`",
              "text": "Box `partial` (RefundService.refundPartial) calls `AuditLog.write`, which it did not call before and no link planned." },
            { "id": "d0000lnk1", "kind": "link_missing", "certainty": "cant_confirm",
              "target": { "link": "l-ledger" },
              "root": 0, "path": SERVICE, "lines": { "start": 60, "end": 92 },
              "expected": "`RefundService.refundPartial` → `LedgerClient.post`",
              "text": "Planned link `l-ledger` (refundPartial → LedgerClient.post) has no call in the code.",
              "reason": "the index matches it by name only and no language server confirmed it" },
            { "id": "d0000ext1", "kind": "box_extra", "certainty": "differs",
              "symbol": symbol(SERVICE, "RefundService.roundToMinor", 96),
              "root": 0, "path": SERVICE, "lines": { "start": 96, "end": 104 },
              "actual": "RefundService.roundToMinor",
              "text": "`RefundService.roundToMinor` in api/RefundService.kt changed, and it is no box of the skeleton." },
            { "id": "d0000out1", "kind": "change_outside", "certainty": "differs",
              "root": 0, "path": "config/application.yml", "lines": { "start": 40, "end": 43 },
              "actual": "+4 −0",
              "text": "config/application.yml changed outside every box (1 hunk, +4 −0)." },
        ],
        "uncovered": [{ "box": "partial", "step": "s13" }],
        "sources": [{ "language": "kotlin", "server": "loading", "used": "index" }],
    }))
    .expect("a drift report")
}

/// The boards' example with worst-case text in every field the panels show:
/// long prose, markdown with a code block, explicit newlines and long
/// unbroken tokens (paths, identifiers, a URL), for the text-layout tests
/// and screenshots.
pub fn long_words() -> Skeleton {
    use coqo_protocol::methods::skeletons::{Body, Decision, DecisionAnswer};
    const PATH: &str = "crates/coqo/src/skeleton/review/side.rs::render_decision_card";
    const IDENT: &str = "RefundServicePartialRefundCoordinatorFactoryImplementation";
    let mut s = refunds();
    s.summary = format!(
        "Refund part of a captured payment through `{IDENT}.refundPartialWithLineItems`, \
         which today lives in {PATH} and https://example.com/docs/payments/refunds/partial-refunds-and-line-items-design.\n\n\
         - keep `refund` working: it becomes a full-amount partial refund\n\
         - move the limits into a new `RefundPolicy`\n\n\
         ```kotlin\nfun refundPartial(paymentId: PaymentId, amount: Money, reason: RefundReason = RefundReason.CustomerRequest): RefundResult\n```"
    );
    if let Some(b) = s.boxes.iter_mut().find(|b| b.id == "partial") {
        b.note = format!("Refunds part of a captured payment via {IDENT} and {PATH}");
        if let Body::Parts(parts) = &mut b.body {
            parts[0].title = format!("Check the request against {IDENT} before anything moves");
            parts[0].summary = format!("the payment exists in {PATH}, the amount is allowed");
            parts[0].steps[0].text = format!(
                "Load the payment with {IDENT}.loadPaymentForUpdateWithPessimisticLock\nand keep its version for the save"
            );
            parts[1].steps[0].text =
                format!("Round the amount to the PSP's minor units as {PATH} does");
        }
        for f in &mut b.failures {
            f.then = format!("{} ({IDENT}.rollbackEverythingThatHappened)", f.then);
        }
        if let Some(d) = &mut b.data {
            d.reads.push(format!("{IDENT}.capturedAmountInMinorUnits"));
        }
    }
    for d in &mut s.decisions {
        d.question = format!("{}\nSee {PATH} and {IDENT}.", d.question);
        for o in &mut d.options {
            o.push_str(&format!(" with {IDENT}"));
        }
        if let Some(o) = d.answer.as_mut().and_then(|a| a.option.as_mut()) {
            o.push_str(&format!(" with {IDENT}"));
        }
    }
    if let Some(b) = s.boxes.iter_mut().find(|b| b.id == "amount") {
        b.members = vec![coqo_protocol::methods::skeletons::Member {
            name: "minorUnits".into(),
            text: format!(
                "the amount in the currency's minor units, as {IDENT}.toMinorUnits returns it"
            ),
        }];
    }
    s.decisions.push(Decision {
        id: "d-own".into(),
        question: format!(
            "Where should the refund reason come from: {IDENT}, the request, or the PSP's own record?"
        ),
        options: vec![format!("From {PATH}"), "From the request body".into()],
        box_id: None,
        step: None,
        answer: Some(DecisionAnswer {
            option: None,
            text: Some(format!(
                "Use the request, and fall back on {IDENT}.defaultReasonForChannel when it has none"
            )),
            at: 1_765_000_100_000,
        }),
    });
    s
}
