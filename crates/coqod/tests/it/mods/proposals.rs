// SPDX-License-Identifier: Apache-2.0

//! Proposed edits (#939, ADR 0055 "Trust and permissions", `edits.propose`)
//! with `coqod-fake-mod`: only a mod granted `edits.propose` may propose;
//! every path is checked as `mod/writeFile`'s are; nothing is written until
//! the user accepts, and then every file is, as the mod's revertible change
//! (or nothing, when a file changed since: stale); rejecting writes
//! nothing; a mod withdraws its own, and turning it off withdraws all of
//! them; the mod hears every outcome as `edit/resolved`. A proposal made
//! outside a click raises Coqo's own alert, which goes when it is resolved;
//! one made while the mod answers a click raises none. Every wait is on the
//! fake mod's reports on `mods/log`, or on the state asserted.

use std::collections::HashMap;

use coqo_git::testing::Fixture;
use coqo_protocol::methods::alerts::{self as am, Alert, AlertTarget};
use coqo_protocol::methods::buffer::{self as bm, OriginKind};
use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::{
    self as mm, ListParams, ModState, ProposalDetail, ProposalId, ProposalParams, ProposalStatus,
    ResolveProposalParams, RunCommandParams,
};
use coqo_protocol::methods::workspace::WorkspaceInfo;
use coqo_protocol::modapi::MAX_MOD_PROPOSALS;
use futures_util::StreamExt as _;
use serde_json::{Value, json};

use super::api::{answers, api_mod, error, only, open, repository};
use super::host::{log_until, turn_on};
use super::{Daemon, Env, TIMEOUT};

fn call(method: &str, params: Value, label: &str) -> Value {
    json!({ "call": { "method": method, "params": params, "as": label } })
}

/// `mod/proposeEdit` of `files` in `ws`, titled `title`, labelled `label`.
fn propose(ws: &WorkspaceInfo, title: &str, files: Value, label: &str) -> Value {
    call(
        "mod/proposeEdit",
        json!({ "workspace": ws.id, "title": title, "files": files }),
        label,
    )
}

/// Install a mod `name` granted `permissions` that runs `steps` after
/// `initialize`, then serves; its answers once each label has one.
async fn run(
    env: &Env,
    d: &Daemon,
    name: &str,
    permissions: &[&str],
    steps: Vec<Value>,
) -> HashMap<String, Vec<Value>> {
    let labels: Vec<String> = steps
        .iter()
        .map(|s| s["call"]["as"].as_str().unwrap().to_owned())
        .collect();
    let mut script = vec![json!({ "initialize": 1 })];
    script.extend(steps);
    script.push(json!({ "serve": {} }));
    let dir = api_mod(env, name, permissions, &Value::Array(script));
    turn_on(d, &dir).await;
    let want: Vec<(&str, usize)> = labels.iter().map(|l| (l.as_str(), 1)).collect();
    answers(d, &format!("me.{name}"), &want).await
}

/// Make the running mod `name` run `steps` in its next process, restart
/// it, and return the answers once each label has `n` in its log.
async fn rerun(
    env: &Env,
    d: &Daemon,
    name: &str,
    steps: Vec<Value>,
    n: usize,
) -> HashMap<String, Vec<Value>> {
    let labels: Vec<String> = steps
        .iter()
        .map(|s| s["call"]["as"].as_str().unwrap().to_owned())
        .collect();
    let mut script = vec![json!({ "initialize": 1 })];
    script.extend(steps);
    script.push(json!({ "serve": {} }));
    let dir = env.tmp.path().join("mods").join(name);
    std::fs::write(dir.join("script.json"), Value::Array(script).to_string()).unwrap();
    d.restart(&format!("me.{name}")).await.unwrap();
    let want: Vec<(&str, usize)> = labels.iter().map(|l| (l.as_str(), n)).collect();
    answers(d, &format!("me.{name}"), &want).await
}

fn proposal_id(outcome: &Value) -> ProposalId {
    let id = outcome["result"]["proposal"]
        .as_str()
        .unwrap_or_else(|| panic!("no proposal in {outcome}"));
    ProposalId(id.to_owned())
}

