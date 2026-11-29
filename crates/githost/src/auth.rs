// SPDX-License-Identifier: Apache-2.0

//! The token seam: where a [`GitHost`](crate::GitHost) gets its tokens.
//!
//! This mirrors `coqo-host-auth`'s `TokenSource` (#102, ADR 0038) exactly,
//! until that crate is on `main`; then this module becomes a re-export of
//! it and nothing else changes. Tokens are keyed by provider id
//! (`"github"`, [`ProviderKind::as_str`](crate::ProviderKind::as_str)) and
//! host.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// A boxed, `Send` future, so the trait works as `dyn TokenSource`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The provider id of GitHub (github.com and GitHub Enterprise Server).
pub const GITHUB: &str = "github";

/// A token. Its `Debug` and `Display` never show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wrap a token.
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// The token, to put in a request header. Never log it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Where a host's token comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenOrigin {
    /// Coqo's own, in the OS keychain.
    Keychain,
    /// The user's GitHub CLI (`gh auth token`).
    Gh,
}

/// A code host the user added, and how to reach its API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostInfo {
    /// The provider id ([`GITHUB`]).
    pub provider: String,
    /// The host name, with a port if it has one.
    pub host: String,
    /// The web origin: `https://github.com`.
    pub web_url: String,
    /// The REST API base, no trailing slash: `https://api.github.com`, or
    /// `https://ghe.example.com/api/v3`.
    pub api_url: String,
    /// Where its token comes from now, if it has one.
    pub origin: Option<TokenOrigin>,
    /// The signed-in user's login, once checked.
    pub user: Option<String>,
}

/// Why a host has no token.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AuthError {
    /// No provider has this id.
    #[error("Coqo doesn't know the code host provider `{provider}`")]
    UnknownProvider {
        /// The provider id.
        provider: String,
    },
    /// The host was never added.
    #[error("{host} is not one of your code hosts")]
    UnknownHost {
        /// The provider id.
        provider: String,
        /// The host.
        host: String,
    },
    /// No token.
    #[error("Not signed in to {host}")]
    SignedOut {
        /// The provider id.
        provider: String,
        /// The host.
        host: String,
    },
    /// Anything else; the message says what (never a token).
    #[error("{0}")]
    Failed(String),
}

/// Gives a code host's token (#102 implements it).
pub trait TokenSource: Send + Sync + fmt::Debug {
    /// The token for `host` of `provider`, resolved now. Asked per request,
    /// never kept.
    fn token<'a>(
        &'a self,
        provider: &'a str,
        host: &'a str,
    ) -> BoxFuture<'a, Result<Secret, AuthError>>;

    /// The hosts the user added, signed in or not.
    fn hosts(&self) -> BoxFuture<'_, Result<Vec<HostInfo>, AuthError>>;

    /// The host answered `401` to a token from [`Self::token`].
    fn rejected<'a>(&'a self, provider: &'a str, host: &'a str) -> BoxFuture<'a, ()> {
        let _ = (provider, host);
        Box::pin(async {})
    }
}

/// Fixed hosts and tokens, for tests. [`Self::rejections`] records
/// [`TokenSource::rejected`] calls.
#[derive(Clone, Debug, Default)]
pub struct StaticTokens {
    entries: Vec<(HostInfo, Option<Secret>)>,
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

    /// Add `host` of `provider`, its API at `api_url`, with `token`.
    pub fn with(mut self, provider: &str, host: &str, api_url: &str, token: &str) -> Self {
        self.entries.push((
            Self::info(provider, host, api_url, Some(TokenOrigin::Keychain)),
            Some(Secret::new(token)),
        ));
        self
    }

    /// Add `host` of `provider` with no token.
    pub fn signed_out(mut self, provider: &str, host: &str, api_url: &str) -> Self {
        self.entries
            .push((Self::info(provider, host, api_url, None), None));
        self
    }

    /// The `(provider, host)` of every [`TokenSource::rejected`] call.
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
        let result = match self
            .entries
            .iter()
            .find(|(i, _)| i.provider == provider && i.host == host)
        {
            Some((_, Some(token))) => Ok(token.clone()),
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
        let hosts = self.entries.iter().map(|(i, _)| i.clone()).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_never_print() {
        let s = Secret::new("ghp_secret");
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert_eq!(format!("{s}"), "<redacted>");
    }
}
