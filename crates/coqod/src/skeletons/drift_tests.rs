// SPDX-License-Identifier: Apache-2.0

//! The drift check (ADR 0064 §8) against the real router: an approved map
//! in a git repository, a build written to disk, a walkthrough published.
//! One test per item kind, a likely-only call that can't be confirmed, step
//! coverage, the agent's notes, `skeletons/drift`, and `skeleton_refs`
//! checked against the approved record.

use coqo_protocol::methods::skeletons::{DriftCertainty, DriftKind, DriftReport};
use coqo_protocol::methods::symbols as sym;
use coqo_protocol::methods::walkthroughs::{self as wtm, Walkthrough};

use super::*;

/// `process_refund` as built from the map: it calls the new box.
const BUILT_ORDERS_RS: &str = "\
use crate::refund::record_partial_refund;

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
        return Err(\"more than was paid\".into());
    }
    record_partial_refund(order, amount)
}

pub fn audit(amount: u64) {
    let _ = amount;
}

pub fn check(amount: u64) -> bool {
    amount > 0
}
";

/// The new box, with the approved signature.
const REFUND_RS: &str = "\
use crate::orders::Order;

pub fn record_partial_refund(order: &Order, amount: u64) -> Result<(), String> {
    let _ = (order, amount);
    Ok(())
}
";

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
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A project in a git repository, opened, with a session.
async fn repo_setup() -> Setup {
    let data = tempfile::tempdir().unwrap();
    let daemon = Daemon::start(data.path()).await;
    let ui = daemon.ui().await;
    let dir = files();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["add", "-A"]);
    git(dir.path(), &["commit", "-q", "-m", "base"]);
    let ws = ui
        .request::<wsm::Open>(wsm::OpenParams {
            path: Some(dir.path().to_str().unwrap().to_owned()),
            ..wsm::OpenParams::default()
        })
        .await
        .unwrap();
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

/// `draft` proposed, its decisions answered, approved.
async fn approved(t: &Setup, draft: Value) -> Skeleton {
    let s = propose(&t.agent, &t.ws, &t.session, draft).await.unwrap();
    answer_all(&t.ui, &s).await;
    t.ui.request::<skm::Approve>(approve(&s)).await.unwrap()
}

/// The build: `orders` as `src/orders.rs`, `refund` as `src/refund.rs`
/// (none: not written), and any other files.
fn build(t: &Setup, orders: &str, refund: Option<&str>, others: &[(&str, &str)]) {
    write(t.dir.path(), "src/orders.rs", orders);
    if let Some(r) = refund {
        write(t.dir.path(), "src/refund.rs", r);
    }
    for (path, text) in others {
        write(t.dir.path(), path, text);
    }
}

/// Wait until the symbol index has `name` in `path`: the build is indexed.
async fn indexed(t: &Setup, name: &str, path: &str) {
    until(&format!("the index to have {name} in {path}"), async || {
        let found =
            t.ui.request::<sym::Search>(sym::SearchParams {
                workspace: t.ws.id.clone(),
                query: name.to_owned(),
                kinds: None,
                path: None,
                limit: None,
            })
            .await
            .unwrap();
        found
            .symbols
            .iter()
            .any(|s| s.name == name && s.path == path)
            .then_some(())
    })
    .await;
}

/// The 1-based lines of `name`'s definition in `text`: from the line that
/// declares it to the next line that is only `}`.
fn lines_of(text: &str, name: &str) -> (u32, u32) {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.contains(&format!("fn {name}(")))
        .unwrap();
    let end = (start..lines.len()).find(|&i| lines[i] == "}").unwrap();
    (start as u32 + 1, end as u32 + 1)
}

/// A walkthrough step anchored at `lines` of `path`, naming `refs`.
fn step(id: &str, path: &str, lines: (u32, u32), refs: &[&str]) -> Value {
    json!({
        "id": id,
        "title": format!("Step {id}"),
        "kind": "logic",
        "anchors": [{ "path": path, "start_line": lines.0, "end_line": lines.1 }],
        "what": "What it does.",
        "why": "Why so.",
        "skeleton_refs": refs,
    })
}

