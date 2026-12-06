// SPDX-License-Identifier: Apache-2.0

//! Adapter hook (Codex): the Codex ACP adapter's own shapes, read for the
//! ACP host ([`AcpExtensions`]). Shared code only sees the neutral result
//! (the MCP tool a call is to, its command output), so another ACP agent
//! gets the plain ACP behaviour (`docs/design/chat.md`, "Agent
//! neutrality").
//!
//! What adapter 2.13 sends a client that is not JetBrains AIR (its
//! `src/tool-calls`, read in the published bundle; ADR 0060):
//!
//! - **MCP tools**: a call to an MCP server's tool is titled
//!   `<server>: <tool>`, has `_meta.is_mcp_tool_call: true` and
//!   `rawInput: {server, tool, arguments}`. The server and tool are read
//!   from `rawInput`, never from the title, and only with the marker: a
//!   shell command's `rawInput` is the model's to shape. The adapter sends
//!   the `tool_call` before its permission request, whose tool call refers
//!   to it by id and carries neither.
//! - **Commands as display terminals**, in the convention the Claude
//!   adapter also uses, when the client advertises
//!   `clientCapabilities._meta.terminal_output_delta`: `terminal_info` on
//!   the call, the output appended in `terminal_output_delta`, and
//!   `terminal_exit` (`exit_code`) at the end.
//! - **Subagents** are ordinary tool calls for a client that asks for no
//!   child sessions, with nothing that links their calls to it.

use coqo_acp_host::{
    AcpExtensions, ToolCallMeta, ToolCallReport, display_terminal, display_terminal_capabilities,
};
use coqo_agents::model::McpToolRef;
use serde_json::{Map, Value};

/// The adapter's marker of a call to an MCP server's tool.
const MCP_MARKER: &str = "is_mcp_tool_call";

/// The Codex adapter's extensions.
#[derive(Clone, Copy, Debug, Default)]
pub struct CodexExtensions;

impl AcpExtensions for CodexExtensions {
    /// Command output as a display terminal, streamed in chunks as it runs.
    fn client_capabilities_meta(&self) -> Option<Map<String, Value>> {
        Some(display_terminal_capabilities())
    }

    fn tool_call(&self, report: &ToolCallReport<'_>) -> ToolCallMeta {
        let Some(meta) = report.meta else {
            return ToolCallMeta::default();
        };
        let (terminal, output) = display_terminal(meta);
        let marked = meta.get(MCP_MARKER).and_then(Value::as_bool) == Some(true);
        ToolCallMeta {
            parent: None,
            terminal,
            output,
            mcp: marked.then(|| mcp_tool(report.raw_input?)).flatten(),
        }
    }
}

/// The server and tool in an MCP call's `rawInput`.
fn mcp_tool(raw_input: &Value) -> Option<McpToolRef> {
    let text = |key: &str| {
        raw_input
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    Some(McpToolRef {
        server: text("server")?,
        tool: text("tool")?,
    })
}

#[cfg(test)]
mod tests {
    use coqo_agents::model::{ToolExit, ToolOutputUpdate};
    use serde_json::json;

    use super::*;

    fn read(meta: Value, raw_input: Value) -> ToolCallMeta {
        CodexExtensions.tool_call(&ToolCallReport {
            meta: meta.as_object(),
            title: Some("coqo-editor: ask_question"),
            raw_input: (!raw_input.is_null()).then_some(&raw_input),
        })
    }

    #[test]
    fn asks_for_streamed_display_terminals() {
        let meta = CodexExtensions.client_capabilities_meta().unwrap();
        assert_eq!(meta["terminal_output"], true);
        assert_eq!(meta["terminal_output_delta"], true);
    }

    #[test]
    fn names_an_mcp_tool_from_the_marked_calls_raw_input() {
        let tool = |server: &str, tool: &str| {
            Some(McpToolRef {
                server: server.into(),
                tool: tool.into(),
            })
        };
        let marked = json!({"is_mcp_tool_call": true});
        assert_eq!(
            read(
                marked.clone(),
                json!({"server": "coqo-editor", "tool": "start_agent", "arguments": {}})
            )
            .mcp,
            tool("coqo-editor", "start_agent")
        );
        // A mod's tool keeps its `__`.
        assert_eq!(
            read(
                marked.clone(),
                json!({"server": "coqo-editor", "tool": "acme_x__deploys"})
            )
            .mcp,
            tool("coqo-editor", "acme_x__deploys")
        );
        // Never without the marker (a command's input may hold anything),
        // from the title, or from half a name.
        let unmarked = [json!({}), json!({"is_mcp_tool_call": false})];
        for meta in unmarked {
            assert_eq!(
                read(
                    meta,
                    json!({"server": "coqo-editor", "tool": "start_agent"})
                )
                .mcp,
                None
            );
        }
        for raw in [
            Value::Null,
            json!({}),
            json!({"server": "coqo-editor"}),
            json!({"server": "", "tool": "x"}),
            json!({"server": "s", "tool": 3}),
            json!("coqo-editor: start_agent"),
        ] {
            assert_eq!(read(marked.clone(), raw.clone()).mcp, None, "{raw}");
        }
        // No `_meta` at all: nothing.
        let none = CodexExtensions.tool_call(&ToolCallReport {
            meta: None,
            title: Some("coqo-editor: start_agent"),
            raw_input: Some(&json!({"server": "coqo-editor", "tool": "start_agent"})),
        });
        assert_eq!(none, ToolCallMeta::default());
    }

    #[test]
    fn reads_a_commands_terminal_its_output_and_its_exit() {
        let call = read(
            json!({"terminal_info": {"cwd": "/w", "terminal_id": "call_1"}}),
            json!({"command": "cargo build"}),
        );
        assert!(call.terminal);
        assert_eq!(call.output, None);
        let chunk = read(
            json!({"terminal_output_delta": {"terminal_id": "call_1", "data": "Compiling\n"}}),
            Value::Null,
        );
        assert_eq!(
            chunk.output,
            Some(ToolOutputUpdate {
                text: "Compiling\n".into(),
                replace: false,
                exit: None
            })
        );
        let end = read(
            json!({"terminal_exit": {"terminal_id": "call_1", "exit_code": 2, "signal": null}}),
            Value::Null,
        );
        assert_eq!(end.output.unwrap().exit, Some(ToolExit { code: Some(2) }));
    }
}
