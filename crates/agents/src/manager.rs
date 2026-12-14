// SPDX-License-Identifier: Apache-2.0

//! The session manager: daemon-owned agent sessions.
//!
//! - Every session update is written to the [`SessionStore`] and then
//!   broadcast, under the session's lock, so the stored transcript and the
//!   live stream have the same order and seqs.
//! - A turn runs in its own task, owned by the manager, so it does not care
//!   whether the client that started it is still connected.
//! - While a turn runs (or the agent reports `working`), the session holds a
//!   [`KeepAlive`] guard, so the daemon does not idle-exit mid-turn.
//! - When the daemon starts, sessions whose stored state says a turn was
//!   running get their turn ended as `interrupted` and their state set to
//!   `error`. Their provider session is resumed on the next prompt. A
//!   session with a transcript whose agent can't resume it is never
//!   silently restarted: it is marked `ended` (and `error`, "Can't
//!   resume"), and takes no more prompts. `sessions/create` with `from`
//!   starts a new one with its transcript as context ([`crate::context`]),
//!   which is also how chats are forked. ADR 0026 has the reasons.
//! - The session's state follows the state machine in [`crate::state`]:
//!   every change goes through `Inner::transition`, which records a
//!   `state` update when the state or its reason changes and saves the info
//!   (state, `state_since`, the agent's status) as a `sessions/changes`
//!   event.
//! - A permission request first meets the workspace's permission rules
//!   ([`crate::rules`]): one that a rule answers is recorded as requested and
//!   resolved at once (`byRule`) and never waits for the user. Every other
//!   request waits, in `needs_permission`, for `sessions/respondPermission`;
//!   with `remember` the answer also stores the request's suggested rule.
//! - Titles ([`crate::title`]): the first prompt of an untitled session
//!   gives it a title; the provider's own title replaces that one; a user's
//!   title (`sessions/create`, `sessions/rename`) is never replaced.
//! - A session can move to its agent's own CLI in a terminal and back
//!   between turns ([`handoff`]).
//! - A command that changes files gets their diffs on its tool call
//!   ([`command_diffs`]).

mod command_diffs;
mod handoff;

pub use handoff::{CliRun, CliTerminals};

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use coqo_kernel::BoxFuture;
use coqo_protocol::methods::agents::{
    AgentQuestionKind, AgentState, AgentStatus, AgentTools, ChatCommandParams, ChatCommandResult,
    ConfigValue, ContentBlock, CreateSessionParams, EDITOR_TOOLS_SERVER, EditorTools, Handoff,
    ImageResult, ListSessionsParams, ModeChange, PermissionDetail, PermissionOptionKind,
    PermissionOutcome, PermissionRequest, PermissionRequestId, PermissionRule, PermissionRuleId,
    PromptResult, PromptSource, ProviderInfo, QuestionAnswer, RuleDecision, RunActionParams,
    SessionId, SessionInfo, SessionList, SessionOrigin, SessionSnapshot, SessionUpdate,
    SetStatusParams, SkippedSession, StartFrom, StatusProgress, StopReason, ToolCallStatus,
    ToolCallUpdate, ToolKind, WorktreeActivity, current_mode, mode_change,
};
use coqo_protocol::methods::questions::Question;
use coqo_protocol::methods::skeletons::{SkeletonMode, SkeletonSummary};
use coqo_protocol::methods::terminal::TerminalId;
use coqo_protocol::methods::walkthroughs::{WalkthroughMode, WalkthroughSummary};
use coqo_protocol::{ErrorObject, EventFeed, Sequenced};
use coqo_storage::Timestamp;
use tokio::sync::{broadcast, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::context;
use crate::effort::{EffortDefault, effort_change};
use crate::error::AgentError;
use crate::feed::{Page, feed};
use crate::fold::Fold;
use crate::images;
use crate::provider::{
    ActionRequest, AgentUpdate, EventSink, HistoryImport, KeepAlive, McpServer, PermissionAsk,
    ProviderError, ProviderSession, ResumeRequest, SessionContext, SessionEvents, TURN_BUSY_PREFIX,
    WorkspaceContext,
};
use crate::registry::ProviderRegistry;
use crate::rules::{self, Subject, ToolFacts};
use crate::state::{self, Event, Tracked};
use crate::store::{SessionStore, StoredSession, TitleSource};
use crate::title;
use crate::tool_use;

type Result<T> = std::result::Result<T, AgentError>;

/// Why what the agent's CLI added can't be imported when Coqo doesn't know
/// where its transcript ends in the agent's history.
const NO_CURSOR: &str = "the agent didn't say where this chat's transcript ends in its history";

/// Live updates buffered per session before a slow subscriber falls back to
/// reading the store.
const UPDATE_CHANNEL: usize = 1024;
/// Live session-info changes buffered.
const CHANGE_CHANNEL: usize = 256;
/// Rows read per replay page.
const PAGE: usize = 256;

/// Chooses the MCP servers injected into a session, such as `coqo-editor`.
pub type McpServerSource = Arc<dyn Fn(&SessionInfo) -> Vec<McpServer> + Send + Sync>;

/// Sees every update a session records, after it is stored, with the
/// session's info: who changed which file (`coqod`'s provenance, #286).
/// Called under the session's lock, so it must be quick (hand the update
/// to a channel).
pub type UpdateObserver = Arc<dyn Fn(&SessionInfo, &SessionUpdate) + Send + Sync>;

/// Something a daemon service tells the agent with a session's next prompt,
/// out of the transcript ([`SessionManager::add_prompt_notes`]): the outcome
/// of a skeleton review the agent stopped waiting for, say.
pub struct PromptNote {
    /// The text, sent before the prompt.
    pub text: String,
    /// Called once the prompt went out with the note in it; dropped
    /// uncalled if it did not (a turn already running, say).
    pub sent: Box<dyn FnOnce() + Send>,
}

impl fmt::Debug for PromptNote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromptNote")
            .field("text", &self.text)
            .finish_non_exhaustive()
    }
}

/// Gives a session's next prompt its [`PromptNote`]. Called before the
/// turn starts, never under a session's lock.
pub trait PromptNotes: Send + Sync {
    /// The note for `session`'s next prompt, if any.
    fn note(&self, session: &SessionId) -> Option<PromptNote>;
}

/// Optional parts of a [`SessionManager`].
#[derive(Clone, Default)]
pub struct ManagerOptions {
    /// The `agents.<id>.effort` setting in effect for a provider and a
    /// workspace: the effort a new session starts at (#1147). Without it,
    /// the agent's own.
    pub effort_default: Option<EffortDefault>,
    /// Keeps the daemon alive while turns run.
    pub keep_alive: Option<Arc<dyn KeepAlive>>,
    /// MCP servers to inject into each session.
    pub mcp_servers: Option<McpServerSource>,
    /// Sees every recorded update.
    pub observer: Option<UpdateObserver>,
    /// The `skeleton.mode` setting in effect for a workspace (`always`
    /// needs it to start sessions in plan mode and to refuse edits).
    /// Without it, `auto`.
    pub skeleton_default: Option<SkeletonDefault>,
    /// The `walkthrough.mode` setting in effect for a workspace (`always`
    /// needs it to ask for a walkthrough when a turn ends). Without it,
    /// `auto`.
    pub walkthrough_default: Option<WalkthroughDefault>,
}

/// The `skeleton.mode` setting for a workspace (`None`: the user's).
pub type SkeletonDefault = Arc<dyn Fn(Option<&str>) -> SkeletonMode + Send + Sync>;

/// The `walkthrough.mode` setting for a workspace (`None`: the user's).
pub type WalkthroughDefault = Arc<dyn Fn(Option<&str>) -> WalkthroughMode + Send + Sync>;

/// What walkthrough mode `always` sends when a turn ends with files changed
/// since the session's last walkthrough
/// ([`PromptSource::WalkthroughReminder`]).
pub const WALKTHROUGH_REMINDER: &str = "Coqo: walkthrough mode is Always, and files changed \
     since this session's last walkthrough. Publish a walkthrough of the change with \
     publish_walkthrough now. If nothing in this workspace's code changed, say so in one line \
     instead.";

impl fmt::Debug for ManagerOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagerOptions")
            .field("effort_default", &self.effort_default.is_some())
            .field("keep_alive", &self.keep_alive.is_some())
            .field("mcp_servers", &self.mcp_servers.is_some())
            .field("observer", &self.observer.is_some())
            .field("skeleton_default", &self.skeleton_default.is_some())
            .field("walkthrough_default", &self.walkthrough_default.is_some())
            .finish()
    }
}

fn now() -> i64 {
    Timestamp::now().0
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Daemon-owned agent sessions. Cheap to clone.
#[derive(Clone)]
pub struct SessionManager {
    inner: Arc<Inner>,
}

impl fmt::Debug for SessionManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionManager")
            .field("loaded", &lock(&self.inner.sessions).len())
            .finish_non_exhaustive()
    }
}

struct Inner {
    store: Arc<SessionStore>,
    providers: Arc<dyn ProviderRegistry>,
    options: ManagerOptions,
    /// Sessions loaded from the store. Never held while a session is locked.
    sessions: Mutex<HashMap<SessionId, Arc<Session>>>,
    /// Head of `sessions/changes`. Locked after a session, never before.
    changes: Mutex<u64>,
    /// Every session's command worker ([`command_diffs::Workers`]).
    command_workers: command_diffs::Workers,
    changes_tx: broadcast::Sender<Sequenced<SessionInfo>>,
    /// Set by [`SessionManager::shutdown`]: provider sessions' reports are
    /// dropped from then on. Read under a session's lock.
    stopped: AtomicBool,
    /// What adds notes to a prompt ([`SessionManager::add_prompt_notes`]).
    notes: Mutex<Vec<Weak<dyn PromptNotes>>>,
    /// Where agents' CLIs run ([`SessionManager::set_cli_terminals`]).
    cli_terminals: OnceLock<Arc<dyn CliTerminals>>,
}

/// A session's trip to its agent's own CLI ([`handoff`]).
enum Cli {
    /// The chat's agent is letting go of it, and the CLI is starting.
    Starting,
    /// The CLI runs in `terminal`; `done` turns true once the session is
    /// back.
    In {
        terminal: TerminalId,
        done: watch::Receiver<bool>,
    },
}

struct Session {
    id: SessionId,
    state: Mutex<SessionState>,
    /// Serializes starting or resuming the provider session.
    live_lock: tokio::sync::Mutex<()>,
    updates: broadcast::Sender<Sequenced<SessionUpdate>>,
}

struct SessionState {
    stored: StoredSession,
    /// Seq of the last update.
    head: u64,
    fold: Fold,
    live: Option<Arc<dyn ProviderSession>>,
    /// The running turn.
    turn: Option<u64>,
    /// The agent works outside a turn ([`starts_work`]): its harness ended
    /// the last prompt, and then went on by itself (#1354).
    cycle: bool,
    /// While the running turn is a command from Settings: the state before
    /// it, restored when it ends normally.
    command_turn: Option<Tracked>,
    /// Providers waiting for an answer, by request.
    waiters: HashMap<PermissionRequestId, oneshot::Sender<PermissionOutcome>>,
    /// Drop agent updates: the provider is replaying history we already have.
    replaying: bool,
    busy: Option<Box<dyn Any + Send + Sync>>,
    /// While the session runs in its agent's CLI: no prompts, no resumes.
    cli: Option<Cli>,
    /// The commands whose changes become diffs.
    commands: command_diffs::Commands,
    /// While the running turn's prompt has not reached the agent yet (it
    /// waits for the work tree's baseline, [`command_diffs`]): cancelling
    /// it ends the turn there.
    starting: Option<CancellationToken>,
}

