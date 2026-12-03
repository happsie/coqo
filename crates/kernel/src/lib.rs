// SPDX-License-Identifier: Apache-2.0

//! Coqo kernel: the small core everything else plugs into (PLAN §5, §10).
//!
//! - [`service`]: typed, versioned service registry (`provide` / `consume`
//!   services such as `coqo.git@1`).
//! - [`contribution`]: contribution registry keyed by contribution point
//!   (`settings`, `agent_providers`, …).
//! - [`supervisor`]: supervises child processes (language servers, agents):
//!   process groups, restart with backoff, output capture and RSS per child.
//! - [`logging`]: `tracing` subscriber setup for the binaries.
//!
//! What built-in features register with:
//!
//! - [`Registries`]: the service and contribution registries the daemon
//!   creates at startup and hands to each feature's `register` function.
//! - [`Registrar`]: what a feature registers through, as its own provider
//!   id. It provides and consumes typed [`Service`]s and contributes to
//!   typed [`points`].
//! - [`contrib`]: the value types of the contribution points.
//! - [`id`]: validated ids for providers, services and contributions.
//! - [`alerts`]: `coqo.alerts@1`, the service alert sources raise alerts
//!   through.
//! - [`workspace`]: conventions shared across crates, such as which folders
//!   below a root [stand apart](workspace::stands_apart).
//!
//! # A built-in feature
//!
//! ```
//! use std::sync::Arc;
//! use coqo_kernel::contrib::{Setting, SettingsSection};
//! use coqo_kernel::{KernelError, Registries, Service, ServiceVersion};
//!
//! /// `coqo.greeter@1`.
//! pub trait Greeter: Send + Sync {
//!     fn greet(&self, name: &str) -> String;
//! }
//!
//! impl Service for dyn Greeter {
//!     const ID: &'static str = "coqo.greeter";
//!     const VERSION: ServiceVersion = ServiceVersion::new(1, 0);
//! }
//!
//! struct English;
//! impl Greeter for English {
//!     fn greet(&self, name: &str) -> String {
//!         format!("Hello, {name}!")
//!     }
//! }
//!
//! /// Registers the greeter: called once, at daemon startup.
//! pub fn register(registries: &Registries) -> Result<(), KernelError> {
//!     let cx = registries.registrar("coqo.greeter".parse()?);
//!     cx.register_settings(
//!         SettingsSection::new("greeter".parse()?, "Greeter"),
//!         [Setting::boolean("greeter.loud".parse()?, "Shout", false)],
//!     )?;
//!     cx.provide::<dyn Greeter>(Arc::new(English));
//!     Ok(())
//! }
//!
//! let registries = Registries::new();
//! register(&registries).unwrap();
//! let greeter = registries
//!     .services
//!     .consume::<dyn Greeter>(&<dyn Greeter>::service_ref())
//!     .unwrap();
//! assert_eq!(greeter.greet("Ada"), "Hello, Ada!");
//! ```

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

pub mod alerts;
pub mod contrib;
pub mod contribution;
mod erased;
mod error;
pub mod id;
pub mod logging;
pub mod points;
mod registries;
pub mod service;
pub mod shell_env;
pub mod supervisor;
mod typed_service;
pub mod workspace;

pub use contribution::{Contribution, ContributionError, ContributionRegistry};
pub use erased::{AnyArc, BoxFuture};
pub use error::KernelError;
pub use id::{
    ContributionId, ContributionPointId, IdError, ProviderId, ServiceId, ServiceRef, ServiceVersion,
};
pub use points::ContributionPoint;
pub use registries::{Registrar, Registries};
pub use service::{ServiceDescriptor, ServiceError, ServiceRegistry};
pub use supervisor::{
    Backoff, ChildEvent, ChildExit, ChildHandle, ChildId, ChildIo, ChildSnapshot, ChildSpec,
    ChildState, ChildStatus, ChildStdio, OutputLine, OutputStream, ResourceUsage, RestartMode,
    RestartPolicy, Supervisor, TreeUsage,
};
pub use typed_service::Service;

/// Re-exported so built-ins use the same `serde_json` as setting values.
pub use serde_json;
