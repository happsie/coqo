// SPDX-License-Identifier: Apache-2.0

//! `codehosts/*`: signing in to code hosts (issue #102, ADR 0038).
//!
//! The daemon owns one [`CodeHosts`] ([`DaemonContext::code_hosts`]): the
//! host list, the sign-ins, and the [`TokenSource`](coqo_host_auth::TokenSource)
//! the PR Inbox (#103, #104) gets tokens from. These routes are what
//! Settings → Code hosts calls; all take the daemon token only, and none
//! returns a token.
//!
//! [`keep_git_hosts`] keeps [`DaemonContext::git_hosts`] in step: one
//! [`GitHost`](coqo_githost::GitHost) per signed-in host, for the inbox.
//!
//! [`DaemonContext::code_hosts`]: crate::DaemonContext::code_hosts
//! [`DaemonContext::git_hosts`]: crate::DaemonContext::git_hosts

use std::path::Path;
use std::sync::Arc;

use coqo_githost::registry::HostRegistry;
use coqo_host_auth::github::gh::Gh;
use coqo_host_auth::{CodeHostError, CodeHosts, CodeHostsConfig, TokenSource};
use coqo_protocol::methods::codehosts::{
    self as chm, AddParams, CodeHostsChanged, HostParams, ListParams, SetTokenParams,
};
use coqo_protocol::methods::codes;
use coqo_protocol::{Access, ErrorObject, Router, SeqLog};
use tokio_util::sync::CancellationToken;

/// Change events kept for late subscribers (live only, so few).
const CHANGE_LOG: usize = 16;

/// The real daemon's configuration: the host list in `config_dir`, the
/// user's gh, the built-in OAuth client id.
pub fn config(config_dir: &Path) -> CodeHostsConfig {
    CodeHostsConfig::new(config_dir)
}

/// An in-process daemon's (tests'): never the user's gh (its `PATH` is
/// empty, so gh is "not installed"), no device flow for github.com, and
/// device-flow polls as fast as a test's mock host asks.
pub fn in_process_config(config_dir: &Path) -> CodeHostsConfig {
    CodeHostsConfig {
        gh: Gh::new().with_path(""),
        github_com_client_id: String::new(),
        min_poll_interval: std::time::Duration::from_millis(20),
        slow_down_step: std::time::Duration::from_millis(20),
        ..CodeHostsConfig::new(config_dir)
    }
}

/// The protocol error for `e`. Never carries a token.
pub fn error_object(e: &CodeHostError) -> ErrorObject {
    let code = match e {
        CodeHostError::Unknown(_) => codes::UNKNOWN_CODE_HOST,
        CodeHostError::Invalid(_) => codes::INVALID_CODE_HOST,
        CodeHostError::Rejected(_) => codes::TOKEN_REJECTED,
        CodeHostError::DeviceFlowUnavailable(_) => codes::DEVICE_FLOW_UNAVAILABLE,
        CodeHostError::Unreachable(_) => codes::CODE_HOST_UNREACHABLE,
        CodeHostError::Gh(_) => codes::GH_UNAVAILABLE,
        CodeHostError::Keychain(e) => return crate::secrets::error_object(e),
        _ => coqo_protocol::codes::INTERNAL_ERROR,
    };
    ErrorObject::new(code, e.to_string())
}

fn rpc<T>(result: Result<T, CodeHostError>) -> Result<T, ErrorObject> {
    result.map_err(|e| error_object(&e))
}

/// Publish `codehosts/changes` for every change of `hosts`, until
/// `shutdown`.
fn forward_changes(
    hosts: &CodeHosts,
    log: Arc<SeqLog<CodeHostsChanged>>,
    shutdown: CancellationToken,
) {
    let mut changes = hosts.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shutdown.cancelled() => break,
                changed = changes.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let generation = *changes.borrow_and_update();
                    log.publish(CodeHostsChanged { generation });
                }
            }
        }
    });
}

/// The `User-Agent` of Coqo's requests to code hosts.
pub fn user_agent() -> String {
    format!("coqo/{}", env!("CARGO_PKG_VERSION"))
}

/// Open the signed-in hosts in `registry` once, and again on every change
/// of `hosts` (a sign-in, a sign-out, a host added or removed, a token
/// rejected), until `shutdown`.
pub fn keep_git_hosts(hosts: &CodeHosts, registry: Arc<HostRegistry>, shutdown: CancellationToken) {
    let mut changes = hosts.subscribe();
    let tokens: Arc<dyn TokenSource> = Arc::new(hosts.clone());
    tokio::spawn(async move {
        let agent = user_agent();
        loop {
            match registry.sync(tokens.clone(), &agent).await {
                Ok(failed) => {
                    for (info, e) in failed {
                        tracing::debug!(host = %info.host, error = %e, "code host not opened");
                    }
                }
                Err(e) => tracing::debug!(error = %e, "cannot list the code hosts"),
            }
            tokio::select! {
                () = shutdown.cancelled() => break,
                changed = changes.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    changes.borrow_and_update();
                }
            }
        }
    });
}

/// Register `codehosts/*`. Every route takes the daemon token only.
pub fn register(router: Router, hosts: CodeHosts, shutdown: CancellationToken) -> Router {
    let log = Arc::new(SeqLog::new(CHANGE_LOG));
    forward_changes(&hosts, Arc::clone(&log), shutdown);
    let h = || hosts.clone();
    let (list, add, remove, sign_in, cancel, set_token, use_gh, sign_out) =
        (h(), h(), h(), h(), h(), h(), h(), h());
    router
        .method_with::<chm::List, _, _>(Access::daemon(), move |_, ListParams {}| {
            let hosts = list.clone();
            async move { Ok(hosts.list().await) }
        })
        .method_with::<chm::Add, _, _>(Access::daemon(), move |_, p: AddParams| {
            let hosts = add.clone();
            async move { rpc(hosts.add(&p.provider, &p.address, p.oauth_client_id).await) }
        })
        .method_with::<chm::Remove, _, _>(Access::daemon(), move |_, p: HostParams| {
            let hosts = remove.clone();
            async move { rpc(hosts.remove(&p.provider, &p.host).await) }
        })
        .method_with::<chm::SignIn, _, _>(Access::daemon(), move |_, p: HostParams| {
            let hosts = sign_in.clone();
            async move { rpc(hosts.sign_in(&p.provider, &p.host).await) }
        })
        .method_with::<chm::CancelSignIn, _, _>(Access::daemon(), move |_, p: HostParams| {
            let hosts = cancel.clone();
            async move { rpc(hosts.cancel_sign_in(&p.provider, &p.host).await) }
        })
        .method_with::<chm::SetToken, _, _>(Access::daemon(), move |_, p: SetTokenParams| {
            let hosts = set_token.clone();
            async move {
                // The token prints as `<redacted>`.
                tracing::trace!(params = ?p, "codehosts/setToken");
                rpc(hosts.set_token(&p.provider, &p.host, p.token).await)
            }
        })
        .method_with::<chm::UseGh, _, _>(Access::daemon(), move |_, p: HostParams| {
            let hosts = use_gh.clone();
            async move { rpc(hosts.use_gh(&p.provider, &p.host).await) }
        })
        .method_with::<chm::SignOut, _, _>(Access::daemon(), move |_, p: HostParams| {
            let hosts = sign_out.clone();
            async move { rpc(hosts.sign_out(&p.provider, &p.host).await) }
        })
        .topic_with::<chm::Changes, _, _>(Access::daemon(), move |_, _, _| {
            std::future::ready(log.subscribe(None))
        })
}

#[cfg(test)]
mod tests;
