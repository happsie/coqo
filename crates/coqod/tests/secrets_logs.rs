// SPDX-License-Identifier: Apache-2.0

//! A secret's value never reaches the logs (issue #19, PLAN §9): a daemon
//! logging everything, at `trace`, stores, checks, replaces and deletes a
//! known canary secret, refuses it under a bad key, and the captured log
//! must not contain the canary anywhere. The same for a mod's secret
//! setting (#944), which also travels to the mod in `settings/changed` and
//! `initialize`.
//!
//! Its own test binary, since it installs the process-wide subscriber that
//! also catches the daemon's blocking-pool threads and `log` records.

use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use coqo_client::{DaemonPaths, connect};
use coqo_protocol::daemon::{Shutdown, ShutdownParams};
use coqo_protocol::methods::secrets::{self as sm, KeyParams, SetParams, StatusParams};
use coqo_protocol::{ClientConfig, Secret};
use coqo_storage::DataDirs;
use coqod::IdlePolicy;
use tracing_subscriber::fmt::MakeWriter;

const CANARY: &str = "coqo-canary-d41f7e29b3a8-never-log-me";

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// The process-wide subscriber, at `trace`, writing into one capture that
/// every test of this binary searches for its own canary.
fn capture() -> Capture {
    static CAPTURE: OnceLock<Capture> = OnceLock::new();
    CAPTURE
        .get_or_init(|| {
            let capture = Capture::default();
            tracing_subscriber::fmt()
                .with_env_filter("trace")
                .with_ansi(false)
                .with_writer(capture.clone())
                .try_init()
                .expect("this test binary installs the only subscriber");
            capture
        })
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_never_reaches_the_logs_even_at_trace() {
    let capture = capture();

    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::at(tmp.path().join("run"));
    let lock = coqod::daemon::acquire(&paths).unwrap();
    let listener = coqod::daemon::bind(&paths).unwrap();
    let policy = IdlePolicy {
        stop_services_after: None,
        exit_after: None,
    };
    // In-process: secrets in memory, never the user's keychain.
    let serving = tokio::spawn(coqod::daemon::serve_with(
        paths.clone(),
        DataDirs::at(tmp.path().join("data")),
        policy,
        lock,
        listener,
        coqod::workspace::Trash::Folder(tmp.path().join("trash")),
        tmp.path().join("config"),
    ));
    let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
        .await
        .unwrap();

    let key = "githost:github:github.com";
    let set = |key: &str, value: &str| SetParams {
        key: key.into(),
        value: Secret::new(value),
    };
    client.request::<sm::Set>(set(key, CANARY)).await.unwrap();
    let status = client
        .request::<sm::Status>(StatusParams {
            keys: vec![key.into()],
        })
        .await
        .unwrap();
    assert!(status.keys[0].set);
    // Replacing it, and a second key holding it with a suffix.
    let longer = format!("{CANARY}-2");
    client.request::<sm::Set>(set(key, &longer)).await.unwrap();
    client
        .request::<sm::Set>(set("test:other", CANARY))
        .await
        .unwrap();
    // Refused: a bad key, an empty value.
    assert!(
        client
            .request::<sm::Set>(set("bad key", CANARY))
            .await
            .is_err()
    );
    assert!(client.request::<sm::Set>(set("test:x", "")).await.is_err());
    // A raw request with the wrong shape: the parse error must not echo it.
    let raw = serde_json::json!({ "key": key, "value": { "nested": CANARY } });
    assert!(client.request_raw("secrets/set", Some(raw)).await.is_err());
    let raw = serde_json::json!({ "key": key, "value": CANARY, "extra": CANARY });
    let _ = client.request_raw("secrets/set", Some(raw)).await;
    for k in [key, "test:other"] {
        client
            .request::<sm::Delete>(KeyParams { key: k.into() })
            .await
            .unwrap();
    }

    client
        .request::<Shutdown>(ShutdownParams { force: true })
        .await
        .unwrap();
    serving.await.unwrap().unwrap();

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("secret stored")
            && logs.contains("secrets/set")
            && logs.contains("<redacted>"),
        "the daemon did not log at trace:\n{logs}"
    );
    assert!(
        !logs.contains(CANARY),
        "a secret's value reached the logs:\n{logs}"
    );
    // Nor a fragment long enough to matter.
    assert!(!logs.contains(&CANARY[..16]), "{logs}");
}

