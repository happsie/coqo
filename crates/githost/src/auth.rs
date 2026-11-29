// SPDX-License-Identifier: Apache-2.0

//! The token seam: where a [`GitHost`](crate::GitHost) gets its tokens.
//!
//! It is `coqo-host-auth`'s ([ADR 0038]): the daemon's code-host service is
//! the [`TokenSource`], and [`StaticTokens`] is the fake for tests. Tokens
//! are keyed by provider id (`"github"`,
//! [`ProviderKind::as_str`](crate::ProviderKind::as_str)) and host.
//!
//! [ADR 0038]: https://github.com/happsie/coqo/blob/main/docs/adr/0038-code-host-sign-in.md

pub use coqo_host_auth::testing::StaticTokens;
pub use coqo_host_auth::{
    AuthError, BoxFuture, GITHUB, HostInfo, Secret, TokenOrigin, TokenSource,
};
