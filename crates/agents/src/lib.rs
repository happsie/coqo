// SPDX-License-Identifier: Apache-2.0

//! Coqo agents (`coqo.agents@1`, PLAN §7.3): one abstraction for every agent
//! runtime, and sessions that live in the daemon.
//!
//! - [`AgentProvider`] / [`ProviderSession`]: what an agent runtime
//!   implements (ACP host #54, Claude #56, terminal mode #57, native loop
//!   #55). Shaped by ACP (ADR 0005), provider-neutral.
//! - [`AgentProviderImpls`] and [`register_provider`]: how a provider
//!   registers; [`ProviderRegistry`]: how the manager finds providers.
//! - [`SessionManager`]: daemon-owned sessions. Turns run in the daemon
//!   whether or not a UI is attached; every update is persisted
//!   ([`SessionStore`]) and streamed; the agent state machine
//!   (`idle · working · needs_input · needs_permission · blocked · error ·
//!   done`) lives here, with the agent's own status line on top
//!   ([`SessionManager::set_status`], the `set_status` MCP tool), and the
//!   task's acceptance criteria ([`SessionManager::set_criteria`], the
//!   `set_acceptance_criteria` MCP tool).
//! - `rules`: per-workspace permission rules that answer a permission
//!   request before it reaches the UI (an allowlist: default is ask).
//! - [`rpc::register`]: the protocol routes (`agents/providers`,
//!   `sessions/*`, topics `sessions/updates` and `sessions/changes`). The
//!   wire types are in [`coqo_protocol::methods::agents`].
//! - [`testing::ScriptedProvider`]: a scripted fake provider.
//!
//! # Registering a provider
//!
//! ```
//! use std::sync::Arc;
//! use coqo_agents::{ProviderRegistry, register_provider, testing::ScriptedProvider};
//! use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind};
//! use coqo_kernel::Registries;
//!
//! let registries = Registries::new();
//! let info = AgentProviderInfo {
//!     id: "fake".parse()?,
//!     name: "Fake agent".into(),
//!     kind: AgentProviderKind::Native,
//!     description: None,
//! };
//! let cx = registries.registrar("fake-agent".parse()?);
//! register_provider(&cx, info, Arc::new(ScriptedProvider::new()))?;
//! assert!(registries.contributions.provider("fake").is_some());
//! assert!(registries.contributions.providers()[0].available);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

// The shared dependency features of every Coqo crate (#739, .config/hakari.toml).
use coqo_workspace_hack as _;

mod command_diffs;
mod context;
mod criteria;
mod effort;
mod error;
mod feed;
mod fold;
mod images;
mod manager;
mod provider;
mod registry;
pub mod rpc;
mod rules;
mod state;
mod store;
pub mod testing;
mod title;
mod tool_use;

pub use effort::{EffortDefault, effort_setting};
pub use error::AgentError;
pub use manager::{
    CliRun, CliTerminals, ManagerOptions, McpServerSource, PromptNote, PromptNotes, SKELETON_FIRST,
    SessionManager, SkeletonDefault, UpdateObserver, WALKTHROUGH_REMINDER, WalkthroughDefault,
};
pub use provider::{
    ActionRequest, AgentProvider, AgentUpdate, CliCommand, CliRequest, HistoryImport, KeepAlive,
    McpServer, PermissionAsk, ProviderError, ProviderSession, ResumeRequest, SessionContext,
    SessionEvents, TURN_BUSY_PREFIX, WorkspaceContext,
};
pub use registry::{
    AgentProviderImpls, ProviderRegistry, StaticProviders, provider_info, register_provider,
};
pub use store::{SessionStore, StoreError, StoredSession, TitleSource};

/// The wire types, re-exported.
pub use coqo_protocol::methods::agents as model;
