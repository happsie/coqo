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
//! | `{"call": {"method", "params"?, "as", "count"?, "pauseUntil"?}}` | Send `count` (default 1) requests, then wait for every answer, reporting each; with `pauseUntil`, report `sent <as>` and read nothing until that go-ahead first |
//! | `{"pauseUntil": "/path.fifo"}` | Read nothing until the go-ahead: the FIFO there is opened for writing and closed (the test's) |
//! | `{"settingsTo": "/path.jsonl"}` | Serve as `serve` does, appending each `settings/changed`'s params to the file as a line, then logging `settings/changed <n>`: the file's line count, across processes (never the values) |
//! | `{"notify": {"method", "params", "count"?}}` | Send a notification (`status/set`), `count` times (default 1) in a tight loop |
//! | `{"tools": {…}}` | Until stdin ends (then exit 0): answer `tool/call`, below |
//!
//! `views` logs `got <method> <params>` (a `log` notification) for every
//! message it reads, before it does anything else with it, so a test waits
//! on `mods/log` for what the mod heard; `settings/changed` is logged
//! without its params, which may hold a secret. Then:
//!
//! - `view/open`: renders `trees[workspace]`, else `tree`, with `title`;
//!   with `renders: n`, renders `n` trees `{"type": "text", "text": "<i>"}`
//!   in a tight loop instead, `i` from 0; with `then: { pauseUntil, tree }`,
//!   it then reads nothing until that go-ahead and renders `then.tree` too;
//! - `view/event` and `command/run`: answer `{ action }` (`action`, or
//!   none); never with `silent: true`; exit with code 1 when the event's
//!   `id` or the command is `exitOn`. With `propose` (`mod/proposeEdit`'s
//!   params), it first proposes that edit, reports the answer as
//!   `answer propose <outcome>`, and answers with the action
//!   `open_proposal` for it;
//! - `shutdown`: answers `{}`.
//!
//! `tools` logs `got <method> <params>` like `views`, then answers
//! `tool/call` for `tool` with `answers[tool]` as it is (`{ text, json?,
//! isError? }`), first sending each notification of `notifyOn[tool]`
//! (`{ method, params }`); with `errors[tool]`, a JSON-RPC error with that
//! message instead; a tool in `silent` gets no answer. `shutdown` answers
//! `{}`.
//!
//! `call` reports what coqod tells it in `log` notifications at `info`,
//! which the tests read on `mods/log`: `answer <as> {"result": …}` or
//! `answer <as> {"error": …}` for each answer, `event <params>` for each
//! `coqo/event`, `ended <params>` for each `coqo/subscriptionEnded`, and
//! `notified <method> <params>` for any other notification (such as
//! `question/answered`). While it waits for answers, and while it serves,
//! it answers coqod's requests as `serve` does, and reports events the same
//! way.
//!
//! Every process of a mod reads the script again, so a test changes what
//! the next one does by writing the file.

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
    SettingsTo(PathBuf),
    Call {
        method: String,
        #[serde(default)]
        params: Value,
        #[serde(rename = "as")]
        label: String,
        #[serde(default = "one")]
        count: usize,
        #[serde(default, rename = "pauseUntil")]
        pause_until: Option<PathBuf>,
    },
    PauseUntil(PathBuf),
    Notify {
        method: String,
        #[serde(default)]
        params: Value,
        #[serde(default = "one")]
        count: usize,
    },
    Tools(Box<Tools>),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Tools {
    #[serde(default)]
    answers: serde_json::Map<String, Value>,
    #[serde(default)]
    errors: serde_json::Map<String, Value>,
    #[serde(default)]
    silent: Vec<String>,
    #[serde(default)]
    notify_on: serde_json::Map<String, Value>,
}

fn one() -> usize {
    1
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
    #[serde(default)]
    propose: Option<Value>,
    #[serde(default)]
    then: Option<Then>,
}

/// A second render of each opened view, after a go-ahead.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Then {
    pause_until: PathBuf,
    tree: Value,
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

