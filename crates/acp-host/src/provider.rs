// SPDX-License-Identifier: Apache-2.0

//! [`AcpProvider`]: an [`AgentProvider`] over any ACP agent command.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use agent_client_protocol::v1::schema as acp;
use coqo_agents::model::{
    ConfigValue, ContentBlock, ProviderCapabilities, ProviderRoles, SessionConfigOption,
    StopReason, config_category,
};
use coqo_agents::{
    AgentProvider, AgentUpdate, CliCommand, CliRequest, HistoryImport, ProviderError,
    ProviderSession, ResumeRequest, SessionContext, SessionEvents,
};
use coqo_kernel::BoxFuture;
use coqo_kernel::{RestartPolicy, Supervisor};

use crate::convert;
use crate::extensions::{AcpExtensions, AcpStandard};
use crate::fs::FsHandle;
use crate::host::{ConfigState, Conn, CursorState, Host, Import, Replay, Route, track_config};

/// What a session's route and its `AcpSession` share: its config options
/// and the last message, as the agent reported them.
#[derive(Clone, Default)]
struct Tracking {
    config: ConfigState,
    cursor: CursorState,
}
use crate::terminal::TerminalHandle;

/// How to start an agent process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCommand {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments. **No secrets** (other local users can read argv).
    pub args: Vec<OsString>,
    /// Extra environment variables.
    pub env: Vec<(OsString, OsString)>,
    /// Variables of the daemon's environment not to pass on (applied
    /// before `env`).
    pub env_remove: Vec<OsString>,
}

impl AgentCommand {
    /// Runs `program` with no arguments in the daemon's environment.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            env_remove: Vec::new(),
        }
    }

    /// Appends an argument.
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Sets an environment variable.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Does not pass the daemon's variable `key` on.
    pub fn env_remove(mut self, key: impl Into<OsString>) -> Self {
        self.env_remove.push(key.into());
        self
    }
}

/// Builds the command for a new agent process; called each time one
/// starts, so a changed setting takes effect with the next process. An
/// error (say, the agent is not installed) fails the session start with it.
pub trait Launcher: Send + Sync + 'static {
    /// The command for an agent process whose first session runs in `cwd`.
    fn command(&self, cwd: &Path) -> Result<AgentCommand, ProviderError>;
}

impl<F> Launcher for F
where
    F: Fn(&Path) -> Result<AgentCommand, ProviderError> + Send + Sync + 'static,
{
    fn command(&self, cwd: &Path) -> Result<AgentCommand, ProviderError> {
        self(cwd)
    }
}

/// How an agent's own CLI continues a session it ran over ACP (#1081,
/// ADR 0059): ACP doesn't say, so the agent's provider does. Any ACP agent
/// whose CLI can resume its sessions by id gets the chat's "continue in the
/// terminal" by setting [`AcpOptions::cli`].
pub trait CliLauncher: Send + Sync + 'static {
    /// The command that resumes `request.provider_session` in the agent's
    /// own CLI, run in `request.context.cwd`. With no
    /// `request.provider_session` (only if [`Self::starts_new`]), the command
    /// that starts a new conversation under an id it chooses and returns in
    /// [`CliCommand::session`]; the ACP agent must then load that id
    /// (`session/load`) once the CLI is done.
    fn command(&self, request: &CliRequest) -> Result<CliCommand, ProviderError>;

    /// Whether the CLI can start a new conversation whose id Coqo knows
    /// (#1233): a chat with no turn yet can move there. A plain function
    /// launcher can't.
    fn starts_new(&self) -> bool {
        false
    }
}

impl<F> CliLauncher for F
where
    F: Fn(&CliRequest) -> Result<CliCommand, ProviderError> + Send + Sync + 'static,
{
    fn command(&self, request: &CliRequest) -> Result<CliCommand, ProviderError> {
        self(request)
    }
}

/// The agent's [`CliLauncher`], in [`AcpOptions`].
#[derive(Clone)]
pub struct AgentCli(pub Arc<dyn CliLauncher>);

impl fmt::Debug for AgentCli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AgentCli(..)")
    }
}

