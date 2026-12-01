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

use coqo_acp_host::{AcpExtensions, ToolCallMeta};
use coqo_agents::model::{ToolCallId, ToolExit, ToolOutputUpdate};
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
        let parent = meta
            .get("claudeCode")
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
        }
    }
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
