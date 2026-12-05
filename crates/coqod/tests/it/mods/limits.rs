// SPDX-License-Identifier: Apache-2.0

//! What a mod that stops reading its stdin costs coqod (#1021, ADR 0055
//! "coqod ↔ mod: stdio"): what waits for it is bounded in bytes, and past
//! the bound it is restarted as a crash; a request holds its in-flight
//! slot until its answer is written; a subscription it can't keep up with
//! ends as lagged instead of queueing. The fake mod stops reading at a
//! FIFO until the test's go-ahead; every wait is on `mods/log`.

use std::path::{Path, PathBuf};

use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::{ModLogLine, ModState};
use serde_json::{Value, json};

use super::api::{api_mod, open, reported};
use super::host::{log_until, turn_on};
use super::{Env, test_host};

/// A file of `kib` KiB of text in `dir`, as `name`: lines of 1023 `a`s.
fn big_file(dir: &Path, name: &str, kib: usize) {
    let line = format!("{}\n", "a".repeat(1023));
    std::fs::write(dir.join(name), line.repeat(kib)).unwrap();
}

/// A FIFO the fake mod's `pauseUntil` waits at.
pub(super) fn fifo(env: &Env, name: &str) -> PathBuf {
    let fifo = env.tmp.path().join(format!("{name}.fifo"));
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).unwrap();
    fifo
}

/// The go-ahead: open `fifo` for writing (which waits for the mod to be
/// at it) and close it. On a plain thread, as it blocks in `open`.
pub(super) fn go_ahead(fifo: PathBuf) {
    std::thread::spawn(move || {
        drop(std::fs::OpenOptions::new().write(true).open(&fifo).unwrap());
    });
}

fn violations(lines: &[ModLogLine]) -> Vec<&str> {
    lines
        .iter()
        .filter(|l| l.text.starts_with("Protocol violation"))
        .map(|l| l.text.as_str())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_that_stops_reading_is_restarted_as_a_crash() {
    let env = Env::new();
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    big_file(&project, "big.txt", 128);
    let mut config = test_host();
    config.max_queued_bytes = 256 * 1024;
    let d = env.start_with(config).await;
    let ws = open(&d, &project).await;
    // It asks for the file 40 times and never reads an answer: without a
    // bound, 5 MiB would wait in coqod.
    let never = fifo(&env, "never");
    let script = json!([
        { "initialize": 1 },
        { "call": {
            "method": "fs/read",
            "params": { "workspace": ws.id, "root": ws.roots[0].id, "path": "big.txt" },
            "as": "read",
            "count": 40,
            "pauseUntil": never,
        } },
    ]);
    turn_on(&d, &api_mod(&env, "deaf", &["workspace.read"], &script)).await;
    let log = log_until(&d, "me.deaf", |l| {
        l.iter().any(|l| l.text.starts_with("Restarting in"))
    })
    .await;
    assert_eq!(
        violations(&log),
        [
            "Protocol violation: it isn't reading its stdin: over 256 KiB from Coqo is waiting \
             for it. Restarting it as a crash."
        ],
        "{log:#?}"
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_holds_its_slot_until_its_answer_is_written() {
    let env = Env::new();
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    // Each answer is larger than a pipe holds, so none is written while
    // the mod doesn't read.
    big_file(&project, "big.txt", 128);
    let d = env.start().await;
    let ws = open(&d, &project).await;
    let gate = fifo(&env, "gate");
    let script = json!([
        { "initialize": 1 },
        { "call": {
            "method": "fs/read",
            "params": { "workspace": ws.id, "root": ws.roots[0].id, "path": "big.txt" },
            "as": "read",
            "count": coqod::mods::MAX_IN_FLIGHT + 6,
            "pauseUntil": gate,
        } },
        { "serve": {} },
    ]);
    turn_on(&d, &api_mod(&env, "slow", &["workspace.read"], &script)).await;
    // Its report follows the requests on its stdout, so coqod has taken
    // every one of them when it is in the log.
    log_until(&d, "me.slow", |l| l.iter().any(|l| l.text == "sent read")).await;
    go_ahead(gate);
    // The mod's reports of the file's answers are cut in the log; their
    // start says which they are.
    let all = coqod::mods::MAX_IN_FLIGHT + 6;
    let answered = |l: &[ModLogLine]| -> Vec<String> {
        l.iter()
            .filter_map(|l| l.text.strip_prefix("answer read "))
            .map(str::to_owned)
            .collect()
    };
    let log = log_until(&d, "me.slow", |l| answered(l).len() == all).await;
    let answered = answered(&log);
    let read = answered
        .iter()
        .filter(|a| a.starts_with(r#"{"result":{"#))
        .count();
    let busy: Vec<Value> = answered
        .iter()
        .filter(|a| a.starts_with(r#"{"error""#))
        .map(|a| serde_json::from_str(a).unwrap())
        .collect();
    assert_eq!(
        (read, busy.len()),
        (coqod::mods::MAX_IN_FLIGHT, 6),
        "{busy:?}"
    );
    for b in &busy {
        assert_eq!(b["error"]["code"], json!(mcodes::MOD_BUSY), "{b}");
    }
    assert_eq!(violations(&log), Vec::<&str>::new());
    assert_eq!(d.only().await.state, ModState::Running);
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subscription_the_mod_cant_keep_up_with_ends_as_lagged() {
    let env = Env::new();
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    // Megabytes of search results.
    let line = format!("needle {}\n", "x".repeat(90));
    for i in 0..600 {
        std::fs::write(project.join(format!("f{i}.txt")), line.repeat(20)).unwrap();
    }
    let mut config = test_host();
    config.events_queued_bytes = 64 * 1024;
    let d = env.start_with(config).await;
    let ws = open(&d, &project).await;
    let gate = fifo(&env, "gate");
    let script = json!([
        { "initialize": 1 },
        { "call": {
            "method": "coqo/subscribe",
            "params": { "topic": "search/run", "params": {
                "workspace": ws.id, "query": { "pattern": "needle" },
            } },
            "as": "search",
        } },
        { "pauseUntil": gate },
        { "serve": {} },
    ]);
    turn_on(&d, &api_mod(&env, "lagging", &["workspace.read"], &script)).await;
    let ended = "Ended the subscription to search/run: the mod fell behind reading its stdin \
                 (over 64 KiB was waiting for it)";
    log_until(&d, "me.lagging", |l| l.iter().any(|l| l.text == ended)).await;
    go_ahead(gate);
    let log = log_until(&d, "me.lagging", |l| !reported(l, "ended ").is_empty()).await;
    let ended = &reported(&log, "ended ")[0];
    assert_eq!(
        ended["error"]["code"],
        json!(coqo_protocol::codes::RESUME_GAP),
        "{ended}"
    );
    assert!(
        ended["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("The mod fell behind; subscribe again with `since: "),
        "{ended}"
    );
    assert_eq!(violations(&log), Vec::<&str>::new());
    assert_eq!(d.only().await.state, ModState::Running);
    d.stop().await;
}