impl AgentCli {
    pub fn new(launcher: impl CliLauncher) -> Self {
        Self(Arc::new(launcher))
    }
}

/// Settings of an [`AcpProvider`].
#[derive(Clone, Debug)]
pub struct AcpOptions {
    /// Name for logs and the supervisor, such as `claude-agent-acp`.
    pub name: String,
    /// What the provider reports in `agents/providers`.
    pub capabilities: ProviderCapabilities,
    /// Which of the agent's modes and models play a part Coqo needs (its
    /// plan mode, its mode that asks before every change, its cheap
    /// model), by their ACP ids. ACP has no standard for these, so the
    /// agent's provider names them; the default names none.
    pub roles: ProviderRoles,
    /// Where `fs/*` and announced edits go.
    pub fs: FsHandle,
    /// Where `terminal/*` commands run. Offered to agents (the `terminal`
    /// client capability) only if set when they connect.
    pub terminals: TerminalHandle,
    /// Restarts of a crashed agent process.
    pub restart: RestartPolicy,
    /// How long the agent may take to start and answer `initialize`.
    pub start_timeout: Duration,
    /// How long `session/new`, `session/resume`, `session/load` and
    /// `session/set_mode` may take.
    pub request_timeout: Duration,
    /// `clientInfo.name` sent in `initialize`.
    pub client_name: String,
    /// `clientInfo.version`.
    pub client_version: String,
    /// Text appended to the agent's own system prompt (ACP `systemPrompt`,
    /// mode `append`) on `session/new`, `session/resume` and
    /// `session/load`, if the agent advertises
    /// `sessionCapabilities.systemPrompt`. Never `override`: the agent keeps
    /// its own instructions and the user's settings. `None` sends nothing.
    pub system_prompt: Option<String>,
    /// `_meta` sent on `session/new`, `session/resume` and `session/load`:
    /// agent-specific session options (the Claude adapter reads
    /// `claudeCode.options`, its Agent SDK options). `None` sends none.
    pub session_meta: Option<serde_json::Map<String, serde_json::Value>>,
    /// The agent's ACP extensions: `_meta` shapes only its adapter sends.
    /// [`AcpStandard`] (the default) reads none.
    pub extensions: Arc<dyn AcpExtensions>,
    /// How the agent's own CLI continues a session. Set, the provider
    /// offers the `terminal` capability; `None` (the default) keeps
    /// sessions in the chat.
    pub cli: Option<AgentCli>,
}

impl AcpOptions {
    /// Defaults for an agent called `name`.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            capabilities: ProviderCapabilities {
                resume: true,
                modes: true,
                images: true,
                embedded_context: true,
                // Follows `cli`.
                terminal: false,
                terminal_start: false,
            },
            roles: ProviderRoles::default(),
            fs: FsHandle::new(),
            terminals: TerminalHandle::new(),
            restart: RestartPolicy::default(),
            start_timeout: Duration::from_secs(60),
            request_timeout: Duration::from_secs(120),
            client_name: "coqo".into(),
            client_version: env!("CARGO_PKG_VERSION").into(),
            system_prompt: None,
            session_meta: None,
            extensions: Arc::new(AcpStandard),
            cli: None,
        }
    }
}

struct Inner {
    launcher: Box<dyn Launcher>,
    options: AcpOptions,
    supervisor: Supervisor,
    hosts: Mutex<HashMap<String, Arc<Host>>>,
}

impl Inner {
    /// The host for `cx`'s workspace (or, without one, its directory).
    fn host(&self, cx: &SessionContext) -> Arc<Host> {
        let key = cx
            .workspace
            .clone()
            .unwrap_or_else(|| cx.cwd.display().to_string());
        let mut hosts = self.hosts.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(hosts.entry(key).or_insert_with(|| {
            Arc::new(Host::new(
                self.options.name.clone(),
                self.options.fs.clone(),
                self.options.terminals.clone(),
                Arc::clone(&self.options.extensions),
            ))
        }))
    }

