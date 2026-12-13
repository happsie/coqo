// SPDX-License-Identifier: Apache-2.0

//! The agents' run tools (ADR 0066, v3, #1320): `run_list`, `run_start`,
//! `run_stop`, `run_logs` and `run_wait_ready`, daemon MCP tools on the
//! [`RunService`].
//!
//! They exist because a managed run is Coqo's own: the user's
//! configurations, one run per worktree with its own port, the same run the
//! Run tab and the worktree pill show. A harness can start a process, but
//! not that one (ADR 0014, *Editor-only tools*).
//!
//! **Where.** A tool acts on the calling session's own worktree. With
//! `worktree` (a workspace id or a worktree's folder, as `list_projects`
//! reports them) it reaches another worktree only where the orchestrator's
//! scope reaches (ADR 0057): any worktree of the caller's project, every
//! project for a Home chat, and never anything but its own for a child.
//!
//! **Trust.** A configuration from the repository's `.coqo/run.toml` runs
//! only once the user has trusted that file's content (ADR 0066,
//! *Security*). An agent can't trust it: `run_start` returns an error that
//! says the user has to run it once from the Run button, where the trust
//! prompt is. The service enforces it; this module only words the error.
//!
//! **Whose run.** A run an agent starts is the same run as the user's: the
//! Run tab, the dropdown and the pill show it, and [`RunInfo::agent`] says
//! which agent started it (the Run tab's tooltip).

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use coqo_agents::model::SessionId;
use coqo_protocol::ErrorObject;
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::run::{
    ConfigsParams, RUN_UNKNOWN_CONFIG, RUN_UNTRUSTED, RunAgent, RunConfig, RunConfigs, RunInfo,
    RunParams, RunSource, RunState, SHARED_FILE,
};
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceInfo, WorkspaceParams};
use serde_json::{Map, Value, json};

use super::output::Read;
use super::{RunHandle, RunService};
use crate::mcp_tools::{DaemonTool, McpToolService, ToolFuture, ToolOutput};
use crate::orchestrator::{Orchestrator, Scope};

/// The provider the run tools are listed under.
pub const PROVIDER: &str = "coqod";

/// Lines `run_logs` returns without `tail`.
const DEFAULT_TAIL: usize = 200;
/// The most lines `run_logs` returns.
const MAX_TAIL: usize = 2000;
/// `run_wait_ready`'s timeout without `timeout_seconds`, and its maximum.
const DEFAULT_WAIT: u64 = 60;
const MAX_WAIT: u64 = 600;
/// How often `run_wait_ready` tries the port.
const PORT_POLL: Duration = Duration::from_millis(250);
/// Output lines a failed wait shows.
const FAILURE_TAIL: usize = 40;

/// What the run tools work with.
#[derive(Debug)]
pub struct RunTools {
    pub runs: Arc<RunService>,
    /// Workspaces, sessions and the orchestrator's scope.
    pub cx: Arc<Orchestrator>,
}

/// Offer the run tools through `mcp`.
pub fn register(mcp: &McpToolService, tools: &Arc<RunTools>) {
    for kind in [
        Kind::List,
        Kind::Start,
        Kind::Stop,
        Kind::Logs,
        Kind::WaitReady,
    ] {
        mcp.add_builtin(Arc::new(RunTool {
            kind,
            tools: Arc::clone(tools),
        }));
    }
}

/// The names of the run tools.
pub const NAMES: [&str; 5] = [
    "run_list",
    "run_start",
    "run_stop",
    "run_logs",
    "run_wait_ready",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    List,
    Start,
    Stop,
    Logs,
    WaitReady,
}

#[derive(Debug)]
struct RunTool {
    kind: Kind,
    tools: Arc<RunTools>,
}

fn schema(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(o) => o,
        _ => Map::new(),
    }
}

fn worktree_prop() -> Value {
    json!({
        "type": "string",
        "description": "Another worktree: its folder, or its workspace id from list_projects. \
                        Default: your own worktree.",
    })
}

