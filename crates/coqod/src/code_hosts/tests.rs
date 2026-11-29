// SPDX-License-Identifier: Apache-2.0

//! The daemon's git hosts follow the code-host sign-ins.

use std::sync::Arc;
use std::time::Duration;

use coqo_githost::ProviderKind;
use coqo_githost::registry::HostRegistry;
use coqo_host_auth::testing::MockGitHub;
use coqo_host_auth::{CodeHosts, GITHUB};
use coqo_secrets::Secrets;
use tokio_util::sync::CancellationToken;

use super::{in_process_config, keep_git_hosts};

const TOKEN: &str = "ghp_registryTest4e1a9c";

async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signing_in_and_out_opens_and_drops_the_git_host() {
    let mock = MockGitHub::start().await;
    mock.user(TOKEN, "octo", Some("repo, read:org"));
    let dir = tempfile::tempdir().unwrap();
    let hosts = CodeHosts::open(Secrets::memory(), in_process_config(dir.path()));
    let host = hosts.add(GITHUB, mock.address(), None).await.unwrap().host;
    let registry = Arc::new(HostRegistry::new());
    let shutdown = CancellationToken::new();
    keep_git_hosts(&hosts, registry.clone(), shutdown.clone());

    // Nobody is signed in: nothing to poll.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(registry.all().is_empty());

    hosts.set_token(GITHUB, &host, TOKEN.into()).await.unwrap();
    until("the host to open", || {
        registry.get(ProviderKind::Github, &host).is_some()
    })
    .await;
    assert_eq!(registry.all().len(), 1, "github.com is still signed out");

    hosts.sign_out(GITHUB, &host).await.unwrap();
    until("the host to close", || registry.all().is_empty()).await;
    shutdown.cancel();
}
