// SPDX-License-Identifier: Apache-2.0

//! Coqo kernel: the small core everything else plugs into (PLAN §5, §10).
//!
//! - [`service`]: typed, versioned service registry (`provide` / `consume`
//!   services such as `coqo.git@1`).
//! - [`contribution`]: contribution registry keyed by contribution point
//!   (`commands`, `views.sidebar`, …).
//! - [`supervisor`]: supervises child processes (language servers, agents):
//!   process groups, restart with backoff, output capture and RSS per child.
//! - [`logging`]: `tracing` subscriber setup for the binaries.
//! - [`mods`]: the kernel's [`ModHost`], the table of built-in features and
//!   their lifecycle (load, activate on activation events, disable, status).
//!
//! What built-in features register with:
//!
//! - [`Mod`]: a built-in feature's code, with [`activate`](Mod::activate)
//!   and [`deactivate`](Mod::deactivate).
//! - [`ModContext`]: what a feature talks to. It provides and consumes typed
//!   [`Service`]s and contributes to typed [`points`].
//! - [`manifest`]: the small TOML manifest each built-in carries: id,
//!   version, activation events, provides / consumes and static
//!   contributions.
//! - [`contrib`]: the value types of the contribution points.
//! - [`id`]: validated ids for features, services and contributions.
//! - [`alerts`]: `coqo.alerts@1`, the service alert sources raise alerts
//!   through.
//! - [`workspace`]: conventions shared across crates, such as which folders
//!   below a root [stand apart](workspace::stands_apart).
//! - [`testing::TestHost`]: an in-memory [`ModHost`] for tests.
//!
//! # A built-in feature
//!
//! ```
//! use coqo_kernel::contrib::{Command, StatusItem};
//! use coqo_kernel::{BoxFuture, Mod, ModContext, ModError, points};
//! use serde_json::Value;
//!
//! struct Hello;
//!
//! impl Mod for Hello {
//!     fn activate(&self, cx: ModContext) -> BoxFuture<'_, Result<(), ModError>> {
//!         Box::pin(async move {
//!             let greet = "hello.greet".parse()?;
//!             cx.register_command(Command::new(greet, "Say hello"), |_args: Value| async {
//!                 Ok(Value::from("Hello!"))
//!             })?;
//!             cx.contribute::<points::StatusItems>(StatusItem::new("hello.status".parse()?, "Hello"))
//!         })
//!     }
//! }
//!
//! # use coqo_kernel::testing::{TestHost, block_on};
//! # let host = TestHost::new();
//! # block_on(Hello.activate(host.context("hello".parse().unwrap()))).unwrap();
//! # assert_eq!(host.run_command("hello.greet", Value::Null).unwrap(), "Hello!");
//! ```

pub mod alerts;
pub mod contrib;
pub mod contribution;
mod erased;
mod error;
pub mod id;
pub mod logging;
pub mod manifest;
pub mod mods;
mod module;
pub mod points;
pub mod service;
pub mod supervisor;
pub mod testing;
mod typed_service;
pub mod workspace;

pub use contribution::{Contribution, ContributionError, ContributionRegistry};
pub use erased::{AnyArc, BoxFuture};
pub use error::ModError;
pub use id::{
    ContributionId, ContributionPointId, IdError, ProviderId, ServiceId, ServiceRef, ServiceVersion,
};
pub use manifest::Manifest;
pub use module::{
    CommandHandler, McpToolCall, McpToolHandler, McpToolOutput, Mod, ModContext, ModHost,
    ResolvedService,
};
pub use points::ContributionPoint;
pub use service::{ProviderKind, ServiceDescriptor, ServiceError, ServiceRegistry};
pub use supervisor::{
    Backoff, ChildEvent, ChildExit, ChildHandle, ChildId, ChildIo, ChildSnapshot, ChildSpec,
    ChildState, ChildStatus, ChildStdio, OutputLine, OutputStream, ResourceUsage, RestartMode,
    RestartPolicy, Supervisor, TreeUsage,
};
pub use typed_service::Service;

/// Re-exported so built-ins use the same `semver` as [`Manifest`].
pub use semver;
/// Re-exported so built-ins use the same `serde_json` as command arguments
/// and schemas.
pub use serde_json;

/// Version of the registration API, which a manifest's `engine` range is
/// checked against. Built-in manifests declare `engine = "^0.0"`.
pub const API_VERSION: &str = "0.0.0";

/// [`API_VERSION`] parsed.
pub fn api_version() -> semver::Version {
    semver::Version::parse(API_VERSION).expect("API_VERSION is valid semver")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_version_parses() {
        assert_eq!(api_version().to_string(), API_VERSION);
    }
}
