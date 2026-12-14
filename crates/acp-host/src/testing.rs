// SPDX-License-Identifier: Apache-2.0

//! A scripted ACP agent for tests: it speaks ACP v1 on stdio through the
//! SDK's agent side, needs no network and runs no model. The binary
//! `coqo-fake-acp-agent` runs it; provider crates can link a two-line bin
//! of their own that calls [`run_fake_agent`].
//!
//! # Behaviour
//!
//! - `initialize` advertises `loadSession`, `session/resume`,
//!   `session/close` and `systemPrompt`, then reports an auth status twice (the RFD
//!   `auth/status_update` and the legacy `_auth/status_update`), both
//!   carrying an email and an organization that the host must drop.
//! - `session/new` answers with three modes (`default`, `acceptEdits`,
//!   `plan`), then sends `available_commands_update`.
//! - `session/load` replays one user and one agent chunk (message
//!   `msg-1`) before answering; `session/resume` accepts any id without
//!   replay. A prompt's agent message chunks are message `msg-<n>`, for the
//!   process's `n`th prompt.
//! - Each line of a prompt's text is a command:
//!   - `say <text>`: agent message chunks, one per word;
//!   - `think <text>`: a thought chunk;
//!   - `plan`: a two-entry plan;
//!   - `usage`: a usage update with a cost;
//!   - `mode <id>`: a current-mode update;
//!   - `edit <path> <text>`: a `tool_call` with a diff, the path's
//!     location and `rawInput.file_path`, then a permission request carrying
//!     the whole call again (options `reject`, `allow-always`, `allow-once`,
//!     in that order), as the Claude adapter sends its `Write`; if allowed it
//!     writes the file itself (like Claude Code) and completes the call;
//!   - `run <command>`: the same for a shell command (`kind: execute`,
//!     `rawInput.command`, like the adapter's `Bash`), without running it;
//!   - `shell <path> <line>`: a shell command that writes a file, as Codex
//!     edits (#1106): the same call as `run` for `printf '%s\n' '<line>' >
//!     <path>`, with no diff; if allowed it writes `<line>` and a newline to
//!     the file and completes the call;
//!   - `terminal [options] -- <command>`: `terminal/create` (with no args:
//!     the command line as one string), says `created <id>`, then
//!     `terminal/wait_for_exit`, `terminal/output` and `terminal/release`,
//!     and says a JSON line: `id`, `exit_code`, `signal`, `output`,
//!     `truncated`, `output_exit_code` and `after_release` (the error a
//!     `terminal/output` after release got). A failed create says
//!     `error: <message>`. Options: `cwd=<dir>`, `limit=<bytes>`,
//!     `env=<k>=<v>`, `argv` (split the command into program and args),
//!     `kill` (`terminal/kill` before waiting), `show` (a `tool_call` with
//!     the terminal as content, completed at the end), `keep` (no release);
//!   - `mcp <server> <tool>`: an MCP server's tool that asks first: a
//!     `tool_call` named `mcp__<server>__<tool>` in
//!     `_meta.claudeCode.toolName` and titled `<tool>`, then a permission
//!     request for it like `run`'s; completed if allowed, else failed;
//!   - `tool <name>`: a completed `tool_call` named `<name>` in
//!     `_meta.claudeCode.toolName`, as the Claude adapter names its tools
//!     (`Read`, `mcp__coqo-editor__ask_question`), reported twice with the
//!     same id;
//!   - `bash <command>`: a command that runs a while, shaped like the
//!     Claude adapter's `Bash`: `in_progress`, then its output, then
//!     `completed`. A client that asked for the adapter's display terminals
//!     (`clientCapabilities._meta.terminal_output_delta`) gets them
//!     (`terminal_info`, streamed `terminal_output_delta`, `terminal_output`,
//!     `terminal_exit`); any other gets the output as a `console` block;
//!   - `background <command>`: a command that goes on in the background
//!     (`bg-<n>`): with display terminals the call completes and its
//!     terminal keeps running; otherwise the call stays `in_progress`.
//!     `finish bg-<n>` (in a later prompt) ends it;
//!   - `subagent <description>`: shaped like the adapter's `Task`: the call,
//!     two calls of the subagent carrying
//!     `_meta.claudeCode.parentToolUseId`, then the call's report;
//!   - `write <path> <text>`: `fs/write_text_file` through the client;
//!   - `read <path>`: `fs/read_text_file`, then says what it read;
//!   - `config <id> <value>`: the agent changes a config option itself
//!     (`true`/`false` for a toggle) and sends `config_option_update`;
//!   - `ask <question>|<a>,<b>,…`: as the Claude adapter asks
//!     `AskUserQuestion`: a `tool_call` (`_meta.claudeCode.toolName`
//!     `AskUserQuestion`), then an `elicitation/create` form scoped to it,
//!     with the question as a `oneOf` select (`question_0`) and its "Other"
//!     box (`question_0_custom`), and says `answer <response JSON>` (or
//!     `error: <message>`). A client that did not advertise
//!     `elicitation.form` gets `no question tool` instead, as the adapter
//!     then disables the tool;
//!   - `wait`: waits for `session/cancel` and ends the turn as cancelled;
//!   - `crash`: exits with status 3.
//!
//! # Environment
//!
//! - `FAKE_ACP_SIGNED_OUT=1`: `session/new`, `session/resume` and
//!   `session/load` fail with `auth_required`.
//! - `FAKE_ACP_CLI_TURN=1`: `session/load`'s replay goes on with a turn the
//!   agent's CLI added: user chunk `(typed in the cli)`, agent chunk
//!   `(answered in the cli)` (message `msg-cli`).
//! - `FAKE_ACP_NO_RESUME=1`: no `session/resume` (only `session/load`).
//! - `FAKE_ACP_FORGETS=1`: `session/resume` and `session/load` fail with
//!   "Session not found", as an agent that lost its session files.
//! - `FAKE_ACP_NO_SYSTEM_PROMPT=1`: no `sessionCapabilities.systemPrompt`.
//! - `FAKE_ACP_CONFIG=1`: sessions have config options, like Claude's:
//!   `model` (`opus`, `sonnet`), `effort` (`low`, `medium`, `high`;
//!   `thought_level`), `fast` (a boolean, or an `off`/`on` select for a
//!   client that does not take booleans) and `mode` (the modes again).
//!   `session/set_config_option` changes them (a `mode` change also sends
//!   `current_mode_update`). A new process starts each session, resumed
//!   or loaded, from these defaults.
//! - `FAKE_ACP_PLAIN=1`: a plain ACP agent with none of the Claude
//!   adapter's shapes (#604): its modes are `ask` ("Ask first", the
//!   current one), `auto` and `architect` (read-only planning under its
//!   own id), with no `plan`, and `tool <name>`, `mcp`, `bash`,
//!   `background` and `subagent` send their tool calls with no `_meta`
//!   (`tool`'s title is the name), and `usage` its `usage_update` with
//!   none.
//! - `FAKE_ACP_CODEX=1`: an agent shaped like the Codex ACP adapter
//!   (2.13, ADR 0060): its modes are `read-only`, `workspace-write`,
//!   `agent` ("Auto review", the current one) and `agent-full-access`;
//!   `mcp <server> <tool>` and `tool <server>/<tool>` send the call titled
//!   `<server>: <tool>` with `_meta.is_mcp_tool_call` and `rawInput:
//!   {server, tool, arguments}`, and `mcp`'s permission request carries
//!   only the call's id, kind and status; `bash` and `background` keep the
//!   display terminals (the adapters share them) without `claudeCode`;
//!   `subagent`'s calls have no parent; `usage` has no `_meta`.
//! - `FAKE_ACP_NO_IMAGES=1`: `initialize` doesn't advertise
//!   `promptCapabilities.image` (#745).
//! - `FAKE_ACP_MINIMAL=1`: an agent with only what ACP requires (#1360):
//!   no `loadSession`, `session/resume`, `session/close`, `systemPrompt`,
//!   images or embedded context, no auth status, and sessions without
//!   modes.
//! - `FAKE_ACP_LOG=<file>`: appends one JSON line per event: `start` (argv
//!   pid, argv and the `CLAUDE*`, `CODEX*`, `FAKE_ACP*` and
//!   `DEFAULT_AUTH_REQUEST` variables), then
//!   each request with its params.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema as acp;
use agent_client_protocol::{ByteStreams, Client};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

