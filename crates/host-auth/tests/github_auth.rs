// SPDX-License-Identifier: Apache-2.0

//! GitHub sign-in against a mock GitHub ([`MockGitHub`]) and the checked-in
//! fake gh: token resolution order, gh missing / logged out / logged in,
//! the device flow (pending, slow_down, expired, denied, success), pasted
//! tokens and their scopes, sign-out, and the host list. Never the real
//! GitHub, the user's gh or the user's keychain.

use std::path::Path;
use std::time::{Duration, Instant};

use coqo_host_auth::github::gh::Gh;
use coqo_host_auth::service::{HOSTS_FILE, token_key};
use coqo_host_auth::testing::{DevicePoll, MOCK_USER_CODE, MockGitHub, fake_gh, no_gh};
use coqo_host_auth::{
    AuthError, CodeHostError, CodeHosts, CodeHostsConfig, GITHUB, Secret, TokenOrigin, TokenSource,
};
use coqo_protocol::methods::codehosts::{GhState, HostStatus, TokenOrigin as Wire};
use coqo_secrets::Secrets;

const CLIENT_ID: &str = "Iv1.mocktest";
const SCOPES: Option<&str> = Some("repo, read:org");

fn config(dir: &Path, gh: Gh) -> CodeHostsConfig {
    CodeHostsConfig {
        hosts_file: dir.join(HOSTS_FILE),
        gh,
        github_com_client_id: String::new(),
        http_timeout: Duration::from_secs(5),
        min_poll_interval: Duration::from_millis(10),
        slow_down_step: Duration::from_millis(10),
        check_ttl: Duration::from_secs(600),
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    mock: MockGitHub,
    secrets: Secrets,
    hosts: CodeHosts,
}

impl Fixture {
    /// The mock added as a host, with `gh`.
    async fn new(gh: impl FnOnce(&MockGitHub) -> Gh) -> Self {
        Self::with_client_id(gh, None).await
    }

    async fn with_client_id(gh: impl FnOnce(&MockGitHub) -> Gh, client_id: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mock = MockGitHub::start().await;
        let secrets = Secrets::memory();
        let hosts = CodeHosts::open(secrets.clone(), config(dir.path(), gh(&mock)));
        let added = hosts
            .add(GITHUB, mock.address(), client_id.map(str::to_owned))
            .await
            .unwrap();
        assert_eq!(added.host, mock.host());
        assert_eq!(added.api_url, mock.api_url());
        Self {
            dir,
            mock,
            secrets,
            hosts,
        }
    }

    fn host(&self) -> &str {
        self.mock.host()
    }

    async fn status(&self) -> HostStatus {
        self.hosts.status(GITHUB, self.host()).await.unwrap()
    }

    async fn token(&self) -> Result<String, AuthError> {
        self.hosts
            .token(GITHUB, self.host())
            .await
            .map(|t| t.expose().to_owned())
    }

    async fn keychain(&self) -> Option<String> {
        let key = token_key(GITHUB, self.host()).unwrap();
        self.secrets
            .get(&key)
            .await
            .unwrap()
            .map(|t| t.expose().to_owned())
    }

    /// The host's status once `done` holds for it, waiting on changes.
    async fn until(&self, done: impl Fn(&HostStatus) -> bool) -> HostStatus {
        let mut changes = self.hosts.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let status = self.status().await;
            if done(&status) {
                return status;
            }
            tokio::time::timeout_at(deadline, changes.changed())
                .await
                .unwrap_or_else(|_| panic!("timed out; last status {status:?}"))
                .unwrap();
        }
    }
}

