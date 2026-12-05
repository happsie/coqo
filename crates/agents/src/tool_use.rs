// SPDX-License-Identifier: Apache-2.0

//! Tool-use stats (#216): how often a session's agent called each tool,
//! grouped into Coqo's core `coqo-editor` tools, mod tools, other MCP
//! servers' tools and the agent's own tools. Counted from live tool calls
//! (one per tool call id, replays excluded) into
//! [`SessionInfo::tool_use`](coqo_protocol::methods::agents::SessionInfo),
//! which is saved with the session.

use coqo_protocol::methods::agents::{ToolCall, ToolGroup, ToolKind, ToolUse};
use coqo_protocol::methods::mcp::{CORE_TOOLS, EDITOR_SERVER};

/// The name and group a tool call counts under.
///
/// - a `coqo-editor` tool (its provider says so, `ToolCall.mcp`): the
///   tool's own name, [`ToolGroup::Coqo`] for a [`CORE_TOOLS`] name, else
///   [`ToolGroup::Mod`];
/// - another server's tool: the agent's name for it, else
///   `<server>/<tool>`, [`ToolGroup::Mcp`];
/// - any other name: the name, [`ToolGroup::Agent`];
/// - no name: the kind (`edit`), [`ToolGroup::Agent`].
///
/// An agent whose provider doesn't say which MCP tool a call is to counts
/// its MCP tools as its own: shared code never reads a tool name's shape
/// (#1051).
pub(crate) fn classify(call: &ToolCall) -> (String, ToolGroup) {
    if let Some(mcp) = &call.mcp {
        if mcp.server == EDITOR_SERVER {
            let group = if CORE_TOOLS.contains(&mcp.tool.as_str()) {
                ToolGroup::Coqo
            } else {
                ToolGroup::Mod
            };
            return (mcp.tool.clone(), group);
        }
        let name = call
            .name
            .clone()
            .unwrap_or_else(|| format!("{}/{}", mcp.server, mcp.tool));
        return (name, ToolGroup::Mcp);
    }
    match &call.name {
        Some(name) => (name.clone(), ToolGroup::Agent),
        None => (kind_name(call.kind).to_owned(), ToolGroup::Agent),
    }
}

fn kind_name(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Delete => "delete",
        ToolKind::Move => "move",
        ToolKind::Search => "search",
        ToolKind::Execute => "execute",
        ToolKind::Think => "think",
        ToolKind::Fetch => "fetch",
        ToolKind::SwitchMode => "switch_mode",
        ToolKind::Other => "other",
    }
}

/// Counts one call of `name` ([`classify`]) in `stats`: one more for it,
/// or a new entry at the end.
pub(crate) fn count(stats: &mut Vec<ToolUse>, name: String, group: ToolGroup) {
    match stats
        .iter_mut()
        .find(|u| u.name == name && u.group == group)
    {
        Some(u) => u.count += 1,
        None => stats.push(ToolUse {
            name,
            group,
            count: 1,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coqo_protocol::methods::agents::{McpToolRef, ToolCallId, ToolCallStatus};

    fn call(name: Option<&str>, title: &str, kind: ToolKind) -> ToolCall {
        ToolCall {
            id: ToolCallId("t".into()),
            title: title.into(),
            name: name.map(str::to_owned),
            kind,
            status: ToolCallStatus::Pending,
            ..Default::default()
        }
    }

    /// A call to `server`'s `tool`, as its provider names it.
    fn mcp(server: &str, tool: &str, name: Option<&str>) -> ToolCall {
        ToolCall {
            mcp: Some(McpToolRef {
                server: server.into(),
                tool: tool.into(),
            }),
            ..call(name, "title", ToolKind::Other)
        }
    }

    #[test]
    fn classifies_core_mod_mcp_and_agent_tools() {
        let editor = |tool: &str| classify(&mcp(EDITOR_SERVER, tool, Some("the agent's name")));
        assert_eq!(
            editor("ask_question"),
            ("ask_question".into(), ToolGroup::Coqo)
        );
        for core in CORE_TOOLS {
            assert_eq!(editor(core).1, ToolGroup::Coqo);
        }
        assert_eq!(editor("maven_test"), ("maven_test".into(), ToolGroup::Mod));
        assert_eq!(
            classify(&mcp("github", "get_issue", Some("gh.get_issue"))),
            ("gh.get_issue".into(), ToolGroup::Mcp)
        );
        assert_eq!(
            classify(&mcp("github", "get_issue", None)),
            ("github/get_issue".into(), ToolGroup::Mcp)
        );
        let named = |n: &str| classify(&call(Some(n), "title", ToolKind::Other));
        assert_eq!(named("Read"), ("Read".into(), ToolGroup::Agent));
        // Without the provider saying, a name or title never makes it an
        // MCP tool.
        let full = format!("{EDITOR_SERVER}__set_status");
        assert_eq!(named(&full), (full.clone(), ToolGroup::Agent));
        assert_eq!(
            classify(&call(None, &full, ToolKind::Other)),
            ("other".into(), ToolGroup::Agent)
        );
        assert_eq!(
            classify(&call(None, "Write a.txt", ToolKind::Edit)),
            ("edit".into(), ToolGroup::Agent)
        );
    }

    #[test]
    fn counts_in_order_of_first_use() {
        let mut stats = Vec::new();
        for c in [
            mcp(EDITOR_SERVER, "set_status", None),
            call(Some("Read"), "", ToolKind::Read),
            mcp(EDITOR_SERVER, "set_status", None),
            mcp(EDITOR_SERVER, "editor_context", None),
            call(Some("Read"), "", ToolKind::Read),
            mcp(EDITOR_SERVER, "set_status", None),
        ] {
            let (name, group) = classify(&c);
            count(&mut stats, name, group);
        }
        let got: Vec<_> = stats
            .iter()
            .map(|u| (u.name.as_str(), u.group, u.count))
            .collect();
        assert_eq!(
            got,
            [
                ("set_status", ToolGroup::Coqo, 3),
                ("Read", ToolGroup::Agent, 2),
                ("editor_context", ToolGroup::Coqo, 1),
            ]
        );
    }
}