    /// The `systemPrompt` for a session on `conn`: the configured text in
    /// `append` mode, if there is any and the agent takes one.
    fn system_prompt(&self, conn: &Conn) -> Option<acp::SystemPrompt> {
        let text = self.options.system_prompt.as_deref()?.trim();
        if text.is_empty() || !conn.caps.system_prompt {
            return None;
        }
        Some(
            acp::SystemPrompt::new(vec![acp::ContentBlock::Text(acp::TextContent::new(text))])
                .mode(acp::SystemPromptMode::Append),
        )
    }

    /// The `_meta` for a session request.
    fn session_meta(&self) -> Option<acp::Meta> {
        self.options.session_meta.clone()
    }

    async fn connection(&self, host: &Host, cwd: &Path) -> Result<Arc<Conn>, ProviderError> {
        host.connection(
            &self.supervisor,
            &self.options,
            || self.launcher.command(cwd),
            cwd,
        )
        .await
    }

    async fn request<R>(
        &self,
        what: &str,
        call: impl Future<Output = Result<R, agent_client_protocol::Error>>,
    ) -> Result<R, ProviderError> {
        self.request_or(what, call, provider_error).await
    }

    /// [`request`](Self::request), with the agent's errors mapped by `map`.
    async fn request_or<R>(
        &self,
        what: &str,
        call: impl Future<Output = Result<R, agent_client_protocol::Error>>,
        map: fn(agent_client_protocol::Error) -> ProviderError,
    ) -> Result<R, ProviderError> {
        match tokio::time::timeout(self.options.request_timeout, call).await {
            Ok(result) => result.map_err(map),
            Err(_) => Err(ProviderError::Failed(format!(
                "the agent did not answer {what} within {:?}",
                self.options.request_timeout
            ))),
        }
    }

    /// `session/set_config_option`; the options it leaves.
    async fn set_config(
        &self,
        conn: &Conn,
        id: &str,
        config_id: &str,
        value: &ConfigValue,
    ) -> Result<Vec<SessionConfigOption>, ProviderError> {
        let set = self
            .request(
                "session/set_config_option",
                conn.cx
                    .send_request(acp::SetSessionConfigOptionRequest::new(
                        acp::SessionId::new(id),
                        config_id.to_owned(),
                        convert::to_acp_config_value(value),
                    ))
                    .block_task(),
            )
            .await?;
        Ok(convert::config_options(&set.config_options))
    }

    /// Sets again, in order, each value of `wanted` (the options a session
    /// had) that the reattached session reports differently in `reported`,
    /// if its option still takes it. Returns the options it ends up with.
    async fn restore(
        &self,
        conn: &Conn,
        id: &str,
        wanted: &[SessionConfigOption],
        mut reported: Vec<SessionConfigOption>,
    ) -> Vec<SessionConfigOption> {
        for want in wanted {
            let value = want.value();
            let lost = reported
                .iter()
                .find(|o| o.id == want.id)
                .is_some_and(|o| o.value() != value && o.accepts(&value));
            if !lost {
                continue;
            }
            match self.set_config(conn, id, &want.id, &value).await {
                Ok(options) => reported = options,
                Err(e) => tracing::info!(
                    agent = %self.options.name, option = %want.id, error = %e,
                    "cannot restore a config option"
                ),
            }
        }
        reported
    }