#[tokio::test]
async fn the_keychain_comes_first_then_gh_then_nothing() {
    let fx = Fixture::new(|m| fake_gh(&[(m.host(), "gh-token")])).await;
    fx.mock
        .user("gh-token", "octo-gh", SCOPES)
        .user("coqo-token", "octo-coqo", SCOPES);

    // Only gh: its token.
    assert_eq!(fx.token().await.unwrap(), "gh-token");
    let status = fx.status().await;
    assert_eq!(status.origin, Some(Wire::Gh));
    assert_eq!(status.user.as_deref(), Some("octo-gh"));
    assert_eq!(status.gh, GhState::LoggedIn);

    // Coqo's own token wins over gh's.
    let status = fx
        .hosts
        .set_token(GITHUB, fx.host(), Secret::new("coqo-token"))
        .await
        .unwrap();
    assert_eq!(status.origin, Some(Wire::Keychain));
    assert_eq!(status.user.as_deref(), Some("octo-coqo"));
    assert_eq!(fx.token().await.unwrap(), "coqo-token");
    assert_eq!(fx.keychain().await.as_deref(), Some("coqo-token"));

    // Signed out: Coqo's token is gone, gh's is not used, gh is still
    // logged in.
    let status = fx.hosts.sign_out(GITHUB, fx.host()).await.unwrap();
    assert_eq!(status.origin, None);
    assert_eq!(status.user, None);
    assert!(!status.use_gh);
    assert_eq!(status.gh, GhState::LoggedIn);
    assert_eq!(fx.keychain().await, None);
    assert!(matches!(fx.token().await, Err(AuthError::SignedOut { .. })));

    // "Use gh's login" brings gh's back.
    let status = fx.hosts.use_gh(GITHUB, fx.host()).await.unwrap();
    assert_eq!(status.origin, Some(Wire::Gh));
    assert!(status.use_gh);
    assert_eq!(fx.token().await.unwrap(), "gh-token");
}

#[tokio::test]
async fn using_gh_forgets_coqos_own_token() {
    let fx = Fixture::new(|m| fake_gh(&[(m.host(), "gh-token")])).await;
    fx.mock
        .user("gh-token", "octo-gh", SCOPES)
        .user("coqo-token", "octo-coqo", SCOPES);
    fx.hosts
        .set_token(GITHUB, fx.host(), Secret::new("coqo-token"))
        .await
        .unwrap();
    fx.hosts.use_gh(GITHUB, fx.host()).await.unwrap();
    assert_eq!(fx.keychain().await, None);
    assert_eq!(fx.token().await.unwrap(), "gh-token");
}

#[tokio::test]
async fn without_gh_a_host_is_signed_out_until_signed_in() {
    let fx = Fixture::new(|_| no_gh()).await;
    let status = fx.status().await;
    assert_eq!(status.gh, GhState::Missing);
    assert_eq!(status.origin, None);
    assert!(matches!(fx.token().await, Err(AuthError::SignedOut { .. })));
    let err = fx.hosts.use_gh(GITHUB, fx.host()).await.unwrap_err();
    assert!(
        matches!(&err, CodeHostError::Gh(m) if m.contains("not installed")),
        "{err}"
    );

    // A pasted token works without gh.
    fx.mock.user("pat", "octo", SCOPES);
    fx.hosts
        .set_token(GITHUB, fx.host(), Secret::new("pat"))
        .await
        .unwrap();
    assert_eq!(fx.token().await.unwrap(), "pat");
}

#[tokio::test]
async fn gh_logged_out_says_how_to_log_in() {
    let fx = Fixture::new(|_| fake_gh(&[("other.example.com", "x")])).await;
    let status = fx.status().await;
    assert_eq!(status.gh, GhState::LoggedOut);
    assert!(matches!(fx.token().await, Err(AuthError::SignedOut { .. })));
    let err = fx.hosts.use_gh(GITHUB, fx.host()).await.unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains(&format!("gh auth login --hostname {}", fx.host())),
        "{message}"
    );
}