impl SessionState {
    fn info(&self) -> &SessionInfo {
        &self.stored.info
    }

    /// Whether the agent's session has a conversation: a turn, history
    /// imported from its CLI (a cursor, even an unknown one), or a trip to
    /// the CLI not imported yet. Without one, a move to the CLI starts the
    /// conversation there (#1233).
    fn has_history(&self) -> bool {
        self.fold.turns > 0
            || self.stored.history_cursor.is_some()
            || self.stored.import_after.is_some()
    }

    /// What the state machine tracks.
    fn tracked(&self) -> Tracked {
        let info = self.info();
        Tracked {
            state: info.state,
            reason: info.state_reason.clone(),
            status: info.status.clone(),
        }
    }
}

impl Inner {
    /// The skeleton mode in effect for the session: its own choice, else
    /// the setting's.
    fn skeleton_mode(&self, st: &SessionState) -> SkeletonMode {
        st.info().skeleton_mode.unwrap_or_else(|| {
            self.options
                .skeleton_default
                .as_ref()
                .map_or_else(SkeletonMode::default, |f| f(st.info().workspace.as_deref()))
        })
    }

    /// The walkthrough mode in effect for the session: its own choice, else
    /// the setting's.
    fn walkthrough_mode(&self, st: &SessionState) -> WalkthroughMode {
        st.info().walkthrough_mode.unwrap_or_else(|| {
            self.options
                .walkthrough_default
                .as_ref()
                .map_or_else(WalkthroughMode::default, |f| {
                    f(st.info().workspace.as_deref())
                })
        })
    }

    /// Whether walkthrough mode `always` asks for a walkthrough now that a
    /// turn ended with `stop`: the agent is done (not waiting for the
    /// user), files changed since the session's last walkthrough, and Coqo
    /// has not asked since the user's last prompt.
    fn wants_walkthrough(&self, st: &SessionState, stop: StopReason) -> bool {
        stop == StopReason::EndTurn
            && st.fold.unexplained_edits
            && !st.fold.walkthrough_asked
            && st.info().state == AgentState::Done
            && !st.info().closed
            && st.info().workspace.is_some()
            && self.walkthrough_mode(st) == WalkthroughMode::Always
    }

    /// The outcome that refuses `request` under `always`, if it should.
    fn skeleton_denial(
        &self,
        st: &SessionState,
        request: &PermissionRequest,
    ) -> Option<PermissionOutcome> {
        if st.fold.skeleton_approved || self.skeleton_mode(st) != SkeletonMode::Always {
            return None;
        }
        let call = request.tool_call.as_ref()?;
        let kind = call
            .kind
            .or_else(|| st.fold.tools.get(&call.id).and_then(|f| f.kind))?;
        if kind != ToolKind::Edit {
            return None;
        }
        let reject = request
            .options
            .iter()
            .find(|o| o.kind == PermissionOptionKind::RejectOnce)?;
        Some(PermissionOutcome::Selected {
            option_id: reject.id.clone(),
        })
    }

    // ---- recording ---------------------------------------------------------

    /// Persists `update` as the session's next seq, then broadcasts it.
    fn record(&self, s: &Session, st: &mut SessionState, update: SessionUpdate) -> Result<u64> {
        let seq = st.head + 1;
        self.store.append(&s.id, seq, &update, now())?;
        st.head = seq;
        st.fold.apply(&update);
        if matches!(update, SessionUpdate::TurnEnded { .. }) {
            st.commands.turn_ended();
        }
        if let Some(observe) = &self.options.observer {
            observe(st.info(), &update);
        }
        let _ = s.updates.send(Sequenced { seq, event: update });
        Ok(seq)
    }

    /// Persists the session's info as the next change, then broadcasts it.
    fn save_info(&self, st: &mut SessionState) -> Result<()> {
        st.stored.info.updated_at = now();
        let mut head = lock(&self.changes);
        let seq = *head + 1;
        self.store.save(&st.stored, seq)?;
        *head = seq;
        let _ = self.changes_tx.send(Sequenced {
            seq,
            event: st.stored.info.clone(),
        });
        Ok(())
    }

    /// Applies `event` to the session's state machine ([`crate::state`]):
    /// records a `state` update if the state or its reason changed, and
    /// saves the info if anything changed.
    fn transition(&self, s: &Session, st: &mut SessionState, event: Event) -> Result<()> {
        let current = st.tracked();
        let next = state::next(&current, event);
        if next != current {
            let Tracked {
                state,
                reason,
                status,
            } = next;
            let info = &mut st.stored.info;
            let changed = info.state != state || info.state_reason != reason;
            if info.state != state {
                info.state_since = Some(now());
            }
            info.state = state;
            info.state_reason.clone_from(&reason);
            info.status = status;
            if changed {
                self.record(s, st, SessionUpdate::State { state, reason })?;
            }
            self.save_info(st)?;
        }
        self.update_busy(s, st);
        Ok(())
    }

    /// Holds a keep-alive guard while the session has work running.
    fn update_busy(&self, s: &Session, st: &mut SessionState) {
        let busy = !st.info().closed
            && (st.turn.is_some()
                || matches!(
                    st.info().state,
                    AgentState::Working | AgentState::NeedsPermission
                ));
        if !busy {
            st.busy = None;
        } else if st.busy.is_none()
            && let Some(keep_alive) = &self.options.keep_alive
        {
            st.busy = Some(keep_alive.hold(format!("{TURN_BUSY_PREFIX}{}", s.id)));
        }
    }

    /// Takes the provider's title for the session, unless the user gave one.
    fn agent_title(&self, st: &mut SessionState, t: &str) -> Result<()> {
        let t = title::clean(t, title::MAX);
        if t.is_empty()
            || st.stored.title_source == Some(TitleSource::User)
            || st.info().title.as_deref() == Some(t.as_str())
        {
            return Ok(());
        }
        st.stored.info.title = Some(t);
        st.stored.title_source = Some(TitleSource::Agent);
        self.save_info(st)
    }

    /// Sets the session's editor tools status ([`SessionInfo::editor_tools`]).
    /// Not stored: a change goes out on `sessions/changes` only.
    fn editor_tools(
        &self,
        st: &mut SessionState,
        tools: EditorTools,
        reason: Option<String>,
    ) -> Result<()> {
        let info = st.info();
        if info.editor_tools == Some(tools) && info.editor_tools_reason == reason {
            return Ok(());
        }
        st.stored.info.editor_tools = Some(tools);
        st.stored.info.editor_tools_reason = reason;
        self.save_info(st)
    }

    /// The MCP servers for a start or resume of `s`, which also says what
    /// becomes of its editor tools: `off` without an MCP server source,
    /// `disconnected` until the bridge attaches when `coqo-editor` is among
    /// them ([`SessionManager::editor_tools_attached`]).
    fn servers_for(&self, s: &Session, info: &SessionInfo) -> Vec<McpServer> {
        let servers = self.mcp_servers(info);
        let next = if info.workspace.is_none() {
            None
        } else if self.options.mcp_servers.is_none() {
            Some(EditorTools::Off)
        } else if servers.iter().any(|m| m.name == EDITOR_TOOLS_SERVER) {
            Some(EditorTools::Disconnected)
        } else {
            None
        };
        if let Some(next) = next {
            let mut st = lock(&s.state);
            // A bridge that is attached already stays the truth.
            if st.info().editor_tools != Some(EditorTools::Connected)
                && let Err(e) = self.editor_tools(&mut st, next, None)
            {
                tracing::error!(session = %s.id, error = %e, "cannot record the editor tools status");
            }
        }
        servers
    }

    /// Mirrors the folded current mode into the session info.
    fn sync_mode(&self, st: &mut SessionState) -> Result<()> {
        let mode = st.fold.mode().map(str::to_owned);
        if mode.is_some() && st.info().mode != mode {
            st.stored.info.mode = mode;
            self.save_info(st)?;
        }
        Ok(())
    }

    fn resolve(
        &self,
        s: &Session,
        st: &mut SessionState,
        request_id: PermissionRequestId,
        outcome: PermissionOutcome,
        remembered: Option<PermissionRule>,
    ) -> Result<()> {
        if let Some(waiter) = st.waiters.remove(&request_id) {
            let _ = waiter.send(outcome.clone());
        }
        self.record(
            s,
            st,
            SessionUpdate::PermissionResolved {
                request_id,
                outcome,
                by_rule: None,
                remembered,
            },
        )?;
        Ok(())
    }

    /// The session's workspace and what a permission request about
    /// `tool_call` does, if a rule may answer it (see [`crate::rules`]).
    fn rule_subject(
        &self,
        st: &SessionState,
        tool_call: Option<&ToolCallUpdate>,
    ) -> Option<(String, Subject)> {
        let workspace = st.info().workspace.clone()?;
        let facts = tool_facts(st, tool_call?);
        let roots = match self.store.workspace_roots(&workspace) {
            Ok(roots) => rules::canonical_roots(roots),
            Err(e) => {
                tracing::warn!(%workspace, error = %e, "cannot read the workspace's roots");
                return None;
            }
        };
        let subject = Subject::of(&facts, &roots, Path::new(&st.info().cwd))?;
        Some((workspace, subject))
    }

    /// Shows `request` to the user and makes the session wait for the
    /// answer (`needs_permission`, or `needs_input` for questions): the
    /// returned receiver gets it when [`Self::resolve`] runs.
    fn ask_user(
        &self,
        s: &Session,
        st: &mut SessionState,
        request: PermissionRequest,
    ) -> Result<oneshot::Receiver<PermissionOutcome>> {
        let id = request.id;
        let (tx, rx) = oneshot::channel();
        let result = self
            .record(s, st, SessionUpdate::PermissionRequested(request))
            .and_then(|_| {
                st.waiters.insert(id, tx);
                self.settle(s, st)
            });
        if let Err(e) = result {
            st.waiters.remove(&id);
            return Err(e);
        }
        Ok(rx)
    }

    /// Resolves every pending permission request as cancelled.
    fn cancel_pending(&self, s: &Session, st: &mut SessionState) -> Result<()> {
        let pending: Vec<_> = st.fold.pending.keys().copied().collect();
        for &id in &pending {
            self.resolve(s, st, id, PermissionOutcome::Cancelled, None)?;
        }
        if !pending.is_empty() {
            self.settle(s, st)?;
        }
        Ok(())
    }

    /// Brings the state in step with the requests still pending:
    /// `needs_permission` while a permission request waits, else
    /// `needs_input` while questions do, else back to work.
    fn settle(&self, s: &Session, st: &mut SessionState) -> Result<()> {
        let event = waiting_event(&st.fold).unwrap_or(Event::PermissionsSettled);
        self.transition(s, st, event)
    }

    /// The agent took request `id` back before an answer: resolve it as
    /// cancelled, if it still waits.
    fn withdraw(&self, s: &Session, id: PermissionRequestId) {
        let mut st = lock(&s.state);
        if self.stopped.load(Ordering::SeqCst) || !st.fold.pending.contains_key(&id) {
            return;
        }
        let result = self
            .resolve(s, &mut st, id, PermissionOutcome::Cancelled, None)
            .and_then(|()| self.settle(s, &mut st));
        if let Err(e) = result {
            tracing::error!(session = %s.id, error = %e, "cannot record a withdrawn request");
        }
    }

