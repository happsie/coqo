// SPDX-License-Identifier: Apache-2.0

//! The [`AgentProvider`] API: what every agent runtime implements.
//!
//! The shape follows the Agent Client Protocol (ADR 0005), because ACP is how
//! most agents run, but nothing here is ACP-specific, so a terminal agent and
//! Coqo's native loop fit too:
//!
//! | ACP | here |
//! |---|---|
//! | `session/new` (`cwd`, `mcpServers`) | [`AgentProvider::start_session`] with a [`SessionContext`] |
//! | `session/resume`, `session/load` | [`AgentProvider::resume_session`] |
//! | `session/prompt` → `StopReason` | [`ProviderSession::prompt`] |
//! | `session/cancel` | [`ProviderSession::cancel`] |
//! | `session/set_mode` | [`ProviderSession::set_mode`] |
//! | `session/set_config_option` | [`ProviderSession::set_config_option`] |
//! | `session/update` notifications | [`SessionEvents::update`] with an [`AgentUpdate`] |
//! | `session_info_update` (title) | [`AgentUpdate::Title`] |
//! | `session/request_permission` | [`SessionEvents::request_permission`] |
//! | `auth/status` | [`AgentUpdate::AuthStatus`] |
//! | (none: each agent has its own) | [`AgentProvider::tools`], [`AgentProvider::run_action`] |
//!
//! The session manager owns the session: it persists the transcript, runs
//! the state machine, answers permission requests from whichever UI is
//! attached, and keeps the daemon alive while a turn runs. A provider only
//! translates between its runtime and these calls.

use std::any::Any;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use coqo_kernel::BoxFuture;
use coqo_protocol::methods::agents::{
    AgentQuestion, AgentState, AgentTools, AuthStatus, AvailableCommand, ConfigValue, ContentBlock,
    Handoff, PermissionOption, PermissionOutcome, PlanEntry, ProviderCapabilities, ProviderRoles,
    ProviderStatus, SessionConfigOption, SessionId, SessionModes, SessionUpdate, StopReason,
    ToolCall, ToolCallUpdate, Usage,
};

/// An MCP server to inject into a session (ACP `session/new.mcpServers`),
/// such as the `coqo-editor` server (`coqod mcp`, PLAN §7.4).
///
/// The Claude adapter passes these on the CLI's argv, which other local users
/// can read through `/proc` (ADR 0005), so `env` must never hold a lasting
/// secret. The `coqo-editor` server carries a one-time token there, held by
/// the server's connection while it lasts (ADR 0012, ADR 0048).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServer {
    /// Server name, as the agent shows it.
    pub name: String,
    /// Absolute path of the executable.
    pub command: PathBuf,
    /// Arguments.
    pub args: Vec<String>,
    /// Environment variables. **No lasting secrets** (see above).
    pub env: Vec<(String, String)>,
}

/// Where and how a session runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionContext {
    /// Coqo's id for the session (not the provider's).
    pub session: SessionId,
    /// The workspace it belongs to.
    pub workspace: Option<String>,
    /// The agent's working directory: the workspace root.
    pub cwd: PathBuf,
    /// MCP servers to inject.
    pub mcp_servers: Vec<McpServer>,
}

/// Reattach to a session the provider ran before (after a daemon restart).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeRequest {
    /// Where and how.
    pub context: SessionContext,
    /// The provider's own session id, from
    /// [`ProviderSession::provider_session_id`].
    pub provider_session: String,
    /// The session's config options as they were, with the values the user
    /// chose (empty if it had none). An agent may forget some on resume
    /// (Claude's adapter keeps the model but not the effort): the provider
    /// sets again each value the resumed session reports differently, if
    /// the option still takes it, and reports the options it ends up with.
    pub config_options: Vec<SessionConfigOption>,
    /// Bring what the agent's own CLI added (`sessions/openInTerminal`) into
    /// the transcript: replay the session's history (ACP `session/load`, not
    /// `session/resume`) and report the part [`HistoryImport`] says. The
    /// updates sent before `resume_session` returns are recorded then.
    /// `None`: the usual resume, its replay dropped.
    pub import: Option<HistoryImport>,
}