async fn detail(d: &Daemon, id: &ProposalId) -> ProposalDetail {
    d.client
        .request::<mm::Proposal>(ProposalParams {
            proposal: id.clone(),
        })
        .await
        .unwrap()
}

async fn resolve(d: &Daemon, id: &ProposalId, accept: bool) -> ProposalDetail {
    d.client
        .request::<mm::ResolveProposal>(ResolveProposalParams {
            proposal: id.clone(),
            accept,
        })
        .await
        .unwrap()
}

/// The open proposals, as `mods/proposals` first tells.
async fn open_list(d: &Daemon) -> Vec<ProposalId> {
    let mut feed = d
        .client
        .subscribe::<mm::Proposals>(ListParams {}, None)
        .await
        .unwrap();
    let first = tokio::time::timeout(TIMEOUT, feed.next())
        .await
        .expect("the current list")
        .expect("the subscription is open")
        .unwrap()
        .event;
    first.proposals.into_iter().map(|p| p.id).collect()
}

/// Every `edit/resolved` the mod `id` heard, once it heard `n`.
async fn resolved(d: &Daemon, id: &str, n: usize) -> Vec<Value> {
    const PREFIX: &str = "notified edit/resolved ";
    let lines = log_until(d, id, |l| {
        l.iter().filter(|l| l.text.starts_with(PREFIX)).count() >= n
    })
    .await;
    lines
        .iter()
        .filter_map(|l| l.text.strip_prefix(PREFIX))
        .map(|p| serde_json::from_str(p).unwrap())
        .collect()
}

async fn proposal_alerts(d: &Daemon) -> Vec<Alert> {
    d.client
        .request::<am::List>(am::ListParams { workspace: None })
        .await
        .unwrap()
        .alerts
        .into_iter()
        .filter(|a| a.source == "mods.proposal")
        .collect()
}