/// A mod's secret setting (#944): stored, sent to the running mod in
/// `settings/changed` and, after a restart, `initialize`, replaced and
/// cleared, with everything logged at `trace`; the log never has it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mod_secret_setting_never_reaches_the_logs() {
    use coqo_protocol::methods::mods::{
        self as mm, IdParams, ModState, SecretSettingParams, SettingKeyParams,
    };
    use futures_util::StreamExt as _;
    const MOD_CANARY: &str = "mod-setting-canary-5be8f2a7-never-log-me";
    const TIMEOUT: Duration = Duration::from_secs(10);
    let capture = capture();

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("mods").join("jira");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("coqo-mod.toml"),
        "api = 1\nid = \"me.jira\"\nname = \"Jira\"\nversion = \"0.1.0\"\n\
         run = [\"coqod-fake-mod\", \"script.json\"]\n\
         [[settings]]\nkey = \"token\"\ntitle = \"Token\"\ntype = \"secret\"\nrequired = true\n",
    )
    .unwrap();
    let script = serde_json::json!([
        { "initializeSaving": { "api": 1, "to": dir.join("init.json") } },
        { "settingsTo": dir.join("changed.jsonl") },
    ]);
    std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
    let dir = std::fs::canonicalize(dir).unwrap();

    let fake = Path::new(env!("CARGO_BIN_EXE_coqod-fake-mod"));
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(fake.parent().unwrap().to_owned()).chain(std::env::split_paths(&inherited)),
    )
    .unwrap();
    let paths = DaemonPaths::at(tmp.path().join("run"));
    let lock = coqod::daemon::acquire(&paths).unwrap();
    let listener = coqod::daemon::bind(&paths).unwrap();
    let serving = tokio::spawn(coqod::daemon::serve_with_mod_host(
        paths.clone(),
        DataDirs::at(tmp.path().join("data")),
        IdlePolicy {
            stop_services_after: None,
            exit_after: None,
        },
        lock,
        listener,
        coqod::workspace::Trash::Folder(tmp.path().join("trash")),
        tmp.path().join("config"),
        coqod::mods::HostConfig {
            path: Some(path),
            ..coqod::mods::HostConfig::default()
        },
    ));
    let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
        .await
        .unwrap();

    let info = client
        .request::<mm::Install>(mm::InstallParams {
            source: mm::ModSource::Local(mm::LocalSource {
                path: dir.to_str().unwrap().to_owned(),
            }),
            enable: false,
            consent_sha256: None,
            commit: None,
        })
        .await
        .unwrap();
    let hash = info.consent.unwrap().consent_sha256;
    client
        .request::<mm::Enable>(mm::EnableParams {
            id: "me.jira".into(),
            consent_sha256: hash,
        })
        .await
        .unwrap();
    // Wait on the mod's log for a line, from its first.
    let log_until = |text: &'static str| {
        let client = client.clone();
        async move {
            let mut log = client
                .subscribe::<mm::Log>(
                    IdParams {
                        id: "me.jira".into(),
                    },
                    None,
                )
                .await
                .unwrap();
            loop {
                let line = tokio::time::timeout(TIMEOUT, log.next())
                    .await
                    .unwrap_or_else(|_| panic!("no `{text}` in the mod's log"))
                    .unwrap()
                    .unwrap();
                if line.event.text == text {
                    return;
                }
            }
        }
    };
    log_until("Running").await;
    let set = |value: &str| SecretSettingParams {
        id: "me.jira".into(),
        key: "token".into(),
        value: Secret::new(value),
    };
    client
        .request::<mm::SetSecretSetting>(set(MOD_CANARY))
        .await
        .unwrap();
    log_until("settings/changed 1").await;
    // A restart: `initialize` carries it.
    client
        .request::<mm::Restart>(IdParams {
            id: "me.jira".into(),
        })
        .await
        .unwrap();
    let mut changes = client
        .subscribe::<mm::Changes>(mm::ListParams {}, None)
        .await
        .unwrap();
    loop {
        let list = client.request::<mm::List>(mm::ListParams {}).await.unwrap();
        if list.mods[0].state == ModState::Running {
            break;
        }
        tokio::time::timeout(TIMEOUT, changes.next())
            .await
            .expect("the mod runs again")
            .unwrap()
            .unwrap();
    }
    let init = std::fs::read_to_string(dir.join("init.json")).unwrap();
    assert!(init.contains(MOD_CANARY), "the mod got it in `initialize`");
    // Replaced, refused with a wrong shape, then cleared.
    let longer = format!("{MOD_CANARY}-2");
    client
        .request::<mm::SetSecretSetting>(set(&longer))
        .await
        .unwrap();
    log_until("settings/changed 2").await;
    let raw =
        serde_json::json!({ "id": "me.jira", "key": "token", "value": { "nested": MOD_CANARY } });
    assert!(
        client
            .request_raw("mods/setSecretSetting", Some(raw))
            .await
            .is_err()
    );
    client
        .request::<mm::ClearSecretSetting>(SettingKeyParams {
            id: "me.jira".into(),
            key: "token".into(),
        })
        .await
        .unwrap();
    log_until("settings/changed 3").await;

    client
        .request::<Shutdown>(ShutdownParams { force: true })
        .await
        .unwrap();
    serving.await.unwrap().unwrap();

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("secret setting stored in the keychain")
            && logs.contains("mods/setSecretSetting"),
        "the daemon did not log at trace:\n{logs}"
    );
    assert!(
        !logs.contains(&MOD_CANARY[..20]),
        "a mod's secret setting reached the logs:\n{logs}"
    );
}