/// A `log` line for the test to read.
fn report(message: &str) -> std::io::Result<()> {
    send(&json!({
        "jsonrpc": "2.0",
        "method": "log",
        "params": { "level": "info", "message": message },
    }))
}

/// Handle one message from coqod that isn't an answer to the mod's own
/// requests: answer its requests as `serve` does, and report events.
/// Returns the message when it is an answer, for the caller.
fn handle(message: Value) -> std::io::Result<Option<Value>> {
    let method = message["method"].as_str();
    match (method, message.get("id")) {
        (Some("initialize"), _) => {}
        (Some(method), Some(id)) => {
            let result = match method {
                "shutdown" => json!({}),
                _ => message.get("params").cloned().unwrap_or(Value::Null),
            };
            send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))?;
        }
        (Some("coqo/event"), None) => report(&format!("event {}", message["params"]))?,
        (Some("coqo/subscriptionEnded"), None) => {
            report(&format!("ended {}", message["params"]))?;
        }
        (Some(method), None) => report(&format!("notified {method} {}", message["params"]))?,
        (None, _) => return Ok(Some(message)),
    }
    Ok(None)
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
    let mut next_id: i64 = 1;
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
                    handle(message).map_err(io)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            Step::Call {
                method,
                params,
                label,
                count,
                pause_until,
            } => {
                let mut waiting = std::collections::HashSet::new();
                for _ in 0..count {
                    send(&json!({
                        "jsonrpc": "2.0",
                        "id": next_id,
                        "method": method,
                        "params": params,
                    }))
                    .map_err(io)?;
                    waiting.insert(next_id);
                    next_id += 1;
                }
                if let Some(fifo) = pause_until {
                    report(&format!("sent {label}")).map_err(io)?;
                    pause(&fifo)?;
                }
                while !waiting.is_empty() {
                    let Some(line) = stdin.next() else {
                        return Ok(ExitCode::SUCCESS);
                    };
                    let message: Value =
                        serde_json::from_str(&line.map_err(io)?).unwrap_or_default();
                    let Some(answer) = handle(message).map_err(io)? else {
                        continue;
                    };
                    if !answer["id"].as_i64().is_some_and(|id| waiting.remove(&id)) {
                        return Err(format!("an answer to a request it didn't send: {answer}"));
                    }
                    let outcome = match answer.get("error") {
                        Some(error) => json!({ "error": error }),
                        None => json!({ "result": answer["result"] }),
                    };
                    report(&format!("answer {label} {outcome}")).map_err(io)?;
                }
            }
            Step::SettingsTo(path) => {
                for line in stdin.by_ref() {
                    let message: Value =
                        serde_json::from_str(&line.map_err(io)?).unwrap_or_default();
                    if message["method"] == "settings/changed" {
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&path)
                            .map_err(|e| format!("{}: {e}", path.display()))?;
                        writeln!(file, "{}", message["params"]).map_err(io)?;
                        drop(file);
                        let count = std::fs::read_to_string(&path)
                            .map_err(|e| format!("{}: {e}", path.display()))?
                            .lines()
                            .count();
                        report(&format!("settings/changed {count}")).map_err(io)?;
                        continue;
                    }
                    handle(message).map_err(io)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            Step::Hang {} => loop {
                std::thread::park();
            },
            Step::Views(views) => {
                while let Some(line) = stdin.next() {
                    serve_views(&views, &line.map_err(io)?, &mut stdin, &mut next_id)
                        .map_err(io)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
            Step::PauseUntil(fifo) => pause(&fifo)?,
            Step::Notify {
                method,
                params,
                count,
            } => {
                let line = json!({ "jsonrpc": "2.0", "method": method, "params": params });
                for _ in 0..count {
                    send(&line).map_err(io)?;
                }
            }
            Step::Tools(tools) => {
                for line in stdin.by_ref() {
                    serve_tools(&tools, &line.map_err(io)?).map_err(io)?;
                }
                return Ok(ExitCode::SUCCESS);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Read nothing until the go-ahead: opening the FIFO `fifo` for reading
/// waits for the test to open it for writing, and the read ends when the
/// test closes it.
fn pause(fifo: &std::path::Path) -> Result<(), String> {
    std::fs::read(fifo)
        .map(drop)
        .map_err(|e| format!("{}: {e}", fifo.display()))
}

fn render(instance: &Value, tree: &Value, title: Option<&String>) -> std::io::Result<()> {
    let mut params = json!({ "instance": instance, "tree": tree });
    if let Some(title) = title {
        params["title"] = json!(title);
    }
    send(&json!({ "jsonrpc": "2.0", "method": "view/render", "params": params }))
}

/// Send `method` with `params` and wait for its answer, handling what
/// else comes meanwhile as `serve` does; report the outcome as `answer
/// <label> <outcome>` and return it.
fn call_and_wait(
    method: &str,
    params: &Value,
    label: &str,
    stdin: &mut impl Iterator<Item = std::io::Result<String>>,
    next_id: &mut i64,
) -> std::io::Result<Value> {
    let id = *next_id;
    *next_id += 1;
    send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
    for line in stdin.by_ref() {
        let message: Value = serde_json::from_str(&line?).unwrap_or_default();
        let Some(answer) = handle(message)? else {
            continue;
        };
        if answer["id"].as_i64() != Some(id) {
            continue;
        }
        let outcome = match answer.get("error") {
            Some(error) => json!({ "error": error }),
            None => json!({ "result": answer["result"] }),
        };
        report(&format!("answer {label} {outcome}"))?;
        return Ok(outcome);
    }
    Ok(Value::Null)
}

/// One message read by a `views` step.
fn serve_views(
    views: &Views,
    line: &str,
    stdin: &mut impl Iterator<Item = std::io::Result<String>>,
    next_id: &mut i64,
) -> std::io::Result<()> {
    let message: Value = serde_json::from_str(line).unwrap_or_default();
    let Some(method) = message["method"].as_str() else {
        return Ok(());
    };
    let params = &message["params"];
    // A mod's settings may hold a secret: never in the log.
    let heard = if method == "settings/changed" {
        format!("got {method}")
    } else {
        format!("got {method} {params}")
    };
    send(&json!({
        "jsonrpc": "2.0",
        "method": "log",
        "params": { "level": "info", "message": heard },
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
            if let Some(then) = &views.then {
                pause(&then.pause_until).map_err(std::io::Error::other)?;
                render(instance, &then.tree, views.title.as_ref())?;
            }
        }
        "view/event" | "command/run" => {
            let what = params["id"].as_str().or(params["command"].as_str());
            if what.is_some() && what == views.exit_on.as_deref() {
                std::process::exit(1);
            }
            if let Some(propose) = &views.propose {
                let outcome = call_and_wait("mod/proposeEdit", propose, "propose", stdin, next_id)?;
                let proposal = &outcome["result"]["proposal"];
                return answer(
                    json!({ "action": { "type": "open_proposal", "proposal": proposal } }),
                );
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

/// One message read by a `tools` step.
fn serve_tools(tools: &Tools, line: &str) -> std::io::Result<()> {
    let message: Value = serde_json::from_str(line).unwrap_or_default();
    let Some(method) = message["method"].as_str() else {
        return Ok(());
    };
    let params = &message["params"];
    report(&format!("got {method} {params}"))?;
    let id = &message["id"];
    match method {
        "tool/call" => {
            let tool = params["tool"].as_str().unwrap_or_default();
            if let Some(Value::Array(notes)) = tools.notify_on.get(tool) {
                for note in notes {
                    send(&json!({
                        "jsonrpc": "2.0",
                        "method": note["method"],
                        "params": note["params"],
                    }))?;
                }
            }
            if tools.silent.iter().any(|s| s == tool) {
                return Ok(());
            }
            if let Some(why) = tools.errors.get(tool) {
                return send(&json!({ "jsonrpc": "2.0", "id": id,
                    "error": { "code": -32000, "message": why } }));
            }
            let result = tools
                .answers
                .get(tool)
                .cloned()
                .unwrap_or_else(|| json!({ "text": format!("no answer for {tool}") }));
            send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
        }
        "shutdown" => send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
        _ => Ok(()),
    }
}
