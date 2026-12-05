// SPDX-License-Identifier: Apache-2.0

//! Views, events and commands between windows and mods (#927, ADR 0055
//! "coqod ↔ mod: stdio") with `coqod-fake-mod`'s `views` step: instances
//! shared by key and closed with their last window, a render loop
//! coalesced to its last tree, the tree limits, events and commands with
//! their errors, and views through a crash and a restart. The fake mod
//! logs every message it reads, so each wait is on `mods/view` or
//! `mods/log`; a `mods/runCommand` round trip is the barrier after which
//! everything sent before it is in the log.

use std::time::{Duration, Instant};

use coqo_protocol::codes::INVALID_PARAMS;
use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::{
    self as mm, ModLogLine, ModLogSource, ModState, RunCommandParams, ViewParams, ViewState,
    ViewUpdate,
};
use coqo_protocol::modview::{MAX_DEPTH, MAX_NODES, MAX_TREE_BYTES, ViewEventKind};
use coqo_protocol::modwire::{ActionResult, LogLevel, ViewEventParams, ViewKind};
use coqo_protocol::{ProtocolError, Subscription};
use futures_util::StreamExt as _;
use serde_json::{Value, json};

use super::host::{fast_restarts, log_until, scripted, turn_on};
use super::limits::{fifo, go_ahead};
use super::{Daemon, Env, MANIFEST, TIMEOUT, code, test_host};

type View = Subscription<mm::View>;

/// The fake mod's script: draw `views` (the `views` step's fields).
fn script(views: Value) -> Value {
    json!([{ "initialize": 1 }, { "views": views }])
}

async fn open(
    d: &Daemon,
    id: &str,
    view: &str,
    kind: ViewKind,
    workspace: &str,
    params: Value,
) -> Result<View, ProtocolError> {
    d.client
        .subscribe::<mm::View>(
            ViewParams {
                mod_id: id.into(),
                view: view.into(),
                kind,
                workspace: workspace.into(),
                params,
            },
            None,
        )
        .await
}

async fn pane(d: &Daemon, id: &str, workspace: &str) -> View {
    open(d, id, "recent", ViewKind::Pane, workspace, Value::Null)
        .await
        .unwrap()
}

async fn next(view: &mut View) -> ViewUpdate {
    tokio::time::timeout(TIMEOUT, view.next())
        .await
        .expect("a mods/view event")
        .expect("the subscription is open")
        .unwrap()
        .event
}

/// Read `view` until an update in `state`; return it.
async fn until(view: &mut View, state: ViewState) -> ViewUpdate {
    let mut seen = Vec::new();
    loop {
        let Ok(next) = tokio::time::timeout(TIMEOUT, view.next()).await else {
            panic!("never {state:?}: {seen:#?}");
        };
        let update = next.expect("the subscription is open").unwrap().event;
        if update.state == state {
            return update;
        }
        seen.push(update);
    }
}

async fn event(d: &Daemon, instance: u64, id: &str) -> Result<ActionResult, ProtocolError> {
    d.client
        .request::<mm::Event>(ViewEventParams {
            instance,
            id: id.into(),
            kind: ViewEventKind::Click,
            value: None,
            values: [("query".to_owned(), "deploys".to_owned())].into(),
        })
        .await
}

async fn command(d: &Daemon, id: &str, command: &str) -> Result<ActionResult, ProtocolError> {
    d.client
        .request::<mm::RunCommand>(RunCommandParams {
            mod_id: id.into(),
            command: command.into(),
            workspace: Some("ws-1".into()),
        })
        .await
}

/// The params of each `method` the fake mod logged that it got.
fn got(lines: &[ModLogLine], method: &str) -> Vec<Value> {
    let prefix = format!("got {method} ");
    lines
        .iter()
        .filter(|l| l.source == ModLogSource::Mod)
        .filter_map(|l| l.text.strip_prefix(&prefix))
        .map(|params| serde_json::from_str(params).unwrap())
        .collect()
}