    /// Ends a turn the daemon can no longer finish.
    fn interrupt(&self, s: &Session, st: &mut SessionState, reason: &str) -> Result<()> {
        self.cancel_pending(s, st)?;
        st.cycle = false;
        if let Some(turn) = st.turn.take().or(st.fold.open_turn) {
            self.record(
                s,
                st,
                SessionUpdate::TurnEnded {
                    turn,
                    stop_reason: StopReason::Interrupted,
                    error: Some(reason.to_owned()),
                },
            )?;
        }
        self.transition(s, st, Event::Failed(reason.to_owned()))
    }

    // ---- loading -------------------------------------------------------------

    fn session(&self, id: &SessionId) -> Result<Arc<Session>> {
        let mut sessions = lock(&self.sessions);
        if let Some(s) = sessions.get(id) {
            return Ok(Arc::clone(s));
        }
        let stored = self
            .store
            .get(id)?
            .ok_or_else(|| AgentError::UnknownSession(id.clone()))?;
        let mut fold = Fold::default();
        let mut head = 0;
        loop {
            let page = self.store.updates_since(id, head, PAGE)?;
            let Some((last, _)) = page.last() else { break };
            head = *last;
            for (_, u) in &page {
                fold.apply(u);
            }
        }
        let s = Arc::new(Session::new(stored, head, fold));
        sessions.insert(id.clone(), Arc::clone(&s));
        Ok(s)
    }

    /// Fills in what the store does not keep (worktree activity, editor
    /// tools) from the session in memory, if it is. Takes the session's lock.
    fn unstored(&self, info: &mut SessionInfo) {
        let live = lock(&self.sessions).get(&info.id).cloned();
        if let Some(s) = live {
            let st = lock(&s.state);
            info.worktrees.clone_from(&st.info().worktrees);
            info.editor_tools = st.info().editor_tools;
            info.editor_tools_reason
                .clone_from(&st.info().editor_tools_reason);
            info.terminal = st.info().terminal;
        }
    }

    fn mcp_servers(&self, info: &SessionInfo) -> Vec<McpServer> {
        self.options
            .mcp_servers
            .as_ref()
            .map(|f| f(info))
            .unwrap_or_default()
    }

    // ---- provider sessions -----------------------------------------------------

    /// The live provider session, starting or resuming it if needed.
    async fn ensure_live(self: &Arc<Self>, s: &Arc<Session>) -> Result<Arc<dyn ProviderSession>> {
        let _starting = s.live_lock.lock().await;
        let (info, provider_session, head, config_options, history, import_after) = {
            let st = lock(&s.state);
            if st.info().closed {
                return Err(AgentError::Closed(s.id.clone()));
            }
            if st.cli.is_some() {
                return Err(AgentError::InTerminal(s.id.clone()));
            }
            if let Some(live) = &st.live {
                return Ok(Arc::clone(live));
            }
            if let Some(reason) = &st.fold.ended {
                return Err(AgentError::Ended {
                    session: s.id.clone(),
                    reason: reason.clone(),
                });
            }
            (
                st.info().clone(),
                st.stored.provider_session.clone(),
                st.head,
                st.fold.config_options.clone(),
                // A conversation the agent must keep: turns, or one its CLI
                // started that was imported.
                st.fold.turns > 0 || st.stored.history_cursor.is_some(),
                st.stored.import_after.clone(),
            )
        };
        let provider = self
            .providers
            .provider(&info.provider)
            .ok_or_else(|| AgentError::UnknownProvider(info.provider.clone()))?;
        // Built for each start or resume: the MCP servers may carry one-time
        // credentials (the `coqo-editor` token), so a start after a failed
        // resume gets its own.
        let context = || SessionContext {
            session: s.id.clone(),
            workspace: info.workspace.clone(),
            cwd: PathBuf::from(&info.cwd),
            mcp_servers: self.servers_for(s, &info),
        };
        let events = SessionEvents::new(Arc::new(Sink {
            inner: Arc::downgrade(self),
            session: Arc::clone(s),
        }));

        // A session with a conversation needs the agent's own session back:
        // a fresh one would know nothing of the transcript the user sees.
        let resumable = provider_session.is_some() && provider.capabilities().resume;
        let mut lost =
            (history && !resumable).then(|| "the agent can't resume sessions".to_owned());
        // A conversation the agent's CLI started (#1233) comes in with the
        // resume's replay, all of it.
        let from_start = import_after.as_deref() == Some(handoff::FROM_START);
        if from_start && !resumable {
            let mut st = lock(&s.state);
            st.stored.import_after = None;
            self.record(
                s,
                &mut st,
                SessionUpdate::Handoff(Handoff::NotImported {
                    reason: "the agent can't resume sessions".into(),
                }),
            )?;
            self.record(s, &mut st, SessionUpdate::Handoff(Handoff::Chat))?;
            self.save_info(&mut st)?;
        }
        let mut live = None;
        if let Some(provider_session) = provider_session
            && provider.capabilities().resume
        {
            // What the agent's CLI added comes in with this resume's replay
            // (`handoff`); otherwise the replay is history Coqo has.
            let import = match import_after {
                Some(c) if c == handoff::FROM_START => Some(HistoryImport::All),
                Some(c) if c == handoff::UNKNOWN_CURSOR => {
                    let mut st = lock(&s.state);
                    st.stored.import_after = None;
                    self.record(
                        s,
                        &mut st,
                        SessionUpdate::Handoff(Handoff::NotImported {
                            reason: NO_CURSOR.into(),
                        }),
                    )?;
                    self.record(s, &mut st, SessionUpdate::Handoff(Handoff::Chat))?;
                    self.save_info(&mut st)?;
                    None
                }
                Some(c) => Some(HistoryImport::After(c)),
                None => None,
            };
            let importing = import.is_some();
            lock(&s.state).replaying = head > 0 && !importing;
            let resumed = provider
                .resume_session(
                    ResumeRequest {
                        context: context(),
                        provider_session,
                        config_options,
                        import,
                    },
                    events.clone(),
                )
                .await;
            lock(&s.state).replaying = false;
            if importing && resumed.is_ok() {
                let mut st = lock(&s.state);
                st.stored.import_after = None;
                match resumed.as_ref().ok().and_then(|l| l.history_cursor()) {
                    Some(cursor) => st.stored.history_cursor = Some(cursor),
                    // The session has a conversation now, even if Coqo
                    // can't tell where the transcript ends in it.
                    None if from_start => {
                        st.stored.history_cursor = Some(handoff::UNKNOWN_CURSOR.to_owned());
                    }
                    None => {}
                }
                self.record(s, &mut st, SessionUpdate::Handoff(Handoff::Chat))?;
                self.save_info(&mut st)?;
            }
            match resumed {
                Ok(l) => live = Some(l),
                Err(e @ ProviderError::AuthRequired(_)) => return Err(e.into()),
                Err(ProviderError::SessionLost(reason) | ProviderError::Unsupported(reason))
                    if history =>
                {
                    lost = Some(reason);
                }
                // The agent couldn't be asked (it didn't start, say): the
                // next prompt tries again.
                Err(e) if history => return Err(e.into()),
                // The CLI never started its conversation (nothing was said
                // there): nothing to bring back, and a new session starts.
                Err(ProviderError::SessionLost(reason) | ProviderError::Unsupported(reason))
                    if from_start =>
                {
                    tracing::info!(session = %s.id, %reason, "the agent's CLI started no conversation");
                    let mut st = lock(&s.state);
                    st.stored.import_after = None;
                    self.record(s, &mut st, SessionUpdate::Handoff(Handoff::Chat))?;
                    self.save_info(&mut st)?;
                }
                Err(e) if from_start => return Err(e.into()),
                Err(e) => tracing::warn!(
                    session = %s.id, error = %e,
                    "cannot resume the provider session (no turns yet); starting a new one"
                ),
            }
        }
        if let Some(reason) = lost {
            tracing::warn!(session = %s.id, %reason, "the agent's session can't be resumed; ending it");
            let mut st = lock(&s.state);
            self.end(s, &mut st, &reason)?;
            return Err(AgentError::Ended {
                session: s.id.clone(),
                reason,
            });
        }
        let live = match live {
            Some(live) => live,
            None => provider.start_session(context(), events).await?,
        };

        let mut st = lock(&s.state);
        let provider_session = live.provider_session_id();
        if provider_session != st.stored.provider_session {
            st.stored.provider_session = provider_session;
            self.save_info(&mut st)?;
        }
        st.live = Some(Arc::clone(&live));
        Ok(live)
    }

    /// Marks the session ended: its agent's session can't be resumed.
    fn end(&self, s: &Session, st: &mut SessionState, reason: &str) -> Result<()> {
        if st.fold.ended.is_some() {
            return Ok(());
        }
        self.record(
            s,
            st,
            SessionUpdate::Ended {
                reason: reason.to_owned(),
            },
        )?;
        self.transition(s, st, Event::Failed(format!("Can't resume: {reason}")))
    }

    /// Where a session that starts `from` another starts: that session's
    /// title and seq then.
    fn origin(&self, from: &StartFrom) -> Result<SessionOrigin> {
        let source = self
            .store
            .get(&from.session)?
            .ok_or_else(|| AgentError::UnknownSession(from.session.clone()))?;
        let head = self.store.head(&from.session)?;
        Ok(SessionOrigin {
            session: from.session.clone(),
            title: source.info.title,
            through: from.through.map_or(head, |t| t.min(head)),
        })
    }

    /// The context a session started from `origin` gives the agent with
    /// its first prompt, if that transcript has any messages.
    fn context(&self, origin: &SessionOrigin) -> Result<Option<String>> {
        let mut updates = Vec::new();
        let mut after = 0;
        while after < origin.through {
            let page = self.store.updates_since(&origin.session, after, PAGE)?;
            let Some((last, _)) = page.last() else { break };
            after = *last;
            updates.extend(
                page.into_iter()
                    .take_while(|(seq, _)| *seq <= origin.through)
                    .map(|(_, u)| u),
            );
        }
        Ok(context::render(origin.title.as_deref(), &updates))
    }

    /// Records the end of turn `turn`. Whether walkthrough mode `always`
    /// now asks for a walkthrough ([`Self::wants_walkthrough`]).
    fn finish_turn(
        &self,
        s: &Session,
        turn: u64,
        result: std::result::Result<StopReason, ProviderError>,
    ) -> Result<bool> {
        let mut st = lock(&s.state);
        if st.turn != Some(turn) {
            // Already ended by close or shutdown.
            return Ok(false);
        }
        self.cancel_pending(s, &mut st)?;
        // Where the transcript ends in the agent's history, for a trip to
        // its CLI (`handoff`) after a daemon restart.
        let cursor = st.live.as_ref().and_then(|l| l.history_cursor());
        if cursor.is_some() && cursor != st.stored.history_cursor {
            st.stored.history_cursor = cursor;
            self.save_info(&mut st)?;
        }
        let (stop_reason, error) = match result {
            Ok(r) => (r, None),
            Err(e) => (StopReason::Error, Some(e.to_string())),
        };
        self.record(
            s,
            &mut st,
            SessionUpdate::TurnEnded {
                turn,
                stop_reason,
                error: error.clone(),
            },
        )?;
        st.turn = None;
        st.cycle = false;
        let before = st.command_turn.take();
        self.transition(
            s,
            &mut st,
            Event::TurnEnded {
                stop: stop_reason,
                error,
            },
        )?;
        // A command from Settings is not the agent's work on a change.
        let command = before.is_some();
        match before {
            Some(before)
                if !matches!(
                    stop_reason,
                    StopReason::Cancelled | StopReason::Error | StopReason::Interrupted
                ) =>
            {
                self.transition(s, &mut st, Event::Restored(before))?;
            }
            _ => {}
        }
        Ok(!command && self.wants_walkthrough(&st, stop_reason))
    }