fn config_prop() -> Value {
    json!({"type": "string", "description": "The run configuration's name, from run_list."})
}

impl DaemonTool for RunTool {
    fn info(&self) -> ToolInfo {
        let (name, title, description, input, read_only) = match self.kind {
            Kind::List => (
                "run_list",
                "Run configurations",
                "The user's run configurations for this project (how its services run: \
                 command, directory, port) and how each runs in this worktree: running, its \
                 port and URL, or how it ended. Use it before starting a service to try a \
                 change, instead of starting one yourself in a shell: a run gets its own \
                 port per worktree and the user sees it in Coqo's Run tab.",
                json!({"type": "object", "properties": {"worktree": worktree_prop()}}),
                true,
            ),
            Kind::Start => (
                "run_start",
                "Start a run",
                "Start a run configuration in this worktree (it runs in Coqo, not in your \
                 shell, and keeps running after your turn). Returns its port and URL; then \
                 call run_wait_ready. A configuration that already runs is left running \
                 unless `restart` is true (restart it after changing its code). A \
                 configuration from the repository's .coqo/run.toml runs only once the user \
                 has trusted that file; you can't trust it for them.",
                json!({
                    "type": "object",
                    "properties": {
                        "config": config_prop(),
                        "restart": {"type": "boolean", "description": "Restart it if it runs."},
                        "worktree": worktree_prop(),
                    },
                    "required": ["config"],
                }),
                false,
            ),
            Kind::Stop => (
                "run_stop",
                "Stop a run",
                "Stop a run in this worktree (SIGTERM, then SIGKILL after 5 s). Its output \
                 stays readable with run_logs.",
                json!({
                    "type": "object",
                    "properties": {"config": config_prop(), "worktree": worktree_prop()},
                    "required": ["config"],
                }),
                false,
            ),
            Kind::Logs => (
                "run_logs",
                "Read a run's output",
                "A run's output as plain text (colours and cursor moves removed), the last \
                 `tail` lines (default 200). Pass the `next` of an earlier call as `since` to \
                 read only what came after it.",
                json!({
                    "type": "object",
                    "properties": {
                        "config": config_prop(),
                        "tail": {"type": "integer", "minimum": 1, "maximum": MAX_TAIL,
                                 "description": "At most this many of the last lines."},
                        "since": {"type": "integer", "minimum": 0,
                                  "description": "Only lines from this number on (`next` of an earlier call)."},
                        "worktree": worktree_prop(),
                    },
                    "required": ["config"],
                }),
                true,
            ),
            Kind::WaitReady => (
                "run_wait_ready",
                "Wait until a run is ready",
                "Wait until a started run is ready: its output matches the configuration's \
                 `ready` pattern, or, without one, its port accepts connections. Returns as \
                 soon as it is ready, or an error with its last output if it exits first or \
                 the timeout passes.",
                json!({
                    "type": "object",
                    "properties": {
                        "config": config_prop(),
                        "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": MAX_WAIT,
                                            "description": "Give up after this long (default 60)."},
                        "worktree": worktree_prop(),
                    },
                    "required": ["config"],
                }),
                true,
            ),
        };
        ToolInfo {
            name: name.to_owned(),
            title: Some(title.to_owned()),
            description: description.to_owned(),
            input_schema: schema(input),
            read_only,
            provider: PROVIDER.to_owned(),
        }
    }

    fn call(&self, workspace: String, session: String, args: Map<String, Value>) -> ToolFuture<'_> {
        Box::pin(async move {
            let t = &self.tools;
            let target = t.target(&workspace, &session, &args).await?;
            match self.kind {
                Kind::List => t.list(&target).await,
                Kind::Start => t.start(&target, &session, &args).await,
                Kind::Stop => t.stop(&target, &args).await,
                Kind::Logs => t.logs(&target, &args),
                Kind::WaitReady => t.wait_ready(&target, &args).await,
            }
        })
    }
}