    /// Reattaches ACP session `id` on `conn`: `session/resume` if the agent
    /// has it, else `session/load` (whose replay `replay` decides about).
    /// With `import`, always `session/load`, forwarding the history it
    /// names ([`ResumeRequest::import`]).
    #[allow(clippy::too_many_arguments)]
    async fn reattach(
        &self,
        host: &Host,
        conn: &Conn,
        id: &str,
        cx: &SessionContext,
        events: &SessionEvents,
        replay: Replay,
        import: Option<HistoryImport>,
        state: &Tracking,
    ) -> Result<Attached, ProviderError> {
        let route = |replay, import| Route {
            coqo: cx.session.clone(),
            events: events.clone(),
            workspace: cx.workspace.clone(),
            cwd: cx.cwd.clone(),
            replay,
            auth_sent: None,
            config: Arc::clone(&state.config),
            cursor: Arc::clone(&state.cursor),
            import,
        };
        // An agent that can't replay its history can't import: it resumes,
        // and says so.
        let unimported = import.is_some() && !conn.caps.load;
        let import = import.filter(|_| conn.caps.load);
        let session_id = acp::SessionId::new(id);
        let mcp: Vec<acp::McpServer> = cx.mcp_servers.iter().map(convert::to_acp_mcp).collect();
        let mut failure = None;
        if conn.caps.resume && import.is_none() {
            host.shared.register(id, route(Replay::Live, None));
            let resumed = self
                .request_or(
                    "session/resume",
                    conn.cx
                        .send_request(
                            acp::ResumeSessionRequest::new(session_id.clone(), cx.cwd.clone())
                                .mcp_servers(mcp.clone())
                                .system_prompt(self.system_prompt(conn))
                                .meta(self.session_meta()),
                        )
                        .block_task(),
                    session_lost,
                )
                .await;
            match resumed {
                Ok(r) => {
                    if unimported {
                        events.update(AgentUpdate::NotImported(
                            "the agent can't replay its history".into(),
                        ));
                    }
                    return Ok(Attached::new(r.modes, r.config_options.as_deref()));
                }
                Err(e @ ProviderError::AuthRequired(_)) => {
                    host.shared.unregister(id);
                    return Err(e);
                }
                Err(e) => {
                    tracing::info!(agent = %self.options.name, error = %e, "session/resume failed");
                    failure = Some(e);
                }
            }
        }
        if !conn.caps.load {
            host.shared.unregister(id);
            return Err(failure.unwrap_or_else(|| {
                ProviderError::SessionLost("the agent can't resume sessions".into())
            }));
        }
        match import {
            Some(HistoryImport::After(after)) => host
                .shared
                .register(id, route(Replay::Import, Some(Import::after(after)))),
            Some(HistoryImport::All) => host
                .shared
                .register(id, route(Replay::Import, Some(Import::all()))),
            None => host.shared.register(id, route(replay, None)),
        }
        let loaded = self
            .request_or(
                "session/load",
                conn.cx
                    .send_request(
                        acp::LoadSessionRequest::new(session_id, cx.cwd.clone())
                            .mcp_servers(mcp)
                            .system_prompt(self.system_prompt(conn))
                            .meta(self.session_meta()),
                    )
                    .block_task(),
                session_lost,
            )
            .await;
        match loaded {
            Ok(r) => {
                let found = host.shared.end_import(id);
                host.shared.set_replay(id, Replay::Live);
                if found == Some(false) {
                    events.update(AgentUpdate::NotImported(
                        "the agent's history no longer has this chat's last message".into(),
                    ));
                }
                Ok(Attached::new(r.modes, r.config_options.as_deref()))
            }
            Err(e) => {
                host.shared.unregister(id);
                Err(e)
            }
        }
    }
}

/// What a reattached session reports.
struct Attached {
    modes: Option<acp::SessionModeState>,
    config_options: Vec<SessionConfigOption>,
}

impl Attached {
    fn new(
        modes: Option<acp::SessionModeState>,
        config_options: Option<&[acp::SessionConfigOption]>,
    ) -> Self {
        Self {
            modes,
            config_options: config_options
                .map(convert::config_options)
                .unwrap_or_default(),
        }
    }
}

/// Records `options` as the session's and reports them, unless the
/// session has none and had none (a provider without config options
/// reports nothing).
fn publish(events: &SessionEvents, config: &ConfigState, options: Vec<SessionConfigOption>) {
    let had = !config
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty();
    if options.is_empty() && !had {
        return;
    }
    let update = AgentUpdate::ConfigOptions(options);
    track_config(config, &update);
    events.update(update);
}

/// The error for a failed ACP request.
const EXITED: &str = "the agent process exited";

fn provider_error(e: agent_client_protocol::Error) -> ProviderError {
    if agent_client_protocol::is_connection_terminated(&e)
        || agent_client_protocol::is_incoming_transport_closed(&e)
    {
        return ProviderError::Failed(EXITED.into());
    }
    let detail = match &e.data {
        Some(serde_json::Value::String(s)) => format!(" ({s})"),
        Some(serde_json::Value::Object(o)) => o
            .get("reason")
            .or_else(|| o.get("message"))
            .and_then(serde_json::Value::as_str)
            .map(|s| format!(" ({s})"))
            .unwrap_or_default(),
        _ => String::new(),
    };
    let message = format!("{}{detail}", e.message);
    if e.code == acp::ErrorCode::AuthRequired {
        ProviderError::AuthRequired(message)
    } else {
        ProviderError::Failed(message)
    }
}

