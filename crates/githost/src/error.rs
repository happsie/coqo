// SPDX-License-Identifier: Apache-2.0

//! [`GitHostError`]: what can go wrong talking to a host.

/// Which rate limit stopped a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RateLimitKind {
    /// The hourly quota ran out; it comes back at the reset.
    Primary,
    /// The host asked to slow down (too many requests at once, or too many
    /// writes a minute).
    Secondary,
}

/// What can go wrong talking to a host. Messages never contain a token.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitHostError {
    /// No token, or the host rejected it (HTTP 401). Signing in again
    /// fixes it.
    #[error("not signed in to {host}: {message}")]
    Auth {
        /// The host.
        host: String,
        /// Why.
        message: String,
    },
    /// Signed in, but not allowed (HTTP 403 that is not a rate limit: a
    /// missing scope, SAML SSO not authorised, no access to the repository).
    #[error("not allowed: {message}")]
    Forbidden {
        /// The host's message.
        message: String,
    },
    /// The repository, pull request, file or comment does not exist (or is
    /// not visible to the user).
    #[error("not found: {what}")]
    NotFound {
        /// What was asked for.
        what: String,
    },
    /// A rate limit. Nothing was done; try again after `reset_at`.
    #[error("rate limited by {host} until {reset_at} (unix ms)")]
    RateLimited {
        /// The host.
        host: String,
        /// Which limit.
        kind: RateLimitKind,
        /// When to try again, Unix milliseconds.
        reset_at: i64,
    },
    /// The host refused the input (HTTP 422, or a GraphQL validation
    /// error): a line outside the diff, a review already submitted, …
    #[error("rejected by the host: {message}")]
    Rejected {
        /// The host's message.
        message: String,
    },
    /// The host failed (HTTP 5xx). Usually passes; try again later.
    #[error("{host} failed with HTTP {status}")]
    Server {
        /// The host.
        host: String,
        /// The status.
        status: u16,
    },
    /// The host could not be reached, or the request timed out.
    #[error("cannot reach {host}: {message}")]
    Network {
        /// The host.
        host: String,
        /// What happened.
        message: String,
    },
    /// The response was not what the API documents.
    #[error("unexpected response from {host}: {message}")]
    Protocol {
        /// The host.
        host: String,
        /// What was wrong.
        message: String,
    },
    /// The provider cannot do this (see [`Capabilities`](crate::Capabilities)),
    /// or Coqo has no implementation for it yet.
    #[error("not supported by {provider}: {what}")]
    Unsupported {
        /// The provider (`github`, `gitlab`, …).
        provider: String,
        /// What was asked for.
        what: String,
    },
    /// A response was larger than Coqo accepts.
    #[error("{what} is larger than {limit} bytes")]
    TooLarge {
        /// What.
        what: String,
        /// The limit.
        limit: usize,
    },
}

impl GitHostError {
    /// Whether the same request may succeed later without the user doing
    /// anything (rate limits, server errors, network trouble). Writes are
    /// never retried automatically: one may have gone through.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. } | Self::Server { .. } | Self::Network { .. }
        )
    }
}