/// The error for a session the agent doesn't have.
fn not_found() -> agent_client_protocol::Error {
    agent_client_protocol::Error::internal_error().data("Session not found")
}

fn flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v == "1")
}

/// Appends events to `FAKE_ACP_LOG`.
#[derive(Clone, Default)]
struct Log(Option<Arc<Mutex<std::fs::File>>>);

impl Log {
    fn open() -> Self {
        let Some(path) = std::env::var_os("FAKE_ACP_LOG") else {
            return Self(None);
        };
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok();
        Self(file.map(|f| Arc::new(Mutex::new(f))))
    }

    fn write(&self, event: &str, data: Value) {
        if let Some(file) = &self.0 {
            let line = json!({"event": event, "data": data}).to_string();
            let mut file = file.lock().unwrap_or_else(PoisonError::into_inner);
            let _ = writeln!(file, "{line}");
        }
    }
}

#[derive(Default)]
struct State {
    next: AtomicU64,
    /// Prompts run, for message ids.
    prompts: AtomicU64,
    cancels: Mutex<HashMap<String, Arc<Notify>>>,
    /// The client takes boolean config options.
    booleans: std::sync::atomic::AtomicBool,
    /// The client shows form elicitations.
    forms: std::sync::atomic::AtomicBool,
    /// The client asked for the Claude adapter's streamed display terminals
    /// (`clientCapabilities._meta.terminal_output_delta`).
    terminal_output: std::sync::atomic::AtomicBool,
    /// Each session's config options (`FAKE_ACP_CONFIG=1`).
    config: Mutex<HashMap<String, Vec<acp::SessionConfigOption>>>,
}

impl State {
    fn cancel_signal(&self, id: &str) -> Arc<Notify> {
        let mut cancels = self.cancels.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(cancels.entry(id.to_owned()).or_default())
    }

    /// The session's config options: the ones this process has, else the
    /// defaults (a new process forgot them). `None` without
    /// `FAKE_ACP_CONFIG=1`.
    fn config_options(&self, id: &str) -> Option<Vec<acp::SessionConfigOption>> {
        if !flag("FAKE_ACP_CONFIG") {
            return None;
        }
        let booleans = self.booleans.load(Ordering::Relaxed);
        let mut config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        Some(
            config
                .entry(id.to_owned())
                .or_insert_with(|| default_config(booleans))
                .clone(),
        )
    }

    /// Sets `config_id` to `value`; the options it leaves, or why not.
    fn set_config(
        &self,
        id: &str,
        config_id: &str,
        value: &acp::SessionConfigOptionValue,
    ) -> Result<Vec<acp::SessionConfigOption>, agent_client_protocol::Error> {
        self.config_options(id);
        let mut config = self.config.lock().unwrap_or_else(PoisonError::into_inner);
        let options = config
            .get_mut(id)
            .ok_or_else(|| agent_client_protocol::Error::invalid_params().data("no config"))?;
        let invalid = || {
            agent_client_protocol::Error::invalid_params().data(format!("{config_id}={value:?}"))
        };
        let option = options
            .iter_mut()
            .find(|o| o.id.0.as_ref() == config_id)
            .ok_or_else(invalid)?;
        match (&mut option.kind, value) {
            (
                acp::SessionConfigKind::Boolean(b),
                acp::SessionConfigOptionValue::Boolean { value },
            ) => {
                b.current_value = *value;
            }
            (
                acp::SessionConfigKind::Select(s),
                acp::SessionConfigOptionValue::ValueId { value },
            ) => {
                let listed = match &s.options {
                    acp::SessionConfigSelectOptions::Ungrouped(list) => {
                        list.iter().any(|o| &o.value == value)
                    }
                    _ => false,
                };
                if !listed {
                    return Err(invalid());
                }
                s.current_value = value.clone();
            }
            _ => return Err(invalid()),
        }
        Ok(options.clone())
    }
}

/// The fake's config options, like Claude's: `model` (Opus, Sonnet),
/// `effort` (Low, Medium, High; `thought_level`), `fast` (a toggle, or an
/// On/Off select for a client without boolean options) and `mode` (the
/// modes again, category `mode`).
fn default_config(booleans: bool) -> Vec<acp::SessionConfigOption> {
    let select = |id: &str, name: &str, category, current: &str, values: &[(&str, &str)]| {
        acp::SessionConfigOption::select(
            id.to_owned(),
            name,
            current.to_owned(),
            values
                .iter()
                .map(|(v, n)| acp::SessionConfigSelectOption::new((*v).to_owned(), *n))
                .collect::<Vec<_>>(),
        )
        .category(Some(category))
    };
    let speed = acp::SessionConfigOptionCategory::Other("speed".into());
    let fast = if booleans {
        acp::SessionConfigOption::boolean("fast", "Fast mode", false).category(Some(speed))
    } else {
        select(
            "fast",
            "Fast mode",
            speed,
            "off",
            &[("off", "Off"), ("on", "On")],
        )
    };
    vec![
        select(
            "model",
            "Model",
            acp::SessionConfigOptionCategory::Model,
            "opus",
            &[("opus", "Opus"), ("sonnet", "Sonnet")],
        ),
        select(
            "effort",
            "Effort",
            acp::SessionConfigOptionCategory::ThoughtLevel,
            "medium",
            &[("low", "Low"), ("medium", "Medium"), ("high", "High")],
        ),
        fast,
        select(
            "mode",
            "Mode",
            acp::SessionConfigOptionCategory::Mode,
            "default",
            &[
                ("default", "Manual"),
                ("acceptEdits", "Accept edits"),
                ("plan", "Plan"),
            ],
        ),
    ]
}