/// An agent's answer to `session/resume` or `session/load`: an error it
/// sent means it won't take the session back ([`ProviderError::SessionLost`]);
/// the process exiting is a failure to try again.
fn session_lost(e: agent_client_protocol::Error) -> ProviderError {
    match provider_error(e) {
        ProviderError::Failed(m) if m != EXITED => ProviderError::SessionLost(m),
        other => other,
    }
}

/// An [`AgentProvider`] that runs an ACP agent: one process per workspace,
/// supervised by the kernel, with every session of that workspace on it.
/// Cheap to clone.
#[derive(Clone)]
pub struct AcpProvider {
    inner: Arc<Inner>,
}

impl fmt::Debug for AcpProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcpProvider")
            .field("name", &self.inner.options.name)
            .finish_non_exhaustive()
    }
}

impl AcpProvider {
    /// A provider that starts agents with `launcher`.
    pub fn new(launcher: impl Launcher, options: AcpOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                launcher: Box::new(launcher),
                options,
                supervisor: Supervisor::new(),
                hosts: Mutex::default(),
            }),
        }
    }

    /// A provider that runs `command` for every workspace.
    pub fn command(command: AgentCommand, options: AcpOptions) -> Self {
        Self::new(move |_: &Path| Ok(command.clone()), options)
    }
}

impl AgentProvider for AcpProvider {
    fn capabilities(&self) -> ProviderCapabilities {
        // What the options claim, narrowed by what a running agent said in
        // `initialize` (#745).
        let mut caps = self.inner.options.capabilities;
        let hosts = self
            .inner
            .hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(conn) = hosts.values().find_map(|h| h.live()) {
            caps.images &= conn.caps.image;
            caps.embedded_context &= conn.caps.embedded_context;
            // An agent with neither `session/resume` nor `session/load`
            // can't reattach a session (#1360).
            caps.resume &= conn.caps.resume || conn.caps.load;
        }
        caps.terminal = self.inner.options.cli.is_some();
        caps.terminal_start = self
            .inner
            .options
            .cli
            .as_ref()
            .is_some_and(|c| c.0.starts_new());
        caps
    }

    fn roles(&self) -> ProviderRoles {
        self.inner.options.roles.clone()
    }

    fn cli_command(&self, request: CliRequest) -> Result<CliCommand, ProviderError> {
        match &self.inner.options.cli {
            Some(cli) => cli.0.command(&request),
            None => Err(ProviderError::Unsupported(
                "this agent has no CLI to continue in".into(),
            )),
        }
    }

