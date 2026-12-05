// SPDX-License-Identifier: Apache-2.0

//! The mod host (#926, ADR 0055 "The mod model in coqod") with
//! `coqod-fake-mod`: the handshake, restarts with backoff to `crashed`, a
//! clean exit, protocol violations, the environment allowlist, `run[0]`
//! resolution, stopping the whole process group, `mods/restart` and
//! `mods/log`. Every wait is on `mods/changes` or `mods/log`; the backoff
//! is shortened through the host's config, never slept through.

use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use coqo_kernel::Backoff;
use coqo_protocol::methods::codes as mcodes;
use coqo_protocol::methods::mods::{self as mm, IdParams, ModLogLine, ModLogSource, ModState};
use coqo_protocol::modwire::LogLevel;
use futures_util::StreamExt as _;
use serde_json::{Value, json};

use super::{Daemon, Env, MANIFEST, TIMEOUT, code, hash_of, test_host, test_path};

const ID: &str = "me.scratchpad";

/// Install the mod in `dir` and turn it on.
pub(super) async fn turn_on(d: &Daemon, dir: &Path) -> mm::ModInfo {
    let info = d.install(dir, false, None).await.unwrap();
    let id = info.id.clone();
    d.enable(&id, &hash_of(&info)).await.unwrap()
}

/// A mod folder `name` (id `me.<name>`) whose fake mod runs `script`.
pub(super) fn scripted(env: &Env, name: &str, script: &Value) -> std::path::PathBuf {
    let dir = env.mod_folder(name, &MANIFEST.replace(ID, &format!("me.{name}")));
    std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
    dir
}

/// The host with a restart backoff of 1 ms doubling to 4 ms.
pub(super) fn fast_restarts() -> coqod::mods::HostConfig {
    let mut config = test_host();
    config.restart.backoff = Backoff {
        initial: Duration::from_millis(1),
        max: Duration::from_millis(4),
        multiplier: 2,
    };
    config
}

/// `mods/log` of `id` from its first line, until `done` holds for the
/// lines so far.
pub(super) async fn log_until(
    d: &Daemon,
    id: &str,
    done: impl Fn(&[ModLogLine]) -> bool,
) -> Vec<ModLogLine> {
    let mut log = d
        .client
        .subscribe::<mm::Log>(IdParams { id: id.into() }, None)
        .await
        .unwrap();
    let mut lines = Vec::new();
    let mut last = 0;
    while !done(&lines) {
        let next = tokio::time::timeout(TIMEOUT, log.next())
            .await
            .unwrap_or_else(|_| panic!("the log of {id} stopped short: {lines:#?}"))
            .expect("the subscription is open")
            .unwrap();
        assert!(next.seq > last, "in order: {} after {last}", next.seq);
        last = next.seq;
        lines.push(next.event);
    }
    lines
}

fn texts(lines: &[ModLogLine], source: ModLogSource) -> Vec<&str> {
    lines
        .iter()
        .filter(|l| l.source == source)
        .map(|l| l.text.as_str())
        .collect()
}