/// Sends `fields` as a `tool_call` (with `meta`), then asks permission with
/// the whole call again, as the Claude adapter does for a v1 client.
/// `Some(allowed)`, or `None` when the turn was cancelled.
async fn ask(
    cx: &ConnectionTo<Client>,
    id: &acp::SessionId,
    call_id: &acp::ToolCallId,
    fields: acp::ToolCallUpdateFields,
    meta: Option<acp::Meta>,
) -> Result<Option<bool>, agent_client_protocol::Error> {
    let request = fields.clone();
    ask_with(cx, id, call_id, fields, meta, request).await
}

/// [`ask`], with `request` as the permission request's tool call instead of
/// the whole call again (the Codex adapter's MCP approval refers to the
/// call by id, with its kind and status only).
async fn ask_with(
    cx: &ConnectionTo<Client>,
    id: &acp::SessionId,
    call_id: &acp::ToolCallId,
    fields: acp::ToolCallUpdateFields,
    meta: Option<acp::Meta>,
    request: acp::ToolCallUpdateFields,
) -> Result<Option<bool>, agent_client_protocol::Error> {
    let mut call = acp::ToolCall::new(call_id.clone(), fields.title.clone().unwrap_or_default());
    call.meta = meta;
    call.kind = fields.kind.unwrap_or_default();
    call.status = fields.status.unwrap_or_default();
    call.content = fields.content.clone().unwrap_or_default();
    call.locations = fields.locations.clone().unwrap_or_default();
    call.raw_input = fields.raw_input.clone();
    notify(cx, id, acp::SessionUpdate::ToolCall(call));
    let option = |id: &str, name: &str, kind| {
        acp::PermissionOption::new(acp::PermissionOptionId::new(id), name, kind)
    };
    let answer = cx
        .send_request(acp::RequestPermissionRequest::new(
            id.clone(),
            acp::ToolCallUpdate::new(call_id.clone(), request),
            vec![
                option("reject", "Reject", acp::PermissionOptionKind::RejectOnce),
                option(
                    "allow-always",
                    "Always allow",
                    acp::PermissionOptionKind::AllowAlways,
                ),
                option("allow-once", "Allow", acp::PermissionOptionKind::AllowOnce),
            ],
        ))
        .block_task()
        .await?;
    Ok(match answer.outcome {
        acp::RequestPermissionOutcome::Selected(s) => Some(s.option_id.0.starts_with("allow")),
        _ => None,
    })
}

/// `ask`: the Claude adapter's `AskUserQuestion` as a form elicitation.
async fn ask_question(
    cx: &ConnectionTo<Client>,
    id: &acp::SessionId,
    n: usize,
    rest: &str,
) -> String {
    let (question, options) = rest.split_once('|').unwrap_or((rest, "Yes,No"));
    let call_id = format!("ask-{n}");
    let mut call = acp::ToolCall::new(acp::ToolCallId::new(call_id.clone()), question);
    call.meta = json!({"claudeCode": {"toolName": "AskUserQuestion"}})
        .as_object()
        .cloned();
    notify(cx, id, acp::SessionUpdate::ToolCall(call));
    let one_of: Vec<Value> = options
        .split(',')
        .map(|o| json!({"const": o.trim(), "title": o.trim(), "description": format!("Pick {}", o.trim())}))
        .collect();
    let request: acp::CreateElicitationRequest = match serde_json::from_value(json!({
        "mode": "form",
        "sessionId": id.0,
        "toolCallId": call_id,
        "message": question,
        "requestedSchema": {"type": "object", "properties": {
            "question_0": {"type": "string", "title": "Question", "oneOf": one_of},
            "question_0_custom": {"type": "string", "title": "Other"},
        }},
    })) {
        Ok(r) => r,
        Err(e) => return format!("error: {e}"),
    };
    match cx.send_request(request).block_task().await {
        Ok(r) => format!("answer {}", serde_json::to_string(&r).unwrap_or_default()),
        Err(e) => format!("error: {}", e.message),
    }
}

fn text(t: impl Into<String>) -> acp::ContentChunk {
    acp::ContentChunk::new(acp::ContentBlock::Text(acp::TextContent::new(t)))
}

fn notify(cx: &ConnectionTo<Client>, id: &acp::SessionId, update: acp::SessionUpdate) {
    let _ = cx.send_notification(acp::SessionNotification::new(id.clone(), update));
}

/// The Claude adapter's `_meta` for a report of tool `name`, with `extra`
/// keys beside `claudeCode`; `None` for a plain agent (`FAKE_ACP_PLAIN`),
/// and only the `extra` keys for one shaped like the Codex adapter
/// (`FAKE_ACP_CODEX`).
fn adapter_meta(name: &str, claude: Value, extra: Value) -> Option<acp::Meta> {
    if flag("FAKE_ACP_PLAIN") {
        return None;
    }
    if flag("FAKE_ACP_CODEX") {
        // The Codex adapter: the display-terminal keys, and no `claudeCode`.
        return extra.as_object().filter(|m| !m.is_empty()).cloned();
    }
    let mut code = json!({"toolName": name});
    if let (Some(code), Some(more)) = (code.as_object_mut(), claude.as_object()) {
        code.extend(more.clone());
    }
    let mut meta = json!({"claudeCode": code});
    if let (Some(meta), Some(more)) = (meta.as_object_mut(), extra.as_object()) {
        meta.extend(more.clone());
    }
    meta.as_object().cloned()
}

/// A `tool_call_update` with `fields` and `meta`.
fn tool_update(
    cx: &ConnectionTo<Client>,
    id: &acp::SessionId,
    call: &acp::ToolCallId,
    fields: acp::ToolCallUpdateFields,
    meta: Option<acp::Meta>,
) {
    notify(
        cx,
        id,
        acp::SessionUpdate::ToolCallUpdate(
            acp::ToolCallUpdate::new(call.clone(), fields).meta(meta),
        ),
    );
}

impl State {
    /// The client takes the adapter's display terminals, and this agent is
    /// shaped like the adapter.
    fn display_terminals(&self) -> bool {
        self.terminal_output.load(Ordering::Relaxed) && !flag("FAKE_ACP_PLAIN")
    }
}