/// What of a session's history a resume reports ([`ResumeRequest::import`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryImport {
    /// What comes after the message with this id
    /// ([`ProviderSession::history_cursor`]): the transcript has the rest.
    /// If the message isn't in the history, report
    /// [`AgentUpdate::NotImported`] and nothing else of the replay.
    After(String),
    /// All of it: the agent's CLI started the session
    /// ([`CliRequest::provider_session`] `None`), so the transcript has none
    /// of it.
    All,
}

/// The agent's own CLI, to run session `provider_session` in a terminal
/// (`sessions/openInTerminal`): see [`AgentProvider::cli_command`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliRequest {
    /// Where and how. Its MCP servers carry fresh one-time credentials, as
    /// for a resume.
    pub context: SessionContext,
    /// The provider's own session id to continue. `None`: the chat has no
    /// turn yet, so the CLI starts a new conversation (#1233), under the id
    /// it returns in [`CliCommand::session`]; only a provider with the
    /// `terminal_start` capability is asked that.
    pub provider_session: Option<String>,
}

/// How to run an agent's own CLI on a session ([`AgentProvider::cli_command`]),
/// in a daemon terminal in the session's working directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliCommand {
    /// The program: the user's own, unmodified binary.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<String>,
    /// Variables of the daemon's environment the CLI must not inherit.
    pub env_remove: Vec<String>,
    /// The terminal tab's title until the CLI sets one: the agent's name.
    /// The session manager adds the session's title.
    pub title: String,
    /// The provider session the CLI runs. Required for a new conversation
    /// ([`CliRequest::provider_session`] `None`): the id the CLI starts it
    /// under, which the chat then resumes with [`HistoryImport::All`].
    pub session: Option<String>,
}

/// The workspace a provider is asked about, for its MCP servers and
/// plugins ([`AgentProvider::tools`]) and their actions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceContext {
    /// The workspace's id.
    pub workspace: String,
    /// Its folder roots, in order (empty if it has none). The first is
    /// where an agent's CLI finds the project's settings.
    pub roots: Vec<PathBuf>,
    /// Its open sessions of this provider whose agent is running: the chats
    /// a [`ChatCommand`](coqo_protocol::methods::agents::ProviderActionRun::ChatCommand)
    /// reaches. Coqo's ids, as in [`SessionContext::session`].
    pub sessions: Vec<SessionId>,
}

/// A daemon action the user pressed (`agents/runAction`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRequest {
    /// The action's id, from [`AgentProvider::status`] or a row of
    /// [`AgentProvider::tools`].
    pub action: String,
    /// For a row's action, the row's id.
    pub target: Option<String>,
    /// For a row's action, the workspace the row was listed for.
    pub workspace: Option<WorkspaceContext>,
}

impl ActionRequest {
    /// Setup action `action`, with no row.
    pub fn new(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            target: None,
            workspace: None,
        }
    }
}

/// Why a provider call failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// The agent needs the user to sign in, in the agent's own tool (for
    /// Claude: `claude` then `/login`). Coqo never handles a login itself.
    #[error("sign-in required: {0}")]
    AuthRequired(String),
    /// The provider does not support this.
    #[error("not supported: {0}")]
    Unsupported(String),
    /// The agent can't take a session back
    /// ([`resume_session`](AgentProvider::resume_session)): it no longer has
    /// it, or refused it. Trying again won't help, unlike
    /// [`Failed`](Self::Failed).
    #[error("{0}")]
    SessionLost(String),
    /// Anything else (process died, protocol error, …).
    #[error("{0}")]
    Failed(String),
}

