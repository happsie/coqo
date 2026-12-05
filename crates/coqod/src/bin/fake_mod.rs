// SPDX-License-Identifier: Apache-2.0

//! `coqod-fake-mod`: a mod process the mod host's tests script (ADR 0055,
//! "Testing"). Run as `coqod-fake-mod <script.json>` (relative to the mod's
//! folder, its working directory); the script is a JSON array of steps, run
//! in order:
//!
//! | Step | What it does |
//! |---|---|
//! | `{"writeEnv": "/path.json"}` | Write its environment there as a JSON object |
//! | `{"stderr": "text"}` | A line on stderr |
//! | `{"stderrBytes": n}` | A line of `n` `x`s on stderr |
//! | `{"stdout": "text"}` | A raw line on stdout (not JSON-RPC) |
//! | `{"stdoutBytes": n}` | A line of `n` `x`s on stdout |
//! | `{"log": {"level": "info", "message": "…"}}` | A `log` notification |
//! | `{"initialize": api}` | Wait for `initialize` and answer `{ api }` |
//! | `{"initializeSaving": {"api", "to"}}` | The same, writing its params to the file `to` first |
//! | `{"respond": id}` | A response to request `id`, asked or not |
//! | `{"spawn": {"program", "args", "stdout"}}` | Start a child in its process group, stdout to a file (a FIFO) |
//! | `{"exit": code}` | Exit with `code` |
//! | `{"serve": {}}` | Until stdin ends (then exit 0): answer `shutdown` with `{}`, never `initialize`, echo other requests' params |
//! | `{"hang": {}}` | Sleep until killed, reading nothing |
//! | `{"views": {…}}` | Until stdin ends (then exit 0): draw views and answer events and commands, below |
//!
//! `views` logs `got <method> <params>` (a `log` notification) for every
//! message it reads, before it does anything else with it, so a test waits
//! on `mods/log` for what the mod heard. Then:
//!
//! - `view/open`: renders `trees[workspace]`, else `tree`, with `title`;
//!   with `renders: n`, renders `n` trees `{"type": "text", "text": "<i>"}`
//!   in a tight loop instead, `i` from 0;
//! - `view/event` and `command/run`: answer `{ action }` (`action`, or
//!   none); never with `silent: true`; exit with code 1 when the event's
//!   `id` or the command is `exitOn`;
//! - `shutdown`: answers `{}`.
//!
//! Every process of a mod reads the script again, so a test changes what
//! the next one does by writing the file. #928 adds steps.

use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum Step {
    WriteEnv(PathBuf),
    Stderr(String),
    StderrBytes(usize),
    Stdout(String),
    StdoutBytes(usize),
    Log {
        level: String,
        message: String,
    },
    Initialize(u32),
    InitializeSaving {
        api: u32,
        to: PathBuf,
    },
    Respond(i64),
    Spawn {
        program: String,
        #[serde(default)]
        args: Vec<String>,
        stdout: PathBuf,
    },
    Exit(i32),
    Serve {},
    Hang {},
    Views(Box<Views>),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Views {
    #[serde(default)]
    tree: Option<Value>,
    #[serde(default)]
    trees: serde_json::Map<String, Value>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    renders: usize,
    #[serde(default)]
    action: Option<Value>,
    #[serde(default)]
    silent: bool,
    #[serde(default)]
    exit_on: Option<String>,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("coqod-fake-mod: {e}");
            ExitCode::from(101)
        }
    }
}

fn out(line: &str) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(line.as_bytes())?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

fn send(message: &Value) -> std::io::Result<()> {
    out(&message.to_string())
}

/// Wait for `initialize` and answer `{ api }`, saving its params to
/// `save`. `false` when stdin ended first.
fn initialize(
    stdin: &mut impl Iterator<Item = std::io::Result<String>>,
    api: u32,
    save: Option<&PathBuf>,
) -> Result<bool, String> {
    for line in stdin {
        let message: Value =
            serde_json::from_str(&line.map_err(|e| e.to_string())?).unwrap_or_default();
        if message["method"] != "initialize" {
            continue;
        }
        if let Some(path) = save {
            std::fs::write(path, message["params"].to_string()).map_err(|e| e.to_string())?;
        }
        send(&json!({ "jsonrpc": "2.0", "id": message["id"], "result": { "api": api } }))
            .map_err(|e| e.to_string())?;
        return Ok(true);
    }
    Ok(false)
}