fn has(lines: &[ModLogLine], text: &str) -> bool {
    lines.iter().any(|l| l.text == text)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_runs_after_its_handshake_and_a_wrong_api_fails() {
    let env = Env::new();
    let saved = env.tmp.path().join("initialize.json");
    let good = scripted(
        &env,
        "good",
        &json!([{ "initializeSaving": { "api": 1, "to": saved } }, { "serve": {} }]),
    );
    let wrong = scripted(
        &env,
        "wrong",
        &json!([{ "initialize": 2 }, { "serve": {} }]),
    );
    let d = env.start().await;

    turn_on(&d, &good).await;
    let running = d.wait_state("me.good", ModState::Running).await;
    assert_eq!(running.message, None);
    let params: Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
    let data_dir = env.data().join("mod-data").join("me.good");
    assert_eq!(
        params,
        json!({
            "api": 1,
            "coqo": { "version": coqod::daemon::VERSION },
            "mod": { "id": "me.good", "dir": good, "dataDir": data_dir },
            "granted": ["workspace.read"],
            "methods": [
                "workspace/list",
                "workspace/get",
                "fs/list",
                "fs/stat",
                "fs/read",
                "fs/find",
                "workspace/lifecycle",
                "fs/changes",
                "search/run",
                "symbols/search",
                "coqo/subscribe",
                "coqo/unsubscribe",
            ],
            "primitives": coqod::mods::views::primitives(),
            // No `[[settings]]`: none, and none missing (#944).
            "settings": {},
            "missing": [],
        })
    );
    assert!(data_dir.is_dir(), "the host creates the mod's data folder");

    turn_on(&d, &wrong).await;
    let failed = d.wait_state("me.wrong", ModState::Failed).await;
    assert_eq!(
        failed.message.as_deref(),
        Some("it speaks mod API 2, but its manifest says 1")
    );
    // Failed is for good: no restart.
    let log = log_until(&d, "me.wrong", |l| {
        l.iter().any(|l| l.text.starts_with("Can't start"))
    })
    .await;
    assert!(!has(&log, "Running"), "{log:#?}");
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_answer_to_initialize_fails() {
    let env = Env::new();
    let silent = scripted(&env, "silent", &json!([{ "serve": {} }]));
    let mut config = test_host();
    // It never answers, so a short wait can't be too short.
    config.initialize_timeout = Duration::from_millis(200);
    let d = env.start_with(config).await;
    turn_on(&d, &silent).await;
    let failed = d.wait_state("me.silent", ModState::Failed).await;
    assert_eq!(
        failed.message.as_deref(),
        Some("it didn't answer `initialize` within 200 ms")
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_restarts_with_backoff_then_stays_crashed_until_restarted() {
    let env = Env::new();
    let dir = scripted(
        &env,
        "crashy",
        &json!([{ "stderr": "boom" }, { "exit": 3 }]),
    );
    let d = env.start_with(fast_restarts()).await;
    turn_on(&d, &dir).await;

    let crashed = d.wait_state("me.crashy", ModState::Crashed).await;
    let message = crashed.message.unwrap();
    // The last lines of its stderr come with it.
    assert!(
        message.starts_with("Crashed 6 times in a row; last: exit code 3\n")
            && message.lines().skip(1).all(|l| l == "boom")
            && message.contains("\nboom"),
        "{message}"
    );
    // Five restarts, each after the backoff's delay: 1 ms doubling to 4 ms.
    let log = log_until(&d, "me.crashy", |l| {
        l.iter().any(|l| l.text.starts_with("Crashed 6 times"))
    })
    .await;
    let restarts: Vec<&str> = log
        .iter()
        .filter(|l| l.text.starts_with("Restarting"))
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(
        restarts,
        [
            "Restarting in 1 ms (restart 1 of 5)",
            "Restarting in 2 ms (restart 2 of 5)",
            "Restarting in 4 ms (restart 3 of 5)",
            "Restarting in 4 ms (restart 4 of 5)",
            "Restarting in 4 ms (restart 5 of 5)",
        ]
    );
    let stderr = texts(&log, ModLogSource::Stderr);
    assert!(
        !stderr.is_empty() && stderr.iter().all(|l| *l == "boom"),
        "{stderr:?}"
    );

    // Fixed, and restarted by hand: it runs again.
    std::fs::write(dir.join("script.json"), super::RUNS).unwrap();
    d.restart("me.crashy").await.unwrap();
    d.wait_state("me.crashy", ModState::Running).await;

    // A clean exit nobody asked for: stopped, not restarted.
    std::fs::write(
        dir.join("script.json"),
        json!([{ "initialize": 1 }, { "exit": 0 }]).to_string(),
    )
    .unwrap();
    d.restart("me.crashy").await.unwrap();
    d.wait_state("me.crashy", ModState::Stopped).await;
    let log = log_until(&d, "me.crashy", |l| {
        l.iter().filter(|l| l.text == "Exited with code 0").count() == 1
    })
    .await;
    let after = log
        .iter()
        .rposition(|l| l.text == "Exited with code 0")
        .unwrap();
    assert!(
        !log[after..]
            .iter()
            .any(|l| l.text.starts_with("Restarting")),
        "{log:#?}"
    );

    assert_eq!(
        code(&d.restart("me.unknown").await),
        Some(mcodes::MOD_UNKNOWN)
    );
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protocol_violations_restart_as_crashes() {
    let env = Env::new();
    let long = scripted(
        &env,
        "long",
        &json!([
            { "initialize": 1 },
            { "stdoutBytes": coqo_protocol::modwire::MAX_LINE_BYTES + 1 },
            { "serve": {} },
        ]),
    );
    let unasked = scripted(
        &env,
        "unasked",
        &json!([{ "initialize": 1 }, { "respond": 99 }, { "serve": {} }]),
    );
    let d = env.start_with(fast_restarts()).await;
    turn_on(&d, &long).await;
    turn_on(&d, &unasked).await;

    for (id, why) in [
        ("me.long", "it wrote a line over 4 MiB on stdout"),
        (
            "me.unasked",
            "it answered a request Coqo never sent (id 99)",
        ),
    ] {
        let crashed = d.wait_state(id, ModState::Crashed).await;
        assert!(
            crashed
                .message
                .as_deref()
                .unwrap()
                .starts_with("Crashed 6 times in a row; last: signal 9"),
            "{crashed:?}"
        );
        let violation = format!("Protocol violation: {why}. Restarting it as a crash.");
        let log = log_until(&d, id, |l| {
            l.iter().filter(|l| l.text == violation).count() == 6
        })
        .await;
        assert!(has(&log, "Running"), "{log:#?}");
    }
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_environment_is_an_allowlist() {
    let env = Env::new();
    let report = env.tmp.path().join("env.json");
    let dir = scripted(
        &env,
        "envy",
        &json!([{ "writeEnv": report }, { "initialize": 1 }, { "serve": {} }]),
    );
    let home = env.tmp.path().join("home");
    let mut config = test_host();
    // The daemon's environment, as the host sees it: what is allowed, and
    // keys a daemon may well have.
    config.environment = Some(
        [
            ("HOME", home.to_str().unwrap()),
            ("LANG", "C.UTF-8"),
            ("LC_ALL", "C"),
            ("https_proxy", "http://proxy.example:3128"),
            ("PATH", "/not/this/one"),
            ("GITHUB_TOKEN", "not-a-real-token"),
            ("ANTHROPIC_API_KEY", "not-a-real-key"),
            ("CLAUDE_CONFIG_DIR", "/home/someone/.claude"),
            ("COQO_DAEMON_TOKEN", "not-a-real-token"),
            ("RUST_LOG", "trace"),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect(),
    );
    let d = env.start_with(config).await;
    turn_on(&d, &dir).await;
    d.wait_state("me.envy", ModState::Running).await;

    let seen: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    let mut names: Vec<&str> = seen.keys().map(String::as_str).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "COQO_MOD_API",
            "COQO_MOD_DATA",
            "COQO_MOD_DIR",
            "COQO_MOD_ID",
            "HOME",
            "LANG",
            "LC_ALL",
            "PATH",
            "https_proxy",
        ]
    );
    let data_dir = env.data().join("mod-data").join("me.envy");
    assert_eq!(seen["COQO_MOD_ID"], "me.envy");
    assert_eq!(seen["COQO_MOD_DIR"], dir.to_str().unwrap());
    assert_eq!(seen["COQO_MOD_DATA"], data_dir.to_str().unwrap());
    assert_eq!(seen["COQO_MOD_API"], "1");
    assert_eq!(seen["HOME"], home.to_str().unwrap());
    // The user's `PATH` the host looks programs up on, not the daemon's.
    assert_eq!(seen["PATH"], test_path().to_str().unwrap());
    assert!(data_dir.is_dir());
    d.stop().await;
}

/// The test process's environment never reaches a mod either: the host
/// starts from an empty one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_process_environment_is_not_inherited() {
    let env = Env::new();
    let report = env.tmp.path().join("env.json");
    let dir = scripted(
        &env,
        "plain",
        &json!([{ "writeEnv": report }, { "initialize": 1 }, { "serve": {} }]),
    );
    let d = env.start().await;
    turn_on(&d, &dir).await;
    d.wait_state("me.plain", ModState::Running).await;
    let seen: serde_json::Map<String, Value> =
        serde_json::from_str(&std::fs::read_to_string(&report).unwrap()).unwrap();
    for name in seen.keys() {
        assert!(
            coqod::mods::env_allowed(name) || name.starts_with("COQO_MOD_"),
            "{name} reached the mod"
        );
    }
    // Cargo sets this for the test process; the mod doesn't get it.
    if std::env::var_os("CARGO_MANIFEST_DIR").is_some() {
        assert!(!seen.contains_key("CARGO_MANIFEST_DIR"));
    }
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_outside_the_folder_or_missing_is_refused() {
    let env = Env::new();
    // A program next to the mod's folder, reachable with `../`.
    let outside = env.tmp.path().join("mods").join("tool");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::copy(super::FAKE_MOD, &outside).unwrap();
    let escaping = env.mod_folder(
        "escaping",
        &MANIFEST
            .replace(ID, "me.escaping")
            .replace("\"coqod-fake-mod\"", "\"../tool\""),
    );
    let missing = env.mod_folder(
        "missing",
        &MANIFEST
            .replace(ID, "me.missing")
            .replace("\"coqod-fake-mod\"", "\"coqo-no-such-program\""),
    );
    let d = env.start().await;
    for (dir, id, why) in [
        (
            &escaping,
            "me.escaping",
            "`../tool` is outside the mod's folder",
        ),
        (
            &missing,
            "me.missing",
            "`coqo-no-such-program` was not found",
        ),
    ] {
        let info = turn_on(&d, dir).await;
        // Resolved as it starts: failed at once.
        assert_eq!(info.state, ModState::Failed, "{info:?}");
        assert_eq!(info.message.as_deref(), Some(why));
        let log = log_until(&d, id, |l| l.len() >= 2).await;
        assert_eq!(log[1].text, format!("Can't start: {why}"));
        assert_eq!(log[1].level, Some(LogLevel::Error));
    }
    d.stop().await;
}

/// A FIFO for a mod's child to hold, and what resolves once that child is
/// gone: the FIFO ends when its last writer does.
fn watched_child(
    env: &Env,
    name: &str,
) -> (std::path::PathBuf, tokio::sync::oneshot::Receiver<()>) {
    let fifo = env.tmp.path().join(format!("{name}.fifo"));
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).unwrap();
    let (gone_tx, gone) = tokio::sync::oneshot::channel();
    let reading = fifo.clone();
    // A plain thread: it blocks in open and read, and must not hold up the
    // runtime's shutdown if the test fails.
    std::thread::spawn(move || {
        let mut reader = std::fs::File::open(&reading).unwrap();
        let mut rest = Vec::new();
        let _ = reader.read_to_end(&mut rest);
        let _ = gone_tx.send(());
    });
    (fifo, gone)
}

/// The fake mod's script: start a `sleep` in its process group holding
/// `fifo`, answer `initialize`, then never answer anything.
fn spawning(fifo: &Path) -> Value {
    json!([
        { "spawn": { "program": "sleep", "args": ["600"], "stdout": fifo } },
        { "initialize": 1 },
        { "hang": {} },
    ])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_a_mod_off_or_the_daemon_exiting_stops_its_whole_process_group() {
    let env = Env::new();
    let (fifo, mut gone) = watched_child(&env, "first");
    let dir = scripted(&env, "spawner", &spawning(&fifo));
    let mut config = test_host();
    // It never answers `shutdown`; don't wait the full 2 s for that.
    config.shutdown_timeout = Duration::from_millis(100);
    let d = env.start_with(config.clone()).await;
    let info = turn_on(&d, &dir).await;
    d.wait_state("me.spawner", ModState::Running).await;
    assert!(gone.try_recv().is_err(), "the mod's child runs");

    // Off: `shutdown` unanswered, then the group is stopped.
    let off = d.disable("me.spawner").await.unwrap();
    assert_eq!(off.state, ModState::Off);
    tokio::time::timeout(TIMEOUT, gone)
        .await
        .expect("the mod's child is stopped with it")
        .unwrap();
    let log = log_until(&d, "me.spawner", |l| has(l, "Stopped")).await;
    assert!(has(&log, "`shutdown`: no answer within 100 ms"), "{log:#?}");

    // On again, then the daemon exits: it waits for the group to stop.
    let (fifo, mut gone) = watched_child(&env, "second");
    std::fs::write(dir.join("script.json"), spawning(&fifo).to_string()).unwrap();
    d.enable("me.spawner", &hash_of(&info)).await.unwrap();
    d.wait_state("me.spawner", ModState::Running).await;
    assert!(gone.try_recv().is_err(), "the mod's child runs");
    d.stop().await;
    tokio::time::timeout(TIMEOUT, gone)
        .await
        .expect("the mod's child is stopped as the daemon exits")
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn log_lines_arrive_in_order_backlog_first() {
    let env = Env::new();
    let dir = scripted(
        &env,
        "chatty",
        &json!([
            { "stderr": "one" },
            { "stdout": "two, not JSON" },
            { "log": { "level": "warn", "message": "three" } },
            { "stderrBytes": 10 * 1024 },
            { "stdout": "[1, 2]" },
            { "initialize": 1 },
            { "serve": {} },
        ]),
    );
    let d = env.start().await;
    assert_eq!(
        code(
            &d.client
                .subscribe::<mm::Log>(
                    IdParams {
                        id: "me.chatty".into()
                    },
                    None
                )
                .await
        ),
        Some(mcodes::MOD_UNKNOWN)
    );
    turn_on(&d, &dir).await;
    d.wait_state("me.chatty", ModState::Running).await;

    let first = |l: &[ModLogLine]| {
        texts(l, ModLogSource::Stderr).len() == 2
            && texts(l, ModLogSource::Stdout).len() == 2
            && texts(l, ModLogSource::Mod).len() == 1
            && has(l, "Running")
    };
    let log = log_until(&d, "me.chatty", first).await;
    // The backlog starts at the first line.
    assert_eq!(log[0].text, "Starting `coqod-fake-mod script.json`");
    assert_eq!(log[0].source, ModLogSource::Coqo);
    let stderr: Vec<&ModLogLine> = log
        .iter()
        .filter(|l| l.source == ModLogSource::Stderr)
        .collect();
    assert_eq!((stderr[0].text.as_str(), stderr[0].cut), ("one", false));
    // A 10 KiB line is cut to 8 KiB.
    assert_eq!(stderr[1].text, "x".repeat(coqod::mods::MAX_LOG_LINE_BYTES));
    assert!(stderr[1].cut);
    // Lines that aren't JSON-RPC messages, JSON or not.
    assert_eq!(
        texts(&log, ModLogSource::Stdout),
        ["two, not JSON", "[1, 2]"]
    );
    let note = log.iter().find(|l| l.source == ModLogSource::Mod).unwrap();
    assert_eq!(
        (note.text.as_str(), note.level),
        ("three", Some(LogLevel::Warn))
    );

    // Live lines follow the backlog on the same subscription.
    let mut live = d
        .client
        .subscribe::<mm::Log>(
            IdParams {
                id: "me.chatty".into(),
            },
            None,
        )
        .await
        .unwrap();
    let mut backlog = 0;
    while backlog < log.len() {
        tokio::time::timeout(TIMEOUT, live.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        backlog += 1;
    }
    d.restart("me.chatty").await.unwrap();
    let mut after = Vec::new();
    // Its stderr may come after the handshake: wait for both.
    while !(has(&after, "Running") && has(&after, "one")) {
        let next = tokio::time::timeout(TIMEOUT, live.next())
            .await
            .expect("live lines")
            .unwrap()
            .unwrap();
        after.push(next.event);
    }
    assert_eq!(after[0].text, "Stopping");
    assert!(has(&after, "Stopped"), "{after:#?}");
    d.stop().await;
}