#[tokio::test]
async fn a_hanging_gh_times_out() {
    let fx = Fixture::new(|_| {
        fake_gh(&[])
            .with_env("FAKE_GH_HANG", "1")
            .with_timeout(Duration::from_millis(300))
    })
    .await;
    let started = Instant::now();
    let status = fx.status().await;
    assert_eq!(status.gh, GhState::Failed);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn gh_is_asked_about_the_right_host() {
    // Logged in to another host only: not this one's token.
    let fx = Fixture::new(|_| fake_gh(&[("github.com", "dotcom-token")])).await;
    assert!(matches!(fx.token().await, Err(AuthError::SignedOut { .. })));
}

#[tokio::test]
async fn a_pasted_token_is_checked_before_it_is_kept() {
    let fx = Fixture::new(|_| no_gh()).await;
    fx.mock
        .user("good", "octo", SCOPES)
        .user("narrow", "octo", Some("repo"))
        .user("fine-grained", "octo", None)
        .user("wide", "octo", Some("repo, admin:org, gist"));

    let err = fx
        .hosts
        .set_token(GITHUB, fx.host(), Secret::new("tok-unknown-7f3a"))
        .await
        .unwrap_err();
    assert!(matches!(err, CodeHostError::Rejected(_)), "{err}");
    assert!(!err.to_string().contains("tok-unknown-7f3a"), "{err}");
    assert_eq!(fx.keychain().await, None);

    let err = fx
        .hosts
        .set_token(GITHUB, fx.host(), Secret::new("  "))
        .await
        .unwrap_err();
    assert!(matches!(err, CodeHostError::Invalid(_)), "{err}");

    let status = fx
        .hosts
        .set_token(GITHUB, fx.host(), Secret::new(" good\n"))
        .await
        .unwrap();
    assert_eq!(status.missing_scopes, Vec::<String>::new());
    assert_eq!(
        status.scopes.as_deref(),
        Some(&["repo".to_owned(), "read:org".to_owned()][..])
    );
    assert_eq!(fx.keychain().await.as_deref(), Some("good"), "trimmed");

    let status = fx
        .hosts
        .set_token(GITHUB, fx.host(), Secret::new("narrow"))
        .await
        .unwrap();
    assert_eq!(status.missing_scopes, ["read:org"]);

    let status = fx
        .hosts
        .set_token(GITHUB, fx.host(), Secret::new("fine-grained"))
        .await
        .unwrap();
    assert_eq!(status.scopes, None);
    assert!(status.missing_scopes.is_empty());

    let status = fx
        .hosts
        .set_token(GITHUB, fx.host(), Secret::new("wide"))
        .await
        .unwrap();
    assert!(status.missing_scopes.is_empty());

    // The token went as a bearer header, never in a URL.
    let checks = fx.mock.requests_to("/api/v3/user");
    assert!(
        checks
            .iter()
            .any(|r| r.header("authorization") == Some("Bearer good"))
    );
    assert!(fx.mock.requests().iter().all(|r| !r.path.contains("good")));
}

#[tokio::test]
async fn the_device_flow_waits_slows_down_and_signs_in() {
    let fx = Fixture::with_client_id(|_| no_gh(), Some(CLIENT_ID)).await;
    fx.mock
        .device_flow(CLIENT_ID, 0, 900)
        .polls([
            DevicePoll::Pending,
            DevicePoll::SlowDown(1),
            DevicePoll::Pending,
            DevicePoll::Token("device-token".into()),
        ])
        .user("device-token", "octo-device", SCOPES);
    assert!(fx.status().await.device_flow);

    let started = Instant::now();
    let pending = fx.hosts.sign_in(GITHUB, fx.host()).await.unwrap();
    assert_eq!(pending.user_code, MOCK_USER_CODE);
    assert_eq!(
        pending.verification_uri,
        format!("{}/login/device", fx.mock.address())
    );
    assert_eq!(fx.status().await.sign_in, Some(pending));

    let status = fx.until(|s| s.origin.is_some()).await;
    assert_eq!(status.origin, Some(Wire::Keychain));
    assert_eq!(status.user.as_deref(), Some("octo-device"));
    assert_eq!(status.sign_in, None);
    assert_eq!(status.sign_in_error, None);
    assert_eq!(fx.keychain().await.as_deref(), Some("device-token"));
    // After the slow_down, it waited the new interval.
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );

    let start = fx.mock.requests_to("/login/device/code");
    assert_eq!(start.len(), 1);
    assert!(
        start[0].body.contains("client_id=Iv1.mocktest"),
        "{}",
        start[0].body
    );
    assert!(
        start[0].body.contains("scope=repo%20read%3Aorg"),
        "{}",
        start[0].body
    );
    let polls = fx.mock.requests_to("/login/oauth/access_token");
    assert_eq!(polls.len(), 4);
    assert!(polls.iter().all(|p| {
        p.body
            .contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code")
    }));
}