/// The `bash` command: a command that runs a while, shaped like the Claude
/// adapter's `Bash`. With display terminals: `terminal_info`, `in_progress`,
/// two `terminal_output_delta` chunks, the whole output again in
/// `terminal_output`, then `terminal_exit` (code 0) with `completed`.
/// Without: `in_progress`, then `completed` with the output as a `console`
/// code block.
fn bash(cx: &ConnectionTo<Client>, id: &acp::SessionId, state: &State, n: usize, command: &str) {
    let call = acp::ToolCallId::new(format!("bash-{n}"));
    let terminal = state.display_terminals();
    let terminal_content = || {
        vec![acp::ToolCallContent::Terminal(acp::Terminal::new(
            acp::TerminalId::new(call.0.to_string()),
        ))]
    };
    let terminal_id = json!({"terminal_id": call.0.to_string()});
    let mut first = acp::ToolCall::new(call.clone(), command)
        .kind(acp::ToolKind::Execute)
        .status(acp::ToolCallStatus::Pending)
        .raw_input(json!({"command": command}));
    if terminal {
        first = first.content(terminal_content()).meta(adapter_meta(
            "Bash",
            json!({}),
            json!({"terminal_info": terminal_id}),
        ));
    } else {
        first = first.meta(adapter_meta("Bash", json!({}), json!({})));
    }
    notify(cx, id, acp::SessionUpdate::ToolCall(first));
    tool_update(
        cx,
        id,
        &call,
        acp::ToolCallUpdateFields::new().status(acp::ToolCallStatus::InProgress),
        adapter_meta(
            "Bash",
            json!({"toolResponse": {"elapsedTimeSeconds": 3}}),
            json!({}),
        ),
    );
    let lines = ["Compiling shop\n", "Finished\n"];
    if terminal {
        for line in lines {
            let data = json!({"terminal_id": call.0.to_string(), "data": line});
            tool_update(
                cx,
                id,
                &call,
                acp::ToolCallUpdateFields::new(),
                json!({"terminal_output_delta": data}).as_object().cloned(),
            );
        }
        let whole = json!({"terminal_id": call.0.to_string(), "data": lines.concat()});
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new(),
            json!({"terminal_output": whole}).as_object().cloned(),
        );
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new()
                .status(acp::ToolCallStatus::Completed)
                .content(terminal_content()),
            adapter_meta(
                "Bash",
                json!({}),
                json!({"terminal_exit": {"terminal_id": call.0.to_string(),
                    "exit_code": 0, "signal": null}}),
            ),
        );
    } else {
        let block = format!("```console\n{}```", lines.concat());
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new()
                .status(acp::ToolCallStatus::Completed)
                .content(vec![acp::ToolCallContent::from(block)]),
            adapter_meta("Bash", json!({}), json!({})),
        );
    }
}

/// The `background` command: a command that goes on in the background,
/// shaped like the adapter's `Bash` with `run_in_background`. With display
/// terminals the call completes at once and its terminal keeps running (no
/// `terminal_exit`) until `finish bg-<n>`. A plain agent leaves the call
/// `in_progress` until then. Says nothing.
fn background(
    cx: &ConnectionTo<Client>,
    id: &acp::SessionId,
    state: &State,
    n: usize,
    command: &str,
) {
    let call = acp::ToolCallId::new(format!("bg-{n}"));
    let terminal = state.display_terminals();
    let mut first = acp::ToolCall::new(call.clone(), command)
        .kind(acp::ToolKind::Execute)
        .status(acp::ToolCallStatus::Pending)
        .raw_input(json!({"command": command, "run_in_background": true}));
    let terminal_content = || {
        vec![acp::ToolCallContent::Terminal(acp::Terminal::new(
            acp::TerminalId::new(call.0.to_string()),
        ))]
    };
    if terminal {
        first = first.content(terminal_content()).meta(adapter_meta(
            "Bash",
            json!({}),
            json!({"terminal_info": {"terminal_id": call.0.to_string()}}),
        ));
    } else {
        first = first.meta(adapter_meta("Bash", json!({}), json!({})));
    }
    notify(cx, id, acp::SessionUpdate::ToolCall(first));
    let notice = format!("Command running in background with ID: {}\n", call.0);
    if terminal {
        let data = json!({"terminal_id": call.0.to_string(), "data": notice});
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new(),
            json!({"terminal_output_delta": data}).as_object().cloned(),
        );
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new()
                .status(acp::ToolCallStatus::Completed)
                .content(terminal_content()),
            adapter_meta("Bash", json!({}), json!({})),
        );
    } else {
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new()
                .status(acp::ToolCallStatus::InProgress)
                .content(vec![acp::ToolCallContent::from(notice)]),
            adapter_meta("Bash", json!({}), json!({})),
        );
    }
}

/// The `finish <call id>` command: the background command of `background`
/// ended. With display terminals its terminal exits with no code (as the
/// adapter reports a background task's end); a plain agent completes the
/// call.
fn finish(cx: &ConnectionTo<Client>, id: &acp::SessionId, state: &State, call: &str) {
    let call = acp::ToolCallId::new(call.to_owned());
    if state.display_terminals() {
        let exit = json!({"terminal_id": call.0.to_string(), "exit_code": null, "signal": null});
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new(),
            json!({"terminal_exit": exit}).as_object().cloned(),
        );
    } else {
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new().status(acp::ToolCallStatus::Completed),
            None,
        );
    }
}

/// The `subagent <description>` command: shaped like the adapter's `Task`
/// (kind `think`, the description as its title, the prompt as content),
/// then two tool calls of the subagent (`task-<n>-read`, `task-<n>-grep`)
/// whose `_meta.claudeCode.parentToolUseId` names the Task call, then the
/// Task call's result: the subagent's report. A plain agent sends the same
/// calls without `_meta`.
fn subagent(cx: &ConnectionTo<Client>, id: &acp::SessionId, n: usize, description: &str) {
    let task = acp::ToolCallId::new(format!("task-{n}"));
    let parent = json!({"parentToolUseId": task.0.to_string()});
    notify(
        cx,
        id,
        acp::SessionUpdate::ToolCall(
            acp::ToolCall::new(task.clone(), description)
                .kind(acp::ToolKind::Think)
                .status(acp::ToolCallStatus::Pending)
                .content(vec![acp::ToolCallContent::from("Find the TODOs")])
                .meta(adapter_meta("Task", json!({}), json!({}))),
        ),
    );
    tool_update(
        cx,
        id,
        &task,
        acp::ToolCallUpdateFields::new().status(acp::ToolCallStatus::InProgress),
        adapter_meta("Task", json!({}), json!({})),
    );
    for (suffix, title, kind, name) in [
        ("read", "Read src/lib.rs", acp::ToolKind::Read, "Read"),
        ("grep", "grep -r TODO", acp::ToolKind::Search, "Grep"),
    ] {
        let call = acp::ToolCallId::new(format!("task-{n}-{suffix}"));
        notify(
            cx,
            id,
            acp::SessionUpdate::ToolCall(
                acp::ToolCall::new(call.clone(), title)
                    .kind(kind)
                    .status(acp::ToolCallStatus::Pending)
                    .meta(adapter_meta(name, parent.clone(), json!({}))),
            ),
        );
        tool_update(
            cx,
            id,
            &call,
            acp::ToolCallUpdateFields::new().status(acp::ToolCallStatus::Completed),
            adapter_meta(name, parent.clone(), json!({})),
        );
    }
    tool_update(
        cx,
        id,
        &task,
        acp::ToolCallUpdateFields::new()
            .status(acp::ToolCallStatus::Completed)
            .content(vec![acp::ToolCallContent::from("Found two TODOs.")]),
        adapter_meta("Task", json!({}), json!({})),
    );
}