    /// Applies a provider's or a daemon feature's reported state.
    fn report(
        &self,
        s: &Session,
        st: &mut SessionState,
        state: AgentState,
        reason: Option<String>,
    ) -> Result<()> {
        if state == AgentState::NeedsPermission {
            tracing::warn!(session = %s.id, "only the session manager reports needs_permission");
        }
        // The agent's own questions keep it waiting, whatever is reported.
        if state != AgentState::Error && st.fold.pending.values().any(|r| r.is_question()) {
            tracing::debug!(session = %s.id, ?state, "ignoring a report while questions wait");
            return Ok(());
        }
        let running = st.turn.is_some() || st.cycle;
        self.transition(
            s,
            st,
            Event::Reported {
                state,
                reason,
                running,
            },
        )
    }

    /// The agent works outside a turn (#1354): its harness ended the last
    /// prompt and then went on by itself. Claude Code does that when a
    /// background task it started ends (a command, a subagent, a monitor):
    /// it wakes the model with the task's notification and runs a model
    /// cycle no prompt asked for. The Claude adapter tells a client that is
    /// not JetBrains AIR nothing about such a cycle; its output simply
    /// arrives with no prompt open. The session is `working` until the
    /// cycle's end ([`ends_cycle`]).
    fn work_started(&self, s: &Session, st: &mut SessionState) -> Result<()> {
        if st.turn.is_some() || st.cycle {
            return Ok(());
        }
        st.cycle = true;
        tracing::debug!(session = %s.id, "the agent works outside a turn");
        // A request waiting for the user keeps the session waiting.
        if !st.fold.pending.is_empty() {
            return Ok(());
        }
        self.transition(
            s,
            st,
            Event::Reported {
                state: AgentState::Working,
                reason: None,
                running: true,
            },
        )
    }

    /// The model cycle outside a turn ended: the session ends it as a
    /// turn that ended normally would.
    fn work_ended(&self, s: &Session, st: &mut SessionState) -> Result<()> {
        if st.turn.is_some() || !st.cycle {
            return Ok(());
        }
        st.cycle = false;
        tracing::debug!(session = %s.id, "the agent's work outside a turn ended");
        if !st.fold.pending.is_empty() {
            return Ok(());
        }
        self.transition(
            s,
            st,
            Event::TurnEnded {
                stop: StopReason::EndTurn,
                error: None,
            },
        )
    }
}

/// Whether `update`, arriving with no turn running, is the model at work:
/// its reasoning, or a tool call it starts. Plain message text and plan
/// updates are not: an agent also sends them on its own between turns (the
/// Claude adapter's notices, such as an MCP server that failed to start,
/// come as message text, and its task list changes from hooks), and those
/// start nothing. A cycle's text comes with its reasoning or its tool
/// calls, so a cycle is still seen.
fn starts_work(update: &SessionUpdate, fold: &Fold) -> bool {
    match update {
        SessionUpdate::AgentThoughtChunk { .. } => true,
        SessionUpdate::ToolCall(call) => {
            !fold.tools.contains_key(&call.id)
                && !matches!(
                    call.status,
                    ToolCallStatus::Completed | ToolCallStatus::Failed
                )
        }
        _ => false,
    }
}

/// Whether `update` ends a model cycle: a usage report with the cost. The
/// Claude adapter reports the cost only with a cycle's result, the last
/// thing a cycle sends (a turn's, or one Claude Code ran by itself); the
/// usage it reports while the model streams, or after a compaction, has no
/// cost.
fn ends_cycle(update: &SessionUpdate) -> bool {
    matches!(update, SessionUpdate::Usage(u) if u.cost.is_some())
}

impl Session {
    fn new(stored: StoredSession, head: u64, fold: Fold) -> Self {
        Self {
            id: stored.info.id.clone(),
            state: Mutex::new(SessionState {
                stored,
                head,
                fold,
                live: None,
                turn: None,
                cycle: false,
                command_turn: None,
                waiters: HashMap::new(),
                replaying: false,
                busy: None,
                cli: None,
                commands: command_diffs::Commands::default(),
                starting: None,
            }),
            live_lock: tokio::sync::Mutex::new(()),
            updates: broadcast::channel(UPDATE_CHANNEL).0,
        }
    }
}

/// What a provider session reports to.
struct Sink {
    inner: Weak<Inner>,
    session: Arc<Session>,
}

impl Sink {
    /// The manager and the locked session, unless the manager is gone or
    /// shut down. The stop flag is read under the session's lock, so once
    /// [`SessionManager::shutdown`] returns nothing more is recorded.
    fn attach(&self) -> Option<(Arc<Inner>, MutexGuard<'_, SessionState>)> {
        let inner = self.inner.upgrade()?;
        let st = lock(&self.session.state);
        if inner.stopped.load(Ordering::SeqCst) {
            return None;
        }
        Some((inner, st))
    }
}

impl EventSink for Sink {
    fn update(&self, update: AgentUpdate) {
        let Some((inner, mut st)) = self.attach() else {
            return;
        };
        let s = &self.session;
        if st.info().closed {
            return;
        }
        if let AgentUpdate::Title(t) = &update {
            // The session's state, not history: kept during a replay too.
            if let Err(e) = inner.agent_title(&mut st, t) {
                tracing::error!(session = %s.id, error = %e, "cannot record the agent's title");
            }
            return;
        }
        if let AgentUpdate::EditorToolsFailed(reason) = &update {
            // State too: a resume's start-up notice arrives while it replays.
            let reason = Some(reason.trim().to_owned()).filter(|r| !r.is_empty());
            if let Err(e) = inner.editor_tools(&mut st, EditorTools::Failed, reason) {
                tracing::error!(session = %s.id, error = %e, "cannot record the editor tools status");
            }
            return;
        }
        match &update {
            // Config options are the session's state, not history: kept
            // during a replay too, but only when they changed.
            AgentUpdate::ConfigOptions(o) if *o == st.fold.config_options => return,
            AgentUpdate::ConfigOptions(_) => {}
            // History Coqo already has.
            _ if st.replaying => return,
            _ => {}
        }
        let mode = matches!(
            update,
            AgentUpdate::Modes(_) | AgentUpdate::CurrentMode(_) | AgentUpdate::ConfigOptions(_)
        );
        // A tool call counts once per id (an agent may report one again).
        let new_tool = match &update {
            AgentUpdate::ToolCall(call) if !st.fold.tools.contains_key(&call.id) => {
                Some(tool_use::classify(call))
            }
            _ => None,
        };
        let Some(mut update) = update.into_transcript() else {
            return;
        };
        // Elapsed times come from the daemon's clock, never the agent's.
        match &mut update {
            SessionUpdate::ToolCall(call) => call.at = Some(now()),
            SessionUpdate::ToolCallUpdate(u) => u.at = Some(now()),
            _ => {}
        }
        // Work outside a turn (#1354), read before the fold has the update.
        let (opens, ends) = (starts_work(&update, &st.fold), ends_cycle(&update));
        // A command's changes become diffs on its call.
        let told = {
            let st = &mut *st;
            let in_turn = st.turn.is_some();
            st.commands
                .observe(&mut update, &st.fold, in_turn, &st.stored.info.cwd)
        };
        let result = inner.record(s, &mut st, update).and_then(|_| {
            if let Some(told) = told {
                inner.tell_commands(s, &st, told);
            }
            if let Some((name, group)) = new_tool {
                tool_use::count(&mut st.stored.info.tool_use, name, group);
                inner.save_info(&mut st)?;
            }
            if opens {
                inner.work_started(s, &mut st)?;
            } else if ends {
                inner.work_ended(s, &mut st)?;
            }
            if mode {
                inner.sync_mode(&mut st)
            } else {
                Ok(())
            }
        });
        if let Err(e) = result {
            tracing::error!(session = %s.id, error = %e, "cannot record an agent update");
        }
    }

    fn request_permission(
        &self,
        ask: PermissionAsk,
        withdrawn: Option<BoxFuture<'static, ()>>,
    ) -> BoxFuture<'static, PermissionOutcome> {
        let cancelled = || -> BoxFuture<'static, PermissionOutcome> {
            Box::pin(std::future::ready(PermissionOutcome::Cancelled))
        };
        let Some((inner, mut st)) = self.attach() else {
            return cancelled();
        };
        let s = &self.session;
        if st.replaying || st.info().closed {
            return cancelled();
        }
        // Asking outside a turn is the agent at work too (#1354).
        if let Err(e) = inner.work_started(s, &mut st) {
            tracing::error!(session = %s.id, error = %e, "cannot record work outside a turn");
        }
        // Tools Coqo always allows (`rules::ALWAYS_ALLOWED`) are answered
        // without a card or a trace: the harness asked, but Coqo has
        // nothing to ask the user. Never the agent's questions.
        if ask.questions.is_empty()
            && ask
                .tool_call
                .as_ref()
                .is_some_and(|call| rules::always_allowed(&tool_facts(&st, call)))
            && let Some(allow) = rules::option_for(RuleDecision::Allow, &ask.options)
        {
            let option_id = allow.id.clone();
            return Box::pin(std::future::ready(PermissionOutcome::Selected {
                option_id,
            }));
        }
        // Rules answer permissions, never the agent's questions.
        let subject = if ask.questions.is_empty() {
            inner.rule_subject(&st, ask.tool_call.as_ref())
        } else {
            None
        };
        let request = PermissionRequest {
            id: PermissionRequestId(st.fold.last_permission + 1),
            title: ask.title,
            tool_call: ask.tool_call,
            options: ask.options,
            suggested_rule: subject.as_ref().and_then(|(_, subject)| subject.suggest()),
            questions: ask.questions,
            detail: None,
        };
        let id = request.id;
        // `always`: no file edit before a skeleton is approved. A plain
        // deny, so the turn goes on and the agent can propose one. Only
        // file edits: the agent's own plan-mode exit (`switch_mode`) is
        // the user's to answer, and answering it with a reject would end
        // the turn (ADR 0035).
        if let Some(outcome) = inner.skeleton_denial(&st, &request) {
            let mut request = request;
            request.title = format!("{}. {SKELETON_FIRST}", request.title);
            request.suggested_rule = None;
            let result = inner
                .record(s, &mut st, SessionUpdate::PermissionRequested(request))
                .and_then(|_| {
                    inner.record(
                        s,
                        &mut st,
                        SessionUpdate::PermissionResolved {
                            request_id: id,
                            outcome: outcome.clone(),
                            by_rule: None,
                            remembered: None,
                        },
                    )
                });
            if let Err(e) = result {
                tracing::error!(session = %s.id, error = %e, "cannot record a skeleton denial");
                return cancelled();
            }
            return Box::pin(std::future::ready(outcome));
        }
        let answer = subject.and_then(|(workspace, subject)| {
            let rules = inner
                .store
                .rules(&workspace)
                .inspect_err(
                    |e| tracing::warn!(%workspace, error = %e, "cannot read permission rules"),
                )
                .ok()?;
            let (rule, option_id) = rules::decide(&rules, &subject, &request.options)?;
            Some((rule.clone(), option_id))
        });
        if let Some((rule, option_id)) = answer {
            let outcome = PermissionOutcome::Selected { option_id };
            let result = inner
                .record(s, &mut st, SessionUpdate::PermissionRequested(request))
                .and_then(|_| {
                    inner.record(
                        s,
                        &mut st,
                        SessionUpdate::PermissionResolved {
                            request_id: id,
                            outcome: outcome.clone(),
                            by_rule: Some(rule),
                            remembered: None,
                        },
                    )
                });
            if let Err(e) = result {
                tracing::error!(session = %s.id, error = %e, "cannot record a rule's answer");
                return cancelled();
            }
            return Box::pin(std::future::ready(outcome));
        }
        let rx = match inner.ask_user(s, &mut st, request) {
            Ok(rx) => rx,
            Err(e) => {
                tracing::error!(session = %s.id, error = %e, "cannot record a permission request");
                return cancelled();
            }
        };
        let answer = async move { rx.await.unwrap_or(PermissionOutcome::Cancelled) };
        let Some(withdrawn) = withdrawn else {
            return Box::pin(answer);
        };
        let (inner, session) = (Arc::downgrade(&inner), Arc::clone(s));
        Box::pin(async move {
            tokio::select! {
                outcome = answer => outcome,
                () = withdrawn => {
                    if let Some(inner) = inner.upgrade() {
                        inner.withdraw(&session, id);
                    }
                    PermissionOutcome::Cancelled
                }
            }
        })
    }

    fn report_state(&self, state: AgentState, reason: Option<String>) {
        let Some((inner, mut st)) = self.attach() else {
            return;
        };
        let s = &self.session;
        if st.replaying || st.info().closed {
            return;
        }
        if let Err(e) = inner.report(s, &mut st, state, reason) {
            tracing::error!(session = %s.id, error = %e, "cannot record a state change");
        }
    }
}