#[tokio::test]
async fn an_expired_device_code_ends_the_sign_in() {
    let fx = Fixture::with_client_id(|_| no_gh(), Some(CLIENT_ID)).await;
    fx.mock
        .device_flow(CLIENT_ID, 0, 900)
        .polls([DevicePoll::Pending, DevicePoll::Expired]);
    fx.hosts.sign_in(GITHUB, fx.host()).await.unwrap();
    let status = fx.until(|s| s.sign_in.is_none()).await;
    let error = status.sign_in_error.unwrap();
    assert!(error.contains("expired"), "{error}");
    assert_eq!(status.origin, None);
    assert_eq!(fx.keychain().await, None);
}

#[tokio::test]
async fn a_device_code_past_its_lifetime_stops_polling() {
    let fx = Fixture::with_client_id(|_| no_gh(), Some(CLIENT_ID)).await;
    // Valid for 1 s, polled every second: the next poll would be late.
    fx.mock.device_flow(CLIENT_ID, 1, 1);
    fx.hosts.sign_in(GITHUB, fx.host()).await.unwrap();
    let status = fx.until(|s| s.sign_in.is_none()).await;
    assert!(status.sign_in_error.unwrap().contains("expired"));
}

#[tokio::test]
async fn a_denied_device_flow_says_so() {
    let fx = Fixture::with_client_id(|_| no_gh(), Some(CLIENT_ID)).await;
    fx.mock
        .device_flow(CLIENT_ID, 0, 900)
        .polls([DevicePoll::Denied]);
    fx.hosts.sign_in(GITHUB, fx.host()).await.unwrap();
    let status = fx.until(|s| s.sign_in.is_none()).await;
    assert!(status.sign_in_error.unwrap().contains("denied"));
}

#[tokio::test]
async fn a_device_flow_can_be_cancelled() {
    let fx = Fixture::with_client_id(|_| no_gh(), Some(CLIENT_ID)).await;
    fx.mock.device_flow(CLIENT_ID, 0, 900); // pending forever
    fx.hosts.sign_in(GITHUB, fx.host()).await.unwrap();
    let status = fx.hosts.cancel_sign_in(GITHUB, fx.host()).await.unwrap();
    assert_eq!(status.sign_in, None);
    assert_eq!(status.origin, None);
}

#[tokio::test]
async fn without_a_client_id_there_is_no_device_flow() {
    let fx = Fixture::new(|_| no_gh()).await;
    assert!(!fx.status().await.device_flow);
    let err = fx.hosts.sign_in(GITHUB, fx.host()).await.unwrap_err();
    assert!(
        matches!(&err, CodeHostError::DeviceFlowUnavailable(m) if m.contains("Paste")),
        "{err}"
    );
    assert!(fx.mock.requests_to("/login/device/code").is_empty());

    // github.com, with the (empty) built-in client id: none either.
    let list = fx.hosts.list().await;
    assert_eq!(list.hosts[0].host, "github.com");
    assert!(!list.hosts[0].device_flow);
    assert!(!list.hosts[0].removable);
}

#[tokio::test]
async fn a_client_id_the_host_refuses_is_reported() {
    let fx = Fixture::with_client_id(|_| no_gh(), Some("Iv1.wrong")).await;
    fx.mock.device_flow(CLIENT_ID, 0, 900);
    let err = fx.hosts.sign_in(GITHUB, fx.host()).await.unwrap_err();
    assert!(
        matches!(err, CodeHostError::DeviceFlowUnavailable(_)),
        "{err}"
    );
}