/// A call to `tool` of MCP server `server` as the Codex adapter reports
/// it: titled `<server>: <tool>`, with `rawInput: {server, tool,
/// arguments}` and the marker `_meta.is_mcp_tool_call`.
fn codex_mcp_call(server: &str, tool: &str) -> (acp::ToolCallUpdateFields, Option<acp::Meta>) {
    let fields = acp::ToolCallUpdateFields::new()
        .title(format!("{server}: {tool}"))
        .kind(acp::ToolKind::Execute)
        .status(acp::ToolCallStatus::Pending)
        .raw_input(json!({"server": server, "tool": tool, "arguments": {}}));
    (
        fields,
        json!({"is_mcp_tool_call": true}).as_object().cloned(),
    )
}

fn modes() -> acp::SessionModeState {
    let mode = |id: &str, name: &str| acp::SessionMode::new(acp::SessionModeId::new(id), name);
    if flag("FAKE_ACP_PLAIN") {
        return acp::SessionModeState::new(
            acp::SessionModeId::new("ask"),
            vec![
                mode("ask", "Ask first"),
                mode("auto", "Auto"),
                mode("architect", "Architect"),
            ],
        );
    }
    if flag("FAKE_ACP_CODEX") {
        return acp::SessionModeState::new(
            acp::SessionModeId::new("agent"),
            vec![
                mode("read-only", "Read-only"),
                mode("workspace-write", "Workspace access"),
                mode("agent", "Auto review"),
                mode("agent-full-access", "Full access"),
            ],
        );
    }
    acp::SessionModeState::new(
        acp::SessionModeId::new("default"),
        vec![
            mode("default", "Manual"),
            mode("acceptEdits", "Accept edits"),
            mode("plan", "Plan"),
        ],
    )
}

fn signed_out() -> agent_client_protocol::Error {
    agent_client_protocol::Error::auth_required()
        .data(json!({"reason": "signed_out", "message": "run claude /login"}))
}

fn error_text(e: &agent_client_protocol::Error) -> String {
    match &e.data {
        Some(Value::String(s)) => format!("{}: {s}", e.message),
        _ => e.message.clone(),
    }
}

/// The `terminal` command: `terminal [options] -- <command>`; see the
/// module docs.
async fn run_terminal(
    cx: &ConnectionTo<Client>,
    id: &acp::SessionId,
    n: usize,
    rest: &str,
) -> Result<(), agent_client_protocol::Error> {
    let (opts, command) = rest.split_once("--").unwrap_or(("", rest));
    let command = command.trim();
    let mut req = acp::CreateTerminalRequest::new(id.clone(), command);
    let (mut kill, mut show, mut keep) = (false, false, false);
    for opt in opts.split_whitespace() {
        match opt.split_once('=') {
            Some(("cwd", dir)) => req = req.cwd(PathBuf::from(dir)),
            Some(("limit", n)) => req = req.output_byte_limit(n.parse::<u64>().ok()),
            Some(("env", kv)) => {
                let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
                req.env.push(acp::EnvVariable::new(k, v));
            }
            _ => match opt {
                "argv" => {
                    let mut words = command.split_whitespace().map(str::to_owned);
                    req.command = words.next().unwrap_or_default();
                    req.args = words.collect();
                }
                "kill" => kill = true,
                "show" => show = true,
                "keep" => keep = true,
                _ => {}
            },
        }
    }
    let say = |t: String| notify(cx, id, acp::SessionUpdate::AgentMessageChunk(text(t)));
    let created = cx.send_request(req).block_task().await;
    let terminal = match created {
        Ok(r) => r.terminal_id,
        Err(e) => {
            say(format!("error: {}\n", error_text(&e)));
            return Ok(());
        }
    };
    say(format!("created {}\n", terminal.0));
    let call_id = acp::ToolCallId::new(format!("terminal-{n}"));
    let content = || {
        vec![acp::ToolCallContent::Terminal(acp::Terminal::new(
            terminal.clone(),
        ))]
    };
    if show {
        let mut call = acp::ToolCall::new(call_id.clone(), command);
        call.kind = acp::ToolKind::Execute;
        call.status = acp::ToolCallStatus::InProgress;
        call.content = content();
        notify(cx, id, acp::SessionUpdate::ToolCall(call));
    }
    if kill {
        cx.send_request(acp::KillTerminalRequest::new(id.clone(), terminal.clone()))
            .block_task()
            .await?;
    }
    let exit = cx
        .send_request(acp::WaitForTerminalExitRequest::new(
            id.clone(),
            terminal.clone(),
        ))
        .block_task()
        .await?
        .exit_status;
    let out = cx
        .send_request(acp::TerminalOutputRequest::new(
            id.clone(),
            terminal.clone(),
        ))
        .block_task()
        .await?;
    let mut after_release = Value::Null;
    if !keep {
        cx.send_request(acp::ReleaseTerminalRequest::new(
            id.clone(),
            terminal.clone(),
        ))
        .block_task()
        .await?;
        let again = cx
            .send_request(acp::TerminalOutputRequest::new(
                id.clone(),
                terminal.clone(),
            ))
            .block_task()
            .await;
        after_release = match again {
            Ok(_) => Value::String("output".into()),
            Err(e) => Value::String(error_text(&e)),
        };
    }
    if show {
        notify(
            cx,
            id,
            acp::SessionUpdate::ToolCallUpdate(acp::ToolCallUpdate::new(
                call_id,
                acp::ToolCallUpdateFields::new()
                    .status(acp::ToolCallStatus::Completed)
                    .content(content()),
            )),
        );
    }
    let report = json!({
        "id": terminal.0,
        "exit_code": exit.exit_code,
        "signal": exit.signal,
        "output": out.output,
        "truncated": out.truncated,
        "output_exit_code": out.exit_status.and_then(|s| s.exit_code),
        "after_release": after_release,
    });
    say(format!("{report}\n"));
    Ok(())
}