/// A request [`SessionManager::ask`] waits on. Dropped, answered or not,
/// it takes the request back if it still waits, and outside a turn gives
/// the session back the state it had before the card.
struct Asked {
    inner: Weak<Inner>,
    session: Arc<Session>,
    id: PermissionRequestId,
    /// The state before the request, when no turn ran.
    before: Option<Tracked>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        inner.withdraw(&self.session, self.id);
        let Some(before) = self.before.take() else {
            return;
        };
        let s = &self.session;
        let mut st = lock(&s.state);
        // Settling made it `working`; nothing runs, so put it back.
        let settled = st.turn.is_none()
            && st.fold.pending.is_empty()
            && st.info().state == AgentState::Working;
        if inner.stopped.load(Ordering::SeqCst) || st.info().closed || !settled {
            return;
        }
        if let Err(e) = inner.transition(s, &mut st, Event::Restored(before)) {
            tracing::error!(session = %s.id, error = %e, "cannot restore the state after a question");
        }
    }
}

/// Why Coqo refused an edit under `skeleton.mode = always`.
pub const SKELETON_FIRST: &str = "Propose a skeleton first: skeleton mode is Always";

const INTERRUPTED: &str = "interrupted: the daemon stopped during the turn";

/// What the pending requests make the session wait for, if anything.
fn waiting_event(fold: &Fold) -> Option<Event> {
    if fold.pending.values().any(|r| !r.is_question()) {
        return Some(Event::PermissionAsked { question: None });
    }
    let request = fold.pending.values().next()?;
    let question = request
        .questions
        .first()
        .map_or(request.title.as_str(), |q| q.question.as_str());
    // One line of plain text: the agent writes Markdown, the places that
    // show the reason (a row, an alert) show text.
    let line = question
        .lines()
        .map(|l| coqo_protocol::text::plain(l).trim().to_owned())
        .find(|l| !l.is_empty());
    Some(Event::PermissionAsked {
        question: Some(match line {
            Some(line) => format!("Waiting for your answer: {line}"),
            None => "Waiting for your answer".to_owned(),
        }),
    })
}

/// Whether `answers` answer `request`'s questions: known questions, each
/// once, picks among its options (one at most for `single`), and text
/// only where it is taken.
fn check_answers(
    request: &PermissionRequest,
    answers: &[QuestionAnswer],
) -> std::result::Result<(), String> {
    if !request.is_question() {
        return Err(format!(
            "permission request {} asks no questions; pick an option",
            request.id.0
        ));
    }
    let typed = |a: &QuestionAnswer| a.text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let mut seen = std::collections::HashSet::new();
    for answer in answers {
        let Some(q) = request.questions.iter().find(|q| q.id == answer.id) else {
            return Err(format!("no question {:?}", answer.id));
        };
        if !seen.insert(&answer.id) {
            return Err(format!("question {:?} is answered twice", answer.id));
        }
        if let Some(pick) = answer
            .picks
            .iter()
            .find(|p| !q.options.iter().any(|o| &o.value == *p))
        {
            return Err(format!("question {:?} has no option {pick:?}", q.id));
        }
        match q.kind {
            AgentQuestionKind::Single if answer.picks.len() > 1 => {
                return Err(format!("question {:?} takes one option", q.id));
            }
            AgentQuestionKind::Single | AgentQuestionKind::Multi if typed(answer) && !q.other => {
                return Err(format!("question {:?} takes no typed answer", q.id));
            }
            AgentQuestionKind::Text | AgentQuestionKind::Number if !answer.picks.is_empty() => {
                return Err(format!("question {:?} has no options", q.id));
            }
            _ => {}
        }
    }
    let unanswered = request.questions.iter().find(|q| {
        q.required
            && !answers
                .iter()
                .any(|a| a.id == q.id && (!a.picks.is_empty() || typed(a)))
    });
    if let Some(q) = unanswered {
        return Err(format!("question {:?} must be answered", q.id));
    }
    Ok(())
}

/// What the session knows of `tool_call`: the call as reported, updated by
/// the request's own report of it.
fn tool_facts(st: &SessionState, tool_call: &ToolCallUpdate) -> ToolFacts {
    let mut facts = st
        .fold
        .tools
        .get(&tool_call.id)
        .cloned()
        .unwrap_or_default();
    facts.apply(tool_call);
    facts
}

impl SessionManager {
    /// A manager over `store`, finding providers in `providers`.
    ///
    /// Sessions the store says were mid-turn (the daemon crashed or was
    /// killed) get that turn ended as interrupted.
    pub fn open(
        store: SessionStore,
        providers: Arc<dyn ProviderRegistry>,
        options: ManagerOptions,
    ) -> Result<Self> {
        let change_head = store.change_head()?;
        let inner = Arc::new(Inner {
            store: Arc::new(store),
            providers,
            options,
            sessions: Mutex::new(HashMap::new()),
            changes: Mutex::new(change_head),
            command_workers: command_diffs::Workers::default(),
            changes_tx: broadcast::channel(CHANGE_CHANNEL).0,
            stopped: AtomicBool::new(false),
            notes: Mutex::default(),
            cli_terminals: OnceLock::new(),
        });
        for id in inner.store.running()? {
            let s = inner.session(&id)?;
            let mut st = lock(&s.state);
            let mid_turn = st.fold.open_turn.is_some() || !st.fold.pending.is_empty();
            if st.info().state == AgentState::NeedsInput && !mid_turn {
                continue;
            }
            tracing::info!(session = %id, "marking a turn interrupted by a daemon restart");
            inner.interrupt(&s, &mut st, INTERRUPTED)?;
        }
        Ok(Self { inner })
    }

    /// Let `notes` add a note to each prompt, before the user's words and
    /// out of the transcript. Held weakly.
    pub fn add_prompt_notes(&self, notes: Weak<dyn PromptNotes>) {
        lock(&self.inner.notes).push(notes);
    }

    /// Every provider.
    pub fn providers(&self) -> Vec<ProviderInfo> {
        self.inner.providers.providers()
    }

    /// Runs a provider's setup action (`agents/runAction` with no row) and
    /// returns the provider's new info. Holds the daemon open while it runs.
    pub async fn run_action(&self, provider: &str, action: String) -> Result<ProviderInfo> {
        self.run_action_with(RunActionParams::setup(provider, action))
            .await
    }

    /// Runs a provider's daemon action (`agents/runAction`): a setup
    /// action, or a row's action from [`tools`](Self::tools) with its
    /// target and workspace. Returns the provider's new info. Holds the
    /// daemon open while it runs.
    pub async fn run_action_with(&self, params: RunActionParams) -> Result<ProviderInfo> {
        let RunActionParams {
            provider,
            action,
            target,
            workspace,
        } = params;
        let runtime = self
            .inner
            .providers
            .provider(&provider)
            .ok_or_else(|| AgentError::UnknownProvider(provider.clone()))?;
        let workspace = workspace
            .map(|w| self.workspace_context(&provider, &w))
            .transpose()?;
        let _busy = self
            .inner
            .options
            .keep_alive
            .as_ref()
            .map(|k| k.hold(format!("agent provider {provider}: {action}")));
        runtime
            .run_action(ActionRequest {
                action,
                target,
                workspace,
            })
            .await?;
        self.providers()
            .into_iter()
            .find(|p| p.id == provider)
            .ok_or_else(|| AgentError::UnknownProvider(provider.clone()))
    }

    /// Provider `provider`'s MCP servers and plugins in `workspace`
    /// (`agents/tools`); both lists `None` when it doesn't report them.
    /// Holds the daemon open while the provider looks.
    pub async fn tools(&self, provider: &str, workspace: &str) -> Result<AgentTools> {
        let runtime = self
            .inner
            .providers
            .provider(provider)
            .ok_or_else(|| AgentError::UnknownProvider(provider.to_owned()))?;
        let cx = self.workspace_context(provider, workspace)?;
        let _busy = self
            .inner
            .options
            .keep_alive
            .as_ref()
            .map(|k| k.hold(format!("agent provider {provider}: tools")));
        Ok(runtime.tools(cx).await.unwrap_or_default())
    }

    /// Sends a provider action's chat command (`agents/chatCommand`) to the
    /// workspace's open sessions of the provider whose agent is running,
    /// or to the listed ones among them, as a prompt from Settings. A
    /// session running a turn, or whose prompt fails, is skipped with the
    /// reason.
    pub async fn chat_command(&self, params: ChatCommandParams) -> Result<ChatCommandResult> {
        let ChatCommandParams {
            provider,
            workspace,
            text,
            sessions,
        } = params;
        if self.inner.providers.provider(&provider).is_none() {
            return Err(AgentError::UnknownProvider(provider));
        }
        if text.trim().is_empty() {
            return Err(AgentError::InvalidParams("empty chat command".into()));
        }
        let mut targets = self.running_sessions(&provider, &workspace);
        if let Some(only) = sessions {
            targets.retain(|id| only.contains(id));
        }
        let mut result = ChatCommandResult::default();
        for id in targets {
            let content = vec![ContentBlock::text(text.clone())];
            match self
                .prompt_from(&id, content, Some(PromptSource::Settings))
                .await
            {
                Ok(_) => result.sent.push(id),
                Err(e) => result.skipped.push(SkippedSession {
                    session: id,
                    reason: e.to_string(),
                }),
            }
        }
        Ok(result)
    }

    /// What a provider is told about `workspace`: its roots and its open
    /// sessions of `provider` whose agent is running.
    fn workspace_context(&self, provider: &str, workspace: &str) -> Result<WorkspaceContext> {
        Ok(WorkspaceContext {
            workspace: workspace.to_owned(),
            roots: self.inner.store.workspace_roots(workspace)?,
            sessions: self.running_sessions(provider, workspace),
        })
    }

    /// `workspace`'s open sessions of `provider` whose agent is running (a
    /// live provider session), oldest first. Only a session in memory can
    /// be live, so nothing is loaded from the store.
    fn running_sessions(&self, provider: &str, workspace: &str) -> Vec<SessionId> {
        let sessions: Vec<Arc<Session>> = lock(&self.inner.sessions).values().cloned().collect();
        let mut running: Vec<(i64, SessionId)> = sessions
            .iter()
            .filter_map(|s| {
                let st = lock(&s.state);
                let info = st.info();
                (st.live.is_some()
                    && !info.closed
                    && info.provider == provider
                    && info.workspace.as_deref() == Some(workspace))
                .then(|| (info.created_at, s.id.clone()))
            })
            .collect();
        running.sort();
        running.into_iter().map(|(_, id)| id).collect()
    }