    fn start_session(
        &self,
        cx: SessionContext,
        events: SessionEvents,
    ) -> BoxFuture<'_, Result<Arc<dyn ProviderSession>, ProviderError>> {
        Box::pin(async move {
            let inner = &self.inner;
            let host = inner.host(&cx);
            let _starting = host.starting();
            let conn = inner.connection(&host, &cx.cwd).await?;
            let mcp: Vec<acp::McpServer> = cx.mcp_servers.iter().map(convert::to_acp_mcp).collect();
            let created = inner
                .request(
                    "session/new",
                    conn.cx
                        .send_request(
                            acp::NewSessionRequest::new(cx.cwd.clone())
                                .mcp_servers(mcp)
                                .system_prompt(inner.system_prompt(&conn))
                                .meta(inner.session_meta()),
                        )
                        .block_task(),
                )
                .await;
            let created = match created {
                Ok(created) => created,
                Err(e) => {
                    drop(_starting);
                    host.release_if_idle().await;
                    return Err(e);
                }
            };
            let id = created.session_id.0.to_string();
            if let Some(modes) = &created.modes {
                events.update(AgentUpdate::Modes(convert::modes(modes)));
            }
            let tracking = Tracking::default();
            let options = created
                .config_options
                .as_deref()
                .map(convert::config_options)
                .unwrap_or_default();
            publish(&events, &tracking.config, options);
            host.shared.register(
                &id,
                Route {
                    coqo: cx.session.clone(),
                    events: events.clone(),
                    workspace: cx.workspace.clone(),
                    cwd: cx.cwd.clone(),
                    replay: Replay::Live,
                    auth_sent: None,
                    config: Arc::clone(&tracking.config),
                    cursor: Arc::clone(&tracking.cursor),
                    import: None,
                },
            );
            Ok(Arc::new(AcpSession::new(
                Arc::clone(inner),
                Arc::clone(&host),
                id,
                cx,
                events,
                conn.generation,
                tracking,
            )) as Arc<dyn ProviderSession>)
        })
    }

    fn resume_session(
        &self,
        request: ResumeRequest,
        events: SessionEvents,
    ) -> BoxFuture<'_, Result<Arc<dyn ProviderSession>, ProviderError>> {
        Box::pin(async move {
            let inner = &self.inner;
            let cx = request.context;
            let id = request.provider_session;
            let host = inner.host(&cx);
            let starting = host.starting();
            let conn = inner.connection(&host, &cx.cwd).await?;
            let tracking = Tracking::default();
            match inner
                .reattach(
                    &host,
                    &conn,
                    &id,
                    &cx,
                    &events,
                    Replay::Forward,
                    request.import,
                    &tracking,
                )
                .await
            {
                Ok(attached) => {
                    if let Some(modes) = &attached.modes {
                        events.update(AgentUpdate::Modes(convert::modes(modes)));
                    }
                    let options = inner
                        .restore(&conn, &id, &request.config_options, attached.config_options)
                        .await;
                    publish(&events, &tracking.config, options);
                }
                Err(e) => {
                    drop(starting);
                    host.release_if_idle().await;
                    return Err(e);
                }
            }
            Ok(Arc::new(AcpSession::new(
                Arc::clone(inner),
                Arc::clone(&host),
                id,
                cx,
                events,
                conn.generation,
                tracking,
            )) as Arc<dyn ProviderSession>)
        })
    }
}

/// One ACP session.
struct AcpSession {
    inner: Arc<Inner>,
    host: Arc<Host>,
    id: String,
    cx: SessionContext,
    events: SessionEvents,
    /// The connection generation the session is attached to.
    attached: AtomicU64,
    /// Serializes reattaching after an agent restart.
    reattach: tokio::sync::Mutex<()>,
    cancelled: AtomicBool,
    closed: AtomicBool,
    /// Its config options and last message, as the agent reported them.
    tracking: Tracking,
}

impl AcpSession {
    fn new(
        inner: Arc<Inner>,
        host: Arc<Host>,
        id: String,
        cx: SessionContext,
        events: SessionEvents,
        generation: u64,
        tracking: Tracking,
    ) -> Self {
        Self {
            inner,
            host,
            id,
            cx,
            events,
            attached: AtomicU64::new(generation),
            reattach: tokio::sync::Mutex::new(()),
            cancelled: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            tracking,
        }
    }

    fn config(&self) -> MutexGuard<'_, Vec<SessionConfigOption>> {
        self.tracking
            .config
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn session_id(&self) -> acp::SessionId {
        acp::SessionId::new(self.id.clone())
    }

    /// The connection, reattaching the session if the agent restarted
    /// since it was last used.
    async fn conn(&self) -> Result<Arc<Conn>, ProviderError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(ProviderError::Failed("the session is closed".into()));
        }
        let conn = self.inner.connection(&self.host, &self.cx.cwd).await?;
        if conn.generation == self.attached.load(Ordering::SeqCst) {
            return Ok(conn);
        }
        let _reattaching = self.reattach.lock().await;
        if conn.generation != self.attached.load(Ordering::SeqCst) {
            tracing::info!(agent = %self.inner.options.name, session = %self.cx.session, "the agent restarted; reattaching the session");
            // The new process starts from its defaults: what the session
            // had is set again.
            let wanted = self.config().clone();
            let attached = self
                .inner
                .reattach(
                    &self.host,
                    &conn,
                    &self.id,
                    &self.cx,
                    &self.events,
                    Replay::Drop,
                    None,
                    &self.tracking,
                )
                .await?;
            let options = self
                .inner
                .restore(&conn, &self.id, &wanted, attached.config_options)
                .await;
            publish(&self.events, &self.tracking.config, options);
            self.attached.store(conn.generation, Ordering::SeqCst);
        }
        Ok(conn)
    }

    /// The connection the session is attached to, if it is up right now
    /// (for cancel and close, which must never start an agent).
    fn current_conn(&self) -> Option<Arc<Conn>> {
        self.host
            .live()
            .filter(|conn| conn.generation == self.attached.load(Ordering::SeqCst))
    }
}