/// An agent runtime: ACP, terminal or native.
///
/// Built-in providers register at daemon startup: they contribute an
/// `Arc<dyn AgentProvider>` to [`AgentProviderImpls`](crate::AgentProviderImpls)
/// together with their metadata in `agent_providers` (see
/// [`register_provider`](crate::register_provider)).
pub trait AgentProvider: Send + Sync + 'static {
    /// What it supports.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Which of its modes and models play a part Coqo needs (#640): its
    /// plan mode, its mode that asks before every change, its cheap model.
    /// The default names none, and the features that need them fall back.
    fn roles(&self) -> ProviderRoles {
        ProviderRoles::default()
    }

    /// Whether it is set up on this machine, and the setup and sign-in
    /// actions it offers. Called for every `agents/providers`, so keep it
    /// cheap (cache what is slow to find out). `None`, the default, means
    /// always ready.
    fn status(&self) -> Option<ProviderStatus> {
        None
    }

    /// Runs a daemon action (`agents/runAction`) at the user's explicit
    /// request: a setup action from [`status`](Self::status), or a row's
    /// action from [`tools`](Self::tools), with the row's id as the
    /// `target`. Check the action and the target against what is offered:
    /// a client may send anything. The default has none.
    fn run_action(&self, request: ActionRequest) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(std::future::ready(Err(ProviderError::Unsupported(
            format!("action `{}`", request.action),
        ))))
    }

    /// The agent's MCP servers and plugins in `workspace`, with what the
    /// user can do about each (`agents/tools`, ADR 0050). ACP has no such
    /// list, so a provider that knows its agent supplies one; every label
    /// and sentence in it is the provider's. Called when the user looks (a
    /// page view, Refresh), never polled, so it may run the agent's own
    /// CLI. `None`, the default, means the agent doesn't report them (plain
    /// ACP agents): the client says so.
    fn tools(&self, workspace: WorkspaceContext) -> BoxFuture<'_, Option<AgentTools>> {
        let _ = workspace;
        Box::pin(std::future::ready(None))
    }

    /// Starts a new session (ACP `session/new`). `events` is where the
    /// session reports updates and asks for permission, for as long as it
    /// lives. Updates sent before this returns (modes, slash commands, auth
    /// status) are recorded.
    fn start_session(
        &self,
        cx: SessionContext,
        events: SessionEvents,
    ) -> BoxFuture<'_, Result<Arc<dyn ProviderSession>, ProviderError>>;

    /// Reattaches to a session this provider ran before (ACP
    /// `session/resume`, or `session/load` if that is all it has).
    ///
    /// Coqo keeps its own transcript, so updates sent **before this returns**
    /// are treated as history replay and dropped when the transcript is not
    /// empty. The default says it is unsupported. If the session has a
    /// transcript, the manager then marks it ended rather than start a
    /// fresh agent session that knows none of it. Return
    /// [`ProviderError::SessionLost`] when the agent refused the session (it
    /// ends too), and [`ProviderError::Failed`] when it could not be asked
    /// (the next prompt tries again).
    fn resume_session(
        &self,
        request: ResumeRequest,
        events: SessionEvents,
    ) -> BoxFuture<'_, Result<Arc<dyn ProviderSession>, ProviderError>> {
        let _ = (request, events);
        Box::pin(std::future::ready(Err(ProviderError::Unsupported(
            "resume".into(),
        ))))
    }

    /// The agent's own CLI on a session it ran (`sessions/openInTerminal`),
    /// for a provider with the `terminal` capability. The session manager
    /// closes the provider session first, so the CLI is the only one that
    /// writes it, and resumes it with [`ResumeRequest::import`] once the
    /// CLI is done. The default says it is unsupported.
    fn cli_command(&self, request: CliRequest) -> Result<CliCommand, ProviderError> {
        let _ = request;
        Err(ProviderError::Unsupported(
            "this agent has no CLI to continue in".into(),
        ))
    }
}

