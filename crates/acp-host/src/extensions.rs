// SPDX-License-Identifier: Apache-2.0

//! Agent-specific ACP extensions, behind one hook.
//!
//! The host itself speaks plain ACP. Shapes that only one agent's adapter
//! sends (a key in `_meta`, a capability it reads from the client's
//! `_meta`) are read by an [`AcpExtensions`] the provider crate passes in
//! [`AcpOptions::extensions`](crate::AcpOptions::extensions): Claude's lives
//! in `coqo-agent-claude`. The default, [`AcpStandard`], reads nothing, so
//! an agent without extensions gets the plain ACP behaviour (the rule in
//! `docs/design/chat.md`, "Agent neutrality").

use coqo_agents::model::{McpToolRef, ToolCallId, ToolOutputUpdate};
use serde_json::{Map, Value};

/// What an agent's `_meta` on a tool call report says, in Coqo's terms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolCallMeta {
    /// The tool call this one runs under (a subagent's calls under the call
    /// that started it).
    pub parent: Option<ToolCallId>,
    /// The agent shows this call's command output as a terminal (a display
    /// terminal: the agent runs the command, Coqo only shows it).
    pub terminal: bool,
    /// A change to that output: more text, all of it, or the command's end.
    pub output: Option<ToolOutputUpdate>,
    /// The MCP server and tool the call is to, in the agent's own naming
    /// split by its provider. Shared code compares it, never a tool name:
    /// Coqo answers the permission requests of a few of its own tools
    /// itself (`coqo_agents` `rules::ALWAYS_ALLOWED`, #1051), and counts
    /// tool use by server.
    pub mcp: Option<McpToolRef>,
}

/// Agent-specific ACP extensions. Every method has the plain ACP default.
pub trait AcpExtensions: Send + Sync + std::fmt::Debug {
    /// `_meta` to add to `initialize`'s `clientCapabilities`, for display
    /// extensions the agent only uses when the client asks for them.
    fn client_capabilities_meta(&self) -> Option<Map<String, Value>> {
        None
    }

    /// What a `tool_call`'s, a `tool_call_update`'s or a permission
    /// request's tool call's `_meta` says. ACP has no standard keys for any
    /// of it.
    fn tool_call_meta(&self, meta: &Map<String, Value>) -> ToolCallMeta {
        let _ = meta;
        ToolCallMeta::default()
    }
}

/// Plain ACP: no extensions.
#[derive(Clone, Copy, Debug, Default)]
pub struct AcpStandard;

impl AcpExtensions for AcpStandard {}