impl ProviderSession for AcpSession {
    fn provider_session_id(&self) -> Option<String> {
        Some(self.id.clone())
    }

    fn history_cursor(&self) -> Option<String> {
        self.tracking
            .cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn prompt(
        &self,
        content: Vec<ContentBlock>,
    ) -> BoxFuture<'_, Result<StopReason, ProviderError>> {
        Box::pin(async move {
            self.cancelled.store(false, Ordering::SeqCst);
            let conn = self.conn().await?;
            if !conn.caps.image
                && content
                    .iter()
                    .any(|b| matches!(b, ContentBlock::Image { .. }))
            {
                return Err(ProviderError::Unsupported(
                    "this agent doesn't take images".into(),
                ));
            }
            self.host.shared.sync_auth(&self.id);
            let prompt = acp::PromptRequest::new(
                self.session_id(),
                content.into_iter().map(convert::to_acp_content).collect(),
            );
            let result = conn.cx.send_request(prompt).block_task().await;
            if let Err(e) = &result {
                // Before the turn ends: the next prompt must not get this
                // connection if the agent died.
                conn.failed(e);
            }
            let cancelled = self.cancelled.load(Ordering::SeqCst);
            match result {
                _ if cancelled => Ok(StopReason::Cancelled),
                Ok(r) => Ok(convert::stop_reason(&r.stop_reason)),
                Err(e) => Err(provider_error(e)),
            }
        })
    }

    fn cancel(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            self.cancelled.store(true, Ordering::SeqCst);
            if let Some(conn) = self.current_conn() {
                conn.cx
                    .send_notification(acp::CancelNotification::new(self.session_id()))
                    .map_err(provider_error)?;
            }
            Ok(())
        })
    }

    fn set_mode(&self, mode_id: String) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            let conn = self.conn().await?;
            // An agent with a `mode` config option as well wants that one
            // used (ACP's guidance); `session/set_mode` is the fallback.
            let value = ConfigValue::Value(mode_id.clone());
            let option = self
                .config()
                .iter()
                .find(|o| o.is(config_category::MODE) && o.accepts(&value))
                .map(|o| o.id.clone());
            if let Some(config_id) = option {
                let options = self
                    .inner
                    .set_config(&conn, &self.id, &config_id, &value)
                    .await?;
                publish(&self.events, &self.tracking.config, options);
                return Ok(());
            }
            self.inner
                .request(
                    "session/set_mode",
                    conn.cx
                        .send_request(acp::SetSessionModeRequest::new(self.session_id(), mode_id))
                        .block_task(),
                )
                .await?;
            Ok(())
        })
    }

    fn set_config_option(
        &self,
        config_id: String,
        value: ConfigValue,
    ) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            let conn = self.conn().await?;
            let options = self
                .inner
                .set_config(&conn, &self.id, &config_id, &value)
                .await?;
            publish(&self.events, &self.tracking.config, options);
            Ok(())
        })
    }

    fn close(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            if let Some(conn) = self.current_conn()
                && conn.caps.close
            {
                let closed = tokio::time::timeout(
                    Duration::from_secs(5),
                    conn.cx
                        .send_request(acp::CloseSessionRequest::new(self.session_id()))
                        .block_task(),
                )
                .await;
                if !matches!(closed, Ok(Ok(_))) {
                    tracing::debug!(agent = %self.inner.options.name, "session/close failed");
                }
            }
            self.host.shared.unregister(&self.id);
            self.host.release_if_idle().await;
            Ok(())
        })
    }
}
