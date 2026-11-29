// SPDX-License-Identifier: Apache-2.0

//! A secret's value never reaches the logs (issue #19, PLAN §9): a daemon
//! logging everything, at `trace`, stores, checks, replaces and deletes a
//! known canary secret, refuses it under a bad key, and the captured log
//! must not contain the canary anywhere.
//!
//! Its own test binary, since it installs the process-wide subscriber that
//! also catches the daemon's blocking-pool threads and `log` records.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_never_reaches_the_logs_even_at_trace() {
    let capture = Capture::default();
    tracing_subscriber::fmt()
        .with_env_filter("trace")
        .with_ansi(false)
        .with_writer(capture.clone())
        .try_init()
        .expect("this test binary installs the only subscriber");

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
