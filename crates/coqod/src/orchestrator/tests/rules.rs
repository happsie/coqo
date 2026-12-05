// SPDX-License-Identifier: Apache-2.0

//! The orchestration rules live in the tool descriptions, so any ACP agent
//! gets them (#1057, ADR 0057 "Agent neutrality"). A later edit must not
//! drop them.

use super::*;

#[tokio::test]
async fn each_tool_description_names_its_rule() {
    let t = team().await;
    let tools = t
        .home
        .client
        .request::<mcpm::Tools>(ToolsParams {
            workspace: t.home.workspace.id.clone(),
        })
        .await
        .unwrap()
        .tools;
    let description = |name: &str| {
        tools
            .iter()
            .find(|t| t.name == name)
            .unwrap_or_else(|| panic!("no tool {name}"))
            .description
            .clone()
    };
    let rules: [(&str, &[&str]); 7] = [
        ("list_projects", &["before you create a worktree"]),
        ("list_agents", &["never yours"]),
        ("agent_status", &["settled", "Don't poll"]),
        ("create_worktree", &["One worktree per independent task"]),
        ("remove_worktree", &["only after its work is merged"]),
        (
            "send_to_agent",
            &[
                "questions or reviews",
                "only when the user asks",
                "never with force",
                "stop on conflicts",
            ],
        ),
        ("await_agent", &["as a prompt", "don't poll"]),
    ];
    for (tool, phrases) in rules {
        let text = description(tool);
        for phrase in phrases {
            assert!(text.contains(phrase), "{tool} lacks {phrase:?}: {text}");
        }
    }
}