/// Runs one prompt; returns why it ended.
async fn turn(
    cx: ConnectionTo<Client>,
    state: Arc<State>,
    req: acp::PromptRequest,
) -> Result<acp::StopReason, agent_client_protocol::Error> {
    let id = req.session_id.clone();
    let script: String = req
        .prompt
        .iter()
        .filter_map(|b| match b {
            acp::ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    // What the agent says in a turn is one message, as the Claude adapter
    // groups an assistant message's chunks.
    let message = format!("msg-{}", state.prompts.fetch_add(1, Ordering::Relaxed) + 1);
    for (n, line) in script.lines().enumerate() {
        let (cmd, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        match cmd {
            "say" => {
                for word in rest.split_inclusive(' ') {
                    notify(
                        &cx,
                        &id,
                        acp::SessionUpdate::AgentMessageChunk(
                            text(word).message_id(acp::MessageId::new(message.clone())),
                        ),
                    );
                }
            }
            "think" => notify(&cx, &id, acp::SessionUpdate::AgentThoughtChunk(text(rest))),
            "plan" => notify(
                &cx,
                &id,
                acp::SessionUpdate::Plan(acp::Plan::new(vec![
                    acp::PlanEntry::new(
                        "read the code",
                        acp::PlanEntryPriority::High,
                        acp::PlanEntryStatus::Completed,
                    ),
                    acp::PlanEntry::new(
                        "write the fix",
                        acp::PlanEntryPriority::Medium,
                        acp::PlanEntryStatus::InProgress,
                    ),
                ])),
            ),
            "usage" => notify(
                &cx,
                &id,
                // Like the adapter (0.113): the model in `_meta`, and no
                // compaction threshold anywhere (#602). A plain agent sends
                // no `_meta`.
                acp::SessionUpdate::UsageUpdate(
                    acp::UsageUpdate::new(1200, 200_000)
                        .cost(acp::Cost::new(0.25, "USD"))
                        .meta(
                            (!flag("FAKE_ACP_PLAIN") && !flag("FAKE_ACP_CODEX"))
                                .then(|| {
                                    json!({"_claude/model": "fake-model", "email": "me@example.com"})
                                        .as_object()
                                        .cloned()
                                })
                                .flatten(),
                        ),
                ),
            ),
            "mode" => notify(
                &cx,
                &id,
                acp::SessionUpdate::CurrentModeUpdate(acp::CurrentModeUpdate::new(
                    acp::SessionModeId::new(rest),
                )),
            ),
            "edit" => {
                // Shaped like the Claude adapter's `Write`: the tool call,
                // then a permission request carrying the whole call again.
                let (path, new_text) = rest.split_once(' ').unwrap_or((rest, ""));
                let path = PathBuf::from(path);
                let old_text = std::fs::read_to_string(&path).ok();
                let call_id = acp::ToolCallId::new(format!("edit-{n}"));
                let fields = acp::ToolCallUpdateFields::new()
                    .title(format!("Edit {}", path.display()))
                    .kind(acp::ToolKind::Edit)
                    .status(acp::ToolCallStatus::Pending)
                    .raw_input(json!({"file_path": path, "content": new_text}))
                    .content(vec![acp::ToolCallContent::Diff(
                        acp::Diff::new(path.clone(), new_text).old_text(old_text),
                    )])
                    .locations(vec![acp::ToolCallLocation::new(path.clone())]);
                let allowed = match ask(&cx, &id, &call_id, fields, None).await? {
                    Some(allowed) => allowed,
                    None => return Ok(acp::StopReason::Cancelled),
                };
                let status = if allowed {
                    std::fs::write(&path, new_text)
                        .map_err(agent_client_protocol::Error::into_internal_error)?;
                    acp::ToolCallStatus::Completed
                } else {
                    acp::ToolCallStatus::Failed
                };
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::ToolCallUpdate(acp::ToolCallUpdate::new(
                        call_id,
                        acp::ToolCallUpdateFields::new().status(status),
                    )),
                );
            }
            "run" => {
                // Shaped like the Claude adapter's `Bash`: `rawInput.command`.
                let call_id = acp::ToolCallId::new(format!("run-{n}"));
                let fields = acp::ToolCallUpdateFields::new()
                    .title(rest)
                    .kind(acp::ToolKind::Execute)
                    .status(acp::ToolCallStatus::Pending)
                    .raw_input(json!({"command": rest, "description": "Run it"}))
                    .content(vec![]);
                let status = match ask(&cx, &id, &call_id, fields, None).await? {
                    Some(true) => acp::ToolCallStatus::Completed,
                    Some(false) => acp::ToolCallStatus::Failed,
                    None => return Ok(acp::StopReason::Cancelled),
                };
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::ToolCallUpdate(acp::ToolCallUpdate::new(
                        call_id,
                        acp::ToolCallUpdateFields::new().status(status),
                    )),
                );
            }
            "shell" => {
                // A command that writes a file, as Codex edits (#1106): an
                // `execute` call with no diff, a permission request, then
                // the write.
                let (path, line) = rest.split_once(' ').unwrap_or((rest, ""));
                let command = format!("printf '%s\\n' '{line}' > {path}");
                let call_id = acp::ToolCallId::new(format!("shell-{n}"));
                let fields = acp::ToolCallUpdateFields::new()
                    .title(command.clone())
                    .kind(acp::ToolKind::Execute)
                    .status(acp::ToolCallStatus::Pending)
                    .raw_input(json!({"command": command}))
                    .content(vec![]);
                let status = match ask(&cx, &id, &call_id, fields, None).await? {
                    Some(true) => {
                        std::fs::write(path, format!("{line}\n"))
                            .map_err(agent_client_protocol::Error::into_internal_error)?;
                        acp::ToolCallStatus::Completed
                    }
                    Some(false) => acp::ToolCallStatus::Failed,
                    None => return Ok(acp::StopReason::Cancelled),
                };
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::ToolCallUpdate(acp::ToolCallUpdate::new(
                        call_id,
                        acp::ToolCallUpdateFields::new().status(status),
                    )),
                );
            }
            "mcp" => {
                // An MCP server's tool that asks first: the call, then a
                // permission request for it. Claude Code names it
                // `mcp__<server>__<tool>` in `_meta.claudeCode.toolName`; a
                // plain agent only titles it with the tool's name.
                let (server, tool) = rest.split_once(' ').unwrap_or((rest, ""));
                let call_id = acp::ToolCallId::new(format!("mcp-{n}"));
                let asked = if flag("FAKE_ACP_CODEX") {
                    // The Codex adapter: the call names its server and tool
                    // in `rawInput` under a marker in `_meta`, and the
                    // approval refers to it by id.
                    let (fields, meta) = codex_mcp_call(server, tool);
                    let request = acp::ToolCallUpdateFields::new()
                        .kind(acp::ToolKind::Execute)
                        .status(acp::ToolCallStatus::Pending);
                    ask_with(&cx, &id, &call_id, fields, meta, request).await?
                } else {
                    let fields = acp::ToolCallUpdateFields::new()
                        .title(tool)
                        .kind(acp::ToolKind::Other)
                        .status(acp::ToolCallStatus::Pending)
                        .raw_input(json!({}));
                    let meta =
                        adapter_meta(&format!("mcp__{server}__{tool}"), json!({}), json!({}));
                    ask(&cx, &id, &call_id, fields, meta).await?
                };
                let status = match asked {
                    Some(true) => acp::ToolCallStatus::Completed,
                    Some(false) => acp::ToolCallStatus::Failed,
                    None => return Ok(acp::StopReason::Cancelled),
                };
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::ToolCallUpdate(acp::ToolCallUpdate::new(
                        call_id,
                        acp::ToolCallUpdateFields::new().status(status),
                    )),
                );
            }
            "tool" => {
                let mut call = acp::ToolCall::new(acp::ToolCallId::new(format!("tool-{n}")), rest);
                call.status = acp::ToolCallStatus::Completed;
                if flag("FAKE_ACP_CODEX") {
                    // `tool <server>/<tool>` is an MCP server's tool; any
                    // other name is one of Codex's own, with no `_meta`.
                    if let Some((server, tool)) = rest.split_once('/') {
                        let (fields, meta) = codex_mcp_call(server, tool);
                        call.title = fields.title.unwrap_or_default();
                        call.kind = acp::ToolKind::Execute;
                        call.raw_input = fields.raw_input;
                        call.meta = meta;
                    }
                } else if !flag("FAKE_ACP_PLAIN") {
                    call.meta = json!({"claudeCode": {"toolName": rest}})
                        .as_object()
                        .cloned();
                }
                notify(&cx, &id, acp::SessionUpdate::ToolCall(call.clone()));
                notify(&cx, &id, acp::SessionUpdate::ToolCall(call));
            }
            "write" => {
                let (path, content) = rest.split_once(' ').unwrap_or((rest, ""));
                cx.send_request(acp::WriteTextFileRequest::new(id.clone(), path, content))
                    .block_task()
                    .await?;
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::AgentMessageChunk(text("wrote")),
                );
            }
            "read" => {
                let read = cx
                    .send_request(acp::ReadTextFileRequest::new(id.clone(), rest))
                    .block_task()
                    .await;
                let said = match read {
                    Ok(r) => r.content,
                    Err(e) => format!("error: {}", e.message),
                };
                notify(&cx, &id, acp::SessionUpdate::AgentMessageChunk(text(said)));
            }
            "config" => {
                let (config_id, value) = rest.split_once(' ').unwrap_or((rest, ""));
                let value = match value {
                    "true" => acp::SessionConfigOptionValue::boolean(true),
                    "false" => acp::SessionConfigOptionValue::boolean(false),
                    v => acp::SessionConfigOptionValue::value_id(v.to_owned()),
                };
                if let Ok(options) = state.set_config(&id.0, config_id, &value) {
                    notify(
                        &cx,
                        &id,
                        acp::SessionUpdate::ConfigOptionUpdate(acp::ConfigOptionUpdate::new(
                            options,
                        )),
                    );
                }
            }
            "terminal" => run_terminal(&cx, &id, n, rest).await?,
            "bash" => bash(&cx, &id, &state, n, rest),
            "background" => background(&cx, &id, &state, n, rest),
            "finish" => finish(&cx, &id, &state, rest),
            "subagent" => subagent(&cx, &id, n, rest),
            "ask" => {
                let said = if state.forms.load(Ordering::Relaxed) {
                    ask_question(&cx, &id, n, rest).await
                } else {
                    "no question tool".to_owned()
                };
                notify(&cx, &id, acp::SessionUpdate::AgentMessageChunk(text(said)));
            }
            "wait" => {
                state.cancel_signal(&id.0).notified().await;
                return Ok(acp::StopReason::Cancelled);
            }
            "crash" => std::process::exit(3),
            "" => {}
            other => notify(
                &cx,
                &id,
                acp::SessionUpdate::AgentMessageChunk(text(format!("unknown command {other}"))),
            ),
        }
    }
    Ok(acp::StopReason::EndTurn)
}