/// A repository with `a.txt` (changed in the work tree), `c.txt` and
/// `src/lib.rs`.
fn files(env: &Env) -> Fixture {
    let repo = repository(env);
    repo.write("c.txt", "c\n");
    repo.write("src/lib.rs", "pub fn lib() {}\n");
    repo
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_edits_propose_a_mod_proposes_nothing() {
    let env = Env::new();
    let repo = files(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let got = run(
        &env,
        &d,
        "writer",
        &["workspace.write", "workspace.read"],
        vec![
            propose(
                &ws,
                "Tidy",
                json!([{ "path": "a.txt", "text": "x\n" }]),
                "propose",
            ),
            call(
                "mod/withdrawProposal",
                json!({ "proposal": "p-0000000000000000" }),
                "withdraw",
            ),
        ],
    )
    .await;
    for (label, method) in [
        ("propose", "mod/proposeEdit"),
        ("withdraw", "mod/withdrawProposal"),
    ] {
        let (code, data) = error(&only(&got, label));
        assert_eq!(code, mcodes::MOD_FORBIDDEN);
        assert_eq!(
            data,
            json!({ "method": method, "permission": "edits.propose" })
        );
    }
    assert!(open_list(&d).await.is_empty());
    assert!(proposal_alerts(&d).await.is_empty());
    assert_eq!(repo.read("a.txt"), "changed\n");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proposed_paths_in_protected_folders_or_outside_the_root_are_refused() {
    let env = Env::new();
    let repo = files(&env);
    std::fs::create_dir_all(repo.path().join(".coqo")).unwrap();
    std::fs::create_dir_all(env.tmp.path().join("outside")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(env.tmp.path().join("outside"), repo.path().join("out")).unwrap();
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let mut cases = vec![
        (".git/config", "`.git`"),
        ("sub/.git/HEAD", "`.git`"),
        (".coqo/settings.toml", "`.coqo`"),
        (".claude/settings.json", "`.claude`"),
        ("../outside/x.txt", "`..`"),
        ("/etc/passwd", "absolute"),
    ];
    if cfg!(unix) {
        cases.push(("out/x.txt", "outside"));
    }
    let steps = cases
        .iter()
        .enumerate()
        .map(|(i, (path, _))| {
            propose(
                &ws,
                "Sneaky",
                json!([{ "path": path, "text": "x\n" }]),
                &format!("p{i}"),
            )
        })
        .collect();
    let got = run(&env, &d, "sneaky", &["edits.propose"], steps).await;
    for (i, (path, why)) in cases.iter().enumerate() {
        let outcome = only(&got, &format!("p{i}"));
        let (code, data) = error(&outcome);
        assert_eq!(code, mcodes::MOD_FORBIDDEN, "{path}: {outcome}");
        assert_eq!(
            data,
            json!({ "method": "mod/proposeEdit", "permission": "edits.propose" })
        );
        let message = outcome["error"]["message"].as_str().unwrap();
        assert!(message.contains(why), "{path}: {message}");
    }
    assert!(open_list(&d).await.is_empty());
    assert!(!env.tmp.path().join("outside/x.txt").exists());
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepting_writes_every_file_as_the_mods_revertible_change() {
    let env = Env::new();
    let repo = files(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    // a.txt is open in an editor.
    let opened = d
        .client
        .request::<bm::Open>(bm::OpenParams {
            workspace: ws.id.clone(),
            root: ws.roots[0].id,
            path: "a.txt".into(),
            replica: None,
        })
        .await
        .unwrap();
    let mut changes = d
        .client
        .subscribe::<bm::Changes>(
            bm::ChangesParams {
                buffer: opened.buffer,
            },
            Some(opened.rev),
        )
        .await
        .unwrap();
    let got = run(
        &env,
        &d,
        "fixer",
        &["edits.propose"],
        vec![propose(
            &ws,
            "Fix the greeting",
            json!([
                { "path": "a.txt", "text": "fixed\n" },
                { "path": "docs/new.md", "text": "# New\n" },
                { "path": "c.txt", "delete": true },
            ]),
            "propose",
        )],
    )
    .await;
    let id = proposal_id(&only(&got, "propose"));
    // Nothing is written yet.
    assert_eq!(repo.read("a.txt"), "changed\n");
    assert!(!repo.path().join("docs/new.md").exists());
    assert!(repo.path().join("c.txt").exists());
    assert_eq!(open_list(&d).await, std::slice::from_ref(&id));

    // Not in answer to a click: Coqo's own alert opens it.
    let alerts = proposal_alerts(&d).await;
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert_eq!(alerts[0].title, "Scratchpad proposes a change to 3 files");
    assert_eq!(alerts[0].body.as_deref(), Some("Fix the greeting"));
    assert_eq!(alerts[0].workspace.as_ref(), Some(&ws.id));
    assert_eq!(
        alerts[0].target,
        Some(AlertTarget::ModProposal {
            mod_id: "me.fixer".into(),
            proposal: id.clone(),
        })
    );
    assert!(alerts[0].is_active());

    // The review's sides: each file now (the buffer's text) and proposed.
    let shown = detail(&d, &id).await;
    assert_eq!(shown.proposal.status, ProposalStatus::Open);
    assert_eq!(shown.proposal.mod_name, "Scratchpad");
    assert_eq!(shown.proposal.title, "Fix the greeting");
    let paths: Vec<(&str, bool, bool)> = shown
        .proposal
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.create, f.delete))
        .collect();
    assert_eq!(
        paths,
        [
            ("a.txt", false, false),
            ("docs/new.md", true, false),
            ("c.txt", false, true),
        ]
    );
    let sides: Vec<(Option<&str>, Option<&str>)> = shown
        .texts
        .iter()
        .map(|t| (t.current.as_deref(), t.proposed.as_deref()))
        .collect();
    assert_eq!(
        sides,
        [
            (Some("changed\n"), Some("fixed\n")),
            (None, Some("# New\n")),
            (Some("c\n"), None),
        ]
    );
    assert!(shown.proposal.files.iter().all(|f| !f.changed));

    // Accept: every file is written, the open one as the mod's change.
    let done = resolve(&d, &id, true).await;
    assert_eq!(done.proposal.status, ProposalStatus::Accepted);
    assert!(done.texts.is_empty());
    assert_eq!(repo.read("a.txt"), "fixed\n");
    assert_eq!(repo.read("docs/new.md"), "# New\n");
    assert!(!repo.path().join("c.txt").exists(), "deleted");
    let change = loop {
        let next = tokio::time::timeout(TIMEOUT, changes.next())
            .await
            .expect("a buffer change")
            .expect("the subscription is open")
            .unwrap()
            .event;
        if !next.edits.is_empty() {
            break next;
        }
    };
    assert_eq!(change.origin.kind, OriginKind::Mod);
    assert_eq!(change.origin.id.as_deref(), Some("me.fixer"));
    d.client
        .request::<bm::RevertChange>(bm::RevertParams {
            buffer: opened.buffer,
            rev: change.rev,
        })
        .await
        .unwrap();
    let reverted = d
        .client
        .request::<bm::Open>(bm::OpenParams {
            workspace: ws.id.clone(),
            root: ws.roots[0].id,
            path: "a.txt".into(),
            replica: Some(opened.replica.clone()),
        })
        .await
        .unwrap();
    assert_eq!(reverted.text, "changed\n", "revertible");

    // The mod hears it; the alert and the list let go of it.
    assert_eq!(
        resolved(&d, "me.fixer", 1).await,
        [json!({ "proposal": id.0, "outcome": "accepted" })]
    );
    assert!(open_list(&d).await.is_empty());
    let alerts = proposal_alerts(&d).await;
    assert!(alerts.iter().all(|a| !a.is_active()), "{alerts:?}");
    // Resolving again answers as it is.
    assert_eq!(
        resolve(&d, &id, false).await.proposal.status,
        ProposalStatus::Accepted
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejecting_writes_nothing_and_a_file_changed_since_makes_it_stale() {
    let env = Env::new();
    let repo = files(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let edit = json!([
        { "path": "a.txt", "text": "fixed\n" },
        { "path": "src/lib.rs", "text": "pub fn lib() -> u8 { 1 }\n" },
        { "path": "new.txt", "text": "new\n" },
    ]);
    let got = run(
        &env,
        &d,
        "fixer",
        &["edits.propose"],
        vec![
            propose(&ws, "One", edit.clone(), "one"),
            propose(&ws, "Two", edit.clone(), "two"),
            propose(&ws, "Three", edit, "three"),
        ],
    )
    .await;
    let (one, two, three) = (
        proposal_id(&only(&got, "one")),
        proposal_id(&only(&got, "two")),
        proposal_id(&only(&got, "three")),
    );
    let untouched = || {
        assert_eq!(repo.read("src/lib.rs"), "pub fn lib() {}\n");
        assert!(!repo.path().join("new.txt").exists());
    };

    // Reject: nothing written.
    assert_eq!(
        resolve(&d, &one, false).await.proposal.status,
        ProposalStatus::Rejected
    );
    assert_eq!(repo.read("a.txt"), "changed\n");
    untouched();

    // a.txt changes on disk after the proposal: the review says so, and
    // accepting writes nothing.
    repo.write("a.txt", "edited meanwhile\n");
    let shown = detail(&d, &two).await;
    let changed: Vec<bool> = shown.proposal.files.iter().map(|f| f.changed).collect();
    assert_eq!(changed, [true, false, false]);
    let stale = resolve(&d, &two, true).await;
    assert_eq!(stale.proposal.status, ProposalStatus::Stale);
    let changed: Vec<bool> = stale.proposal.files.iter().map(|f| f.changed).collect();
    assert_eq!(changed, [true, false, false]);
    assert_eq!(repo.read("a.txt"), "edited meanwhile\n");
    untouched();

    // Unsaved edits in an editor: stale too.
    let opened = d
        .client
        .request::<bm::Open>(bm::OpenParams {
            workspace: ws.id.clone(),
            root: ws.roots[0].id,
            path: "src/lib.rs".into(),
            replica: None,
        })
        .await
        .unwrap();
    let mut changes = d
        .client
        .subscribe::<bm::Changes>(
            bm::ChangesParams {
                buffer: opened.buffer,
            },
            Some(opened.rev),
        )
        .await
        .unwrap();
    d.client
        .notify::<bm::Edit>(bm::EditParams {
            buffer: opened.buffer,
            replica: opened.replica.clone(),
            base_rev: opened.rev,
            client_seq: 1,
            edits: vec![bm::TextEdit {
                start: 0,
                end: 0,
                text: "// mine\n".into(),
            }],
        })
        .await
        .unwrap();
    loop {
        let next = tokio::time::timeout(TIMEOUT, changes.next())
            .await
            .expect("the user's edit")
            .expect("the subscription is open")
            .unwrap()
            .event;
        if next.origin.kind == OriginKind::Client && next.dirty {
            break;
        }
    }
    let stale = resolve(&d, &three, true).await;
    assert_eq!(stale.proposal.status, ProposalStatus::Stale);
    let changed: Vec<bool> = stale.proposal.files.iter().map(|f| f.changed).collect();
    // a.txt changed on disk too.
    assert_eq!(changed, [true, true, false]);
    untouched();

    // The mod heard each, the stale ones with the files that changed.
    let heard = resolved(&d, "me.fixer", 3).await;
    assert_eq!(
        heard,
        [
            json!({ "proposal": one.0, "outcome": "rejected" }),
            json!({ "proposal": two.0, "outcome": "stale", "changed": ["a.txt"] }),
            json!({ "proposal": three.0, "outcome": "stale", "changed": ["a.txt", "src/lib.rs"] }),
        ]
    );
    assert!(open_list(&d).await.is_empty());
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_withdraws_its_own_and_turning_it_off_withdraws_the_rest() {
    let env = Env::new();
    let repo = files(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let edit = json!([{ "path": "a.txt", "text": "fixed\n" }]);
    let got = run(
        &env,
        &d,
        "fixer",
        &["edits.propose"],
        vec![
            propose(&ws, "One", edit.clone(), "one"),
            propose(&ws, "Two", edit, "two"),
        ],
    )
    .await;
    let (one, two) = (
        proposal_id(&only(&got, "one")),
        proposal_id(&only(&got, "two")),
    );

    // Another mod may not withdraw it.
    let got = run(
        &env,
        &d,
        "other",
        &["edits.propose"],
        vec![call(
            "mod/withdrawProposal",
            json!({ "proposal": one.0 }),
            "theirs",
        )],
    )
    .await;
    let (code, data) = error(&only(&got, "theirs"));
    assert_eq!(code, mcodes::MOD_FORBIDDEN);
    assert_eq!(
        data,
        json!({ "method": "mod/withdrawProposal", "permission": "edits.propose" })
    );

    // Its own: withdrawn once, after a restart (proposals outlive one).
    let got = rerun(
        &env,
        &d,
        "fixer",
        vec![
            call(
                "mod/withdrawProposal",
                json!({ "proposal": one.0 }),
                "withdraw",
            ),
            call(
                "mod/withdrawProposal",
                json!({ "proposal": one.0 }),
                "again",
            ),
        ],
        1,
    )
    .await;
    assert_eq!(
        only(&got, "withdraw"),
        json!({ "result": { "withdrawn": true } })
    );
    assert_eq!(
        only(&got, "again"),
        json!({ "result": { "withdrawn": false } })
    );
    assert_eq!(
        resolved(&d, "me.fixer", 1).await,
        [json!({ "proposal": one.0, "outcome": "withdrawn" })]
    );
    assert_eq!(
        detail(&d, &one).await.proposal.status,
        ProposalStatus::Withdrawn
    );
    assert_eq!(open_list(&d).await, std::slice::from_ref(&two));

    // Turned off: the rest are withdrawn, and their alerts resolved.
    d.disable("me.fixer").await.unwrap();
    assert_eq!(
        detail(&d, &two).await.proposal.status,
        ProposalStatus::Withdrawn
    );
    assert!(open_list(&d).await.is_empty());
    let alerts = proposal_alerts(&d).await;
    assert_eq!(alerts.len(), 2, "{alerts:?}");
    assert!(alerts.iter().all(|a| !a.is_active()), "{alerts:?}");
    assert_eq!(repo.read("a.txt"), "changed\n");
    // Resolving a withdrawn one does nothing.
    assert_eq!(
        resolve(&d, &two, true).await.proposal.status,
        ProposalStatus::Withdrawn
    );
    assert_eq!(repo.read("a.txt"), "changed\n");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proposal_made_for_a_click_opens_through_the_mod_and_raises_no_alert() {
    let env = Env::new();
    let repo = files(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let views = json!({
        "propose": {
            "workspace": ws.id, "title": "Fix it",
            "files": [{ "path": "a.txt", "text": "fixed\n" }],
        },
    });
    let script = json!([{ "initialize": 1 }, { "views": views }]);
    let dir = api_mod(&env, "clicker", &["edits.propose"], &script);
    turn_on(&d, &dir).await;
    d.wait_state("me.clicker", ModState::Running).await;
    let answer = d
        .client
        .request::<mm::RunCommand>(RunCommandParams {
            mod_id: "me.clicker".into(),
            command: "open".into(),
            workspace: Some(ws.id.0.clone()),
        })
        .await
        .unwrap();
    let got = answers(&d, "me.clicker", &[("propose", 1)]).await;
    let id = proposal_id(&only(&got, "propose"));
    assert_eq!(
        answer.action,
        Some(json!({ "type": "open_proposal", "proposal": id.0 }))
    );
    assert_eq!(open_list(&d).await, [id]);
    assert!(proposal_alerts(&d).await.is_empty());
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_has_at_most_10_open_proposals_of_50_files_each() {
    // (4 MiB of text can't reach coqod at all: no line from a mod may be
    // that long, which the host's tests cover.)
    let env = Env::new();
    let repo = files(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let many: Vec<Value> = (0..51)
        .map(|i| json!({ "path": format!("f{i}.txt"), "text": "x" }))
        .collect();
    let mut script = vec![json!({ "initialize": 1 })];
    script.push(json!({ "call": {
        "method": "mod/proposeEdit",
        "params": { "workspace": ws.id, "title": "Again",
                    "files": [{ "path": "a.txt", "text": "x\n" }] },
        "as": "p", "count": MAX_MOD_PROPOSALS + 1 } }));
    script.push(propose(&ws, "Many", Value::Array(many), "many"));
    script.push(propose(
        &ws,
        "Both",
        json!([{ "path": "a.txt", "text": "x", "delete": true }]),
        "both",
    ));
    script.push(propose(
        &ws,
        "Gone",
        json!([{ "path": "nothing.txt", "delete": true }]),
        "gone",
    ));
    script.push(propose(
        &ws,
        "  ",
        json!([{ "path": "a.txt", "text": "x" }]),
        "untitled",
    ));
    script.push(json!({ "serve": {} }));
    let dir = api_mod(&env, "busy", &["edits.propose"], &Value::Array(script));
    turn_on(&d, &dir).await;
    let got = answers(
        &d,
        "me.busy",
        &[
            ("p", MAX_MOD_PROPOSALS + 1),
            ("many", 1),
            ("both", 1),
            ("gone", 1),
            ("untitled", 1),
        ],
    )
    .await;
    let busy: Vec<&Value> = got["p"]
        .iter()
        .filter(|o| o["error"]["code"] == mcodes::MOD_BUSY)
        .collect();
    assert_eq!(busy.len(), 1, "{:?}", got["p"]);
    for label in ["many", "both", "gone", "untitled"] {
        let (code, _) = error(&only(&got, label));
        assert_eq!(code, coqo_protocol::codes::INVALID_PARAMS, "{label}");
    }
    assert_eq!(open_list(&d).await.len(), MAX_MOD_PROPOSALS);
    d.stop().await;
}

/// #1023: no mod can be named like one of Coqo's own alert sources, so the
/// source a mod's alerts come under never reads as Coqo's in the alert
/// settings. `coqo-mods` keeps the names; this keeps them in step.
#[test]
fn every_core_alert_source_name_is_reserved_for_mods() {
    for source in coqod::alerts::CORE_SOURCES {
        assert!(
            coqo_mods::manifest::reserved_name_problem(source.name).is_some(),
            "a mod may be called {:?}, the name of the core source {}",
            source.name,
            source.id
        );
    }
}
