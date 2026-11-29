// SPDX-License-Identifier: Apache-2.0

//! A GitHub token never reaches the logs (issues #19 and #102): a daemon
//! logging everything, at `trace`, takes a pasted canary token, checks it
//! against a mock GitHub, refuses a bad one, signs out, and signs in again
//! through the device flow with a second canary. The captured log must
//! contain neither.
//!
//! Its own test binary, since it installs the process-wide subscriber.

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coqo_client::{DaemonPaths, connect};
use coqo_host_auth::GITHUB;
use coqo_host_auth::testing::{DevicePoll, MockGitHub};
use coqo_protocol::daemon::{Shutdown, ShutdownParams};
use coqo_protocol::methods::codehosts::{
    self as chm, AddParams, HostParams, HostStatus, ListParams, SetTokenParams, TokenOrigin,
};
use coqo_protocol::methods::codes;
use coqo_protocol::{Client, ClientConfig, Secret};
use coqo_storage::DataDirs;
use coqod::IdlePolicy;
use tracing_subscriber::fmt::MakeWriter;

const PASTED: &str = "ghp_canaryPasted7d3e91b0c4a2f6neverlog";
const DEVICE: &str = "gho_canaryDevice5a8c2e7f1b9d04neverlog";
const CLIENT_ID: &str = "Iv1.mocklogs";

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

async fn host_status(client: &Client, host: &str) -> HostStatus {
    let list = client.request::<chm::List>(ListParams {}).await.unwrap();
    list.hosts.into_iter().find(|h| h.host == host).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_github_token_never_reaches_the_logs_even_at_trace() {
    let capture = Capture::default();
    tracing_subscriber::fmt()
        .with_env_filter("trace")
        .with_ansi(false)
        .with_writer(capture.clone())
        .try_init()
        .expect("this test binary installs the only subscriber");

    let mock = MockGitHub::start().await;
    mock.user(PASTED, "octo-pasted", Some("repo, read:org"))
        .user(DEVICE, "octo-device", Some("repo, read:org"))
        .device_flow(CLIENT_ID, 0, 900)
        .polls([DevicePoll::Pending, DevicePoll::Token(DEVICE.into())]);

    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::at(tmp.path().join("run"));
    let lock = coqod::daemon::acquire(&paths).unwrap();
    let listener = coqod::daemon::bind(&paths).unwrap();
    let policy = IdlePolicy {
        stop_services_after: None,
        exit_after: None,
    };
    // In-process: memory secrets, no gh, never the user's.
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

    let host = mock.host().to_owned();
    let params = || HostParams {
        provider: GITHUB.into(),
        host: host.clone(),
    };
    client
        .request::<chm::Add>(AddParams {
            provider: GITHUB.into(),
            address: mock.address().into(),
            oauth_client_id: Some(CLIENT_ID.into()),
        })
        .await
        .unwrap();

    // Pasted, checked, kept.
    let status = client
        .request::<chm::SetToken>(SetTokenParams {
            provider: GITHUB.into(),
            host: host.clone(),
            token: Secret::new(PASTED),
        })
        .await
        .unwrap();
    assert_eq!(status.user.as_deref(), Some("octo-pasted"));
    assert_eq!(status.origin, Some(TokenOrigin::Keychain));
    // A bad one: refused without echoing it.
    let bad = format!("{PASTED}-bad");
    let refused = client
        .request::<chm::SetToken>(SetTokenParams {
            provider: GITHUB.into(),
            host: host.clone(),
            token: Secret::new(bad.clone()),
        })
        .await
        .unwrap_err();
    assert_eq!(refused.rpc().map(|e| e.code), Some(codes::TOKEN_REJECTED));
    assert!(!refused.to_string().contains(PASTED), "{refused}");
    // The list never carries it.
    let list = client.request::<chm::List>(ListParams {}).await.unwrap();
    let json = serde_json::to_string(&list).unwrap();
    assert!(!json.contains(PASTED), "{json}");

    // Signed out, then in again through the device flow.
    let status = client.request::<chm::SignOut>(params()).await.unwrap();
    assert_eq!(status.origin, None);
    let pending = client.request::<chm::SignIn>(params()).await.unwrap();
    assert!(!pending.user_code.is_empty());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let status = loop {
        let status = host_status(&client, &host).await;
        if status.origin.is_some() {
            break status;
        }
        assert!(tokio::time::Instant::now() < deadline, "{status:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(status.user.as_deref(), Some("octo-device"));

    client
        .request::<Shutdown>(ShutdownParams { force: true })
        .await
        .unwrap();
    serving.await.unwrap().unwrap();

    // The tokens did go to the host, as bearer headers.
    let checks = mock.requests_to("/api/v3/user");
    assert!(
        checks
            .iter()
            .any(|r| r.header("authorization") == Some(&format!("Bearer {PASTED}")))
    );
    assert!(
        checks
            .iter()
            .any(|r| r.header("authorization") == Some(&format!("Bearer {DEVICE}")))
    );

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("codehosts/setToken") && logs.contains("<redacted>"),
        "the daemon did not log at trace:\n{logs}"
    );
    for canary in [PASTED, DEVICE, &PASTED[..20], &DEVICE[..20]] {
        assert!(!logs.contains(canary), "a token reached the logs:\n{logs}");
    }
}
