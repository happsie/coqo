// SPDX-License-Identifier: Apache-2.0

//! The mod API (#928, ADR 0055 "Trust and permissions") with
//! `coqod-fake-mod`: a granted call is answered as the UI's is; an
//! allowlisted call without its permission and calls no mod may make are
//! `MOD_FORBIDDEN` and change nothing; a `git/changes` subscription
//! delivers a commit and ends with the mod; subscriptions are bounded; the
//! keychain stays in the mod's own namespace. The fake mod reports each
//! answer and event on `mods/log`, which is what every wait here is on.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use coqo_git::testing::Fixture;
use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::{ModLogLine, ModLogSource, ModState};
use coqo_protocol::methods::secrets as sm;
use coqo_protocol::methods::workspace::{self as wsm, OpenParams, WorkspaceInfo};
use serde_json::{Value, json};

use super::host::{log_until, turn_on};
use super::{Daemon, Env, MANIFEST};

/// A mod folder `name` (id `me.<name>`) granted `permissions`, whose fake
/// mod runs `script`.
pub(super) fn api_mod(env: &Env, name: &str, permissions: &[&str], script: &Value) -> PathBuf {
    let manifest = MANIFEST
        .replace("me.scratchpad", &format!("me.{name}"))
        .replace(
            r#"coqo = ["workspace.read"]"#,
            &format!("coqo = {}", json!(permissions)),
        );
    let dir = env.mod_folder(name, &manifest);
    std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
    dir
}

/// A repository with one commit, and a change in its work tree.
pub(super) fn repository(env: &Env) -> Fixture {
    let f = Fixture::init(&env.tmp.path().join("repo"));
    f.write("a.txt", "a\n");
    f.commit_all("initial");
    f.write("a.txt", "changed\n");
    f
}