    /// A stored prompt image (`agents/image`, #745).
    pub fn image(&self, hash: &str) -> Result<ImageResult> {
        let (mime_type, data) = images::load(&self.inner.store, hash)?;
        Ok(ImageResult { mime_type, data })
    }

    /// Sessions, most recently updated first, and the `sessions/changes`
    /// seq they reflect.
    pub fn list(&self, params: &ListSessionsParams) -> Result<SessionList> {
        let (mut sessions, seq) = {
            let head = lock(&self.inner.changes);
            let sessions = self
                .inner
                .store
                .list(params.workspace.as_deref(), params.include_closed)?;
            (sessions, *head)
        };
        // Not under `changes`: a session's lock is taken before it
        // (`save_info`). A value newer than `seq` also arrives as a change
        // after it.
        for info in &mut sessions {
            self.inner.unstored(info);
        }
        Ok(SessionList { sessions, seq })
    }

    /// One session's info, without folding its transcript: the live
    /// session's, else as stored (closed ones too).
    pub fn info(&self, id: &SessionId) -> Result<SessionInfo> {
        let live = lock(&self.inner.sessions).get(id).cloned();
        if let Some(s) = live {
            return Ok(lock(&s.state).info().clone());
        }
        self.inner
            .store
            .get(id)?
            .map(|stored| stored.info)
            .ok_or_else(|| AgentError::UnknownSession(id.clone()))
    }

    /// One session's folded state.
    pub fn snapshot(&self, id: &SessionId) -> Result<SessionSnapshot> {
        let s = self.inner.session(id)?;
        let st = lock(&s.state);
        Ok(SessionSnapshot {
            info: st.info().clone(),
            head: st.head,
            turns: st.fold.turns,
            running: st.turn.is_some(),
            pending_permissions: st.fold.pending.values().cloned().collect(),
            plan: st.fold.plan.clone(),
            modes: st.fold.modes.clone(),
            config_options: st.fold.config_options.clone(),
            available_commands: st.fold.commands.clone(),
            usage: st.fold.usage.clone(),
            auth: st.fold.auth.clone(),
        })
    }

    /// Creates a session and starts its provider session.
    ///
    /// If the provider fails to start, the session is kept (closed, in state
    /// `error`) so the failure is visible in its history, and the error is
    /// returned.
    pub async fn create(&self, params: CreateSessionParams) -> Result<SessionInfo> {
        let inner = &self.inner;
        if !Path::new(&params.cwd).is_absolute() {
            return Err(AgentError::InvalidParams(format!(
                "cwd must be an absolute path, got `{}`",
                params.cwd
            )));
        }
        if inner.providers.provider(&params.provider).is_none() {
            return Err(AgentError::UnknownProvider(params.provider));
        }
        let origin = params.from.as_ref().map(|f| inner.origin(f)).transpose()?;
        // The parent (ADR 0057) must be a session the daemon knows, open
        // or not.
        if let Some(parent) = &params.parent
            && inner.store.get(parent)?.is_none()
        {
            return Err(AgentError::UnknownSession(parent.clone()));
        }
        let ts = now();
        let title = params
            .title
            .as_deref()
            .map(|t| title::clean(t, title::MAX))
            .filter(|t| !t.is_empty());
        // Without a title of its own, a session started from another takes
        // that one's, until the agent names it.
        let (title, title_source) = match (title, &origin) {
            (Some(t), _) => (Some(t), Some(TitleSource::User)),
            (None, Some(SessionOrigin { title: Some(t), .. })) => {
                (Some(t.clone()), Some(TitleSource::Prompt))
            }
            (None, _) => (None, None),
        };
        let stored = StoredSession {
            title_source,
            info: SessionInfo {
                id: SessionId(uuid::Uuid::new_v4().to_string()),
                provider: params.provider,
                workspace: params.workspace,
                cwd: params.cwd,
                title,
                state: AgentState::Idle,
                state_reason: None,
                state_since: Some(ts),
                status: None,
                tool_use: Vec::new(),
                mode: None,
                worktrees: Vec::new(),
                editor_tools: None,
                editor_tools_reason: None,
                terminal: None,
                skeleton_mode: None,
                walkthrough_mode: None,
                closed: false,
                created_at: ts,
                updated_at: ts,
                parent: params.parent,
            },
            provider_session: None,
            history_cursor: None,
            import_after: None,
        };
        let id = stored.info.id.clone();
        let s = Arc::new(Session::new(stored, 0, Fold::default()));
        {
            let mut st = lock(&s.state);
            inner.save_info(&mut st)?;
            if let Some(origin) = origin {
                inner.record(&s, &mut st, SessionUpdate::StartedFrom(origin))?;
            }
        }
        lock(&inner.sessions).insert(id.clone(), Arc::clone(&s));

        if let Err(e) = inner.ensure_live(&s).await {
            let mut st = lock(&s.state);
            inner.transition(&s, &mut st, Event::Failed(e.to_string()))?;
            st.stored.info.closed = true;
            inner.record(&s, &mut st, SessionUpdate::Closed)?;
            inner.save_info(&mut st)?;
            return Err(e);
        }
        if let Some(mode) = params.mode {
            let current = lock(&s.state).fold.mode().map(str::to_owned);
            if current.as_deref() != Some(mode.as_str()) {
                self.set_mode(&id, mode).await?;
            }
        } else {
            self.start_in_plan(&id).await;
        }
        self.start_at_default_effort(&id).await;
        Ok(lock(&s.state).info().clone())
    }

    /// Starts a turn. It runs in the manager, not in the caller: the turn
    /// goes on if the client disconnects.
    pub async fn prompt(
        &self,
        id: &SessionId,
        content: Vec<coqo_protocol::methods::agents::ContentBlock>,
    ) -> Result<PromptResult> {
        self.prompt_from(id, content, None).await
    }

    /// [`prompt`](Self::prompt), for a prompt the user didn't type in the
    /// chat (`from`). A command from Settings goes to the agent verbatim:
    /// no notes, and no earlier chat's context (that waits for the user's
    /// first prompt). It doesn't title the session, and when its turn ends
    /// normally the session's state is what it was before. Notes about a
    /// parent's children ([`PromptSource::Child`]) are a normal turn.
    pub async fn prompt_from(
        &self,
        id: &SessionId,
        content: Vec<ContentBlock>,
        from: Option<PromptSource>,
    ) -> Result<PromptResult> {
        let inner = &self.inner;
        let command = matches!(from, Some(PromptSource::Settings));
        if content.is_empty() {
            return Err(AgentError::InvalidParams("empty prompt".into()));
        }
        let s = inner.session(id)?;
        let check = |st: &SessionState| {
            if st.info().closed {
                Err(AgentError::Closed(id.clone()))
            } else if st.cli.is_some() {
                Err(AgentError::InTerminal(id.clone()))
            } else if st.turn.is_some() {
                Err(AgentError::Busy(id.clone()))
            } else {
                Ok(())
            }
        };
        check(&lock(&s.state))?;
        // Images are stored once and the transcript records references
        // (#745); the agent gets the bytes back below.
        let content = if images::has_images(&content) {
            let provider = lock(&s.state).info().provider.clone();
            let takes_images = inner
                .providers
                .provider(&provider)
                .is_some_and(|p| p.capabilities().images);
            if !takes_images {
                return Err(AgentError::InvalidParams(
                    "this agent doesn't take images".into(),
                ));
            }
            images::stash(&inner.store, content, now())?
        } else {
            content
        };
        let live = inner.ensure_live(&s).await?;
        // A session started from another's transcript sends it with the
        // user's first prompt (commands from Settings don't count).
        let origin = {
            let st = lock(&s.state);
            st.fold
                .started_from
                .clone()
                .filter(|_| !command && st.fold.last_prompt.is_none())
        };
        let context = match origin {
            Some(origin) => inner.context(&origin)?,
            None => None,
        };
        // What a service tells the agent goes before the user's words.
        let notes: Vec<PromptNote> = if command {
            Vec::new()
        } else {
            let sources: Vec<_> = lock(&inner.notes)
                .iter()
                .filter_map(Weak::upgrade)
                .collect();
            sources.iter().filter_map(|n| n.note(id)).collect()
        };
        let mut sent: Vec<ContentBlock> = context.into_iter().map(ContentBlock::text).collect();
        sent.extend(notes.iter().map(|n| ContentBlock::text(n.text.clone())));
        sent.extend(images::fill(&inner.store, content.clone())?);

        let baseline;
        let starting = CancellationToken::new();
        let (turn, seq) = {
            let mut st = lock(&s.state);
            check(&st)?;
            let turn = st.fold.turns + 1;
            // The turn takes over work the agent did by itself, so that
            // work is not what comes back after it.
            let before = command.then(|| {
                let tracked = st.tracked();
                if st.cycle && tracked.state == AgentState::Working {
                    state::next(
                        &tracked,
                        Event::TurnEnded {
                            stop: StopReason::EndTurn,
                            error: None,
                        },
                    )
                } else {
                    tracked
                }
            });
            let seq = inner.record(
                &s,
                &mut st,
                SessionUpdate::UserMessage {
                    content: content.clone(),
                    from,
                },
            )?;
            inner.record(&s, &mut st, SessionUpdate::TurnStarted { turn })?;
            st.turn = Some(turn);
            // A prompt takes over work the agent was doing by itself.
            st.cycle = false;
            st.command_turn = before;
            let cwd = st.info().cwd.clone();
            baseline = st.commands.turn_started(inner, &s, &cwd);
            st.starting = Some(starting.clone());
            let titled = !command
                && st.info().title.is_none()
                && title::derive(&content).is_some_and(|t| {
                    st.stored.info.title = Some(t);
                    st.stored.title_source = Some(TitleSource::Prompt);
                    true
                });
            inner.transition(&s, &mut st, Event::TurnStarted)?;
            if titled {
                inner.save_info(&mut st)?;
            }
            (turn, seq)
        };
        for note in notes {
            (note.sent)();
        }

        let task_inner = Arc::clone(inner);
        tokio::spawn(async move {
            // The work tree as it is before the agent does anything.
            tokio::select! {
                () = command_diffs::baseline(baseline) => {}
                () = starting.cancelled() => {}
            }
            // A turn cancelled or ended (the session closed) meanwhile
            // never reaches the agent.
            let send = {
                let mut st = lock(&s.state);
                let current = st.turn == Some(turn);
                if current {
                    st.starting = None;
                }
                current && !starting.is_cancelled()
            };
            let result = if send {
                live.prompt(sent).await
            } else {
                Ok(StopReason::Cancelled)
            };
            match task_inner.finish_turn(&s, turn, result) {
                Ok(true) => {
                    SessionManager { inner: task_inner }
                        .ask_for_walkthrough(s.id.clone())
                        .await;
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::error!(session = %s.id, error = %e, "cannot record the end of a turn");
                }
            }
        });
        Ok(PromptResult { turn, seq })
    }