/// The steps that cover the map's two boxes where the build put them.
fn covering_steps(orders: &str) -> Vec<Value> {
    vec![
        step(
            "w1",
            "src/orders.rs",
            lines_of(orders, "process_refund"),
            &["b1"],
        ),
        step(
            "w2",
            "src/refund.rs",
            lines_of(REFUND_RS, "record_partial_refund"),
            &["b2"],
        ),
    ]
}

async fn publish(t: &Setup, steps: Vec<Value>, notes: Value) -> Result<Walkthrough, ProtocolError> {
    t.agent
        .request::<wtm::Create>(wtm::CreateParams {
            workspace: t.ws.id.clone(),
            session: t.session.clone(),
            walkthrough: json!({
                "title": "Partial refunds",
                "summary": "Refunds may be partial.",
                "scope": { "kind": "worktree" },
                "steps": steps,
                "drift_notes": notes,
            }),
        })
        .await
}

/// The drift report of a walkthrough published for the build.
async fn drift_of(t: &Setup, steps: Vec<Value>) -> DriftReport {
    publish(t, steps, json!([]))
        .await
        .unwrap()
        .drift
        .expect("a drift report")
}

/// The items of `kind`.
fn of_kind(r: &DriftReport, kind: DriftKind) -> Vec<&coqo_protocol::methods::skeletons::DriftItem> {
    r.items.iter().filter(|i| i.kind == kind).collect()
}

/// `kinds` of the report's items, sorted, for a whole-report assertion.
fn kinds(r: &DriftReport) -> Vec<(DriftKind, DriftCertainty)> {
    let mut k: Vec<_> = r.items.iter().map(|i| (i.kind, i.certainty)).collect();
    k.sort_by_key(|(k, c)| (*k, *c == DriftCertainty::Differs));
    k
}

#[tokio::test]
async fn a_build_that_follows_the_map_has_no_drift() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    build(&t, BUILT_ORDERS_RS, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(BUILT_ORDERS_RS)).await;
    assert_eq!(r.unavailable, None);
    assert!(r.items.is_empty(), "{:#?}", r.items);
    assert!(r.uncovered.is_empty(), "{:?}", r.uncovered);
    assert!(r.walkthrough.is_some());
    t.daemon.stop().await;
}

#[tokio::test]
async fn box_missing_a_new_box_not_written_and_a_touched_box_not_changed() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    // Nothing of the map was built: only an unrelated file changed.
    write(t.dir.path(), "src/api.rs", &API_RS.replace("> 0", ">= 1"));
    let r = drift_of(
        &t,
        vec![step("w1", "src/api.rs", lines_of(API_RS, "check"), &[])],
    )
    .await;
    let missing = of_kind(&r, DriftKind::BoxMissing);
    let texts: Vec<&str> = missing.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Box `b1` (`process_refund`) was not changed.",
            "New box `b2` (`record_partial_refund`) is not in src/refund.rs: no definition with that container and name.",
        ]
    );
    assert!(
        missing
            .iter()
            .all(|i| i.certainty == DriftCertainty::Differs)
    );
    assert_eq!(missing[0].target, Some(Target::of_box("b1")));
    // A missing box's link is not checked again; its steps are uncovered.
    assert!(of_kind(&r, DriftKind::LinkMissing).is_empty());
    let uncovered: Vec<&str> = r.uncovered.iter().map(Target::id).collect();
    assert_eq!(uncovered, ["s1", "s2", "s3", "s4", "s5"]);
    t.daemon.stop().await;
}

#[tokio::test]
async fn box_extra_a_changed_symbol_that_is_no_box() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    let orders = BUILT_ORDERS_RS.replace(
        "pub fn audit(",
        "fn left(order: &Order, amount: u64) -> u64 {\n    order.paid() - amount\n}\n\npub fn audit(",
    );
    build(&t, &orders, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(&orders)).await;
    assert_eq!(
        kinds(&r),
        [(DriftKind::BoxExtra, DriftCertainty::Differs)],
        "{:#?}",
        r.items
    );
    let i = &r.items[0];
    assert_eq!(
        i.text,
        "`left` in src/orders.rs changed, and it is no box of the skeleton."
    );
    assert_eq!(i.target, None);
    assert_eq!(i.symbol.as_ref().unwrap().name, "left");
    assert_eq!(i.path.as_deref(), Some("src/orders.rs"));
    t.daemon.stop().await;
}