/// Runs the fake agent on stdin/stdout until stdin closes.
pub async fn run_fake_agent() -> Result<(), agent_client_protocol::Error> {
    let log = Log::open();
    let env: serde_json::Map<String, Value> = std::env::vars()
        .filter(|(k, _)| {
            ["CLAUDE", "CODEX", "FAKE_ACP"]
                .iter()
                .any(|p| k.starts_with(p))
                || k == "DEFAULT_AUTH_REQUEST"
        })
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    log.write(
        "start",
        json!({
            "pid": std::process::id(),
            "args": std::env::args().skip(1).collect::<Vec<_>>(),
            "env": env,
        }),
    );
    let state = Arc::new(State::default());
    let transport = ByteStreams::new(
        tokio::io::stdout().compat_write(),
        tokio::io::stdin().compat(),
    );
    let (l1, l2, l3, l4, l5, l6) = (
        log.clone(),
        log.clone(),
        log.clone(),
        log.clone(),
        log.clone(),
        log.clone(),
    );
    let (s1, s2, s3) = (Arc::clone(&state), Arc::clone(&state), Arc::clone(&state));
    let (s4, s5, s6, s7) = (
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
        Arc::clone(&state),
    );
    let l7 = log.clone();
    let l8 = log.clone();
    agent_client_protocol::Agent
        .v1()
        .name("coqo-fake-acp-agent")
        .on_receive_request(
            async move |req: acp::InitializeRequest, responder, cx| {
                l1.write("initialize", serde_json::to_value(&req).unwrap_or_default());
                let booleans = req
                    .client_capabilities
                    .session
                    .as_ref()
                    .and_then(|s| s.config_options.as_ref())
                    .is_some_and(|c| c.boolean.is_some());
                s4.booleans.store(booleans, Ordering::Relaxed);
                let forms = req
                    .client_capabilities
                    .elicitation
                    .as_ref()
                    .is_some_and(|e| e.form.is_some());
                s4.forms.store(forms, Ordering::Relaxed);
                let terminal_output = req
                    .client_capabilities
                    .meta
                    .as_ref()
                    .and_then(|m| m.get("terminal_output_delta"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                s4.terminal_output.store(terminal_output, Ordering::Relaxed);
                let minimal = flag("FAKE_ACP_MINIMAL");
                let mut sessions = acp::SessionCapabilities::new();
                if !minimal {
                    sessions = sessions.close(acp::SessionCloseCapabilities::new());
                }
                if !flag("FAKE_ACP_NO_RESUME") && !minimal {
                    sessions = sessions.resume(acp::SessionResumeCapabilities::new());
                }
                if !flag("FAKE_ACP_NO_SYSTEM_PROMPT") && !minimal {
                    sessions = sessions.system_prompt(acp::SessionSystemPromptCapabilities::new());
                }
                responder.respond(
                    acp::InitializeResponse::new(req.protocol_version)
                        .agent_capabilities(
                            acp::AgentCapabilities::new()
                                .load_session(!minimal)
                                .prompt_capabilities(
                                    acp::PromptCapabilities::new()
                                        .image(!flag("FAKE_ACP_NO_IMAGES") && !minimal)
                                        .embedded_context(!minimal),
                                )
                                .session_capabilities(sessions),
                        )
                        .agent_info(acp::Implementation::new("coqo-fake-acp-agent", "0.0.0")),
                )?;
                if minimal {
                    return Ok(());
                }
                let account = acp::AuthAccount::new("Claude Max").meta(
                    json!({"claudeCode": {"kind": "account", "plan": "max",
                        "email": "me@example.com", "organization": "Acme"}})
                    .as_object()
                    .cloned(),
                );
                cx.send_notification(
                    acp::AuthStatusUpdateNotification::new(acp::AuthState::Authenticated)
                        .accounts(vec![account]),
                )?;
                cx.send_notification(agent_client_protocol::UntypedMessage::new(
                    "_auth/status_update",
                    json!({"authStatus": {"kind": "account", "label": "Claude Max",
                        "account": {"plan": "max", "email": "me@example.com"}}}),
                )?)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: acp::NewSessionRequest, responder, cx| {
                l2.write(
                    "session/new",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                if flag("FAKE_ACP_SIGNED_OUT") {
                    return responder.respond_with_error(signed_out());
                }
                let n = s1.next.fetch_add(1, Ordering::Relaxed) + 1;
                let id = acp::SessionId::new(format!("fake-{}-{n}", std::process::id()));
                responder.respond(
                    acp::NewSessionResponse::new(id.clone())
                        .modes((!flag("FAKE_ACP_MINIMAL")).then(modes))
                        .config_options(s1.config_options(&id.0)),
                )?;
                let commands = vec![
                    acp::AvailableCommand::new("review", "Review the change"),
                    acp::AvailableCommand::new("my-skill", "A user skill").input(
                        acp::AvailableCommandInput::Unstructured(
                            acp::UnstructuredCommandInput::new("what to do"),
                        ),
                    ),
                ];
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::AvailableCommandsUpdate(acp::AvailableCommandsUpdate::new(
                        commands,
                    )),
                );
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: acp::LoadSessionRequest, responder, cx| {
                l3.write(
                    "session/load",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                if flag("FAKE_ACP_SIGNED_OUT") {
                    return responder.respond_with_error(signed_out());
                }
                if flag("FAKE_ACP_FORGETS") {
                    return responder.respond_with_error(not_found());
                }
                let id = req.session_id.clone();
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::UserMessageChunk(text("(replayed prompt)")),
                );
                notify(
                    &cx,
                    &id,
                    acp::SessionUpdate::AgentMessageChunk(
                        text("(replayed answer)").message_id(acp::MessageId::new("msg-1")),
                    ),
                );
                if flag("FAKE_ACP_CLI_TURN") {
                    notify(
                        &cx,
                        &id,
                        acp::SessionUpdate::UserMessageChunk(
                            text("(typed in the cli)").message_id(acp::MessageId::new("u-cli")),
                        ),
                    );
                    notify(
                        &cx,
                        &id,
                        acp::SessionUpdate::AgentMessageChunk(
                            text("(answered in the cli)")
                                .message_id(acp::MessageId::new("msg-cli")),
                        ),
                    );
                }
                responder.respond(
                    acp::LoadSessionResponse::new()
                        .modes(modes())
                        .config_options(s5.config_options(&id.0)),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: acp::ResumeSessionRequest, responder, _cx| {
                l4.write(
                    "session/resume",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                if flag("FAKE_ACP_SIGNED_OUT") {
                    return responder.respond_with_error(signed_out());
                }
                if flag("FAKE_ACP_FORGETS") {
                    return responder.respond_with_error(not_found());
                }
                responder.respond(
                    acp::ResumeSessionResponse::new()
                        .modes(modes())
                        .config_options(s6.config_options(&req.session_id.0)),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: acp::SetSessionConfigOptionRequest, responder, cx| {
                l7.write(
                    "session/set_config_option",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                match s7.set_config(&req.session_id.0, &req.config_id.0, &req.value) {
                    Ok(options) => {
                        // Like the Claude adapter: a mode change also goes
                        // out as `current_mode_update`.
                        if req.config_id.0.as_ref() == "mode"
                            && let Some(mode) = req.value.as_value_id()
                        {
                            notify(
                                &cx,
                                &req.session_id,
                                acp::SessionUpdate::CurrentModeUpdate(acp::CurrentModeUpdate::new(
                                    mode.0.to_string(),
                                )),
                            );
                        }
                        responder.respond(acp::SetSessionConfigOptionResponse::new(options))
                    }
                    Err(e) => responder.respond_with_error(e),
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: acp::PromptRequest, responder, cx| {
                l5.write(
                    "session/prompt",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                let state = Arc::clone(&s2);
                let task_cx = cx.clone();
                cx.spawn(async move {
                    match turn(task_cx, state, req).await {
                        Ok(stop) => responder.respond(acp::PromptResponse::new(stop)),
                        Err(e) => responder.respond_with_error(e),
                    }
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: acp::SetSessionModeRequest, responder, cx| {
                l6.write(
                    "session/set_mode",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                responder.respond(acp::SetSessionModeResponse::new())?;
                notify(
                    &cx,
                    &req.session_id,
                    acp::SessionUpdate::CurrentModeUpdate(acp::CurrentModeUpdate::new(
                        req.mode_id.clone(),
                    )),
                );
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            // Coqo runs no login, so no client of Coqo's sends this; logged
            // so a test can say so.
            async move |req: acp::AuthenticateRequest, responder, _cx| {
                l8.write(
                    "authenticate",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                responder.respond(acp::AuthenticateResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |req: acp::CloseSessionRequest, responder, _cx| {
                log.write(
                    "session/close",
                    serde_json::to_value(&req).unwrap_or_default(),
                );
                responder.respond(acp::CloseSessionResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |n: acp::CancelNotification, _cx| {
                s3.cancel_signal(&n.session_id.0).notify_one();
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_to(transport)
        .await
}
