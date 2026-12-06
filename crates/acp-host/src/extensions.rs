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

use coqo_agents::model::{McpToolRef, ToolCallId, ToolExit, ToolOutputUpdate};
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

/// A tool call as the agent reported it (a `tool_call`, a
/// `tool_call_update` or a permission request's tool call), for
/// [`AcpExtensions::tool_call`]: the parts an adapter may say something of
/// its own in.
#[derive(Clone, Copy, Debug, Default)]
pub struct ToolCallReport<'a> {
    /// The report's `_meta`.
    pub meta: Option<&'a Map<String, Value>>,
    /// Its title, if the report has one.
    pub title: Option<&'a str>,
    /// Its `rawInput`, if the report has one.
    pub raw_input: Option<&'a Value>,
}

/// The client-capability `_meta` that asks an adapter for display
/// terminals: a command's output on its tool call, appended as it runs
/// (`terminal_output_delta`) or whole (`terminal_output`). The Claude and
/// the Codex adapter share the convention (it began in Zed).
pub fn display_terminal_capabilities() -> Map<String, Value> {
    let mut meta = Map::new();
    meta.insert("terminal_output".into(), Value::Bool(true));
    meta.insert("terminal_output_delta".into(), Value::Bool(true));
    meta
}

/// What a tool call report's `_meta` says of its display terminal, in the
/// convention of [`display_terminal_capabilities`]: whether the call shows
/// one (`terminal_info`), and a change to its output: `terminal_output`
/// (all of it again), `terminal_output_delta` (more of it) and
/// `terminal_exit` (`exit_code`, null when unknown).
pub fn display_terminal(meta: &Map<String, Value>) -> (bool, Option<ToolOutputUpdate>) {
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
    (
        meta.get("terminal_info").is_some_and(Value::is_object),
        output,
    )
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

    /// What a tool call report says, for an adapter that says some of it
    /// outside `_meta` (the Codex adapter names an MCP tool in `rawInput`).
    /// The host calls this one; by default it is
    /// [`tool_call_meta`](Self::tool_call_meta) of the report's `_meta`.
    fn tool_call(&self, report: &ToolCallReport<'_>) -> ToolCallMeta {
        report
            .meta
            .map(|meta| self.tool_call_meta(meta))
            .unwrap_or_default()
    }
}

/// Plain ACP: no extensions.
#[derive(Clone, Copy, Debug, Default)]
pub struct AcpStandard;

impl AcpExtensions for AcpStandard {}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn terminal(meta: Value) -> (bool, Option<ToolOutputUpdate>) {
        display_terminal(meta.as_object().unwrap())
    }

    #[test]
    fn reads_a_display_terminal_its_output_and_its_exit() {
        assert_eq!(
            terminal(json!({"terminal_info": {"terminal_id": "c1"}})),
            (true, None)
        );
        assert_eq!(terminal(json!({"terminal_info": "no"})), (false, None));
        let (shown, chunk) =
            terminal(json!({"terminal_output_delta": {"terminal_id": "c1", "data": "a\n"}}));
        assert!(!shown);
        assert_eq!(
            chunk,
            Some(ToolOutputUpdate {
                text: "a\n".into(),
                replace: false,
                exit: None
            })
        );
        let (_, whole) = terminal(json!({"terminal_output": {"data": "all"}}));
        assert!(whole.unwrap().replace);
        let (_, end) = terminal(json!({"terminal_exit": {"exit_code": 101, "signal": null}}));
        assert_eq!(end.unwrap().exit, Some(ToolExit { code: Some(101) }));
        let (_, unknown) = terminal(json!({"terminal_exit": {"exit_code": null}}));
        assert_eq!(unknown.unwrap().exit, Some(ToolExit { code: None }));
        assert_eq!(terminal(json!({"other": 1})), (false, None));
    }

    #[test]
    fn the_host_reads_a_report_through_its_meta_by_default() {
        #[derive(Debug)]
        struct Parent;
        impl AcpExtensions for Parent {
            fn tool_call_meta(&self, meta: &Map<String, Value>) -> ToolCallMeta {
                ToolCallMeta {
                    terminal: meta.contains_key("t"),
                    ..ToolCallMeta::default()
                }
            }
        }
        let meta = json!({"t": 1});
        let report = ToolCallReport {
            meta: meta.as_object(),
            ..ToolCallReport::default()
        };
        assert!(Parent.tool_call(&report).terminal);
        assert_eq!(
            Parent.tool_call(&ToolCallReport::default()),
            ToolCallMeta::default()
        );
        assert_eq!(AcpStandard.tool_call(&report), ToolCallMeta::default());
    }
}