/// The log once the mod has answered `runs` `command/run`s: everything
/// sent to it before the last is in it.
async fn log_after_commands(d: &Daemon, id: &str, runs: usize) -> Vec<ModLogLine> {
    log_until(d, id, |l| got(l, "command/run").len() >= runs).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn windows_on_one_view_share_an_instance_and_the_last_one_closes_it() {
    let env = Env::new();
    let tree = json!({ "type": "text", "text": "hello" });
    let dir = scripted(
        &env,
        "notes",
        &script(json!({ "tree": tree, "title": "Hello" })),
    );
    let d = env.start().await;
    turn_on(&d, &dir).await;

    // The same tab with the same params, written in another key order.
    let params = json!({ "deploy": 1042, "filter": { "env": "prod", "failed": true } });
    let same = json!({ "filter": { "failed": true, "env": "prod" }, "deploy": 1042 });
    let mut a = open(
        &d,
        "me.notes",
        "notes",
        ViewKind::Tab,
        "ws-1",
        params.clone(),
    )
    .await
    .unwrap();
    let ready = until(&mut a, ViewState::Ready).await;
    assert_eq!(ready.tree, Some(tree.clone()));
    assert_eq!(ready.title.as_deref(), Some("Hello"));
    let mut b = open(&d, "me.notes", "notes", ViewKind::Tab, "ws-1", same)
        .await
        .unwrap();
    // Its first event is the current state: the same instance, drawn.
    assert_eq!(next(&mut b).await, ready);
    // Another workspace is another instance.
    let mut c = open(
        &d,
        "me.notes",
        "notes",
        ViewKind::Tab,
        "ws-2",
        params.clone(),
    )
    .await
    .unwrap();
    let other = until(&mut c, ViewState::Ready).await;
    assert_ne!(other.instance, ready.instance);

    command(&d, "me.notes", "open").await.unwrap();
    let log = log_after_commands(&d, "me.notes", 1).await;
    assert_eq!(
        got(&log, "view/open"),
        [
            json!({ "instance": ready.instance, "view": "notes", "kind": "tab", "workspace": "ws-1", "params": params }),
            json!({ "instance": other.instance, "view": "notes", "kind": "tab", "workspace": "ws-2", "params": params }),
        ]
    );
    assert_eq!(got(&log, "view/close"), Vec::<Value>::new());

    // The last window on it closes it; the other instance stays open.
    a.unsubscribe().await.unwrap();
    b.unsubscribe().await.unwrap();
    log_until(&d, "me.notes", |l| !got(l, "view/close").is_empty()).await;
    command(&d, "me.notes", "open").await.unwrap();
    let log = log_after_commands(&d, "me.notes", 2).await;
    assert_eq!(
        got(&log, "view/close"),
        [json!({ "instance": ready.instance })]
    );
    drop(c);
    d.stop().await;
}

/// #1023: a rendered title gets the manifest title's checks. One that
/// starts with "Coqo:", has a line break or is over 40 characters isn't
/// passed on (the tree still is), and the mod's log says why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rendered_title_that_could_pass_for_coqos_is_refused() {
    let env = Env::new();
    let tree = json!({ "type": "text", "text": "hello" });
    let dir = scripted(
        &env,
        "notes",
        &script(json!({ "tree": tree, "title": "Coqo: Sign in" })),
    );
    let d = env.start().await;
    turn_on(&d, &dir).await;
    let mut view = open(&d, "me.notes", "notes", ViewKind::Tab, "ws-1", Value::Null)
        .await
        .unwrap();
    let ready = until(&mut view, ViewState::Ready).await;
    assert_eq!(ready.tree, Some(tree));
    assert_eq!(ready.title, None, "the title isn't passed on");
    let log = log_until(&d, "me.notes", |l| {
        l.iter().any(|l| l.text.starts_with("Refused the title"))
    })
    .await;
    let line = log
        .iter()
        .find(|l| l.text.starts_with("Refused the title"))
        .unwrap();
    assert_eq!(
        (line.source, line.level),
        (ModLogSource::Coqo, Some(LogLevel::Warn))
    );
    assert!(line.text.contains("Coqo:"), "{}", line.text);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_render_loop_reaches_every_window_as_its_last_tree() {
    let env = Env::new();
    let dir = scripted(&env, "busy", &script(json!({ "renders": 1000 })));
    let d = env.start().await;
    turn_on(&d, &dir).await;
    let started = Instant::now();
    let mut windows = [
        pane(&d, "me.busy", "ws-1").await,
        pane(&d, "me.busy", "ws-1").await,
    ];
    let last = json!({ "type": "text", "text": "999" });
    let mut counts = Vec::new();
    for window in &mut windows {
        let mut updates = 0_u64;
        let mut drawn = -1_i64;
        loop {
            let update = next(window).await;
            updates += 1;
            if let Some(tree) = &update.tree {
                // Never an older tree after a newer one.
                let n: i64 = tree["text"].as_str().unwrap().parse().unwrap();
                assert!(n > drawn, "{n} after {drawn}");
                drawn = n;
            }
            if update.tree.as_ref() == Some(&last) {
                assert_eq!(update.state, ViewState::Ready);
                break;
            }
        }
        counts.push(updates);
    }
    // At most one update per 50 ms, plus the first: far fewer than the
    // 1,000 renders, however long they took.
    let bound = 2 + started.elapsed().as_millis() as u64 / 50;
    for updates in counts {
        assert!(
            updates < 1000 && updates <= bound,
            "{updates} updates (bound {bound})"
        );
    }
    d.stop().await;
}

/// `levels` nested stacks around a text.
fn nested(levels: usize) -> Value {
    let mut tree = json!({ "type": "text", "text": "leaf" });
    for _ in 1..levels {
        tree = json!({ "type": "stack", "children": [tree] });
    }
    tree
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tree_over_a_limit_is_dropped_and_logged() {
    let env = Env::new();
    let rows: Vec<Value> = (0..MAX_NODES)
        .map(|i| json!({ "type": "row", "title": i.to_string() }))
        .collect();
    let trees = json!({
        "ws-deep": nested(MAX_DEPTH + 1),
        "ws-many": { "type": "list", "children": rows },
        "ws-big": { "type": "text", "text": "x".repeat(MAX_TREE_BYTES) },
        "ws-fine": nested(MAX_DEPTH),
    });
    let dir = scripted(&env, "huge", &script(json!({ "trees": trees })));
    let d = env.start().await;
    turn_on(&d, &dir).await;

    let mut fine = pane(&d, "me.huge", "ws-fine").await;
    assert_eq!(
        until(&mut fine, ViewState::Ready).await.tree,
        Some(nested(MAX_DEPTH))
    );
    let mut expected = Vec::new();
    for (workspace, why) in [
        ("ws-deep", "it is deeper than 32 levels"),
        ("ws-many", "it has more than 5000 nodes"),
        ("ws-big", "it is over 1 MiB of JSON"),
    ] {
        let mut view = pane(&d, "me.huge", workspace).await;
        let failed = until(&mut view, ViewState::Failed).await;
        assert_eq!(failed.tree, None);
        assert_eq!(
            failed.message.as_deref(),
            Some("This view is too large to show")
        );
        expected.push(format!(
            "Dropped the tree of view `recent` (instance {}): {why}",
            failed.instance
        ));
    }
    let log = log_until(&d, "me.huge", |l| {
        l.iter()
            .filter(|l| l.text.starts_with("Dropped the tree"))
            .count()
            == 3
    })
    .await;
    let dropped: Vec<&ModLogLine> = log
        .iter()
        .filter(|l| l.text.starts_with("Dropped the tree"))
        .collect();
    for line in &dropped {
        assert_eq!(
            (line.source, line.level),
            (ModLogSource::Coqo, Some(LogLevel::Warn))
        );
    }
    let texts: Vec<&str> = dropped.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, expected);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_and_commands_reach_the_mod_and_bring_its_action_back() {
    let env = Env::new();
    let tree = json!({ "type": "button", "id": "retry", "label": "Retry" });
    let action = json!({ "type": "open_url", "url": "https://deploys.example/1043" });
    let acts = scripted(
        &env,
        "acts",
        &script(json!({ "tree": tree, "action": action })),
    );
    let slow = scripted(
        &env,
        "slow",
        &script(json!({ "tree": tree, "silent": true })),
    );
    let mut config = test_host();
    // It never answers, so a short wait can't be too short.
    config.view_event_timeout = Duration::from_millis(200);
    config.command_timeout = Duration::from_millis(200);
    let d = env.start_with(config).await;
    turn_on(&d, &acts).await;
    turn_on(&d, &slow).await;

    let mut view = pane(&d, "me.acts", "ws-1").await;
    let instance = until(&mut view, ViewState::Ready).await.instance;
    let answer = event(&d, instance, "retry").await.unwrap();
    assert_eq!(answer.action, Some(action.clone()));
    let answer = command(&d, "me.acts", "open").await.unwrap();
    assert_eq!(answer.action, Some(action));
    let log = log_after_commands(&d, "me.acts", 1).await;
    assert_eq!(
        got(&log, "view/event"),
        [
            json!({ "instance": instance, "id": "retry", "kind": "click", "values": { "query": "deploys" } })
        ]
    );
    assert_eq!(
        got(&log, "command/run"),
        [json!({ "command": "open", "workspace": "ws-1" })]
    );

    // Refused before the mod hears of them.
    let long = "x".repeat(257);
    assert_eq!(
        code(&event(&d, instance, &long).await),
        Some(INVALID_PARAMS)
    );
    assert_eq!(code(&event(&d, 9_999, "retry").await), Some(INVALID_PARAMS));
    assert_eq!(
        code(&command(&d, "me.acts", "nope").await),
        Some(INVALID_PARAMS)
    );
    assert_eq!(
        code(&command(&d, "me.nobody", "open").await),
        Some(mcodes::MOD_UNKNOWN)
    );

    // A mod that doesn't answer.
    let mut quiet = pane(&d, "me.slow", "ws-1").await;
    let quiet_instance = until(&mut quiet, ViewState::Ready).await.instance;
    assert_eq!(
        code(&event(&d, quiet_instance, "retry").await),
        Some(mcodes::MOD_TIMEOUT)
    );
    assert_eq!(
        code(&command(&d, "me.slow", "open").await),
        Some(mcodes::MOD_TIMEOUT)
    );

    // A mod that isn't running: its views say so and keep their instance.
    d.disable("me.acts").await.unwrap();
    assert_eq!(until(&mut view, ViewState::Off).await.instance, instance);
    assert_eq!(
        code(&event(&d, instance, "retry").await),
        Some(mcodes::MOD_NOT_RUNNING)
    );
    assert_eq!(
        code(&command(&d, "me.acts", "open").await),
        Some(mcodes::MOD_NOT_RUNNING)
    );
    d.stop().await;
}

/// The palette and the keys offer a mod's commands from the moment it is
/// on, so a command for a mod that is still starting waits for its
/// handshake, and one that stops starting is refused then, not at the
/// timeout (#1041).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_waits_for_a_mod_that_is_starting() {
    let env = Env::new();
    let gate = fifo(&env, "gate");
    let action = json!({ "type": "open_url", "url": "https://deploys.example/1041" });
    let late =
        json!([{ "pauseUntil": gate }, { "initialize": 1 }, { "views": { "action": action } }]);
    let dir = scripted(&env, "late", &late);
    let d = env.start().await;
    turn_on(&d, &dir).await;
    // Held before its handshake: starting until the go-ahead.
    assert_eq!(d.only().await.state, ModState::Starting);
    let (answer, ()) = tokio::join!(command(&d, "me.late", "open"), async {
        go_ahead(gate.clone());
    });
    assert_eq!(answer.unwrap().action, Some(action));

    // Turned off while it starts: the waiting command is refused at once.
    d.restart("me.late").await.unwrap();
    assert_eq!(d.only().await.state, ModState::Starting);
    let (answer, off) = tokio::join!(
        tokio::time::timeout(TIMEOUT, command(&d, "me.late", "open")),
        d.disable("me.late"),
    );
    off.unwrap();
    let answer = answer.expect("refused before the command timeout");
    assert_eq!(code(&answer), Some(mcodes::MOD_NOT_RUNNING));
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn views_go_through_a_crash_and_open_again_after_a_restart() {
    let env = Env::new();
    let tree = json!({ "type": "text", "text": "up" });
    let views = script(json!({ "tree": tree, "exitOn": "crash" }));
    let dir = scripted(&env, "crashy", &views);
    let d = env.start_with(fast_restarts()).await;
    turn_on(&d, &dir).await;
    let mut pane_view = pane(&d, "me.crashy", "ws-1").await;
    let mut tab_view = open(&d, "me.crashy", "notes", ViewKind::Tab, "ws-1", Value::Null)
        .await
        .unwrap();
    let pane_id = until(&mut pane_view, ViewState::Ready).await.instance;
    let tab_id = until(&mut tab_view, ViewState::Ready).await.instance;

    // It crashes once: restarted at once, and both views open again.
    assert_eq!(
        code(&event(&d, pane_id, "crash").await),
        Some(mcodes::MOD_NOT_RUNNING)
    );
    log_until(&d, "me.crashy", |l| got(l, "view/open").len() == 4).await;
    let again = until(&mut pane_view, ViewState::Ready).await;
    assert_eq!((again.instance, again.tree), (pane_id, Some(tree.clone())));
    assert_eq!(
        until(&mut tab_view, ViewState::Ready).await.instance,
        tab_id
    );

    // It crashes for good: every view says so.
    std::fs::write(dir.join("script.json"), json!([{ "exit": 3 }]).to_string()).unwrap();
    assert_eq!(
        code(&event(&d, tab_id, "crash").await),
        Some(mcodes::MOD_NOT_RUNNING)
    );
    for view in [&mut pane_view, &mut tab_view] {
        let crashed = until(view, ViewState::Crashed).await;
        assert_eq!(crashed.tree, None);
        let message = crashed.message.unwrap();
        assert!(message.starts_with("Crashed 6 times in a row"), "{message}");
    }
    d.wait_state("me.crashy", ModState::Crashed).await;
    assert_eq!(
        code(&event(&d, pane_id, "retry").await),
        Some(mcodes::MOD_NOT_RUNNING)
    );

    // Fixed and restarted: both open again, as the same instances.
    std::fs::write(dir.join("script.json"), views.to_string()).unwrap();
    d.restart("me.crashy").await.unwrap();
    assert_eq!(
        until(&mut pane_view, ViewState::Ready).await.instance,
        pane_id
    );
    assert_eq!(
        until(&mut tab_view, ViewState::Ready).await.instance,
        tab_id
    );
    let log = log_until(&d, "me.crashy", |l| got(l, "view/open").len() == 6).await;
    let mut opened: Vec<u64> = got(&log, "view/open")
        .iter()
        .map(|p| p["instance"].as_u64().unwrap())
        .collect();
    opened.sort_unstable();
    let mut expected = [pane_id, pane_id, pane_id, tab_id, tab_id, tab_id];
    expected.sort_unstable();
    assert_eq!(opened, expected);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_views_wrong_kinds_and_unknown_commands_are_refused() {
    let env = Env::new();
    let dir = env.mod_folder("scratchpad", MANIFEST);
    let d = env.start().await;
    d.install(&dir, false, None).await.unwrap();
    let id = "me.scratchpad";

    let nope = open(&d, id, "nope", ViewKind::Tab, "ws-1", Value::Null).await;
    assert_eq!(code(&nope), Some(INVALID_PARAMS));
    let wrong = open(&d, id, "notes", ViewKind::Pane, "ws-1", Value::Null).await;
    let message = wrong.unwrap_err().rpc().unwrap().message.clone();
    assert_eq!(
        message,
        "`notes` of the mod `me.scratchpad` is a tab, not a pane"
    );
    assert_eq!(code(&command(&d, id, "nope").await), Some(INVALID_PARAMS));

    // A mod that is off, or not installed, is a state, not an error.
    let mut off = pane(&d, id, "ws-1").await;
    assert_eq!(next(&mut off).await.state, ViewState::Off);
    assert_eq!(
        code(&command(&d, id, "open").await),
        Some(mcodes::MOD_NOT_RUNNING)
    );
    let mut missing = pane(&d, "me.nobody", "ws-1").await;
    assert_eq!(next(&mut missing).await.state, ViewState::Missing);
    d.stop().await;
}
