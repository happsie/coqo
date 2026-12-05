// SPDX-License-Identifier: Apache-2.0

//! Mods' tools for agents (#934, ADR 0055 "UI integration"): a running
//! mod's manifest tools are offered through `mcp/tools` as
//! `<id with dots as _>__<name>` with the mod as provider; `mcp/call` goes
//! to the mod as `tool/call` with the agent's workspace (and never its
//! session); an `isError` answer, an error and a timeout are tool errors;
//! the tools leave when the mod stops, and bridges hear `mcp/toolsChanged`.

use coqo_protocol::methods::mcp::{self as mcpm, ToolInfo, ToolsParams};

use super::devtools::{Agent, open};
use super::host::{log_until, turn_on};
use super::*;

/// A mod with a status item and five tools, each answered its own way by
/// [`TOOLS_SCRIPT`].
pub(super) const TOOLS_MANIFEST: &str = r#"
api = 1
id = "me.tools"
name = "Tools"
version = "0.1.0"
run = ["coqod-fake-mod", "script.json"]

[[status_items]]
id = "count"
side = "start"
order = 5

[[tools]]
name = "list_notes"
description = "List the notes."
input_schema = { type = "object", properties = { limit = { type = "integer", minimum = 1 } } }

[[tools]]
name = "broken"
description = "Answers that it failed."
input_schema = { type = "object" }

[[tools]]
name = "fails"
description = "Answers with a JSON-RPC error."
input_schema = { type = "object" }

[[tools]]
name = "slow"
description = "Never answers."
input_schema = { type = "object" }

[[tools]]
name = "hide"
description = "Hides the status item."
input_schema = { type = "object" }
"#;

/// The script [`TOOLS_MANIFEST`]'s mod runs: the `tools` step's answers.
pub(super) fn tools_script(before: Vec<Value>) -> Value {
    let mut steps = vec![json!({ "initialize": 1 })];
    steps.extend(before);
    steps.push(json!({ "tools": {
        "answers": {
            "list_notes": { "text": "2 notes", "json": { "notes": ["a", "b"] } },
            "broken": { "text": "no such note", "isError": true },
            "hide": { "text": "hidden" },
        },
        "errors": { "fails": "the notes are locked" },
        "silent": ["slow"],
        "notifyOn": {
            "list_notes": [{ "method": "status/set", "params": { "item": "count", "text": "2 notes" } }],
            "hide": [{ "method": "status/set", "params": { "item": "count", "text": "" } }],
        },
    } }));
    Value::Array(steps)
}

/// A folder `name` with [`TOOLS_MANIFEST`] and `script`.
pub(super) fn tools_mod(env: &Env, script: &Value) -> PathBuf {
    let dir = env.mod_folder("tools", TOOLS_MANIFEST);
    std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
    dir
}

/// The agent's tools.
async fn tools(agent: &Agent) -> Vec<ToolInfo> {
    agent
        .client
        .request::<mcpm::Tools>(ToolsParams {
            workspace: agent.workspace.id.clone(),
        })
        .await
        .unwrap()
        .tools
}

/// Wait on `mcp/toolsChanged` until `done` holds for the agent's tools.
async fn tools_until(
    agent: &Agent,
    changes: &mut coqo_protocol::Subscription<mcpm::ToolsChanged>,
    done: impl Fn(&[ToolInfo]) -> bool,
) -> Vec<ToolInfo> {
    loop {
        let now = tools(agent).await;
        if done(&now) {
            return now;
        }
        let Ok(next) = tokio::time::timeout(TIMEOUT, changes.next()).await else {
            panic!("the tools never got there: {now:#?}");
        };
        next.expect("the subscription is open").unwrap();
    }
}