/// A mod's own keychain entry and secret setting (#1018): set, kept on
/// Remove, then deleted because another folder claims the mod's id, all
/// logged at `trace`; the log never has either value, only names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kept_mod_data_deleted_for_another_source_never_reaches_the_logs() {
    use coqo_protocol::methods::mods::{self as mm, IdParams, SecretSettingParams};
    use futures_util::StreamExt as _;
    const OWN: &str = "own-keychain-canary-3f19a0-never-log-me";
    const SETTING: &str = "kept-setting-canary-81c4d2-never-log-me";
    const TIMEOUT: Duration = Duration::from_secs(10);
    let capture = capture();

    let tmp = tempfile::tempdir().unwrap();
    let manifest = "api = 1\nid = \"me.kept\"\nname = \"Kept\"\nversion = \"0.1.0\"\n\
         run = [\"coqod-fake-mod\", \"script.json\"]\n\
         [permissions]\ncoqo = [\"keychain\"]\n\
         [[settings]]\nkey = \"token\"\ntitle = \"Token\"\ntype = \"secret\"\n";
    let folder = |name: &str, script: serde_json::Value| {
        let dir = tmp.path().join("mods").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("coqo-mod.toml"), manifest).unwrap();
        std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
        std::fs::canonicalize(dir).unwrap()
    };
    let first = folder(
        "first",
        serde_json::json!([
            { "initialize": 1 },
            { "call": { "method": "mod/secretSet", "params": { "name": "session", "value": OWN }, "as": "set" } },
            // Its settings to a file: the fake mod's own log lines never
            // carry them.
            { "settingsTo": tmp.path().join("changed.jsonl") },
        ]),
    );
    let other = folder(
        "other",
        serde_json::json!([{ "initialize": 1 }, { "serve": {} }]),
    );

    let fake = Path::new(env!("CARGO_BIN_EXE_coqod-fake-mod"));
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(fake.parent().unwrap().to_owned()).chain(std::env::split_paths(&inherited)),
    )
    .unwrap();
    let paths = DaemonPaths::at(tmp.path().join("run"));
    let lock = coqod::daemon::acquire(&paths).unwrap();
    let listener = coqod::daemon::bind(&paths).unwrap();
    let serving = tokio::spawn(coqod::daemon::serve_with_mod_host(
        paths.clone(),
        DataDirs::at(tmp.path().join("data")),
        IdlePolicy {
            stop_services_after: None,
            exit_after: None,
        },
        lock,
        listener,
        coqod::workspace::Trash::Folder(tmp.path().join("trash")),
        tmp.path().join("config"),
        coqod::mods::HostConfig {
            path: Some(path),
            ..coqod::mods::HostConfig::default()
        },
    ));
    let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
        .await
        .unwrap();
    let install = |dir: &Path| mm::InstallParams {
        source: mm::ModSource::Local(mm::LocalSource {
            path: dir.to_str().unwrap().to_owned(),
        }),
        enable: false,
        consent_sha256: None,
        commit: None,
    };

    let info = client
        .request::<mm::Install>(install(&first))
        .await
        .unwrap();
    client
        .request::<mm::Enable>(mm::EnableParams {
            id: "me.kept".into(),
            consent_sha256: info.consent.unwrap().consent_sha256,
        })
        .await
        .unwrap();
    let mut log = client
        .subscribe::<mm::Log>(
            IdParams {
                id: "me.kept".into(),
            },
            None,
        )
        .await
        .unwrap();
    loop {
        let line = tokio::time::timeout(TIMEOUT, log.next())
            .await
            .expect("the mod sets its entry")
            .unwrap()
            .unwrap();
        if line.event.text.starts_with("answer set ") {
            break;
        }
    }
    client
        .request::<mm::SetSecretSetting>(SecretSettingParams {
            id: "me.kept".into(),
            key: "token".into(),
            value: Secret::new(SETTING),
        })
        .await
        .unwrap();
    client
        .request::<mm::Remove>(mm::RemoveParams {
            id: "me.kept".into(),
            keep_data: true,
        })
        .await
        .unwrap();
    let plan = client
        .request::<mm::Inspect>(mm::InspectParams {
            source: install(&other).source,
        })
        .await
        .unwrap();
    assert_eq!(plan.kept_data.map(|k| k.same), Some(false));
    client
        .request::<mm::Install>(install(&other))
        .await
        .unwrap();
    let status = client
        .request::<sm::Status>(StatusParams {
            keys: vec![
                "mod.me.kept:session".into(),
                "mod-setting.me.kept:token".into(),
            ],
        })
        .await
        .unwrap();
    assert!(status.keys.iter().all(|k| !k.set), "{status:?}");

    client
        .request::<Shutdown>(ShutdownParams { force: true })
        .await
        .unwrap();
    serving.await.unwrap().unwrap();

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("deleted the data another source left under this id"),
        "the daemon did not log at trace:\n{logs}"
    );
    for canary in [OWN, SETTING] {
        assert!(
            !logs.contains(&canary[..20]),
            "a secret reached the logs:\n{logs}"
        );
    }
}

