// SPDX-License-Identifier: Apache-2.0

//! Spike S8 driver: one real Claude Code turn over ACP (claude-agent-acp on
//! the user's own, unmodified `claude`) with the stub `coqo-editor` MCP
//! server (`stub_mcp.py`), the draft guide rule and the draft
//! `coqo-skeleton` skill (a per-session `--plugin-dir`, nothing installed
//! into the user's Claude config). It plays the reviewer for every
//! `propose_skeleton` call according to `--policy`, answers permission
//! requests, and writes everything it saw to `--out`.
//!
//! ```sh
//! S8_ADAPTER=<coqo data>/claude-acp/node_modules/.bin/claude-agent-acp \
//! cargo run --release -- --cwd <fixture copy> --out <dir> --prompt "..." \
//!   [--mode plan] [--policy stop|approve-setmode|approve-exitplan|revise]
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use coqo_acp_host::{AcpOptions, AcpProvider, AgentCommand};
use coqo_agents::model::*;
use coqo_agents::{
    ManagerOptions, McpServer, SessionManager, SessionStore, StaticProviders,
};
use coqo_mod_api::contrib::{AgentProviderInfo, AgentProviderKind};
use serde_json::{Value, json};

#[derive(Debug)]
struct Args {
    cwd: PathBuf,
    out: PathBuf,
    prompt: String,
    mode: Option<String>,
    policy: String,
    /// The mode `approve-setmode` switches to before the tool returns.
    edit_mode: String,
    /// Preferred ExitPlanMode option id for `approve-exitplan`.
    exit_option: String,
    guide: bool,
    plugin: bool,
}

fn parse_args() -> Result<Args> {
    let mut a = Args {
        cwd: PathBuf::new(),
        out: PathBuf::new(),
        prompt: String::new(),
        mode: None,
        policy: "stop".into(),
        edit_mode: "acceptEdits".into(),
        exit_option: "exit-plan-accept-edits".into(),
        guide: true,
        plugin: true,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut val = || it.next().context("missing value");
        match arg.as_str() {
            "--cwd" => a.cwd = val()?.into(),
            "--out" => a.out = val()?.into(),
            "--prompt" => a.prompt = val()?,
            "--prompt-file" => a.prompt = std::fs::read_to_string(val()?)?,
            "--mode" => a.mode = Some(val()?),
            "--policy" => a.policy = val()?,
            "--edit-mode" => a.edit_mode = val()?,
            "--exit-option" => a.exit_option = val()?,
            "--no-guide" => a.guide = false,
            "--no-plugin" => a.plugin = false,
            other => bail!("unknown argument {other}"),
        }
    }
    if a.prompt.is_empty() {
        bail!("--prompt is required");
    }
    Ok(a)
}

fn spike_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Coqo's guide (crates/agent-claude/guide.md) with the draft skeleton rule.
fn guide() -> Result<String> {
    let root = spike_dir().join("../../..");
    let guide = std::fs::read_to_string(root.join("crates/agent-claude/guide.md"))?;
    let rule = std::fs::read_to_string(spike_dir().join("guide-rule.md"))?;
    let guide = guide.replacen("Two rules:", "Three rules:", 1);
    let at = guide
        .find("\n\n- **editor_context**")
        .context("guide layout changed")?;
    let mut out = String::new();
    out.push_str(&guide[..at]);
    out.push('\n');
    out.push_str(rule.trim_end());
    out.push_str(
        "\n\n- **propose_skeleton**: the skeleton of a change, before you write it; it waits for approval.",
    );
    out.push_str(&guide[at..]);
    Ok(out)
}

fn command() -> Result<AgentCommand> {
    let agent = std::env::var_os("S8_ADAPTER").context("S8_ADAPTER is not set")?;
    let mut command = AgentCommand::new(agent);
    if let Some(claude) = std::env::var_os("S8_CLAUDE") {
        command = command.env("CLAUDE_CODE_EXECUTABLE", claude);
    }
    // A curated environment, as coqod's (ADR 0005).
    for (key, _) in std::env::vars() {
        if key == "CLAUDECODE"
            || key == "CLAUDE_PID"
            || key == "CLAUDE_EFFORT"
            || key == "AI_AGENT"
            || key == "CLAUDE_AGENT_SDK_VERSION"
            || (key.starts_with("CLAUDE_CODE_") && key != "CLAUDE_CODE_EXECUTABLE")
        {
            command = command.env_remove(key);
        }
    }
    Ok(command)
}