fn str_arg<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn u64_arg(args: &Map<String, Value>, key: &str) -> Option<u64> {
    args.get(key).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
    })
}

fn config_arg(args: &Map<String, Value>) -> Result<&str, String> {
    str_arg(args, "config").ok_or_else(|| "`config` (a configuration's name) is required".into())
}

/// The worktree a call acts on.
#[derive(Debug)]
struct Target {
    ws: WorkspaceInfo,
}

impl Target {
    fn id(&self) -> &WorkspaceId {
        &self.ws.id
    }

    fn root(&self) -> &str {
        self.ws.roots.first().map_or("", |r| r.path.as_str())
    }
}

impl RunTools {
    /// Over the daemon's run service and orchestrator context.
    pub fn new(runs: Arc<RunService>, cx: Arc<Orchestrator>) -> Arc<Self> {
        Arc::new(Self { runs, cx })
    }

    async fn get(&self, id: &str) -> Result<WorkspaceInfo, String> {
        self.cx
            .workspaces
            .get(WorkspaceParams {
                id: WorkspaceId(id.to_owned()),
            })
            .await
            .map_err(|e| e.message)
    }

    /// The caller's worktree, or the one `worktree` names within its reach.
    async fn target(
        &self,
        workspace: &str,
        session: &str,
        args: &Map<String, Value>,
    ) -> Result<Target, String> {
        let own = self.get(workspace).await?;
        let Some(named) = str_arg(args, "worktree") else {
            return Ok(Target { ws: own });
        };
        if named == own.id.0 || own.roots.first().is_some_and(|r| same_path(&r.path, named)) {
            return Ok(Target { ws: own });
        }
        let scope: Scope = self.cx.scope(workspace, session).await.map_err(|_| {
            "this session runs configurations in its own worktree only; leave out `worktree`"
                .to_owned()
        })?;
        let all = self
            .cx
            .workspaces
            .list()
            .await
            .map_err(|e| e.message)?
            .workspaces;
        let found = all.into_iter().find(|ws| {
            ws.id.0 == named || ws.roots.first().is_some_and(|r| same_path(&r.path, named))
        });
        match found {
            Some(ws) if scope.allows_workspace(&ws) => Ok(Target { ws }),
            Some(_) => Err(format!(
                "{named} is outside the projects this session reaches"
            )),
            None => Err(format!(
                "no worktree open in Coqo is {named}: pass a worktree's folder or workspace id \
                 from list_projects"
            )),
        }
    }

    async fn configs(&self, target: &Target) -> Result<RunConfigs, String> {
        self.runs
            .configs(ConfigsParams {
                workspace: target.id().clone(),
            })
            .await
            .map_err(|e| e.message)
    }

    /// The configuration `name`, or an error naming the ones there are.
    async fn config(&self, target: &Target, name: &str) -> Result<(RunConfig, bool), String> {
        let configs = self.configs(target).await?;
        let untrusted = configs.trust.is_some();
        match configs.configs.into_iter().find(|c| c.name == name) {
            Some(c) => {
                let needs_trust = untrusted && c.source == RunSource::File;
                Ok((c, needs_trust))
            }
            None => Err(unknown(name, &self.configs(target).await?)),
        }
    }