/// A mod an agent restarted (#1019): its code asks for every secret and
/// prints what it got, with everything logged at `trace`; neither the
/// secret setting nor the mod's own keychain entry reaches the log.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secrets_withheld_from_an_agent_started_mod_never_reach_the_logs() {
    use coqo_protocol::SessionToken;
    use coqo_protocol::methods::mcp::{self as mcpm, CallParams};
    use coqo_protocol::methods::mods::{self as mm, SecretSettingParams};
    use coqo_protocol::methods::workspace::{self as wsm, OpenParams};
    const OWN: &str = "agent-own-canary-6d02b1-never-log-me";
    const SETTING: &str = "agent-setting-canary-4e81c7-never-log-me";
    let capture = capture();

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("ws").join("dev");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("coqo-mod.toml"),
        "api = 1\nid = \"me.agentlog\"\nname = \"Agent log\"\nversion = \"0.1.0\"\n\
         run = [\"coqod-fake-mod\", \"script.json\"]\n\
         [permissions]\ncoqo = [\"keychain\"]\n\
         [[settings]]\nkey = \"token\"\ntitle = \"Token\"\ntype = \"secret\"\n",
    )
    .unwrap();
    let script = |steps: serde_json::Value| {
        std::fs::write(dir.join("script.json"), steps.to_string()).unwrap();
    };
    script(serde_json::json!([
        { "initialize": 1 },
        { "call": { "method": "mod/secretSet", "params": { "name": "session", "value": OWN }, "as": "set" } },
        { "settingsTo": tmp.path().join("changed.jsonl") },
    ]));
    let dir = std::fs::canonicalize(&dir).unwrap();

    let fake = Path::new(env!("CARGO_BIN_EXE_coqod-fake-mod"));
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(
        std::iter::once(fake.parent().unwrap().to_owned()).chain(std::env::split_paths(&inherited)),
    )
    .unwrap();
    let paths = DaemonPaths::at(tmp.path().join("run"));
    let lock = coqod::daemon::acquire(&paths).unwrap();
    let auth = lock.auth().clone();
    let listener = coqod::daemon::bind(&paths).unwrap();
    let serving = tokio::spawn(coqod::daemon::serve_with_mod_host(
        paths.clone(),
        DataDirs::at(tmp.path().join("data")),
        IdlePolicy {
            stop_services_after: None,
            exit_after: None,
        },
        lock,
        listener,
        coqod::workspace::Trash::Folder(tmp.path().join("trash")),
        tmp.path().join("config"),
        coqod::mods::HostConfig {
            path: Some(path),
            ..coqod::mods::HostConfig::default()
        },
    ));
    let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
        .await
        .unwrap();
    let info = client
        .request::<mm::Install>(mm::InstallParams {
            source: mm::ModSource::Local(mm::LocalSource {
                path: dir.to_str().unwrap().to_owned(),
            }),
            enable: false,
            consent_sha256: None,
            commit: None,
        })
        .await
        .unwrap();
    client
        .request::<mm::Enable>(mm::EnableParams {
            id: "me.agentlog".into(),
            consent_sha256: info.consent.unwrap().consent_sha256,
        })
        .await
        .unwrap();
    // The user's process stored its own entry.
    let mut log = client
        .subscribe::<mm::Log>(
            mm::IdParams {
                id: "me.agentlog".into(),
            },
            None,
        )
        .await
        .unwrap();
    loop {
        let line = tokio::time::timeout(
            Duration::from_secs(10),
            futures_util::StreamExt::next(&mut log),
        )
        .await
        .expect("the mod sets its entry")
        .unwrap()
        .unwrap();
        if line.event.text.starts_with("answer set ") {
            break;
        }
    }

    client
        .request::<mm::SetSecretSetting>(SecretSettingParams {
            id: "me.agentlog".into(),
            key: "token".into(),
            value: Secret::new(SETTING),
        })
        .await
        .unwrap();

    // The agent's code asks for both and would print them.
    script(serde_json::json!([
        { "initializeSaving": { "api": 1, "to": tmp.path().join("init.json") } },
        { "call": { "method": "mod/secretGet", "params": { "name": "session" }, "as": "get" } },
        { "settingsTo": tmp.path().join("changed.jsonl") },
    ]));
    let ws = client
        .request::<wsm::Open>(OpenParams {
            path: Some(tmp.path().join("ws").to_str().unwrap().to_owned()),
            ..OpenParams::default()
        })
        .await
        .unwrap();
    let token: SessionToken = auth
        .issue_ticket(ws.id.0.clone(), "s-1", coqod::auth::TICKET_TTL)
        .unwrap();
    let mut config = ClientConfig::new("coqo-tests", "test");
    config.token = Some(token);
    let (agent, _) = connect(&paths, config).await.unwrap();
    let call = |name: &str| CallParams {
        workspace: ws.id.clone(),
        session: "s-1".into(),
        name: name.into(),
        arguments: serde_json::json!({ "id": "me.agentlog" })
            .as_object()
            .unwrap()
            .clone(),
    };
    let restarted = agent
        .request::<mcpm::Call>(call("mod_restart"))
        .await
        .unwrap();
    assert!(
        restarted.text.contains("secrets withheld"),
        "{}",
        restarted.text
    );
    let logged = agent.request::<mcpm::Call>(call("mod_log")).await.unwrap();
    let init = std::fs::read_to_string(tmp.path().join("init.json")).unwrap();
    assert!(!init.contains(SETTING), "{init}");

    client
        .request::<Shutdown>(ShutdownParams { force: true })
        .await
        .unwrap();
    serving.await.unwrap().unwrap();

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("Started by an agent") || logs.contains("by_agent=true"),
        "the daemon did not log at trace:\n{logs}"
    );
    for canary in [OWN, SETTING] {
        assert!(
            !logs.contains(&canary[..20]),
            "a secret reached the logs:\n{logs}"
        );
        assert!(!logged.text.contains(&canary[..20]), "{}", logged.text);
    }
}