/// One live session of a provider.
///
/// Calls may overlap: `cancel`, `set_mode`, `set_config_option` and
/// `close` can arrive while a `prompt` is running.
pub trait ProviderSession: Send + Sync + 'static {
    /// The provider's own id for the session (ACP `sessionId`, the terminal
    /// agent's `--session-id`), persisted for
    /// [`AgentProvider::resume_session`]. `None` if it cannot be resumed.
    fn provider_session_id(&self) -> Option<String>;

    /// The id of the last message the agent sent in this session (ACP
    /// `messageId`), if its messages have ids: where Coqo's transcript ends
    /// in the agent's own history ([`ResumeRequest::import`]). The
    /// default has none.
    fn history_cursor(&self) -> Option<String> {
        None
    }

    /// Runs one turn (ACP `session/prompt`) and returns why it ended. Stream
    /// output through the session's [`SessionEvents`] meanwhile. After
    /// [`cancel`](Self::cancel), return [`StopReason::Cancelled`].
    fn prompt(
        &self,
        content: Vec<ContentBlock>,
    ) -> BoxFuture<'_, Result<StopReason, ProviderError>>;

    /// Asks the running turn to stop (ACP `session/cancel`). Returns without
    /// waiting for the turn to end.
    fn cancel(&self) -> BoxFuture<'_, Result<(), ProviderError>>;

    /// Switches the mode (ACP `session/set_mode`).
    fn set_mode(&self, mode_id: String) -> BoxFuture<'_, Result<(), ProviderError>> {
        let _ = mode_id;
        Box::pin(std::future::ready(Err(ProviderError::Unsupported(
            "session modes".into(),
        ))))
    }

    /// Changes one of the session's config options (ACP
    /// `session/set_config_option`). Report the options it leaves, with
    /// their values, as an [`AgentUpdate::ConfigOptions`].
    fn set_config_option(
        &self,
        config_id: String,
        value: ConfigValue,
    ) -> BoxFuture<'_, Result<(), ProviderError>> {
        let _ = (config_id, value);
        Box::pin(std::future::ready(Err(ProviderError::Unsupported(
            "session config options".into(),
        ))))
    }

    /// Ends the session and releases its resources. The default does
    /// nothing.
    fn close(&self) -> BoxFuture<'_, Result<(), ProviderError>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// What an agent reports during a session (ACP `session/update`).
#[derive(Clone, Debug, PartialEq)]
pub enum AgentUpdate {
    /// Part of a user message, replayed from the agent's own history.
    UserMessageChunk(ContentBlock),
    /// Streaming output.
    AgentMessageChunk(ContentBlock),
    /// Streaming reasoning.
    AgentThoughtChunk(ContentBlock),
    /// A new tool call.
    ToolCall(ToolCall),
    /// A change to a tool call.
    ToolCallUpdate(ToolCallUpdate),
    /// The plan (replaces the earlier one).
    Plan(Vec<PlanEntry>),
    /// Slash commands and skills (replaces the earlier list).
    AvailableCommands(Vec<AvailableCommand>),
    /// The session's modes.
    Modes(SessionModes),
    /// The current mode changed.
    CurrentMode(String),
    /// The session's config options (model, effort, …) with their current
    /// values; replaces the earlier list.
    ConfigOptions(Vec<SessionConfigOption>),
    /// Context and cost usage.
    Usage(Usage),
    /// The billing source. Report kind and plan only, never an email or
    /// organization.
    AuthStatus(AuthStatus),
    /// The agent's own title for the session (ACP `session_info_update`;
    /// Claude Code titles a session from its first prompt). It replaces a
    /// title Coqo derived from the prompt, never one the user gave. Not part
    /// of the transcript: it arrives on `sessions/changes`.
    Title(String),
    /// The agent says Coqo's `coqo-editor` MCP server failed to start in
    /// this session, and why: the session's editor tools become `failed`
    /// (the Claude adapter's `mcpServerStatus` notice, #201). Not part of
    /// the transcript: it arrives on `sessions/changes`.
    EditorToolsFailed(String),
    /// A resume asked to bring what the agent's CLI added into the
    /// transcript ([`ResumeRequest::import`]) and couldn't: why. The
    /// transcript records a [`Handoff::NotImported`].
    NotImported(String),
}

impl AgentUpdate {
    /// The transcript entry this update records, if it is one.
    pub(crate) fn into_transcript(self) -> Option<SessionUpdate> {
        Some(match self {
            Self::UserMessageChunk(content) => SessionUpdate::UserMessageChunk { content },
            Self::AgentMessageChunk(content) => SessionUpdate::AgentMessageChunk { content },
            Self::AgentThoughtChunk(content) => SessionUpdate::AgentThoughtChunk { content },
            Self::ToolCall(c) => SessionUpdate::ToolCall(c),
            Self::ToolCallUpdate(u) => SessionUpdate::ToolCallUpdate(u),
            Self::Plan(entries) => SessionUpdate::Plan { entries },
            Self::AvailableCommands(commands) => SessionUpdate::AvailableCommands { commands },
            Self::Modes(m) => SessionUpdate::Modes(m),
            Self::CurrentMode(mode_id) => SessionUpdate::CurrentMode { mode_id },
            Self::ConfigOptions(config_options) => SessionUpdate::ConfigOptions { config_options },
            Self::Usage(u) => SessionUpdate::Usage(u),
            Self::AuthStatus(a) => SessionUpdate::AuthStatus(a),
            Self::NotImported(reason) => SessionUpdate::Handoff(Handoff::NotImported { reason }),
            Self::Title(_) | Self::EditorToolsFailed(_) => return None,
        })
    }
}