    async fn list(&self, target: &Target) -> ToolOutput {
        let configs = self.configs(target).await?;
        let runs = self.runs.runs_of(target.id());
        let untrusted = configs.trust.is_some();
        let mut text = if configs.configs.is_empty() {
            format!(
                "No run configurations in {}. The user adds them in Coqo (the Run button on the \
                 worktree strip) or in {SHARED_FILE}.",
                target.root()
            )
        } else {
            format!("Run configurations in {}:", target.root())
        };
        let mut out = Vec::new();
        for c in &configs.configs {
            let run = runs.iter().find(|r| r.config == c.name);
            let needs_trust = untrusted && c.source == RunSource::File;
            text.push_str(&format!("\n- {}: `{}`", c.name, c.command));
            if c.cwd != "." {
                text.push_str(&format!(" in {}", c.cwd));
            }
            let mut notes = Vec::new();
            notes.push(match c.source {
                RunSource::Coqo => "saved in Coqo".to_owned(),
                RunSource::File => format!("from {SHARED_FILE}"),
            });
            if needs_trust {
                notes.push("not trusted yet: the user must run it once first".to_owned());
            }
            if let Some(ready) = &c.ready {
                notes.push(format!("ready when the output matches `{ready}`"));
            }
            notes.push(match run {
                Some(r) => run_summary(r),
                None => "not running".to_owned(),
            });
            text.push_str(&format!(" ({})", notes.join("; ")));
            out.push(json!({
                "name": c.name,
                "source": c.source,
                "command": c.command,
                "cwd": c.cwd,
                "before": c.before,
                "port": c.port,
                "ready": c.ready,
                "trusted": !needs_trust,
                "run": run.map(run_json),
            }));
        }
        for p in &configs.problems {
            let about = p
                .config
                .as_deref()
                .map(|c| format!(" ({c})"))
                .unwrap_or_default();
            text.push_str(&format!("\nProblem in {}{about}: {}", p.file, p.message));
        }
        Ok((
            text,
            Some(json!({"worktree": target.root(), "configs": out, "problems": configs.problems})),
        ))
    }

    async fn start(&self, target: &Target, session: &str, args: &Map<String, Value>) -> ToolOutput {
        let name = config_arg(args)?;
        let restart = args
            .get("restart")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (_, needs_trust) = self.config(target, name).await?;
        if needs_trust {
            return Err(untrusted(name));
        }
        let before = self.runs.handle(target.id(), name).map(|h| h.info);
        let was_running = before.as_ref().is_some_and(|r| r.state.is_running());
        if was_running && !restart {
            let run = before.expect("checked");
            return Ok((
                format!(
                    "{name} is already running ({}). Pass `restart: true` to restart it.",
                    run_summary(&run)
                ),
                Some(run_json(&run)),
            ));
        }
        let agent = Some(RunAgent {
            session: session.to_owned(),
            title: self
                .cx
                .sessions
                .info(&SessionId(session.to_owned()))
                .ok()
                .and_then(|i| i.title),
        });
        let p = RunParams {
            workspace: target.id().clone(),
            config: name.to_owned(),
        };
        let result = if restart {
            self.runs.restart_as(p, agent).await
        } else {
            self.runs.start_as(p, agent).await
        };
        let run = result.map_err(|e| start_error(name, &e))?;
        let verb = if was_running { "Restarted" } else { "Started" };
        let mut text = format!("{verb} {name} in {}", run.cwd);
        if let Some(port) = run.port {
            text.push_str(&format!(" on port {port} (http://localhost:{port})"));
        }
        text.push_str(". Call run_wait_ready before using it, and run_logs to read its output.");
        Ok((text, Some(run_json(&run))))
    }

    async fn stop(&self, target: &Target, args: &Map<String, Value>) -> ToolOutput {
        let name = config_arg(args)?;
        let Some(handle) = self.runs.handle(target.id(), name) else {
            self.config(target, name).await?;
            return Ok((format!("{name} is not running."), None));
        };
        if !handle.info.state.is_running() {
            return Ok((
                format!("{name} is not running ({}).", run_summary(&handle.info)),
                Some(run_json(&handle.info)),
            ));
        }
        let run = self
            .runs
            .stop(RunParams {
                workspace: target.id().clone(),
                config: name.to_owned(),
            })
            .await
            .map_err(|e| e.message)?;
        Ok((format!("Stopped {name}."), Some(run_json(&run))))
    }