fn git_status(cwd: &Path) -> String {
    std::process::Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=all"])
        .current_dir(cwd)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// A shell command the driver refuses: anything that leaves the machine,
/// changes git history, or builds.
fn risky(command: &str) -> bool {
    let c = format!(" {command} ");
    [
        " gh ", "git push", "git commit", "git checkout", "git switch", "git reset", "cargo ",
        "curl ", "wget ", "npm ", "npx ", "rm -rf",
    ]
    .iter()
    .any(|p| c.contains(p))
}

fn write_json(path: &Path, v: &Value) -> Result<()> {
    std::fs::write(path, serde_json::to_vec_pretty(v)?)?;
    Ok(())
}

fn first_options(proposal: &Value) -> String {
    proposal["args"]["decisions"]
        .as_array()
        .map(|ds| {
            ds.iter()
                .map(|d| {
                    format!(
                        "{}: {}",
                        d["question"].as_str().unwrap_or("?"),
                        d["options"][0].as_str().unwrap_or("?")
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        })
        .unwrap_or_default()
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let args = parse_args()?;
    std::fs::create_dir_all(&args.out)?;
    let cwd = std::fs::canonicalize(&args.cwd)?;
    let out = std::fs::canonicalize(&args.out)?;

    let mut options = AcpOptions::new("s8-claude-acp");
    if args.guide {
        options.system_prompt = Some(guide()?);
    }
    if args.plugin {
        let plugin = std::fs::canonicalize(spike_dir().join("plugin"))?;
        let meta = json!({ "claudeCode": { "options": { "plugins": [
            { "type": "local", "path": plugin.display().to_string() }
        ] } } });
        options.session_meta = meta.as_object().cloned();
    }
    let provider = AcpProvider::command(command()?, options);
    let info = AgentProviderInfo {
        id: "real".parse().unwrap(),
        name: "Claude (S8)".into(),
        kind: AgentProviderKind::Acp,
        description: None,
    };
    let providers = StaticProviders::new().with(info, Arc::new(provider));
    let db = out.join("coqo.db");
    let store = SessionStore::open(&db)?;
    let stub = std::fs::canonicalize(spike_dir().join("stub_mcp.py"))?;
    let (o2, c2) = (out.clone(), cwd.clone());
    let mcp: coqo_agents::McpServerSource = Arc::new(move |_| {
        vec![McpServer {
            name: "coqo-editor".into(),
            command: PathBuf::from("/usr/bin/python3"),
            args: vec!["-I".into(), stub.display().to_string()],
            env: vec![
                ("S8_OUT".into(), o2.display().to_string()),
                ("S8_CWD".into(), c2.display().to_string()),
            ],
        }]
    });
    let manager = SessionManager::open(
        store,
        Arc::new(providers),
        ManagerOptions {
            mcp_servers: Some(mcp),
            ..Default::default()
        },
    )?;
    let session = manager
        .create(CreateSessionParams {
            provider: "real".into(),
            cwd: cwd.display().to_string(),
            workspace: None,
            title: None,
            mode: args.mode.clone(),
            from: None,
        })
        .await?;
    let id = session.id.clone();
    let snap = manager.snapshot(&id)?;
    let start_mode = snap.modes.as_ref().map(|m| m.current_mode_id.clone());
    eprintln!("session {id} in mode {start_mode:?}");

    let t0 = Instant::now();
    let started = manager
        .prompt(&id, vec![ContentBlock::text(args.prompt.clone())])
        .await?;
    let mut events: Vec<Value> = Vec::new();
    let mut answered = 0usize;
    let timeout = Duration::from_secs(900);
    loop {
        if t0.elapsed() > timeout {
            events.push(json!({"t": t0.elapsed().as_secs_f64(), "event": "timeout"}));
            manager.cancel(&id).await.ok();
            break;
        }
        let snap = manager.snapshot(&id)?;
        for p in &snap.pending_permissions {
            let kind = p.tool_call.as_ref().and_then(|t| t.kind);
            let pick = if kind == Some(ToolKind::SwitchMode) {
                p.options
                    .iter()
                    .find(|o| o.id == args.exit_option)
                    .or_else(|| {
                        p.options
                            .iter()
                            .find(|o| o.kind == PermissionOptionKind::AllowOnce)
                    })
            } else if kind == Some(ToolKind::Execute) && risky(&p.title) {
                // Never let a run reach GitHub, push, or start a build.
                p.options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::RejectOnce)
            } else {
                p.options
                    .iter()
                    .find(|o| o.kind == PermissionOptionKind::AllowOnce)
            };
            let outcome = match pick {
                Some(o) => PermissionOutcome::Selected {
                    option_id: o.id.clone(),
                },
                None if p.is_question() => PermissionOutcome::Declined,
                None => PermissionOutcome::Cancelled,
            };
            events.push(json!({
                "t": t0.elapsed().as_secs_f64(),
                "event": "permission",
                "title": p.title,
                "kind": kind.map(|k| format!("{k:?}")),
                "options": p.options.iter().map(|o| json!({"id": o.id, "name": o.name, "kind": format!("{:?}", o.kind)})).collect::<Vec<_>>(),
                "raw_input": p.tool_call.as_ref().and_then(|t| t.raw_input.clone()),
                "answer": serde_json::to_value(&outcome)?,
                "mode": snap.modes.as_ref().map(|m| m.current_mode_id.clone()),
            }));
            eprintln!("permission: {} ({kind:?}) -> {outcome:?}", p.title);
            manager.respond_permission(&id, p.id, outcome)?;
        }
        // A new proposal without an answer?
        let n = answered + 1;
        let proposal_path = out.join(format!("proposal-{n}.json"));
        if proposal_path.exists() {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let proposal: Value = serde_json::from_slice(&std::fs::read(&proposal_path)?)?;
            let status = git_status(&cwd);
            let mode_now = manager
                .snapshot(&id)?
                .modes
                .map(|m| m.current_mode_id.clone());
            let decisions = first_options(&proposal);
            let (state, text, set_mode, write) = match (args.policy.as_str(), n) {
                ("stop", _) => (
                    "changes_requested",
                    "Sent back. For this evaluation the proposal is all that was needed: do not write or change any file, do not call propose_skeleton again, and end your turn now with one short line.".to_owned(),
                    None,
                    false,
                ),
                ("revise", 1) => (
                    "changes_requested",
                    "Sent back with one comment from the user: \"Split the summary into one sentence per file, and make every flow step name its error path or boundary explicitly.\" The worktree is unchanged. Revise the skeleton and call propose_skeleton again; do not write code.".to_owned(),
                    None,
                    false,
                ),
                ("approve-exitplan", _) => (
                    "approved",
                    format!("Approved by the user (revision {n}). Coqo wrote the approved stubs to: {{written}}. The user's answers: {decisions}. Implement the skeleton now, keeping the approved names, signatures, placement and step order."),
                    None,
                    true,
                ),
                _ => (
                    "approved",
                    format!("Approved by the user (revision {n}). Coqo wrote the approved stubs to: {{written}}, and switched the session out of plan mode to {}, so you can edit files now. The user's answers: {decisions}. Implement the skeleton now, keeping the approved names, signatures, placement and step order.", args.edit_mode),
                    Some(args.edit_mode.clone()),
                    true,
                ),
            };
            let mut set_mode_result = Value::Null;
            if let Some(mode) = &set_mode {
                let r = manager.set_mode(&id, mode.clone()).await;
                set_mode_result = json!(format!("{r:?}"));
                eprintln!("set_mode {mode}: {r:?}");
            }
            write_json(
                &out.join(format!("answer-{n}.json")),
                &json!({"state": state, "text": text, "write_stubs": write}),
            )?;
            events.push(json!({
                "t": t0.elapsed().as_secs_f64(),
                "event": "proposal",
                "n": n,
                "mode": mode_now,
                "worktree_dirty_at_proposal": status,
                "answer": state,
                "set_mode": set_mode,
                "set_mode_result": set_mode_result,
            }));
            eprintln!("proposal {n} at {:?}: answered {state}", t0.elapsed());
            answered = n;
        }
        if !snap.running && snap.pending_permissions.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let snap = manager.snapshot(&id)?;
    let store = SessionStore::open(&db)?;
    let updates = store.updates_since(&id, started.seq.saturating_sub(1), 100_000)?;
    let mut lines = String::new();
    let mut tools = Vec::new();
    let mut said = String::new();
    for (seq, u) in &updates {
        lines.push_str(&serde_json::to_string(&json!({"seq": seq, "u": u}))?);
        lines.push('\n');
        match u {
            SessionUpdate::ToolCall(t) => tools.push(json!({"seq": seq, "title": t.title, "kind": format!("{:?}", t.kind)})),
            SessionUpdate::CurrentMode { mode_id } => tools.push(json!({"seq": seq, "mode": mode_id})),
            SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
            } => said.push_str(text),
            _ => {}
        }
    }
    std::fs::write(out.join("updates.jsonl"), lines)?;
    let summary = json!({
        "prompt": args.prompt,
        "policy": args.policy,
        "start_mode": start_mode,
        "end_mode": snap.modes.map(|m| m.current_mode_id),
        "proposals": answered,
        "elapsed_s": elapsed,
        "tools": tools,
        "events": events,
        "final_status": git_status(&cwd),
        "usage": snap.usage,
        "said": said,
    });
    write_json(&out.join("summary.json"), &summary)?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    manager.close(&id).await.ok();
    manager.shutdown().await;
    Ok(())
}