/// A permission request from the agent (ACP `session/request_permission`),
/// or questions it asks with its own tooling (ACP form elicitation, such
/// as Claude Code's `AskUserQuestion`): then `questions` is not empty and
/// `options` is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PermissionAsk {
    /// What is asked, such as `Write pong.txt`, or the questions' message.
    pub title: String,
    /// The tool call it is about.
    pub tool_call: Option<ToolCallUpdate>,
    /// The possible answers.
    pub options: Vec<PermissionOption>,
    /// The questions, for a question request.
    pub questions: Vec<AgentQuestion>,
}

/// The receiving side of [`SessionEvents`]; the session manager implements it.
pub(crate) trait EventSink: Send + Sync + 'static {
    fn update(&self, update: AgentUpdate);
    fn request_permission(
        &self,
        ask: PermissionAsk,
        withdrawn: Option<BoxFuture<'static, ()>>,
    ) -> BoxFuture<'static, PermissionOutcome>;
    fn report_state(&self, state: AgentState, reason: Option<String>);
}

/// Where a provider session reports to. Cheap to clone; keep it for the
/// session's lifetime.
#[derive(Clone)]
pub struct SessionEvents {
    sink: Arc<dyn EventSink>,
}

impl fmt::Debug for SessionEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionEvents")
    }
}

impl SessionEvents {
    pub(crate) fn new(sink: Arc<dyn EventSink>) -> Self {
        Self { sink }
    }

    /// Events that go nowhere, with every permission request cancelled; for
    /// testing a provider on its own.
    pub fn detached() -> Self {
        struct Nowhere;
        impl EventSink for Nowhere {
            fn update(&self, _: AgentUpdate) {}
            fn request_permission(
                &self,
                _: PermissionAsk,
                _: Option<BoxFuture<'static, ()>>,
            ) -> BoxFuture<'static, PermissionOutcome> {
                Box::pin(std::future::ready(PermissionOutcome::Cancelled))
            }
            fn report_state(&self, _: AgentState, _: Option<String>) {}
        }
        Self::new(Arc::new(Nowhere))
    }

    /// Records an update: it is persisted and streamed to every attached UI.
    pub fn update(&self, update: AgentUpdate) {
        self.sink.update(update);
    }

    /// Asks the user. Resolves when a UI answers, or with
    /// [`PermissionOutcome::Cancelled`] when the turn is cancelled or the
    /// session closes. With no UI attached it simply waits (the daemon
    /// raises an alert).
    pub fn request_permission(&self, ask: PermissionAsk) -> BoxFuture<'static, PermissionOutcome> {
        self.sink.request_permission(ask, None)
    }

    /// [`Self::request_permission`], for a request the agent may take back:
    /// once `withdrawn` resolves before an answer, the request is resolved
    /// as [`PermissionOutcome::Cancelled`] (its card closes, the session
    /// stops waiting) and so is the returned future.
    pub fn request_permission_until(
        &self,
        ask: PermissionAsk,
        withdrawn: BoxFuture<'static, ()>,
    ) -> BoxFuture<'static, PermissionOutcome> {
        self.sink.request_permission(ask, Some(withdrawn))
    }

    /// Reports the agent's own state, such as `needs_input` or `blocked`
    /// (ACP signals, the `set_status` MCP tool, or a terminal agent's
    /// process state). `needs_permission` is the manager's and is ignored.
    pub fn report_state(&self, state: AgentState, reason: Option<String>) {
        self.sink.report_state(state, reason);
    }
}

/// How every [`KeepAlive`] reason of a session's running work starts
/// (`agent session <id>`): the daemon counts these to restart only once no
/// agent turn runs (ADR 0031).
pub const TURN_BUSY_PREFIX: &str = "agent session ";

/// Keeps the daemon from idle-exiting while agent work runs. `coqod`
/// implements it with its busy guards.
pub trait KeepAlive: Send + Sync + 'static {
    /// Marks work as busy until the returned guard is dropped.
    fn hold(&self, reason: String) -> Box<dyn Any + Send + Sync>;
}