    /// Walkthrough mode `always`: ask session `id` for the walkthrough of
    /// what it changed, as its next turn. If another prompt got there first
    /// (a message the user queued), this one is dropped: the turn it starts
    /// ends with the same question. Boxed, because it is sent from a turn's
    /// own task.
    fn ask_for_walkthrough(
        self,
        id: SessionId,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let content = vec![ContentBlock::text(WALKTHROUGH_REMINDER)];
            match self
                .prompt_from(&id, content, Some(PromptSource::WalkthroughReminder))
                .await
            {
                Ok(_) | Err(AgentError::Busy(_) | AgentError::Closed(_)) => {}
                Err(e) => {
                    tracing::warn!(session = %id, error = %e, "cannot ask for a walkthrough");
                }
            }
        })
    }

    /// Sends the last prompt again, as a new turn.
    pub async fn retry(&self, id: &SessionId) -> Result<PromptResult> {
        let s = self.inner.session(id)?;
        let content =
            lock(&s.state).fold.last_prompt.clone().ok_or_else(|| {
                AgentError::InvalidParams("the chat has no prompt to retry".into())
            })?;
        self.prompt(id, content).await
    }

    /// Reopens a closed session; its next prompt resumes the agent's
    /// session. Changes nothing for an open one.
    pub fn reopen(&self, id: &SessionId) -> Result<SessionInfo> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if st.info().closed {
            st.stored.info.closed = false;
            inner.record(&s, &mut st, SessionUpdate::Reopened)?;
            inner.save_info(&mut st)?;
        }
        Ok(st.info().clone())
    }

    /// Cancels the running turn, or the work the agent does by itself
    /// outside one (#1354). Returns whether either was running.
    pub async fn cancel(&self, id: &SessionId) -> Result<bool> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let live = {
            let mut st = lock(&s.state);
            if st.turn.is_none() && st.cycle {
                // No prompt waits for the agent's answer, so the session
                // is idle at once, as after a cancelled turn.
                st.cycle = false;
                inner.cancel_pending(&s, &mut st)?;
                inner.transition(
                    &s,
                    &mut st,
                    Event::TurnEnded {
                        stop: StopReason::Cancelled,
                        error: None,
                    },
                )?;
                st.live.clone()
            } else if st.turn.is_none() {
                return Ok(false);
            } else {
                inner.cancel_pending(&s, &mut st)?;
                inner.transition(&s, &mut st, Event::CancelRequested)?;
                match &st.starting {
                    // The agent has not been prompted yet: nothing to cancel there.
                    Some(starting) => {
                        starting.cancel();
                        None
                    }
                    None => st.live.clone(),
                }
            }
        };
        if let Some(live) = live {
            live.cancel().await?;
        }
        Ok(true)
    }

    /// Answers a pending permission request.
    pub fn respond_permission(
        &self,
        id: &SessionId,
        request_id: PermissionRequestId,
        outcome: PermissionOutcome,
    ) -> Result<()> {
        self.answer_permission(id, request_id, outcome, false)
    }

    /// Answers a pending permission request. With `remember`, also stores
    /// the request's suggested rule in the session's workspace, allowing or
    /// rejecting as the chosen option does; the option goes to the agent
    /// unchanged either way.
    pub fn answer_permission(
        &self,
        id: &SessionId,
        request_id: PermissionRequestId,
        outcome: PermissionOutcome,
        remember: bool,
    ) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        let request = st
            .fold
            .pending
            .get(&request_id)
            .ok_or_else(|| AgentError::unknown_permission(id, request_id))?;
        let option = match &outcome {
            PermissionOutcome::Selected { option_id } => Some(
                request
                    .options
                    .iter()
                    .find(|o| &o.id == option_id)
                    .ok_or_else(|| AgentError::unknown_permission(id, request_id))?,
            ),
            PermissionOutcome::Answered { answers } => {
                check_answers(request, answers).map_err(AgentError::InvalidParams)?;
                None
            }
            PermissionOutcome::Declined if request.is_question() => None,
            PermissionOutcome::Declined => {
                return Err(AgentError::InvalidParams(format!(
                    "permission request {} of session {id} asks no questions; pick an option",
                    request_id.0
                )));
            }
            PermissionOutcome::Cancelled => None,
        };
        let remembered = if remember {
            let option = option.ok_or_else(|| {
                AgentError::InvalidParams("only a chosen option can be remembered".into())
            })?;
            let (Some(spec), Some(workspace)) = (&request.suggested_rule, &st.info().workspace)
            else {
                return Err(AgentError::InvalidParams(format!(
                    "permission request {} of session {id} cannot be remembered",
                    request_id.0
                )));
            };
            let decision = rules::decision_of(option.kind);
            Some(inner.store.put_rule(workspace, spec, decision, now())?)
        } else {
            None
        };
        inner.resolve(&s, &mut st, request_id, outcome, remembered)?;
        inner.settle(&s, &mut st)
    }

    /// Asks the user in session `id`'s chat on the daemon's behalf, not
    /// the agent's (ADR 0057: the orchestrator's "Start an agent in …").
    /// It takes the agent's permission path: the card in the transcript,
    /// `needs_permission`, the alert and the OS notification are those of
    /// any permission request. No rule answers it and it can't be
    /// remembered; `detail` fills the card's body.
    ///
    /// Resolves with the user's answer, or [`PermissionOutcome::Cancelled`]
    /// when the turn is cancelled or ends, the session closes or the daemon
    /// stops first. Dropping the future takes the request back, and a
    /// request made outside a turn gives the session its state back once
    /// it is answered.
    pub async fn ask(
        &self,
        id: &SessionId,
        ask: PermissionAsk,
        detail: Option<PermissionDetail>,
    ) -> Result<PermissionOutcome> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let (rx, guard) = {
            let mut st = lock(&s.state);
            if inner.stopped.load(Ordering::SeqCst) {
                return Ok(PermissionOutcome::Cancelled);
            }
            if st.info().closed {
                return Err(AgentError::Closed(id.clone()));
            }
            let request = PermissionRequest {
                id: PermissionRequestId(st.fold.last_permission + 1),
                title: ask.title,
                tool_call: ask.tool_call,
                options: ask.options,
                suggested_rule: None,
                questions: ask.questions,
                detail,
            };
            let guard = Asked {
                inner: Arc::downgrade(inner),
                session: Arc::clone(&s),
                id: request.id,
                before: st.turn.is_none().then(|| st.tracked()),
            };
            (inner.ask_user(&s, &mut st, request)?, guard)
        };
        let outcome = rx.await.unwrap_or(PermissionOutcome::Cancelled);
        drop(guard);
        Ok(outcome)
    }

    /// Sets the agent's status (`sessions/setStatus`, the `set_status` MCP
    /// tool): a short line, optional progress and an optional claimed state,
    /// applied as [`crate::state`] says. Returns the session's new info; a
    /// change also goes out on `sessions/changes`. Setting the same status
    /// again changes nothing.
    pub fn set_status(&self, params: SetStatusParams) -> Result<SessionInfo> {
        let text = state::status_line(&params.status);
        if text.is_empty() {
            return Err(AgentError::InvalidParams(
                "the status must not be empty".into(),
            ));
        }
        let progress = params
            .progress
            .map(|p| {
                if p.total == 0 {
                    Err(AgentError::InvalidParams(
                        "progress `total` must be at least 1".into(),
                    ))
                } else {
                    Ok(StatusProgress {
                        current: p.current.min(p.total),
                        total: p.total,
                    })
                }
            })
            .transpose()?;
        let inner = &self.inner;
        let id = &params.session;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if st.info().closed {
            return Err(AgentError::Closed(id.clone()));
        }
        let status = AgentStatus {
            text,
            state: params.state,
            progress,
            turn: st.turn,
            updated_at: now(),
        };
        let event = Event::StatusSet {
            status: status.clone(),
            running: st.turn.is_some() || st.cycle,
        };
        // The same status again, with nothing to change: keep the old one
        // (and its time) and send no change.
        let current = st.tracked();
        let next = state::next(&current, event.clone());
        let repeat = (next.state, &next.reason) == (current.state, &current.reason)
            && current.status.as_ref().is_some_and(|old| {
                AgentStatus {
                    updated_at: old.updated_at,
                    ..status
                } == *old
            });
        if !repeat {
            inner.transition(&s, &mut st, event)?;
        }
        Ok(st.info().clone())
    }

    /// Sets the other worktrees of its project the session works in
    /// ([`SessionInfo::worktrees`], `coqod`'s worktree activity, #359).
    /// Not stored: a change goes out on `sessions/changes` only. Nothing
    /// changes for a closed session.
    pub fn set_worktree_activity(
        &self,
        id: &SessionId,
        worktrees: Vec<WorktreeActivity>,
    ) -> Result<SessionInfo> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if !st.info().closed && st.info().worktrees != worktrees {
            st.stored.info.worktrees = worktrees;
            inner.save_info(&mut st)?;
        }
        Ok(st.info().clone())
    }

    /// Reports whether the session's `coqo-editor` bridge is attached to the
    /// daemon (`coqod` counts the bridges' connections, #201): `connected`
    /// while one is, then `disconnected`, unless the agent said the server
    /// `failed`. Sessions whose tools are `off`, or that were never given the
    /// server, keep theirs. A closed session only ever goes `disconnected`.
    pub fn editor_tools_attached(&self, id: &SessionId, attached: bool) -> Result<SessionInfo> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        let next = match (st.info().editor_tools, attached) {
            (None | Some(EditorTools::Off), _) => None,
            (_, true) if st.info().closed => None,
            (_, true) => Some(EditorTools::Connected),
            (Some(EditorTools::Failed | EditorTools::Disconnected), false) => None,
            (Some(EditorTools::Connected), false) => Some(EditorTools::Disconnected),
        };
        if let Some(next) = next {
            inner.editor_tools(&mut st, next, None)?;
        }
        Ok(st.info().clone())
    }

    /// Gives the session the user's title (`sessions/rename`): whitespace
    /// collapsed and cut at 120 characters. The agent's own title no longer
    /// replaces it. Works on closed sessions too. Returns the session's new
    /// info; a change also goes out on `sessions/changes`.
    pub fn rename(&self, id: &SessionId, new_title: &str) -> Result<SessionInfo> {
        let t = title::clean(new_title, title::MAX);
        if t.is_empty() {
            return Err(AgentError::InvalidParams(
                "the title must not be empty".into(),
            ));
        }
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        let changed = st.info().title.as_deref() != Some(t.as_str());
        let source = st.stored.title_source != Some(TitleSource::User);
        if changed || source {
            st.stored.info.title = Some(t);
            st.stored.title_source = Some(TitleSource::User);
            inner.save_info(&mut st)?;
        }
        Ok(st.info().clone())
    }

    /// Reports a session's state from a daemon feature, such as
    /// `needs_input` while a question waits for the user (#73), or
    /// `working` once it is answered. Applied like a provider's report
    /// ([`SessionEvents::report_state`], see [`crate::state`]):
    /// `needs_permission` is ignored, and while a permission request waits
    /// only `error` changes the state. Returns the session's new info.
    pub fn report_state(
        &self,
        id: &SessionId,
        state: AgentState,
        reason: Option<String>,
    ) -> Result<SessionInfo> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if st.info().closed {
            return Err(AgentError::Closed(id.clone()));
        }
        inner.report(&s, &mut st, state, reason)?;
        Ok(st.info().clone())
    }

    /// Records a question or note the agent pinned to code (`questions/*`)
    /// in the session's transcript: when it is asked, and again when it is
    /// answered or dismissed. Nothing is recorded for a closed session.
    pub fn record_question(&self, id: &SessionId, question: Question) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if st.info().closed {
            return Ok(());
        }
        inner.record(&s, &mut st, SessionUpdate::Question(Box::new(question)))?;
        Ok(())
    }

    /// Records a walkthrough the agent published (`walkthroughs/*`) in the
    /// session's transcript. Nothing is recorded for a closed session.
    pub fn record_walkthrough(&self, id: &SessionId, summary: WalkthroughSummary) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if st.info().closed {
            return Ok(());
        }
        inner.record(&s, &mut st, SessionUpdate::Walkthrough(Box::new(summary)))?;
        Ok(())
    }

    /// Records a skeleton revision the agent proposed (`skeletons/*`) in
    /// the session's transcript: when it is proposed, and again when it
    /// ends. Nothing is recorded for a closed session.
    pub fn record_skeleton(&self, id: &SessionId, summary: SkeletonSummary) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if st.info().closed {
            return Ok(());
        }
        inner.record(&s, &mut st, SessionUpdate::Skeleton(Box::new(summary)))?;
        Ok(())
    }

    /// Workspace `workspace`'s permission rules, oldest first.
    pub fn rules(&self, workspace: &str) -> Result<Vec<PermissionRule>> {
        Ok(self.inner.store.rules(workspace)?)
    }

    /// Deletes a permission rule. Returns whether it existed.
    pub fn delete_rule(&self, id: PermissionRuleId) -> Result<bool> {
        Ok(self.inner.store.delete_rule(id)?)
    }

    /// Under `always`, a session starts in its provider's plan mode
    /// ([`ProviderRoles::plan_mode`](coqo_protocol::methods::agents::ProviderRoles),
    /// through its session modes or a `mode` config option). ACP sessions
    /// only: a terminal session has no modes of ours to change. A provider
    /// that names no plan mode, or a session that doesn't offer it, keeps
    /// its mode. A failure is logged: the session still works, and edits
    /// are refused until a skeleton is approved anyway.
    async fn start_in_plan(&self, id: &SessionId) {
        let change = {
            let Ok(s) = self.inner.session(id) else {
                return;
            };
            let st = lock(&s.state);
            let fold = &st.fold;
            let wanted = self.inner.skeleton_mode(&st) == SkeletonMode::Always
                && !fold.skeleton_approved
                && fold.turns == 0;
            let plan = self
                .inner
                .providers
                .provider(&st.info().provider)
                .and_then(|p| p.roles().plan_mode);
            match plan {
                Some(plan)
                    if wanted
                        && current_mode(fold.modes.as_ref(), &fold.config_options)
                            .is_some_and(|m| m != plan) =>
                {
                    mode_change(fold.modes.as_ref(), &fold.config_options, &plan)
                }
                _ => None,
            }
        };
        let done = match change {
            None => return,
            Some(ModeChange::Mode(mode)) => self.set_mode(id, mode).await,
            Some(ModeChange::ConfigOption { config_id, value }) => {
                self.set_config_option(id, config_id, ConfigValue::Value(value))
                    .await
            }
        };
        if let Err(e) = done {
            tracing::warn!(session = %id, error = %e, "cannot start the session in plan mode");
        }
    }

    /// A new session starts at the effort its agent's setting names
    /// (`agents.<id>.effort`, #1147), set the way the chat's menu sets it.
    /// Only from [`create`](Self::create), before any prompt: a resumed
    /// session keeps its own. A level the session's effort option doesn't
    /// offer is skipped; a failure is logged, and the session keeps the
    /// agent's effort.
    async fn start_at_default_effort(&self, id: &SessionId) {
        let Some(effort) = &self.inner.options.effort_default else {
            return;
        };
        let change = {
            let Ok(s) = self.inner.session(id) else {
                return;
            };
            let st = lock(&s.state);
            if st.fold.turns > 0 {
                return;
            }
            let info = st.info();
            effort(&info.provider, info.workspace.as_deref())
                .and_then(|level| effort_change(&st.fold.config_options, &level))
        };
        let Some((config_id, value)) = change else {
            return;
        };
        if let Err(e) = self.set_config_option(id, config_id, value).await {
            tracing::warn!(session = %id, error = %e, "cannot start the session at the default effort");
        }
    }

    /// Sets (or clears) the session's own skeleton mode
    /// (`sessions/setSkeletonMode`). Switching a session that has not begun
    /// to `always` starts it in plan mode too.
    pub async fn set_skeleton_mode(
        &self,
        id: &SessionId,
        mode: Option<SkeletonMode>,
    ) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        {
            let mut st = lock(&s.state);
            if st.info().skeleton_mode == mode {
                return Ok(());
            }
            st.stored.info.skeleton_mode = mode;
            inner.save_info(&mut st)?;
        }
        self.start_in_plan(id).await;
        Ok(())
    }

    /// The skeleton mode in effect for the session.
    pub fn skeleton_mode(&self, id: &SessionId) -> Result<SkeletonMode> {
        let s = self.inner.session(id)?;
        let st = lock(&s.state);
        Ok(self.inner.skeleton_mode(&st))
    }

    /// Sets (or clears) the session's own walkthrough mode
    /// (`sessions/setWalkthroughMode`).
    pub fn set_walkthrough_mode(
        &self,
        id: &SessionId,
        mode: Option<WalkthroughMode>,
    ) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let mut st = lock(&s.state);
        if st.info().walkthrough_mode != mode {
            st.stored.info.walkthrough_mode = mode;
            inner.save_info(&mut st)?;
        }
        Ok(())
    }

    /// The walkthrough mode in effect for the session.
    pub fn walkthrough_mode(&self, id: &SessionId) -> Result<WalkthroughMode> {
        let s = self.inner.session(id)?;
        let st = lock(&s.state);
        Ok(self.inner.walkthrough_mode(&st))
    }

    /// Switches the session's mode.
    pub async fn set_mode(&self, id: &SessionId, mode_id: String) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        if let Some(modes) = &lock(&s.state).fold.modes
            && !modes.available_modes.iter().any(|m| m.id == mode_id)
        {
            return Err(AgentError::InvalidParams(format!(
                "session {id} has no mode `{mode_id}`"
            )));
        }
        let live = inner.ensure_live(&s).await?;
        live.set_mode(mode_id.clone()).await?;
        let mut st = lock(&s.state);
        if st.fold.mode() != Some(mode_id.as_str()) {
            inner.record(&s, &mut st, SessionUpdate::CurrentMode { mode_id })?;
        }
        inner.sync_mode(&mut st)
    }

    /// Changes one of the session's config options (`sessions/setConfigOption`).
    /// The provider reports the options it leaves; if it reports nothing,
    /// the new value is recorded as it was asked for.
    pub async fn set_config_option(
        &self,
        id: &SessionId,
        config_id: String,
        value: ConfigValue,
    ) -> Result<()> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        {
            let st = lock(&s.state);
            let option = st
                .fold
                .config_options
                .iter()
                .find(|o| o.id == config_id)
                .ok_or_else(|| {
                    AgentError::InvalidParams(format!(
                        "session {id} has no config option `{config_id}`"
                    ))
                })?;
            if !option.accepts(&value) {
                return Err(AgentError::InvalidParams(format!(
                    "config option `{config_id}` of session {id} does not take {value:?}"
                )));
            }
        }
        let live = inner.ensure_live(&s).await?;
        live.set_config_option(config_id.clone(), value.clone())
            .await?;
        let mut st = lock(&s.state);
        let mut options = st.fold.config_options.clone();
        let changed = options
            .iter_mut()
            .find(|o| o.id == config_id)
            .is_some_and(|o| o.value() != value && o.set_value(&value));
        if changed {
            inner.record(
                &s,
                &mut st,
                SessionUpdate::ConfigOptions {
                    config_options: options,
                },
            )?;
        }
        inner.sync_mode(&mut st)
    }

    /// Closes the session, cancelling a running turn. Returns whether it was
    /// open.
    pub async fn close(&self, id: &SessionId) -> Result<bool> {
        let inner = &self.inner;
        let s = inner.session(id)?;
        let _starting = s.live_lock.lock().await;
        if !lock(&s.state).info().closed {
            inner.close_cli(&s);
        }
        let (live, running) = {
            let st = lock(&s.state);
            if st.info().closed {
                return Ok(false);
            }
            (st.live.clone(), st.turn.is_some() || st.cycle)
        };
        if let Some(live) = &live {
            if running && let Err(e) = live.cancel().await {
                tracing::warn!(session = %id, error = %e, "cancel on close failed");
            }
            if let Err(e) = live.close().await {
                tracing::warn!(session = %id, error = %e, "provider close failed");
            }
        }
        let mut st = lock(&s.state);
        if st.info().closed {
            return Ok(false);
        }
        inner.cancel_pending(&s, &mut st)?;
        if let Some(turn) = st.turn.take() {
            inner.record(
                &s,
                &mut st,
                SessionUpdate::TurnEnded {
                    turn,
                    stop_reason: StopReason::Cancelled,
                    error: None,
                },
            )?;
        }
        st.live = None;
        st.cycle = false;
        inner.transition(&s, &mut st, Event::Closed)?;
        inner.record(&s, &mut st, SessionUpdate::Closed)?;
        st.stored.info.closed = true;
        inner.save_info(&mut st)?;
        inner.update_busy(&s, &mut st);
        Ok(true)
    }

    /// Ends running turns as interrupted and closes their provider sessions;
    /// call when the daemon stops. Their sessions resume on the next prompt
    /// after a restart.
    ///
    /// From then on, whatever a provider session still reports (an idle
    /// session's late `available_commands_update`, say) is dropped: once
    /// this returns the manager writes no more session updates, so the next
    /// daemon on the same database is each session's only writer and its
    /// seqs cannot collide with this one's.
    pub async fn shutdown(&self) {
        let inner = &self.inner;
        inner.stopped.store(true, Ordering::SeqCst);
        let sessions: Vec<_> = lock(&inner.sessions).values().cloned().collect();
        for s in sessions {
            let live = {
                // Taking the lock also waits out a report being recorded.
                let mut st = lock(&s.state);
                if st.turn.is_none() && !st.cycle {
                    continue;
                }
                if let Err(e) = inner.interrupt(&s, &mut st, INTERRUPTED) {
                    tracing::error!(session = %s.id, error = %e, "cannot record an interrupted turn");
                }
                st.live.take()
            };
            if let Some(live) = live {
                let _ = live.cancel().await;
                let _ = live.close().await;
            }
        }
    }

    /// The `sessions/updates` feed of session `id`.
    pub fn updates(
        &self,
        id: &SessionId,
        since: Option<u64>,
    ) -> std::result::Result<EventFeed<SessionUpdate>, ErrorObject> {
        let s = self.inner.session(id)?;
        let (rx, head) = {
            let st = lock(&s.state);
            (s.updates.subscribe(), st.head)
        };
        let store = Arc::clone(&self.inner.store);
        let id = id.clone();
        let page: Page<SessionUpdate> = Box::new(move |after| {
            store
                .updates_since(&id, after, PAGE)
                .map_err(|e| AgentError::from(e).to_error())
        });
        feed(head, since, rx, page, |_| true)
    }

    /// The `sessions/changes` feed, optionally for one workspace.
    pub fn changes(
        &self,
        workspace: Option<String>,
        since: Option<u64>,
    ) -> std::result::Result<EventFeed<SessionInfo>, ErrorObject> {
        let (rx, head) = {
            let head = lock(&self.inner.changes);
            (self.inner.changes_tx.subscribe(), *head)
        };
        let store = Arc::clone(&self.inner.store);
        let inner = Arc::downgrade(&self.inner);
        let ws = workspace.clone();
        let page: Page<SessionInfo> = Box::new(move |after| {
            let mut changes = store
                .changes_since(after, ws.as_deref(), PAGE)
                .map_err(|e| AgentError::from(e).to_error())?;
            if let Some(inner) = inner.upgrade() {
                for (_, info) in &mut changes {
                    inner.unstored(info);
                }
            }
            Ok(changes)
        });
        feed(head, since, rx, page, move |info: &SessionInfo| {
            workspace.is_none() || info.workspace == workspace
        })
    }
}
