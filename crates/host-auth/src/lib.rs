// SPDX-License-Identifier: Apache-2.0

//! Sign-in to code hosts (PLAN §7.8, issue #102, ADR 0038).
//!
//! A code host is a **provider** (`github`; GitLab or Bitbucket later) and
//! a **host** (`github.com`, `ghe.example.com`). The PR Inbox and the
//! `githost` client (#103) get a host's token from a [`TokenSource`];
//! everything else here is how the daemon finds one.
//!
//! For GitHub ([`github`]), a host's token is, in this order:
//!
//! 1. the token Coqo keeps in the OS keychain (`githost:github:<host>`),
//!    from the device flow or a pasted personal access token;
//! 2. else `gh auth token --hostname <host>`: the user's own GitHub CLI,
//!    run as a subprocess (its files are never read), unless the user
//!    signed Coqo out of that host;
//! 3. else none: [`AuthError::SignedOut`]. Signing in (the device flow or a
//!    pasted token) happens in Settings → Code hosts.
//!
//! Tokens are [`Secret`]s: never logged, never returned to the UI.

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

use std::fmt;
use std::future::Future;
use std::pin::Pin;

pub use coqo_protocol::Secret;
use coqo_secrets::SecretError;

pub mod github;
pub mod http;
mod mock_github;
pub mod service;
pub mod testing;

pub use service::{CodeHostError, CodeHosts, CodeHostsConfig};

/// A boxed, `Send` future: what [`TokenSource`]'s methods return, so the
/// trait works as `dyn TokenSource`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The provider id of GitHub (github.com and GitHub Enterprise Server).
pub const GITHUB: &str = "github";

/// Where a host's token comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TokenOrigin {
    /// Coqo's own, in the OS keychain (device flow or a pasted token).
    Keychain,
    /// The user's GitHub CLI (`gh auth token`).
    Gh,
}

/// A code host Coqo knows, and how to reach its API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostInfo {
    /// The provider id ([`GITHUB`]).
    pub provider: String,
    /// The host name, with a port if it has one: `github.com`,
    /// `ghe.example.com`, `127.0.0.1:8080` (a test server).
    pub host: String,
    /// The web origin: `https://github.com`, `https://ghe.example.com`.
    pub web_url: String,
    /// The REST API base, no trailing slash: `https://api.github.com`, or
    /// `https://ghe.example.com/api/v3` for GitHub Enterprise Server. For
    /// GitHub, GraphQL is [`github::graphql_url`] of it.
    pub api_url: String,
    /// Where its token comes from now, if it has one. Found without a
    /// network call; [`TokenSource::token`] can still fail.
    pub origin: Option<TokenOrigin>,
    /// The signed-in user's login, once a token was checked against the
    /// host.
    pub user: Option<String>,
}

/// Why a host has no token for you.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AuthError {
    /// No provider has this id.
    #[error("Coqo doesn't know the code host provider `{provider}`")]
    UnknownProvider {
        /// The provider id asked for.
        provider: String,
    },
    /// The host was never added (Settings → Code hosts → Add host).
    #[error("{host} is not one of your code hosts; add it in Settings → Code hosts")]
    UnknownHost {
        /// The provider id.
        provider: String,
        /// The host.
        host: String,
    },
    /// No token: not signed in to Coqo, and no `gh` login (or the user
    /// signed Coqo out of it).
    #[error("Not signed in to {host}; sign in in Settings → Code hosts")]
    SignedOut {
        /// The provider id.
        provider: String,
        /// The host.
        host: String,
    },
    /// The keychain failed (none on this desktop, locked, …).
    #[error(transparent)]
    Keychain(#[from] SecretError),
    /// Anything else; the message says what (never a token).
    #[error("{0}")]
    Failed(String),
}

/// Gives a code host's token. Implemented by the daemon's code-host
/// service (Settings → Code hosts); [`testing::StaticTokens`] for tests.
///
/// ```
/// # use coqo_host_auth::{TokenSource, GITHUB, testing::StaticTokens};
/// # #[tokio::main(flavor = "current_thread")] async fn main() {
/// let auth = StaticTokens::new().with(GITHUB, "github.com", "https://api.github.com", "t0ken");
/// let token = auth.token(GITHUB, "github.com").await.unwrap();
/// assert_eq!(token.expose(), "t0ken");
/// assert_eq!(auth.hosts().await.unwrap()[0].host, "github.com");
/// # }
/// ```
pub trait TokenSource: Send + Sync + fmt::Debug {
    /// The token for `host` of `provider`, resolved now (the keychain, then
    /// `gh`, for GitHub). Call it per request or per poll rather than
    /// keeping the token: the user can sign out or switch accounts.
    fn token<'a>(
        &'a self,
        provider: &'a str,
        host: &'a str,
    ) -> BoxFuture<'a, Result<Secret, AuthError>>;

    /// The hosts the user added (github.com is always there), signed in or
    /// not.
    fn hosts(&self) -> BoxFuture<'_, Result<Vec<HostInfo>, AuthError>>;

    /// The host answered `401 Unauthorized` to a token from
    /// [`Self::token`]: forget what is known about it (the user it belongs
    /// to), so Settings checks it again. The token itself is kept: the user
    /// decides when to sign out.
    fn rejected<'a>(&'a self, provider: &'a str, host: &'a str) -> BoxFuture<'a, ()> {
        let _ = (provider, host);
        Box::pin(async {})
    }
}