#[tokio::test]
async fn box_not_removed_a_box_approved_as_remove_that_is_still_there() {
    let t = repo_setup().await;
    let mut d = draft();
    d["boxes"].as_array_mut().unwrap().push(json!({
        "id": "b3",
        "touches": { "path": "src/orders.rs", "name": "check" },
        "change": "remove",
        "note": "Nobody needs it any more",
    }));
    approved(&t, d).await;
    build(&t, BUILT_ORDERS_RS, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(BUILT_ORDERS_RS)).await;
    assert_eq!(
        kinds(&r),
        [(DriftKind::BoxNotRemoved, DriftCertainty::Differs)],
        "{:#?}",
        r.items
    );
    assert_eq!(
        r.items[0].text,
        "The skeleton removes box `b3` (`check`), and it is still in src/orders.rs."
    );
    assert_eq!(r.items[0].target, Some(Target::of_box("b3")));
    t.daemon.stop().await;
}

#[tokio::test]
async fn signature_changed_a_box_with_another_signature_than_approved() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    let refund = REFUND_RS.replace("amount: u64", "amount: u32");
    build(&t, BUILT_ORDERS_RS, Some(&refund), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(BUILT_ORDERS_RS)).await;
    let changed = of_kind(&r, DriftKind::SignatureChanged);
    assert_eq!(changed.len(), 1, "{:#?}", r.items);
    let i = changed[0];
    assert_eq!(i.certainty, DriftCertainty::Differs);
    assert_eq!(
        i.text,
        "Box `b2` (`record_partial_refund`) has another signature than the approved one."
    );
    assert_eq!(
        i.expected.as_deref(),
        Some("pub fn record_partial_refund(order: &Order, amount: u64) -> Result<(), String>")
    );
    assert!(
        i.actual.as_deref().unwrap().contains("amount: u32"),
        "{i:?}"
    );
    assert_eq!(i.target.as_ref().unwrap().field, Some(BoxField::Signature));
    t.daemon.stop().await;
}

#[tokio::test]
async fn link_missing_a_planned_call_that_is_not_in_the_code() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    // process_refund changed, but does not call the new box.
    let orders = BUILT_ORDERS_RS
        .replace("use crate::refund::record_partial_refund;\n\n", "")
        .replace("    record_partial_refund(order, amount)\n", "    Ok(())\n");
    build(&t, &orders, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(&orders)).await;
    assert_eq!(
        kinds(&r),
        [(DriftKind::LinkMissing, DriftCertainty::Differs)],
        "{:#?}",
        r.items
    );
    assert_eq!(
        r.items[0].text,
        "Planned link `l1` `process_refund` \u{2192} `record_partial_refund` is not in the code."
    );
    assert_eq!(r.items[0].target, Some(Target::of_link("l1")));
    t.daemon.stop().await;
}

