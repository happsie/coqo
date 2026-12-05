// SPDX-License-Identifier: Apache-2.0

//! Adapter hook (Claude): the Claude Agent ACP adapter's `_meta` shapes,
//! read for the ACP host ([`AcpExtensions`]). Shared code only sees the
//! neutral result (a tool call's parent, its command output), so another
//! ACP agent gets the plain ACP behaviour (`docs/design/chat.md`, "Agent
//! neutrality").
//!
//! What adapter 0.113 sends (its `dist/tool-calls/renderer.js`,
//! `background.js`, `v1/background-work.js` and `sdk-to-acp.js`):
//!
//! - **Bash as a display terminal**, when the client advertises
//!   `clientCapabilities._meta.terminal_output_delta`: the tool call has
//!   `_meta.terminal_info` and `terminal` content named by the tool call id
//!   (not a client terminal, so the host drops that content). A command that
//!   runs longer than a few seconds streams its output in
//!   `_meta.terminal_output_delta` (appended) or `terminal_output` (the whole
//!   output again), and the result ends it with `_meta.terminal_exit`
//!   (`exit_code`, null when unknown).
//! - **A background command** (`run_in_background`): its result completes
//!   the tool call at once, but the terminal keeps running (no
//!   `terminal_exit`) until the command's task ends, when a later update
//!   brings the exit.
//! - **Subagents**: every report of a subagent's tool call carries
//!   `_meta.claudeCode.parentToolUseId`, the id of the Agent/Task call that
//!   started it (Coqo asks for no child sessions). The subagent's text and
//!   thinking are not sent; its report is the Agent call's result.
//! - **MCP tools**: `_meta.claudeCode.toolName` is Claude Code's name for
//!   the tool, `mcp__<server>__<tool>` for an MCP server's, which this
//!   splits into the neutral `ToolCall.mcp` (#1051). The adapter sends the
//!   `tool_call` before its permission request, whose tool call refers to
//!   it by id.

use coqo_acp_host::{AcpExtensions, ToolCallMeta};
use coqo_agents::model::{McpToolRef, ToolCallId, ToolExit, ToolOutputUpdate};
use serde_json::{Map, Value, json};

/// The Claude adapter's extensions.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClaudeExtensions;

impl AcpExtensions for ClaudeExtensions {
    /// Bash output as a display terminal, streamed in chunks as it runs.
    fn client_capabilities_meta(&self) -> Option<Map<String, Value>> {
        json!({"terminal_output": true, "terminal_output_delta": true})
            .as_object()
            .cloned()
    }

    fn tool_call_meta(&self, meta: &Map<String, Value>) -> ToolCallMeta {
        let code = meta.get("claudeCode");
        let mcp = code
            .and_then(|c| c.get("toolName"))
            .and_then(Value::as_str)
            .and_then(mcp_tool);
        let parent = code
            .and_then(|c| c.get("parentToolUseId"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(|id| ToolCallId(id.to_owned()));
        let data = |key: &str| {
            meta.get(key)
                .and_then(|o| o.get("data"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (text, replace) = match (data("terminal_output"), data("terminal_output_delta")) {
            (Some(whole), _) => (Some(whole), true),
            (None, Some(delta)) => (Some(delta), false),
            (None, None) => (None, false),
        };
        let exit = meta
            .get("terminal_exit")
            .filter(|e| e.is_object())
            .map(|e| ToolExit {
                code: e
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|c| i32::try_from(c).ok()),
            });
        let output = (text.is_some() || exit.is_some()).then(|| ToolOutputUpdate {
            text: text.unwrap_or_default(),
            replace,
            exit,
        });
        ToolCallMeta {
            parent,
            terminal: meta.get("terminal_info").is_some_and(Value::is_object),
            output,
            mcp,
        }
    }
}

/// Claude Code's name for an MCP server's tool, `mcp__<server>__<tool>`,
/// split at the first `__` after the server (a mod's tool on `coqo-editor`
/// keeps its own `__`: `mcp__coqo-editor__acme_x__deploys`).
fn mcp_tool(name: &str) -> Option<McpToolRef> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then(|| McpToolRef {
        server: server.to_owned(),
        tool: tool.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(meta: Value) -> ToolCallMeta {
        ClaudeExtensions.tool_call_meta(meta.as_object().unwrap())
    }

    #[test]
    fn asks_for_streamed_display_terminals() {
        let meta = ClaudeExtensions.client_capabilities_meta().unwrap();
        assert_eq!(meta["terminal_output"], true);
        assert_eq!(meta["terminal_output_delta"], true);
    }

    #[test]
    fn reads_a_bash_calls_terminal_its_output_and_its_exit() {
        let call = read(json!({
            "claudeCode": {"toolName": "Bash"},
            "terminal_info": {"terminal_id": "toolu_1"}
        }));
        assert!(call.terminal);
        assert_eq!(call.output, None);
        assert_eq!(call.parent, None);

        let chunk = read(json!({
            "terminal_output_delta": {"terminal_id": "toolu_1", "data": "Compiling\n"}
        }));
        assert_eq!(
            chunk.output,
            Some(ToolOutputUpdate {
                text: "Compiling\n".into(),
                replace: false,
                exit: None
            })
        );

        let whole = read(json!({
            "terminal_output": {"terminal_id": "toolu_1", "data": "all of it"}
        }));
        assert!(whole.output.as_ref().unwrap().replace);

        let exit = read(json!({
            "claudeCode": {"toolName": "Bash"},
            "terminal_exit": {"terminal_id": "toolu_1", "exit_code": 101, "signal": null}
        }));
        assert_eq!(
            exit.output.unwrap().exit,
            Some(ToolExit { code: Some(101) })
        );
        // A background command's terminal ends with no code.
        let unknown = read(json!({
            "terminal_exit": {"terminal_id": "toolu_1", "exit_code": null, "signal": null}
        }));
        assert_eq!(unknown.output.unwrap().exit, Some(ToolExit { code: None }));
    }

    #[test]
    fn reads_a_subagents_parent_tool_call() {
        let child = read(json!({
            "claudeCode": {"toolName": "Read", "parentToolUseId": "toolu_task"}
        }));
        assert_eq!(child.parent, Some(ToolCallId("toolu_task".into())));
        assert_eq!(
            read(json!({"claudeCode": {"parentToolUseId": ""}})).parent,
            None
        );
    }

    #[test]
    fn splits_claude_codes_mcp_tool_names() {
        let mcp = |name: &str| read(json!({"claudeCode": {"toolName": name}})).mcp;
        let tool = |server: &str, tool: &str| {
            Some(McpToolRef {
                server: server.into(),
                tool: tool.into(),
            })
        };
        assert_eq!(
            mcp("mcp__coqo-editor__start_agent"),
            tool("coqo-editor", "start_agent")
        );
        assert_eq!(
            mcp("mcp__coqo-editor__acme_x__list_projects"),
            tool("coqo-editor", "acme_x__list_projects")
        );
        assert_eq!(mcp("mcp__github__get_issue"), tool("github", "get_issue"));
        for name in [
            "Read",
            "Bash",
            "mcp__",
            "mcp__coqo-editor",
            "mcp____x",
            "mcp__s__",
        ] {
            assert_eq!(mcp(name), None, "{name}");
        }
    }

    #[test]
    fn other_meta_says_nothing() {
        assert_eq!(
            read(json!({"something": {"else": 1}})),
            ToolCallMeta::default()
        );
        assert_eq!(
            read(json!({"terminal_info": "not an object"})),
            ToolCallMeta::default()
        );
    }
}
