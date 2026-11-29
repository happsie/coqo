// SPDX-License-Identifier: Apache-2.0

//! `coqo-host-auth`'s [`CodeHosts`] as `coqo-githost`'s token seam.
//!
//! TODO(#429): githost's `auth` module becomes a re-export of
//! `coqo-host-auth`; then `CodeHosts` is a `coqo_githost::TokenSource`
//! itself and this module goes.

use std::sync::Arc;

use coqo_githost::auth::{AuthError, BoxFuture, HostInfo, Secret, TokenOrigin, TokenSource};
use coqo_host_auth::CodeHosts;
use coqo_host_auth::TokenSource as _;

/// [`CodeHosts`], as a [`TokenSource`] for githost.
#[derive(Debug, Clone)]
pub struct HostAuthTokens(pub CodeHosts);

impl HostAuthTokens {
    /// As the `Arc<dyn TokenSource>` githost takes.
    pub fn shared(hosts: CodeHosts) -> Arc<dyn TokenSource> {
        Arc::new(Self(hosts))
    }
}

fn auth_error(e: coqo_host_auth::AuthError) -> AuthError {
    match e {
        coqo_host_auth::AuthError::UnknownProvider { provider } => {
            AuthError::UnknownProvider { provider }
        }
        coqo_host_auth::AuthError::UnknownHost { provider, host } => {
            AuthError::UnknownHost { provider, host }
        }
        coqo_host_auth::AuthError::SignedOut { provider, host } => {
            AuthError::SignedOut { provider, host }
        }
        other => AuthError::Failed(other.to_string()),
    }
}

fn host_info(i: coqo_host_auth::HostInfo) -> HostInfo {
    HostInfo {
        provider: i.provider,
        host: i.host,
        web_url: i.web_url,
        api_url: i.api_url,
        origin: i.origin.map(|o| match o {
            coqo_host_auth::TokenOrigin::Keychain => TokenOrigin::Keychain,
            coqo_host_auth::TokenOrigin::Gh => TokenOrigin::Gh,
        }),
        user: i.user,
    }
}

impl TokenSource for HostAuthTokens {
    fn token<'a>(
        &'a self,
        provider: &'a str,
        host: &'a str,
    ) -> BoxFuture<'a, Result<Secret, AuthError>> {
        Box::pin(async move {
            self.0
                .token(provider, host)
                .await
                .map(|s| Secret::new(s.expose()))
                .map_err(auth_error)
        })
    }

    fn hosts(&self) -> BoxFuture<'_, Result<Vec<HostInfo>, AuthError>> {
        Box::pin(async move {
            self.0
                .hosts()
                .await
                .map(|hosts| hosts.into_iter().map(host_info).collect())
                .map_err(auth_error)
        })
    }

    fn rejected<'a>(&'a self, provider: &'a str, host: &'a str) -> BoxFuture<'a, ()> {
        self.0.rejected(provider, host)
    }
}