#[tokio::test]
async fn link_unplanned_a_call_nobody_planned_leads_the_result_and_notes_stick() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    let orders = BUILT_ORDERS_RS.replace(
        "    audit(amount);\n",
        "    audit(amount);\n    let _ = check(amount);\n",
    );
    build(&t, &orders, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let w = publish(&t, covering_steps(&orders), json!([]))
        .await
        .unwrap();
    let r = w.drift.clone().unwrap();
    assert_eq!(
        kinds(&r),
        [(DriftKind::LinkUnplanned, DriftCertainty::Differs)],
        "{:#?}",
        r.items
    );
    let item = r.items[0].clone();
    assert_eq!(
        item.text,
        "Box `b1` (`process_refund`) calls `check`, which it did not call before and no link planned."
    );
    assert_eq!(item.symbol.as_ref().unwrap().path, "src/orders.rs");

    // The agent explains it; publishing again keeps the explanation by
    // the item's id, even when the next draft does not repeat it.
    let notes = json!([{ "item": item.id, "text": "check() guards a zero amount the map forgot" }]);
    let again = publish(&t, covering_steps(&orders), notes).await.unwrap();
    let r = again.drift.unwrap();
    assert_eq!(r.items[0].id, item.id);
    assert_eq!(
        r.items[0].explanation.as_deref(),
        Some("check() guards a zero amount the map forgot")
    );
    let third = publish(&t, covering_steps(&orders), json!([]))
        .await
        .unwrap();
    assert_eq!(
        third.drift.unwrap().items[0].explanation.as_deref(),
        Some("check() guards a zero amount the map forgot")
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn link_not_removed_a_removed_call_that_is_still_there() {
    let t = repo_setup().await;
    let mut d = draft();
    // The map stops logging: step s1 calls nothing, link l2 removes the
    // call of `audit`.
    d["boxes"][0]["steps"][0] = json!({ "id": "s1", "text": "Stop logging the request" });
    d["links"].as_array_mut().unwrap().push(
        json!({ "id": "l2", "kind": "removed", "from": { "box": "b1" },
            "to": { "symbol": { "path": "src/orders.rs", "name": "audit" } } }),
    );
    approved(&t, d).await;
    build(&t, BUILT_ORDERS_RS, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(BUILT_ORDERS_RS)).await;
    assert_eq!(
        kinds(&r),
        [(DriftKind::LinkNotRemoved, DriftCertainty::Differs)],
        "{:#?}",
        r.items
    );
    assert_eq!(
        r.items[0].text,
        "Link `l2` removes the call `process_refund` \u{2192} `audit`, and it is still there."
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn change_outside_a_file_of_no_box_changed() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    build(
        &t,
        BUILT_ORDERS_RS,
        Some(REFUND_RS),
        &[("build.gradle", "plugins { id 'java' }\nversion = '2'\n")],
    );
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(BUILT_ORDERS_RS)).await;
    assert_eq!(
        kinds(&r),
        [(DriftKind::ChangeOutside, DriftCertainty::Differs)],
        "{:#?}",
        r.items
    );
    assert_eq!(
        r.items[0].text,
        "build.gradle changed outside every box (1 hunk, +1 \u{2212}0)."
    );
    assert_eq!(r.items[0].path.as_deref(), Some("build.gradle"));
    t.daemon.stop().await;
}

#[tokio::test]
async fn a_call_matched_by_name_only_is_cant_confirm_not_differs() {
    let t = repo_setup().await;
    approved(&t, draft()).await;
    // `record_partial` is in another file and not imported: the index
    // matches the call by name only, and no language server is ready.
    let orders = BUILT_ORDERS_RS.replace(
        "    audit(amount);\n",
        "    audit(amount);\n    record_partial();\n",
    );
    build(&t, &orders, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let r = drift_of(&t, covering_steps(&orders)).await;
    assert_eq!(
        kinds(&r),
        [(DriftKind::LinkUnplanned, DriftCertainty::CantConfirm)],
        "{:#?}",
        r.items
    );
    assert_eq!(
        r.items[0].reason.as_deref(),
        Some("the index matches it by name only and no language server confirmed it")
    );
    assert!(
        r.items[0].line().ends_with(
            "Can't confirm: the index matches it by name only and no language server confirmed it."
        ),
        "{}",
        r.items[0].line()
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn step_coverage_needs_a_reference_anchored_inside_the_definition() {
    let t = repo_setup().await;
    // b2's one step is `s1` too: step ids are per box.
    let mut d = draft();
    d["boxes"][1]["steps"][0]["id"] = json!("s1");
    approved(&t, d).await;
    build(&t, BUILT_ORDERS_RS, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let (start, _) = lines_of(BUILT_ORDERS_RS, "process_refund");
    // b1's s2 (with its branch s3), inside process_refund; b1's s4 named
    // by a step anchored outside it (in `audit`); b1's s1 not named at
    // all; b2's s1 by box and id, inside the new function.
    let steps = vec![
        step("w1", "src/orders.rs", (start + 3, start + 5), &["b1/s2"]),
        step(
            "w2",
            "src/orders.rs",
            lines_of(BUILT_ORDERS_RS, "audit"),
            &["b1/s4"],
        ),
        step(
            "w3",
            "src/refund.rs",
            lines_of(REFUND_RS, "record_partial_refund"),
            &["b2/s1"],
        ),
    ];
    let r = drift_of(&t, steps).await;
    assert!(r.items.is_empty(), "{:#?}", r.items);
    assert_eq!(
        r.uncovered,
        [Target::of_step("b1", "s1"), Target::of_step("b1", "s4")]
    );
    t.daemon.stop().await;
}

#[tokio::test]
async fn skeleton_refs_and_drift_notes_are_checked_against_the_approved_record() {
    let t = repo_setup().await;
    let lines = lines_of(ORDERS_RS, "process_refund");
    // No approved skeleton yet: neither is allowed.
    let e = rpc(publish(
        &t,
        vec![step("w1", "src/orders.rs", lines, &["b1"])],
        json!([{ "item": "d00000000", "text": "because" }]),
    )
    .await);
    assert!(
        e.message.contains(
            "steps[0].skeleton_refs: this session has no approved skeleton; leave out skeleton_refs"
        ),
        "{}",
        e.message
    );
    assert!(
        e.message
            .contains("drift_notes: this session has no approved skeleton"),
        "{}",
        e.message
    );
    let s = approved(&t, draft()).await;
    let e = rpc(publish(
        &t,
        vec![step(
            "w1",
            "src/orders.rs",
            lines,
            &["b1", "s99", "s2", "b1/s99", "b7/s2"],
        )],
        json!([]),
    )
    .await);
    for problem in [
        "steps[0].skeleton_refs[1]: `s99` is not a box of the approved skeleton (its boxes are `b1`, `b2`); name a box as `b1`, a part or step with its box as `b1/s2`",
        // A bare step id: how to write it.
        "steps[0].skeleton_refs[2]: `s2` is a part or step id: name it with its box, as `b1/s2`",
        "steps[0].skeleton_refs[3]: `b1/s99`: box `b1` has no part or step `s99`",
        "steps[0].skeleton_refs[4]: `b7/s2`: `b7` is not a box of the approved skeleton (its boxes are `b1`, `b2`)",
    ] {
        assert!(
            e.message.contains(&format!(
                "{problem} (approved skeleton `{}`, revision 1)",
                s.id
            )),
            "{problem} in {}",
            e.message
        );
    }
    t.daemon.stop().await;
}

#[tokio::test]
async fn skeletons_drift_reports_against_the_latest_walkthrough_or_the_work_tree() {
    let t = repo_setup().await;
    let s = approved(&t, draft()).await;
    let params = skm::DriftParams {
        id: s.id.clone(),
        revision: None,
    };
    // Before any walkthrough: the work tree against HEAD, coverage not
    // checked.
    let before = t.ui.request::<skm::Drift>(params.clone()).await.unwrap();
    assert_eq!(before.revision, 1);
    assert_eq!(before.walkthrough, None);
    assert!(before.uncovered.is_empty());
    assert_eq!(
        kinds(&before),
        [
            (DriftKind::BoxMissing, DriftCertainty::Differs),
            (DriftKind::BoxMissing, DriftCertainty::Differs)
        ]
    );
    // Only an approved revision has drift; the next revision, still under
    // review, has none.
    let open = propose(&t.agent, &t.ws, &t.session, draft()).await.unwrap();
    let e = rpc(t
        .ui
        .request::<skm::Drift>(skm::DriftParams {
            id: open.id.clone(),
            revision: Some(open.revision),
        })
        .await);
    assert_eq!(e.code, ErrorObject::invalid_params("").code);
    assert!(
        e.message.contains("revision 2 was not approved"),
        "{}",
        e.message
    );
    // The approved one still is, by default.
    let still =
        t.ui.request::<skm::Drift>(skm::DriftParams {
            id: s.id.clone(),
            revision: None,
        })
        .await
        .unwrap();
    assert_eq!(still.revision, 1);
    build(&t, BUILT_ORDERS_RS, Some(REFUND_RS), &[]);
    indexed(&t, "record_partial_refund", "src/refund.rs").await;
    let w = publish(&t, covering_steps(BUILT_ORDERS_RS), json!([]))
        .await
        .unwrap();
    let now = t.ui.request::<skm::Drift>(params).await.unwrap();
    assert_eq!(now.walkthrough.as_ref(), Some(&w.id));
    assert!(now.is_clean(), "{now:#?}");
    t.daemon.stop().await;
}
