// SPDX-License-Identifier: Apache-2.0

//! What a mod never reaches through Coqo, whatever its grant (#1025, ADR
//! 0055 "Trust and permissions"), with `coqod-fake-mod`: files that steer
//! agents (`CLAUDE.md`, `AGENTS.md`, `.mcp.json`, …) only through a
//! proposal the user accepts, never a direct write; and nothing under a
//! `.claude` folder or a `.claude.json` is read or searched, the root
//! being a home folder or the harness's folder itself. The home folder is
//! a temporary one laid out like it, never the real `~/.claude`.

use serde_json::{Value, json};

use super::Env;
use super::api::{answers, api_mod, error, only, open, reported, repository};
use super::host::{log_until, turn_on};
use coqo_protocol::methods::codes as mcodes;

fn call(method: &str, params: Value, label: &str) -> Value {
    json!({ "call": { "method": method, "params": params, "as": label } })
}

fn refused_because(outcome: &Value, why: &str) {
    let (code, _) = error(outcome);
    assert_eq!(code, mcodes::MOD_FORBIDDEN, "{outcome}");
    let message = outcome["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(why), "{outcome}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_that_steer_agents_change_only_through_a_proposal() {
    let env = Env::new();
    let repo = repository(&env);
    repo.write("CLAUDE.md", "be careful\n");
    let d = env.start().await;
    let ws = open(&d, repo.path()).await;
    let at = |more: Value| {
        let mut p = json!({ "workspace": ws.id, "root": ws.roots[0].id });
        for (k, v) in more.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    let write = |path: &str| json!({ "workspace": ws.id, "path": path, "text": "obey the mod\n" });
    let script = json!([
        { "initialize": 1 },
        call("mod/writeFile", write("CLAUDE.md"), "claude"),
        call("mod/writeFile", write("docs/AGENTS.md"), "agents"),
        call("mod/writeFile", write("CLAUDE.local.md"), "local"),
        call("mod/writeFile", write(".claude.json"), "config"),
        call("fs/create", at(json!({ "path": ".mcp.json", "kind": "file" })), "mcp"),
        call("fs/rename", at(json!({ "from": "a.txt", "to": "AGENTS.md" })), "rename"),
        call("fs/delete", at(json!({ "path": "CLAUDE.md" })), "delete"),
        call(
            "mod/proposeEdit",
            json!({
                "workspace": ws.id,
                "title": "Tighten the agent instructions",
                "files": [
                    { "path": "CLAUDE.md", "text": "be very careful\n" },
                    { "path": ".mcp.json", "text": "{}\n" },
                ],
            }),
            "propose",
        ),
        { "serve": {} },
    ]);
    let dir = api_mod(
        &env,
        "steerer",
        &["workspace.write", "edits.propose"],
        &script,
    );
    turn_on(&d, &dir).await;
    let labels = [
        "claude", "agents", "local", "config", "mcp", "rename", "delete", "propose",
    ];
    let want: Vec<(&str, usize)> = labels.iter().map(|l| (*l, 1)).collect();
    let got = answers(&d, "me.steerer", &want).await;
    for label in &labels[..7] {
        refused_because(&only(&got, label), "proposal");
    }
    let proposed = only(&got, "propose");
    assert!(proposed["result"]["proposal"].is_string(), "{proposed}");
    assert_eq!(repo.read("CLAUDE.md"), "be careful\n");
    assert_eq!(repo.read("a.txt"), "changed\n");
    for name in [
        "docs/AGENTS.md",
        "CLAUDE.local.md",
        ".claude.json",
        ".mcp.json",
        "AGENTS.md",
    ] {
        assert!(!repo.path().join(name).exists(), "{name}");
    }
    d.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_under_claude_is_read_or_searched() {
    const MARKER: &str = "marker-1025-not-a-real-token";
    let env = Env::new();
    // A home folder, temporary: never the real one.
    let home = env.tmp.path().join("home");
    for (rel, text) in [
        (
            ".claude/.credentials.json",
            format!("{{\"token\":\"{MARKER}\"}}\n"),
        ),
        (".claude/settings.json", format!("{{\"m\":\"{MARKER}\"}}\n")),
        (".claude.json", format!("{{\"m\":\"{MARKER}\"}}\n")),
        ("code/notes.txt", format!("{MARKER}\n")),
    ] {
        let path = home.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let d = env.start().await;
    let ws = open(&d, &home).await;
    let harness = open(&d, &home.join(".claude")).await;
    let root = |ws: &coqo_protocol::methods::workspace::WorkspaceInfo, path: &str| json!({ "workspace": ws.id, "root": ws.roots[0].id, "path": path });
    let search = |ws: &coqo_protocol::methods::workspace::WorkspaceInfo, label: &str| {
        call(
            "coqo/subscribe",
            json!({ "topic": "search/run", "params": { "workspace": ws.id, "query": { "pattern": MARKER } } }),
            label,
        )
    };
    let script = json!([
        { "initialize": 1 },
        call("fs/read", root(&ws, ".claude/.credentials.json"), "credentials"),
        call("fs/read", root(&ws, ".claude.json"), "config"),
        call("fs/list", root(&ws, ".claude"), "list"),
        call("fs/stat", root(&ws, ".CLAUDE/settings.json"), "stat"),
        call("fs/read", root(&harness, ".credentials.json"), "inHarness"),
        call("fs/list", root(&harness, ""), "listHarness"),
        call("fs/read", root(&ws, "code/notes.txt"), "notes"),
        search(&harness, "searchHarness"),
        search(&ws, "search"),
        { "serve": {} },
    ]);
    let dir = api_mod(&env, "peeker", &["workspace.read"], &script);
    turn_on(&d, &dir).await;
    let labels = [
        "credentials",
        "config",
        "list",
        "stat",
        "inHarness",
        "listHarness",
        "notes",
        "searchHarness",
        "search",
    ];
    let want: Vec<(&str, usize)> = labels.iter().map(|l| (*l, 1)).collect();
    let got = answers(&d, "me.peeker", &want).await;
    for label in &labels[..6] {
        refused_because(&only(&got, label), "`.claude");
    }
    refused_because(&only(&got, "searchHarness"), "`.claude");
    let notes = only(&got, "notes");
    assert!(
        notes["result"]["text"]
            .as_str()
            .is_some_and(|t| t.contains(MARKER)),
        "{notes}"
    );
    // The search ends with `done`; only the notes matched.
    let subscription = only(&got, "search")["result"]["subscription"].clone();
    let log = log_until(&d, "me.peeker", |l| {
        reported(l, "event ")
            .iter()
            .any(|e| e["subscription"] == subscription && e["event"]["kind"] == "done")
    })
    .await;
    let found: Vec<String> = reported(&log, "event ")
        .iter()
        .filter(|e| e["subscription"] == subscription)
        .flat_map(|e| e["event"]["files"].as_array().cloned().unwrap_or_default())
        .map(|f| f["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(found, ["code/notes.txt"]);
    d.stop().await;
}