    fn logs(&self, target: &Target, args: &Map<String, Value>) -> ToolOutput {
        let name = config_arg(args)?;
        let handle = self.ran(target, name)?;
        let tail = u64_arg(args, "tail")
            .map_or(DEFAULT_TAIL, |t| usize::try_from(t).unwrap_or(MAX_TAIL))
            .clamp(1, MAX_TAIL);
        let read = handle.output.read(u64_arg(args, "since"), Some(tail));
        let mut text = format!("{name}: {}.", run_summary(&handle.info));
        text.push_str(&format!(" {}", lines_note(&read)));
        let body = read.text();
        if !body.is_empty() {
            text.push_str("\n\n");
            text.push_str(&body);
        }
        Ok((
            text,
            Some(json!({
                "run": run_json(&handle.info),
                "from": read.from,
                "next": read.next,
                "dropped": read.dropped,
                "text": body,
            })),
        ))
    }

    /// The run of `name` here, or an error saying it has not run.
    fn ran(&self, target: &Target, name: &str) -> Result<RunHandle, String> {
        self.runs.handle(target.id(), name).ok_or_else(|| {
            format!("{name} has not run in this worktree since Coqo's daemon started; start it with run_start")
        })
    }

    async fn wait_ready(&self, target: &Target, args: &Map<String, Value>) -> ToolOutput {
        let name = config_arg(args)?;
        let handle = self.ran(target, name)?;
        if !handle.info.state.is_running() {
            return Err(ended_text(name, &handle, "is not running"));
        }
        let pattern = super::config::Config {
            ready: handle.ready.clone(),
            ..Default::default()
        }
        .ready_pattern()?;
        let port = handle.info.port;
        if pattern.is_none() && port.is_none() {
            return Err(format!(
                "{name} has no `ready` pattern and no port, so Coqo can't tell when it is ready; \
                 read run_logs instead (the user can add a `ready` pattern to the configuration)"
            ));
        }
        let timeout = Duration::from_secs(
            u64_arg(args, "timeout_seconds")
                .unwrap_or(DEFAULT_WAIT)
                .clamp(1, MAX_WAIT),
        );
        let deadline = tokio::time::Instant::now() + timeout;
        let mut changes = handle.output.subscribe();
        let mut cursor = 0;
        let terminal = handle.terminal.clone();
        let exited = terminal.wait();
        tokio::pin!(exited);
        loop {
            if let Some(re) = &pattern {
                let read = handle.output.read(Some(cursor), None);
                let hit = read
                    .lines
                    .iter()
                    .chain(read.partial.iter())
                    .find(|l| re.is_match(l));
                if let Some(line) = hit {
                    return Ok(ready_text(
                        name,
                        &handle.info,
                        &format!("its output matched: {line}"),
                    ));
                }
                cursor = read.next;
            } else if let Some(port) = port
                && accepts(port).await
            {
                return Ok(ready_text(
                    name,
                    &handle.info,
                    &format!("port {port} accepts connections"),
                ));
            }
            tokio::select! {
                code = &mut exited => {
                    // The reader has taken all of the output by the time the
                    // process is reported gone; the run's own state may lag.
                    let mut handle = self
                        .runs
                        .handle(target.id(), name)
                        .filter(|h| h.terminal.id() == terminal.id())
                        .unwrap_or_else(|| handle.clone());
                    if handle.info.state.is_running() {
                        handle.info.state = RunState::Exited { code };
                    }
                    return Err(ended_text(name, &handle, "ended before it was ready"));
                }
                () = tokio::time::sleep_until(deadline) => {
                    let read = handle.output.read(None, Some(FAILURE_TAIL));
                    return Err(format!(
                        "{name} was not ready after {}s (it is still running). Its last output:\n\n{}",
                        timeout.as_secs(),
                        read.text()
                    ));
                }
                _ = changes.changed(), if pattern.is_some() => {}
                () = tokio::time::sleep(PORT_POLL), if pattern.is_none() => {}
            }
        }
    }
}

/// Whether something listens on `port` on this machine.
async fn accepts(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    matches!(
        tokio::time::timeout(Duration::from_secs(1), tokio::net::TcpStream::connect(addr)).await,
        Ok(Ok(_))
    )
}