fn has(tools: &[ToolInfo], name: &str) -> bool {
    tools.iter().any(|t| t.name == name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_running_mods_tools_are_offered_called_and_withdrawn() {
    let env = Env::new();
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let mut config = test_host();
    config.tool_timeout = Duration::from_millis(200);
    let d = env.start_with(config).await;
    let agent = Agent::connect(&d, open(&d, &project).await).await;
    let mut changes = agent
        .client
        .subscribe::<mcpm::ToolsChanged>(
            ToolsParams {
                workspace: agent.workspace.id.clone(),
            },
            None,
        )
        .await
        .unwrap();
    let dir = tools_mod(&env, &tools_script(vec![]));

    // Installed and off: nothing offered.
    let info = d.install(&dir, false, None).await.unwrap();
    assert!(!has(&tools(&agent).await, "me_tools__list_notes"));

    // On: every tool, named after the mod, with the manifest's words.
    d.enable("me.tools", &hash_of(&info)).await.unwrap();
    let offered = tools_until(&agent, &mut changes, |t| has(t, "me_tools__list_notes")).await;
    let mine: Vec<&ToolInfo> = offered
        .iter()
        .filter(|t| t.provider == "me.tools")
        .collect();
    let mut names: Vec<&str> = mine.iter().map(|t| t.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "me_tools__broken",
            "me_tools__fails",
            "me_tools__hide",
            "me_tools__list_notes",
            "me_tools__slow"
        ]
    );
    let list = mine
        .iter()
        .find(|t| t.name == "me_tools__list_notes")
        .unwrap();
    assert_eq!(list.description, "List the notes.");
    assert_eq!(
        Value::Object(list.input_schema.clone()),
        json!({ "type": "object", "properties": { "limit": { "type": "integer", "minimum": 1 } } })
    );
    assert!(!list.read_only);

    // A call reaches the mod with the agent's workspace, not its session.
    let (text, structured) = agent
        .ok("me_tools__list_notes", json!({ "limit": 2 }))
        .await;
    assert_eq!(text, "2 notes");
    assert_eq!(structured, json!({ "notes": ["a", "b"] }));
    let lines = log_until(&d, "me.tools", |lines| {
        lines.iter().any(|l| l.text.starts_with("got tool/call "))
    })
    .await;
    let heard = lines
        .iter()
        .find_map(|l| l.text.strip_prefix("got tool/call "))
        .unwrap();
    let heard: Value = serde_json::from_str(heard).unwrap();
    assert_eq!(
        heard,
        json!({ "tool": "list_notes", "workspace": agent.workspace.id.0, "args": { "limit": 2 } })
    );

    // Arguments are checked against the manifest's schema first.
    let text = agent
        .refused("me_tools__list_notes", json!({ "limit": 0 }))
        .await;
    assert!(text.starts_with("invalid arguments: "), "{text}");
    // `isError`, an error and no answer in time are tool errors.
    assert_eq!(
        agent.refused("me_tools__broken", json!({})).await,
        "no such note"
    );
    let text = agent.refused("me_tools__fails", json!({})).await;
    assert!(text.contains("the notes are locked"), "{text}");
    let text = agent.refused("me_tools__slow", json!({})).await;
    assert!(text.contains("didn't answer within 200 ms"), "{text}");
    log_until(&d, "me.tools", |lines| {
        lines
            .iter()
            .any(|l| l.text == "Its tool `slow` didn't answer within 200 ms")
    })
    .await;

    // Off: the tools go, and bridges hear it.
    d.disable("me.tools").await.unwrap();
    tools_until(&agent, &mut changes, |t| !has(t, "me_tools__list_notes")).await;
    let gone = agent
        .client
        .request::<mcpm::Call>(mcpm::CallParams {
            workspace: agent.workspace.id.clone(),
            session: "s-1".into(),
            name: "me_tools__list_notes".into(),
            arguments: serde_json::Map::new(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        gone.rpc().map(|e| e.code),
        Some(coqo_protocol::methods::codes::UNKNOWN_TOOL)
    );

    // On again, then removed: back, then gone for good.
    d.enable("me.tools", &hash_of(&info)).await.unwrap();
    tools_until(&agent, &mut changes, |t| has(t, "me_tools__list_notes")).await;
    d.remove("me.tools", false).await.unwrap();
    tools_until(&agent, &mut changes, |t| !has(t, "me_tools__list_notes")).await;
    d.stop().await;
}

/// A tool whose name for agents would be over 64 characters isn't offered,
/// and the mod's log says why; its other tools are.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_name_too_long_for_agents_is_left_out_and_logged() {
    let env = Env::new();
    let project = env.tmp.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    let d = env.start().await;
    let agent = Agent::connect(&d, open(&d, &project).await).await;
    let mut changes = agent
        .client
        .subscribe::<mcpm::ToolsChanged>(
            ToolsParams {
                workspace: agent.workspace.id.clone(),
            },
            None,
        )
        .await
        .unwrap();
    let id = "me.a-rather-long-mod-identifier";
    let long = "a_tool_with_a_name_of_forty_characters_x";
    let manifest = TOOLS_MANIFEST
        .replace("me.tools", id)
        .replace("name = \"broken\"", &format!("name = \"{long}\""));
    let dir = env.mod_folder("long", &manifest);
    std::fs::write(dir.join("script.json"), tools_script(vec![]).to_string()).unwrap();
    turn_on(&d, &dir).await;
    let prefix = "me_a-rather-long-mod-identifier__";
    let offered = tools_until(&agent, &mut changes, |t| {
        has(t, &format!("{prefix}list_notes"))
    })
    .await;
    assert!(
        !offered.iter().any(|t| t.name.ends_with(long)),
        "{offered:#?}"
    );
    let full = format!("{prefix}{long}");
    assert!(full.len() > 64);
    log_until(&d, id, |lines| {
        lines.iter().any(|l| {
            l.text
                == format!(
                    "Its tool `{long}` isn't offered to agents: the name they would see, \
                     `{full}`, is over 64 characters"
                )
        })
    })
    .await;
    d.stop().await;
}