pub(super) async fn open(d: &Daemon, path: &Path) -> WorkspaceInfo {
    d.client
        .request::<wsm::Open>(OpenParams {
            path: Some(path.to_str().unwrap().to_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap()
}

/// The fake mod's report `answer <label> <outcome>`, as (label, outcome).
fn answer(line: &ModLogLine) -> Option<(&str, Value)> {
    let rest = line.text.strip_prefix("answer ")?;
    let (label, outcome) = rest.split_once(' ')?;
    Some((label, serde_json::from_str(outcome).unwrap()))
}

/// Every answer `id` reported, by label, once `want` has `n` answers for
/// each of its labels.
pub(super) async fn answers(
    d: &Daemon,
    id: &str,
    want: &[(&str, usize)],
) -> HashMap<String, Vec<Value>> {
    let collect = |lines: &[ModLogLine]| {
        let mut by: HashMap<String, Vec<Value>> = HashMap::new();
        for (label, outcome) in lines.iter().filter_map(answer) {
            by.entry(label.to_owned()).or_default().push(outcome);
        }
        by
    };
    let lines = log_until(d, id, |lines| {
        let by = collect(lines);
        want.iter()
            .all(|(label, n)| by.get(*label).map_or(0, Vec::len) >= *n)
    })
    .await;
    collect(&lines)
}

pub(super) fn only(answers: &HashMap<String, Vec<Value>>, label: &str) -> Value {
    let all = &answers[label];
    assert_eq!(all.len(), 1, "{label}: {all:?}");
    all[0].clone()
}

/// The error code and `data` of a `MOD_FORBIDDEN` (or any error) answer.
pub(super) fn error(outcome: &Value) -> (i64, Value) {
    let e = &outcome["error"];
    assert!(e.is_object(), "expected an error, got {outcome}");
    (e["code"].as_i64().unwrap(), e["data"].clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_granted_call_answers_like_the_uis_and_the_rest_is_forbidden() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let root = json!({ "workspace": ws.id, "root": ws.roots[0].id });
    let saved = env.tmp.path().join("initialize.json");
    let call = |method: &str, params: Value, label: &str| json!({ "call": { "method": method, "params": params, "as": label } });
    let script = json!([
        { "initializeSaving": { "api": 1, "to": saved } },
        call("git/status", root.clone(), "status"),
        call(
            "fs/read",
            json!({ "workspace": ws.id, "root": ws.roots[0].id, "path": "a.txt" }),
            "read",
        ),
        call("mod/secretGet", json!({ "name": "token" }), "keychain"),
        call("secrets/list", json!({}), "secrets"),
        call("secrets/status", json!({ "keys": [] }), "secretsStatus"),
        call(
            "settings/set",
            json!({ "key": "files.auto_reveal", "value": false }),
            "settings",
        ),
        call(
            "sessions/prompt",
            json!({ "session": "s1", "content": [{ "type": "text", "text": "hi" }] }),
            "prompt",
        ),
        call("git/changes", json!({ "workspace": ws.id }), "topic"),
        { "serve": {} },
    ]);
    let dir = api_mod(&env, "reader", &["git.read"], &script);
    turn_on(&d, &dir).await;
    let got = answers(
        &d,
        "me.reader",
        &[
            ("status", 1),
            ("read", 1),
            ("keychain", 1),
            ("secrets", 1),
            ("secretsStatus", 1),
            ("settings", 1),
            ("prompt", 1),
            ("topic", 1),
        ],
    )
    .await;

    // `initialize` listed what the grant opens.
    let init: Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    assert_eq!(
        init["methods"],
        json!([
            "git/status",
            "git/untracked",
            "git/diff",
            "git/diffFiles",
            "git/log",
            "git/branches",
            "git/blame",
            "git/commitDetails",
            "git/worktrees",
            "git/changes",
            "coqo/subscribe",
            "coqo/unsubscribe",
        ])
    );

    // Granted: the same answer the UI gets.
    let ui = d
        .client
        .request_raw("git/status", Some(root.clone()))
        .await
        .unwrap();
    assert_eq!(only(&got, "status"), json!({ "result": ui }));
    assert_eq!(ui["entries"][0]["path"], "a.txt", "{ui}");

    // Allowlisted, not granted: forbidden, naming the permission.
    assert_eq!(
        error(&only(&got, "read")),
        (
            mcodes::MOD_FORBIDDEN,
            json!({ "method": "fs/read", "permission": "workspace.read" })
        )
    );
    assert_eq!(
        error(&only(&got, "keychain")),
        (
            mcodes::MOD_FORBIDDEN,
            json!({ "method": "mod/secretGet", "permission": "keychain" })
        )
    );
    // Never allowlisted, or a topic called as a method: forbidden, before
    // any handler ran (a handler would have answered otherwise).
    for (label, method) in [
        ("secrets", "secrets/list"),
        ("secretsStatus", "secrets/status"),
        ("settings", "settings/set"),
        ("prompt", "sessions/prompt"),
        ("topic", "git/changes"),
    ] {
        assert_eq!(
            error(&only(&got, label)),
            (mcodes::MOD_FORBIDDEN, json!({ "method": method })),
            "{label}"
        );
    }
    assert!(
        !env.tmp.path().join("config").join("settings.toml").exists(),
        "settings/set wrote nothing"
    );
    // Each refusal is in the mod's log, for its author, before its answer.
    let log = log_until(&d, "me.reader", |l| {
        l.iter().any(|l| l.text.starts_with("answer topic "))
    })
    .await;
    let refused: Vec<&str> = log
        .iter()
        .filter(|l| l.source == ModLogSource::Coqo && l.text.starts_with("Refused: "))
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(refused.len(), 7, "{refused:#?}");
    assert!(
        refused.contains(&"Refused: `fs/read` needs the `workspace.read` permission, which this mod wasn't granted"),
        "{refused:#?}"
    );
    d.stop().await;
}

/// The `subscription` of the fake mod's `event` and `ended` reports.
pub(super) fn reported(lines: &[ModLogLine], prefix: &str) -> Vec<Value> {
    lines
        .iter()
        .filter_map(|l| l.text.strip_prefix(prefix))
        .map(|p| serde_json::from_str(p).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_git_changes_subscription_delivers_a_commit_and_ends_with_the_mod() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let subscribe = |topic: &str, label: &str| {
        json!({ "call": {
            "method": "coqo/subscribe",
            "params": { "topic": topic, "params": { "workspace": ws.id } },
            "as": label,
        } })
    };
    let script = json!([
        { "initialize": 1 },
        subscribe("git/changes", "git"),
        subscribe("fs/changes", "fs"),
        subscribe("settings/changes", "settings"),
        { "serve": {} },
    ]);
    let dir = api_mod(&env, "watcher", &["git.read"], &script);
    turn_on(&d, &dir).await;
    let got = answers(&d, "me.watcher", &[("git", 1), ("fs", 1), ("settings", 1)]).await;
    let subscription = only(&got, "git")["result"]["subscription"].clone();
    assert!(subscription.is_u64(), "{got:?}");
    assert_eq!(
        error(&only(&got, "fs")),
        (
            mcodes::MOD_FORBIDDEN,
            json!({ "method": "fs/changes", "permission": "workspace.read" })
        )
    );
    assert_eq!(
        error(&only(&got, "settings")),
        (
            mcodes::MOD_FORBIDDEN,
            json!({ "method": "settings/changes" })
        )
    );

    // A commit: the mod hears HEAD move.
    repo.commit_all("second");
    let log = log_until(&d, "me.watcher", |l| {
        reported(l, "event ").iter().any(|e| {
            e["event"]["kinds"]
                .as_array()
                .is_some_and(|k| k.contains(&json!("head")))
        })
    })
    .await;
    for event in reported(&log, "event ") {
        assert_eq!(event["subscription"], subscription, "{event}");
        assert_eq!(event["event"]["root"], json!(ws.roots[0].id), "{event}");
    }

    // The mod stops: its subscription ends with it.
    d.disable("me.watcher").await.unwrap();
    let log = log_until(&d, "me.watcher", |l| {
        l.iter()
            .any(|l| l.text == "Ended 1 subscription: git/changes")
    })
    .await;
    assert_eq!(reported(&log, "ended "), Vec::<Value>::new(), "it was gone");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_has_at_most_32_subscriptions() {
    let env = Env::new();
    let repo = repository(&env);
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let script = json!([
        { "initialize": 1 },
        { "call": {
            "method": "coqo/subscribe",
            "params": { "topic": "git/changes", "params": { "workspace": ws.id } },
            "as": "sub",
            "count": 33,
        } },
        { "call": {
            "method": "coqo/unsubscribe",
            "params": { "subscription": 1 },
            "as": "unsub",
        } },
        { "call": {
            "method": "coqo/subscribe",
            "params": { "topic": "git/changes", "params": { "workspace": ws.id } },
            "as": "again",
        } },
        { "serve": {} },
    ]);
    let dir = api_mod(&env, "greedy", &["git.read"], &script);
    turn_on(&d, &dir).await;
    let got = answers(&d, "me.greedy", &[("sub", 33), ("unsub", 1), ("again", 1)]).await;
    let (ok, busy): (Vec<&Value>, Vec<&Value>) =
        got["sub"].iter().partition(|a| a.get("result").is_some());
    assert_eq!((ok.len(), busy.len()), (32, 1), "{got:?}");
    assert_eq!(error(busy[0]).0, mcodes::MOD_BUSY);
    // One ended makes room for one more.
    assert!(
        ok.iter().any(|a| a["result"]["subscription"] == 1),
        "{ok:?}"
    );
    assert_eq!(only(&got, "unsub"), json!({ "result": true }));
    assert!(only(&got, "again").get("result").is_some(), "{got:?}");

    d.disable("me.greedy").await.unwrap();
    log_until(&d, "me.greedy", |l| {
        l.iter()
            .any(|l| l.text.starts_with("Ended 32 subscriptions: git/changes"))
    })
    .await;
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_keychain_is_the_mods_own() {
    const VALUE: &str = "s3cr3t-value-for-the-test";
    let env = Env::new();
    let d = env.start().await;
    let call = |method: &str, params: Value, label: &str| json!({ "call": { "method": method, "params": params, "as": label } });
    let script = json!([
        { "initialize": 1 },
        call("mod/secretSet", json!({ "name": "token", "value": VALUE }), "set"),
        call("mod/secretSet", json!({ "name": "jira.kept", "value": "kept" }), "setKept"),
        call("mod/secretGet", json!({ "name": "token" }), "get"),
        call("mod/secretDelete", json!({ "name": "token" }), "delete"),
        call("mod/secretGet", json!({ "name": "token" }), "gone"),
        call("mod/secretDelete", json!({ "name": "token" }), "deleteAgain"),
        call("mod/secretGet", json!({ "name": ".." }), "dots"),
        call("mod/secretSet", json!({ "name": "a..b", "value": "x" }), "innerDots"),
        call("mod/secretGet", json!({ "name": "github:github.com" }), "coqos"),
        call("mod/secretSet", json!({ "name": "empty", "value": "" }), "empty"),
        { "serve": {} },
    ]);
    let dir = api_mod(&env, "keys", &["keychain"], &script);
    turn_on(&d, &dir).await;
    let labels = [
        "set",
        "setKept",
        "get",
        "delete",
        "gone",
        "deleteAgain",
        "dots",
        "innerDots",
        "coqos",
        "empty",
    ];
    let want: Vec<(&str, usize)> = labels.iter().map(|l| (*l, 1)).collect();
    let got = answers(&d, "me.keys", &want).await;

    assert_eq!(only(&got, "set"), json!({ "result": {} }));
    assert_eq!(only(&got, "get"), json!({ "result": { "value": VALUE } }));
    assert_eq!(
        only(&got, "delete"),
        json!({ "result": { "deleted": true } })
    );
    assert_eq!(only(&got, "gone"), json!({ "result": { "value": null } }));
    assert_eq!(
        only(&got, "deleteAgain"),
        json!({ "result": { "deleted": false } })
    );
    for label in ["dots", "innerDots", "coqos"] {
        assert_eq!(
            error(&only(&got, label)).0,
            mcodes::MOD_FORBIDDEN,
            "{label}"
        );
    }
    assert_eq!(
        error(&only(&got, "empty")).0,
        mcodes::INVALID_SECRET_KEY,
        "an empty value is refused by the keychain"
    );

    // In the daemon's keychain under the mod's own namespace.
    let status = d
        .client
        .request::<sm::Status>(sm::StatusParams {
            keys: vec!["mod.me.keys:jira.kept".into(), "mod.me.keys:token".into()],
        })
        .await
        .unwrap();
    let set: Vec<bool> = status.keys.iter().map(|k| k.set).collect();
    assert_eq!(set, [true, false], "{status:?}");

    // Coqo's own lines never carry a value.
    let log = log_until(&d, "me.keys", |l| {
        l.iter().any(|l| l.text.starts_with("answer empty "))
    })
    .await;
    for line in log.iter().filter(|l| l.source == ModLogSource::Coqo) {
        assert!(!line.text.contains(VALUE), "{line:?}");
    }
    assert_eq!(d.only().await.state, ModState::Running);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_hears_workspaces_open_and_close_but_not_their_state() {
    let env = Env::new();
    let d = env.start().await;
    let script = json!([
        { "initialize": 1 },
        { "call": {
            "method": "coqo/subscribe",
            "params": { "topic": "workspace/lifecycle", "params": {} },
            "as": "life",
        } },
        { "call": {
            "method": "coqo/subscribe",
            "params": { "topic": "workspace/events", "params": {} },
            "as": "events",
        } },
        { "serve": {} },
    ]);
    let dir = api_mod(&env, "follower", &["workspace.read"], &script);
    turn_on(&d, &dir).await;
    let got = answers(&d, "me.follower", &[("life", 1), ("events", 1)]).await;
    assert!(
        only(&got, "life")["result"]["subscription"].is_u64(),
        "{got:?}"
    );
    // The raw feed carries the UI's state entries, so a mod can't have it.
    assert_eq!(
        error(&only(&got, "events")),
        (
            mcodes::MOD_FORBIDDEN,
            json!({ "method": "workspace/events" })
        )
    );

    // A workspace opens, gets a state entry, closes and is removed.
    let folder = env.tmp.path().join("later");
    std::fs::create_dir_all(&folder).unwrap();
    let ws = open(&d, &folder).await;
    d.client
        .request::<wsm::SetState>(wsm::SetStateParams {
            id: ws.id.clone(),
            key: "ui.layout".into(),
            value: json!({ "tabs": ["secret.rs"] }),
        })
        .await
        .unwrap();
    let id = wsm::WorkspaceParams { id: ws.id.clone() };
    d.client.request::<wsm::Close>(id.clone()).await.unwrap();
    d.client.request::<wsm::Remove>(id).await.unwrap();

    let log = log_until(&d, "me.follower", |l| {
        reported(l, "event ")
            .iter()
            .any(|e| e["event"]["type"] == "removed")
    })
    .await;
    let events = reported(&log, "event ");
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| e["event"]["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.first(), Some(&"opened"), "{kinds:?}");
    assert!(kinds.contains(&"closed"), "{kinds:?}");
    assert!(!kinds.contains(&"stateChanged"), "{kinds:?}");
    let opened = events.iter().find(|e| e["event"]["type"] == "opened");
    assert_eq!(
        opened.unwrap()["event"]["workspace"]["id"],
        json!(ws.id),
        "{events:?}"
    );
    assert!(!log.iter().any(|l| l.text.contains("secret.rs")), "{log:?}");
    d.stop().await;
}