#[tokio::test]
async fn hosts_persist_and_removing_one_forgets_its_token() {
    let fx = Fixture::new(|_| no_gh()).await;
    fx.mock.user("pat", "octo", SCOPES);
    fx.hosts
        .set_token(GITHUB, fx.host(), Secret::new("pat"))
        .await
        .unwrap();
    fx.hosts.sign_out(GITHUB, "github.com").await.unwrap();

    // The file has no token in it.
    let file = std::fs::read_to_string(fx.dir.path().join(HOSTS_FILE)).unwrap();
    assert!(!file.contains("pat\""), "{file}");
    assert!(file.contains(fx.host()), "{file}");

    // Reopened: github.com first, the mock host, github.com's use_gh off.
    let again = CodeHosts::open(fx.secrets.clone(), config(fx.dir.path(), no_gh()));
    let list = again.list().await;
    let names: Vec<_> = list.hosts.iter().map(|h| h.host.as_str()).collect();
    assert_eq!(names, ["github.com", fx.host()]);
    assert!(!list.hosts[0].use_gh);
    assert_eq!(list.hosts[1].user.as_deref(), Some("octo"));
    let infos = again.hosts().await.unwrap();
    assert_eq!(
        infos[1].user.as_deref(),
        Some("octo"),
        "hosts() checks the user"
    );
    assert_eq!(infos[1].origin, Some(TokenOrigin::Keychain));

    let err = again
        .add(GITHUB, fx.mock.address(), None)
        .await
        .unwrap_err();
    assert!(matches!(err, CodeHostError::Invalid(_)), "{err}");
    let err = again.remove(GITHUB, "github.com").await.unwrap_err();
    assert!(matches!(err, CodeHostError::Invalid(_)), "{err}");

    again.remove(GITHUB, fx.host()).await.unwrap();
    assert_eq!(fx.keychain().await, None);
    assert!(matches!(
        again.token(GITHUB, fx.host()).await,
        Err(AuthError::UnknownHost { .. })
    ));
    assert!(matches!(
        again.token("gitlab", "gitlab.com").await,
        Err(AuthError::UnknownProvider { .. })
    ));
}

#[tokio::test]
async fn bad_addresses_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let hosts = CodeHosts::open(Secrets::memory(), config(dir.path(), no_gh()));
    for bad in [
        "",
        "http://ghe.example.com",
        "https://me:pw@ghe.example.com",
        "a b",
    ] {
        let err = hosts.add(GITHUB, bad, None).await.unwrap_err();
        assert!(matches!(err, CodeHostError::Invalid(_)), "{bad}: {err}");
    }
    let err = hosts.add("gitlab", "gitlab.com", None).await.unwrap_err();
    assert!(matches!(err, CodeHostError::Unknown(_)), "{err}");
    let err = hosts
        .add(GITHUB, "ghe.example.com", Some("bad id!".into()))
        .await
        .unwrap_err();
    assert!(matches!(err, CodeHostError::Invalid(_)), "{err}");
}

#[tokio::test]
async fn a_rejected_token_is_checked_again() {
    let fx = Fixture::new(|_| no_gh()).await;
    fx.mock.user("pat", "octo", SCOPES);
    fx.hosts
        .set_token(GITHUB, fx.host(), Secret::new("pat"))
        .await
        .unwrap();
    let checks = fx.mock.requests_to("/api/v3/user").len();
    // Cached: listing again doesn't ask the host.
    fx.status().await;
    assert_eq!(fx.mock.requests_to("/api/v3/user").len(), checks);
    // The inbox got a 401: the next status asks again.
    fx.hosts.rejected(GITHUB, fx.host()).await;
    fx.status().await;
    assert_eq!(fx.mock.requests_to("/api/v3/user").len(), checks + 1);
}