fn run() -> Result<ExitCode, String> {
    let script = std::env::args().nth(1).ok_or("no script given")?;
    let text = std::fs::read_to_string(&script).map_err(|e| format!("{script}: {e}"))?;
    let steps: Vec<Step> = serde_json::from_str(&text).map_err(|e| format!("{script}: {e}"))?;
    let mut stdin = std::io::stdin().lock().lines();
    let io = |e: std::io::Error| e.to_string();
    for step in steps {
        match step {
            Step::WriteEnv(path) => {
                let env: serde_json::Map<String, Value> = std::env::vars()
                    .map(|(k, v)| (k, Value::String(v)))
                    .collect();
                std::fs::write(&path, Value::Object(env).to_string()).map_err(io)?;
            }
            Step::Stderr(text) => eprintln!("{text}"),
            Step::StderrBytes(n) => eprintln!("{}", "x".repeat(n)),
            Step::Stdout(text) => out(&text).map_err(io)?,
            Step::StdoutBytes(n) => out(&"x".repeat(n)).map_err(io)?,
            Step::Log { level, message } => send(&json!({
                "jsonrpc": "2.0",
                "method": "log",
                "params": { "level": level, "message": message },
            }))
            .map_err(io)?,
            Step::Initialize(api) => {
                if !initialize(&mut stdin, api, None)? {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            Step::InitializeSaving { api, to } => {
                if !initialize(&mut stdin, api, Some(&to))? {
                    return Ok(ExitCode::SUCCESS);
                }
            }
            Step::Respond(id) => {
                send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} })).map_err(io)?;
            }
            Step::Spawn {
                program,
                args,
                stdout,
            } => {
                // Opening a FIFO for writing waits for its reader.
                let file = std::fs::OpenOptions::new()
                    .write(true)
                    .open(&stdout)
                    .map_err(|e| format!("{}: {e}", stdout.display()))?;
                let mut command = Command::new(&program);
                command.args(&args).stdin(Stdio::null()).stdout(file);
                command.spawn().map_err(|e| format!("{program}: {e}"))?;
                // Only the child keeps the file open.
                drop(command);
            }
            Step::Exit(code) => std::process::exit(code),
            Step::Serve {} => {
                for line in stdin.by_ref() {
                    let message: Value =
                        serde_json::from_str(&line.map_err(io)?).unwrap_or_default();
                    let (Some(method), Some(id)) = (message["method"].as_str(), message.get("id"))
                    else {
                        continue;
                    };
                    let result = match method {
                        "initialize" => continue,
                        "shutdown" => json!({}),
                        _ => message.get("params").cloned().unwrap_or(Value::Null),
                    };
                    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result })).map_err(io)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            Step::Hang {} => loop {
                std::thread::park();
            },
            Step::Views(views) => {
                for line in stdin.by_ref() {
                    serve_views(&views, &line.map_err(io)?).map_err(io)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn render(instance: &Value, tree: &Value, title: Option<&String>) -> std::io::Result<()> {
    let mut params = json!({ "instance": instance, "tree": tree });
    if let Some(title) = title {
        params["title"] = json!(title);
    }
    send(&json!({ "jsonrpc": "2.0", "method": "view/render", "params": params }))
}

/// One message read by a `views` step.
fn serve_views(views: &Views, line: &str) -> std::io::Result<()> {
    let message: Value = serde_json::from_str(line).unwrap_or_default();
    let Some(method) = message["method"].as_str() else {
        return Ok(());
    };
    let params = &message["params"];
    send(&json!({
        "jsonrpc": "2.0",
        "method": "log",
        "params": { "level": "info", "message": format!("got {method} {params}") },
    }))?;
    let answer =
        |result: Value| send(&json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }));
    match method {
        "view/open" => {
            let instance = &params["instance"];
            if views.renders > 0 {
                for i in 0..views.renders {
                    render(
                        instance,
                        &json!({ "type": "text", "text": i.to_string() }),
                        None,
                    )?;
                }
                return Ok(());
            }
            let workspace = params["workspace"].as_str().unwrap_or_default();
            if let Some(tree) = views.trees.get(workspace).or(views.tree.as_ref()) {
                render(instance, tree, views.title.as_ref())?;
            }
        }
        "view/event" | "command/run" => {
            let what = params["id"].as_str().or(params["command"].as_str());
            if what.is_some() && what == views.exit_on.as_deref() {
                std::process::exit(1);
            }
            if !views.silent {
                let result = views
                    .action
                    .as_ref()
                    .map_or_else(|| json!({}), |action| json!({ "action": action }));
                answer(result)?;
            }
        }
        "shutdown" => answer(json!({}))?,
        _ => {}
    }
    Ok(())
}
