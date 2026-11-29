// SPDX-License-Identifier: Apache-2.0

//! [`StaticTokens`]: a [`TokenSource`] with fixed tokens, for tests of code
//! that needs one (the `githost` client against a mock server, say).

use std::sync::{Arc, Mutex};

use crate::{AuthError, BoxFuture, HostInfo, Secret, TokenOrigin, TokenSource};

#[derive(Clone, Debug)]
struct Entry {
    info: HostInfo,
    token: Option<Secret>,
}

/// Fixed hosts and tokens. Hosts added with [`Self::signed_out`] have
/// none and answer [`AuthError::SignedOut`]. [`Self::rejections`] counts
/// [`TokenSource::rejected`] calls.
#[derive(Clone, Debug, Default)]
pub struct StaticTokens {
    entries: Vec<Entry>,
    rejected: Arc<Mutex<Vec<(String, String)>>>,
}

impl StaticTokens {
    /// No hosts.
    pub fn new() -> Self {
        Self::default()
    }

    fn info(provider: &str, host: &str, api_url: &str, origin: Option<TokenOrigin>) -> HostInfo {
        HostInfo {
            provider: provider.to_owned(),
            host: host.to_owned(),
            web_url: format!("https://{host}"),
            api_url: api_url.trim_end_matches('/').to_owned(),
            origin,
            user: None,
        }
    }

    /// Add `host` of `provider`, with its API at `api_url` and `token`.
    pub fn with(mut self, provider: &str, host: &str, api_url: &str, token: &str) -> Self {
        self.entries.push(Entry {
            info: Self::info(provider, host, api_url, Some(TokenOrigin::Keychain)),
            token: Some(Secret::new(token)),
        });
        self
    }

    /// Add `host` of `provider` with no token.
    pub fn signed_out(mut self, provider: &str, host: &str, api_url: &str) -> Self {
        self.entries.push(Entry {
            info: Self::info(provider, host, api_url, None),
            token: None,
        });
        self
    }

    /// The `(provider, host)` of every [`TokenSource::rejected`] call so far.
    pub fn rejections(&self) -> Vec<(String, String)> {
        self.rejected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl TokenSource for StaticTokens {
    fn token<'a>(
        &'a self,
        provider: &'a str,
        host: &'a str,
    ) -> BoxFuture<'a, Result<Secret, AuthError>> {
        let found = self
            .entries
            .iter()
            .find(|e| e.info.provider == provider && e.info.host == host);
        let result = match found {
            Some(Entry {
                token: Some(token), ..
            }) => Ok(token.clone()),
            Some(_) => Err(AuthError::SignedOut {
                provider: provider.to_owned(),
                host: host.to_owned(),
            }),
            None => Err(AuthError::UnknownHost {
                provider: provider.to_owned(),
                host: host.to_owned(),
            }),
        };
        Box::pin(async move { result })
    }

    fn hosts(&self) -> BoxFuture<'_, Result<Vec<HostInfo>, AuthError>> {
        let hosts = self.entries.iter().map(|e| e.info.clone()).collect();
        Box::pin(async move { Ok(hosts) })
    }

    fn rejected<'a>(&'a self, provider: &'a str, host: &'a str) -> BoxFuture<'a, ()> {
        self.rejected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((provider.to_owned(), host.to_owned()));
        Box::pin(async {})
    }
}

pub use crate::mock_github::{DevicePoll, MOCK_DEVICE_CODE, MOCK_USER_CODE, MockGitHub, Recorded};

/// The folder with the checked-in fake `gh`
/// (`crates/host-auth/tests/fake-gh/gh`): put it on gh's `PATH`
/// ([`Gh::with_path`](crate::github::gh::Gh::with_path)) and give it its
/// tokens with `FAKE_GH_TOKENS="host=token …"`
/// ([`Gh::with_env`](crate::github::gh::Gh::with_env)).
pub const FAKE_GH_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-gh");

/// A gh on a `PATH` with nothing on it: "not installed".
pub fn no_gh() -> crate::github::gh::Gh {
    crate::github::gh::Gh::new().with_path("/nonexistent-coqo-test-path")
}

/// The fake gh, logged in to each `(host, token)`.
pub fn fake_gh(tokens: &[(&str, &str)]) -> crate::github::gh::Gh {
    let tokens = tokens
        .iter()
        .map(|(host, token)| format!("{host}={token}"))
        .collect::<Vec<_>>()
        .join(" ");
    crate::github::gh::Gh::new()
        .with_path(FAKE_GH_DIR)
        .with_env("FAKE_GH_TOKENS", tokens)
}