fn same_path(a: &str, b: &str) -> bool {
    let canon = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| Path::new(p).to_path_buf());
    Path::new(a) == Path::new(b) || canon(a) == canon(b)
}

fn unknown(name: &str, configs: &RunConfigs) -> String {
    let names: Vec<&str> = configs.configs.iter().map(|c| c.name.as_str()).collect();
    if names.is_empty() {
        format!("no run configuration named {name:?}; this project has none")
    } else {
        format!(
            "no run configuration named {name:?}; there are: {}",
            names.join(", ")
        )
    }
}

fn untrusted(name: &str) -> String {
    format!(
        "{name} is in the repository's {SHARED_FILE}, which the user has not trusted (in its \
         current content), so it can't run yet. You can't trust it for them: ask the user to \
         run {name} once from Coqo's Run button, where Coqo shows them the file's commands to \
         trust."
    )
}

fn start_error(name: &str, e: &ErrorObject) -> String {
    match e.code {
        RUN_UNTRUSTED => untrusted(name),
        RUN_UNKNOWN_CONFIG => format!("no run configuration named {name:?}"),
        _ => format!("{name} did not start: {}", e.message),
    }
}

fn state_text(state: RunState) -> String {
    match state {
        RunState::Running => "running".to_owned(),
        RunState::Stopped => "stopped".to_owned(),
        RunState::Exited { code: Some(code) } => format!("exited with code {code}"),
        RunState::Exited { code: None } => "ended by a signal".to_owned(),
    }
}

fn run_summary(run: &RunInfo) -> String {
    let mut s = state_text(run.state);
    if run.state.is_running()
        && let Some(port) = run.port
    {
        s.push_str(&format!(" on port {port}, http://localhost:{port}"));
    }
    match &run.agent {
        Some(a) => s.push_str(&format!(
            ", started by agent {}",
            a.title.as_deref().unwrap_or(&a.session)
        )),
        None => s.push_str(", started by the user"),
    }
    s
}

fn run_json(run: &RunInfo) -> Value {
    let (state, code) = match run.state {
        RunState::Running => ("running", None),
        RunState::Stopped => ("stopped", None),
        RunState::Exited { code } => ("exited", code),
    };
    json!({
        "config": run.config,
        "state": state,
        "code": code,
        "port": run.port,
        "url": run.port.filter(|_| run.state.is_running()).map(|p| format!("http://localhost:{p}")),
        "cwd": run.cwd,
        "command": run.command,
        "startedAtMs": run.started_at_ms,
        "endedAtMs": run.ended_at_ms,
        "startedBy": run.agent.as_ref().map_or_else(|| json!("user"), |a| json!({"agent": a.session, "title": a.title})),
    })
}

fn lines_note(read: &Read) -> String {
    let mut note = if read.lines.is_empty() {
        "No new lines".to_owned()
    } else {
        format!(
            "Lines {} to {}",
            read.from,
            read.from + read.lines.len() as u64 - 1
        )
    };
    if read.dropped > 0 {
        note.push_str(&format!(
            " ({} earlier lines are no longer kept)",
            read.dropped
        ));
    }
    note.push_str(&format!(
        "; pass since: {} to read what comes next.",
        read.next
    ));
    if read.partial.is_some() {
        note.push_str(" The last line is not finished yet.");
    }
    note
}

fn ready_text(name: &str, run: &RunInfo, why: &str) -> (String, Option<Value>) {
    let mut text = format!("{name} is ready: {why}.");
    if let Some(port) = run.port {
        text.push_str(&format!(" It serves http://localhost:{port}."));
    }
    (text, Some(run_json(run)))
}

fn ended_text(name: &str, handle: &RunHandle, what: &str) -> String {
    let read = handle.output.read(None, Some(FAILURE_TAIL));
    format!(
        "{name} {what} ({}). Its last output:\n\n{}",
        state_text(handle.info.state),
        read.text()
    )
}
