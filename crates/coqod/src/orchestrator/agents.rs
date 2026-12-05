// SPDX-License-Identifier: Apache-2.0

//! The orchestrator's tools that start and steer agents (#991):
//! `start_agent` and `send_to_agent` (ADR 0057).
//!
//! - **`start_agent`** asks the user first, with a card in the caller's
//!   own chat ([`SessionManager::ask`]): **Allow once**, **Allow for this
//!   chat** (kept here per caller, in memory, never as a workspace rule)
//!   or **Deny**. Then it creates the child with `parent` in the
//!   worktree's workspace, with the default provider, and sends it the
//!   prompt. A caller may have at most `agents.max_children` children that
//!   are neither done nor ended; over that it fails before any card.
//! - **`send_to_agent`** sends a follow-up to one of the caller's own
//!   children. While the child's turn runs it is refused, unless `queue`
//!   is set: then it goes when that turn ends ([`Queue`]).
//!
//! Coqo's permission rules allow the harness's own request for both tools
//! (`coqo_agents` `rules::ALWAYS_ALLOWED`), so the user sees one card per
//! start: this one.
//!
//! [`SessionManager::ask`]: coqo_agents::SessionManager::ask

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use coqo_agents::model::{
    AgentState, CLAUDE_PROVIDER_ID, ContentBlock, CreateSessionParams, ListSessionsParams,
    PermissionDetail, PermissionOption, PermissionOptionKind, PermissionOutcome, ProviderInfo,
    SessionId, SessionUpdate,
};
use coqo_agents::{AgentError, PermissionAsk, SessionManager};
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::workspace::WorkspaceInfo;
use futures_util::StreamExt;
use serde_json::{Map, Value, json};

use super::team::{Project, Team, Wanted, Worktree};
use super::{Orchestrator, OrchestratorTool, PROVIDER, ProjectKey, Scope, add};
use crate::mcp_tools::{McpToolService, ToolFuture};

/// `agents.max_children`: how many children one chat may have that are
/// neither done nor ended.
pub const MAX_CHILDREN: &str = "agents.max_children";
/// [`MAX_CHILDREN`]'s default.
pub const DEFAULT_MAX_CHILDREN: i64 = 4;

/// The card's options, by id.
pub const ALLOW_ONCE: &str = "allow_once";
/// "Allow for this chat": no card for this caller's later starts.
pub const ALLOW_FOR_CHAT: &str = "allow_always";
/// "Deny".
pub const DENY: &str = "reject_once";

/// Offer the two tools.
pub fn register(mcp: &McpToolService, cx: &Arc<Orchestrator>) {
    add(mcp, cx, StartAgent);
    add(mcp, cx, SendToAgent);
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the orchestrator keeps for these tools, in memory.
#[derive(Debug, Default)]
pub struct Children {
    /// Callers whose user answered "Allow for this chat".
    allowed: Mutex<HashSet<SessionId>>,
    /// Starts under way (asked about, or being created), by caller: they
    /// count against the limit until the child exists.
    starting: Mutex<HashMap<SessionId, usize>>,
    /// Follow-ups waiting for a child's turn to end.
    pub queue: Queue,
}

impl Children {
    /// Whether the user allowed `parent` to start agents without asking.
    pub fn allowed(&self, parent: &SessionId) -> bool {
        lock(&self.allowed).contains(parent)
    }

    fn allow(&self, parent: &SessionId) {
        lock(&self.allowed).insert(parent.clone());
    }

    /// A place for one more child of `parent`, which has `live` children
    /// already, or why there is none.
    fn reserve(&self, parent: &SessionId, live: usize, max: usize) -> Result<Slot<'_>, String> {
        let mut starting = lock(&self.starting);
        let pending = starting.get(parent).copied().unwrap_or(0);
        if live + pending >= max {
            return Err(format!(
                "this chat already has {max} agents working or waiting (`agents.max_children`); \
                 wait until one is done, or ask the user to close one"
            ));
        }
        *starting.entry(parent.clone()).or_default() += 1;
        Ok(Slot {
            children: self,
            parent: parent.clone(),
        })
    }
}

/// A reserved place for a child; freed when dropped.
struct Slot<'a> {
    children: &'a Children,
    parent: SessionId,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut starting = lock(&self.children.starting);
        if let Some(n) = starting.get_mut(&self.parent) {
            *n -= 1;
            if *n == 0 {
                starting.remove(&self.parent);
            }
        }
    }
}

/// Messages waiting for a session's turn to end, sent as one prompt when
/// it does. A session with an entry has a task following its updates for
/// that `turn_ended`, so it needs no polling.
#[derive(Clone, Debug, Default)]
pub struct Queue {
    waiting: Arc<Mutex<HashMap<SessionId, VecDeque<String>>>>,
}

/// What [`Queue::send`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Sent now: a turn started.
    Now,
    /// Queued until the running turn ends.
    Queued,
}

impl Queue {
    /// Send `message` to `session` now, or, when its turn runs (or other
    /// messages already wait) and `queue` is set, when that turn ends.
    /// Without `queue`, a running turn is [`AgentError::Busy`].
    pub async fn send(
        &self,
        sessions: &SessionManager,
        session: &SessionId,
        message: String,
        queue: bool,
    ) -> Result<Sent, AgentError> {
        {
            let mut waiting = lock(&self.waiting);
            if let Some(q) = waiting.get_mut(session) {
                if !queue {
                    return Err(AgentError::Busy(session.clone()));
                }
                q.push_back(message);
                return Ok(Sent::Queued);
            }
        }
        // Follow from here, so a turn that ends after the prompt is refused
        // is seen.
        let since = sessions.snapshot(session)?.head;
        match sessions
            .prompt(session, vec![ContentBlock::text(message.clone())])
            .await
        {
            Ok(_) => Ok(Sent::Now),
            Err(AgentError::Busy(_)) if queue => {
                let mut waiting = lock(&self.waiting);
                if let Some(q) = waiting.get_mut(session) {
                    q.push_back(message);
                } else {
                    waiting.insert(session.clone(), VecDeque::from([message]));
                    tokio::spawn(self.clone().drain(sessions.clone(), session.clone(), since));
                }
                Ok(Sent::Queued)
            }
            Err(e) => Err(e),
        }
    }

    /// Sends `session`'s messages each time one of its turns ends after
    /// `since`, until none wait. Gives up on them if it ends.
    async fn drain(self, sessions: SessionManager, session: SessionId, since: u64) {
        // The feed catches up from the store when it falls behind; an error
        // is the store's.
        let mut feed = match sessions.updates(&session, Some(since)) {
            Ok(feed) => feed,
            Err(e) => {
                self.give_up(&session, &e.message);
                return;
            }
        };
        while let Some(item) = feed.events.next().await {
            let update = match item {
                Ok(update) => update,
                Err(e) => {
                    self.give_up(&session, &e.message);
                    return;
                }
            };
            let done = match update.event {
                SessionUpdate::Closed => {
                    self.give_up(&session, "the agent ended");
                    true
                }
                SessionUpdate::TurnEnded { .. } => self.send_waiting(&sessions, &session).await,
                _ => false,
            };
            if done {
                return;
            }
        }
        self.give_up(&session, "its updates ended");
    }

    /// Sends what waits for `session` as one prompt. Returns whether the
    /// queue is done: all sent with none left, or given up.
    async fn send_waiting(&self, sessions: &SessionManager, session: &SessionId) -> bool {
        let messages: Vec<String> = match lock(&self.waiting).get_mut(session) {
            Some(q) => q.drain(..).collect(),
            None => return true,
        };
        if messages.is_empty() {
            lock(&self.waiting).remove(session);
            return true;
        }
        let content = messages.iter().cloned().map(ContentBlock::text).collect();
        match sessions.prompt(session, content).await {
            Ok(_) => {
                // Messages queued meanwhile wait for the turn just started.
                let mut waiting = lock(&self.waiting);
                if waiting.get(session).is_some_and(VecDeque::is_empty) {
                    waiting.remove(session);
                    return true;
                }
                false
            }
            // Someone else's prompt won the race: the next end, then.
            Err(AgentError::Busy(_)) => {
                let mut waiting = lock(&self.waiting);
                let q = waiting.entry(session.clone()).or_default();
                for m in messages.into_iter().rev() {
                    q.push_front(m);
                }
                false
            }
            Err(e) => {
                self.give_up(session, &e.to_string());
                true
            }
        }
    }

    fn give_up(&self, session: &SessionId, why: &str) {
        if let Some(q) = lock(&self.waiting).remove(session)
            && !q.is_empty()
        {
            tracing::warn!(%session, dropped = q.len(), %why, "queued messages for an agent not sent");
        }
    }
}

fn schema(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(o) => o,
        _ => Map::new(),
    }
}

fn info(name: &str, description: &str, input_schema: Value) -> ToolInfo {
    ToolInfo {
        name: name.to_owned(),
        title: None,
        description: description.to_owned(),
        input_schema: schema(input_schema),
        read_only: false,
        provider: PROVIDER.to_owned(),
    }
}

fn text_arg(args: &Map<String, Value>, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

// ---- start_agent -----------------------------------------------------------

#[derive(Debug)]
struct StartAgent;

/// Where a child goes: a worktree in scope, with the workspace Coqo has
/// open on it.
struct Place {
    /// `coqo · parser-split`.
    label: String,
    workspace: WorkspaceInfo,
}

/// The path as a worktree's is written, to compare them.
fn canonical(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

fn label(p: &Project, w: &Worktree) -> String {
    let branch = w.branch.clone().or_else(|| {
        // A folder project is its folder; a detached worktree, its folder's
        // name.
        matches!(p.key, ProjectKey::Repo(_)).then(|| {
            Path::new(&w.path)
                .file_name()
                .map_or_else(|| w.path.clone(), |n| n.to_string_lossy().into_owned())
        })
    });
    match branch {
        Some(b) => format!("{} · {b}", p.name),
        None => p.name.clone(),
    }
}

fn no_worktree(what: &str) -> String {
    format!("no worktree {what} in your reach; `list_projects` lists them")
}

/// The worktree `target` names (a path, or `{project, branch}`) in what
/// `scope` reaches.
async fn place(cx: &Orchestrator, scope: &Scope, target: &Value) -> Result<Place, String> {
    let team = Team::gather(cx, scope, &Wanted::default()).await?;
    let (p, w) = match target {
        Value::String(path) => {
            let want = canonical(path.trim());
            team.worktrees()
                .find(|(_, w)| canonical(&w.path) == want)
                .ok_or_else(|| no_worktree(&format!("at `{path}`")))?
        }
        Value::Object(o) => {
            let project = o.get("project").and_then(Value::as_str).unwrap_or_default();
            let branch = o.get("branch").and_then(Value::as_str);
            let by_id: Vec<&Project> = team
                .projects
                .iter()
                .filter(|p| p.key.id() == project)
                .collect();
            let found = if by_id.is_empty() {
                team.projects.iter().filter(|p| p.name == project).collect()
            } else {
                by_id
            };
            let p = match found.as_slice() {
                [p] => *p,
                [] => {
                    return Err(format!(
                        "no project `{project}` in your reach; `list_projects` lists them"
                    ));
                }
                _ => {
                    return Err(format!(
                        "several projects are named `{project}`; pass the project's `id` from \
                         `list_projects`"
                    ));
                }
            };
            let w = match branch {
                Some(b) => p.worktrees.iter().find(|w| w.branch.as_deref() == Some(b)),
                None => p.worktrees.iter().find(|w| w.main),
            }
            .ok_or_else(|| match branch {
                Some(b) => no_worktree(&format!("on branch `{b}` of `{}`", p.name)),
                None => no_worktree(&format!("for `{}`", p.name)),
            })?;
            (p, w)
        }
        _ => return Err("`worktree` is a path or `{project, branch}`".to_owned()),
    };
    let workspace = w.workspaces.first().cloned().ok_or_else(|| {
        format!(
            "the worktree `{}` isn't open in Coqo; start the agent in one `list_projects` \
             shows open, or make one with `create_worktree`",
            w.path
        )
    })?;
    Ok(Place {
        label: label(p, w),
        workspace,
    })
}

/// The provider a new chat uses: Claude Code when it is set up, else the
/// first one that is (as the UI's `chat::preferred_provider`). `agents.default`
/// (#642) replaces this once it lands.
fn default_provider(providers: &[ProviderInfo]) -> Option<&ProviderInfo> {
    providers
        .iter()
        .filter(|p| p.available)
        .find(|p| p.id == CLAUDE_PROVIDER_ID)
        .or_else(|| providers.iter().find(|p| p.available))
}

/// The caller's children that are neither done nor ended.
fn live_children(sessions: &SessionManager, parent: &SessionId) -> Result<usize, String> {
    let list = sessions
        .list(&ListSessionsParams {
            workspace: None,
            include_closed: false,
        })
        .map_err(|e| e.to_string())?;
    Ok(list
        .sessions
        .iter()
        .filter(|s| s.parent.as_ref() == Some(parent) && !s.closed && s.state != AgentState::Done)
        .count())
}

fn max_children(cx: &Orchestrator) -> usize {
    let n = cx
        .settings
        .set_value(None, MAX_CHILDREN)
        .and_then(|v| v.as_i64())
        .unwrap_or(DEFAULT_MAX_CHILDREN);
    usize::try_from(n).unwrap_or(0)
}

/// The card: "Start an agent in `coqo · parser-split`", the child's title
/// and the prompt (design/home.md, "Asking to start an agent").
fn card(place: &Place, title: Option<&str>, prompt: &str) -> (PermissionAsk, PermissionDetail) {
    let option = |id: &str, name: &str, kind| PermissionOption {
        id: id.to_owned(),
        name: name.to_owned(),
        kind,
    };
    let ask = PermissionAsk {
        title: format!("Start an agent in {}", place.label),
        tool_call: None,
        options: vec![
            option(ALLOW_ONCE, "Allow once", PermissionOptionKind::AllowOnce),
            option(
                ALLOW_FOR_CHAT,
                "Allow for this chat",
                PermissionOptionKind::AllowAlways,
            ),
            option(DENY, "Deny", PermissionOptionKind::RejectOnce),
        ],
        questions: Vec::new(),
    };
    let detail = PermissionDetail {
        subject: Some(place.label.clone()),
        text: title.map(str::to_owned),
        body: Some(prompt.to_owned()),
    };
    (ask, detail)
}

impl OrchestratorTool for StartAgent {
    fn info(&self) -> ToolInfo {
        info(
            "start_agent",
            "Start a new agent session in a worktree, with a prompt, after the user allows it in \
             this chat. Give each agent one independent task and a self-contained prompt: it \
             doesn't see this chat. It works in its own worktree, and its questions go to the \
             user there, not to you. `worktree` is a worktree's path, or `{project, branch}` \
             (`project` is the id or name from `list_projects`; without `branch`, the main \
             worktree). Returns the new session's id for `agent_status` and `send_to_agent`. \
             Fails when the user denies it, or when this chat already has as many agents \
             working as the user allows.",
            json!({
                "type": "object",
                "required": ["worktree", "prompt"],
                "additionalProperties": false,
                "properties": {
                    "worktree": {
                        "description": "Where the agent works: a worktree's path, or `{project, branch}` from `list_projects`.",
                        "anyOf": [
                            { "type": "string", "minLength": 1 },
                            {
                                "type": "object",
                                "required": ["project"],
                                "additionalProperties": false,
                                "properties": {
                                    "project": { "type": "string", "minLength": 1 },
                                    "branch": { "type": "string", "minLength": 1 }
                                }
                            }
                        ]
                    },
                    "prompt": {
                        "type": "string",
                        "minLength": 1,
                        "description": "The agent's first prompt: the whole task, self-contained."
                    },
                    "title": {
                        "type": "string",
                        "description": "A short title for the agent's chat (default: from the prompt)."
                    },
                    "mode": {
                        "type": "string",
                        "description": "The agent's mode to start in, such as `plan` (default: a new chat's)."
                    }
                }
            }),
        )
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let prompt = text_arg(&args, "prompt").ok_or("`prompt` is empty")?;
            let title = text_arg(&args, "title");
            let mode = text_arg(&args, "mode");
            let target = args.get("worktree").cloned().unwrap_or_default();
            let place = place(cx, &scope, &target).await?;
            let parent = scope.session.clone();
            let live = live_children(&cx.sessions, &parent)?;
            let slot = cx.children.reserve(&parent, live, max_children(cx))?;
            let provider = default_provider(&cx.sessions.providers())
                .map(|p| p.id.clone())
                .ok_or("no agent is set up in Coqo; the user can set one up in Settings")?;

            if !cx.children.allowed(&parent) {
                let (ask, detail) = card(&place, title.as_deref(), &prompt);
                let outcome = cx
                    .sessions
                    .ask(&parent, ask, Some(detail))
                    .await
                    .map_err(|e| e.to_string())?;
                match outcome {
                    PermissionOutcome::Selected { option_id } if option_id == ALLOW_ONCE => {}
                    PermissionOutcome::Selected { option_id } if option_id == ALLOW_FOR_CHAT => {
                        cx.children.allow(&parent);
                    }
                    PermissionOutcome::Selected { .. } => {
                        return Err(format!(
                            "the user denied starting an agent in {}; don't start it again \
                             unless they ask",
                            place.label
                        ));
                    }
                    _ => {
                        return Err("the user didn't answer: the request was cancelled".to_owned());
                    }
                }
            }

            let root = place
                .workspace
                .roots
                .first()
                .ok_or("the worktree's workspace has no folder")?;
            let child = cx
                .sessions
                .create(CreateSessionParams {
                    provider,
                    cwd: root.path.clone(),
                    workspace: Some(place.workspace.id.0.clone()),
                    title: title.clone(),
                    mode,
                    from: None,
                    parent: Some(parent),
                })
                .await
                .map_err(|e| format!("couldn't start the agent: {e}"))?;
            // It counts as a live child from here.
            drop(slot);
            cx.sessions
                .prompt(&child.id, vec![ContentBlock::text(prompt)])
                .await
                .map_err(|e| {
                    format!(
                        "started agent `{}` in {}, but couldn't send it the prompt: {e}",
                        child.id.0, place.label
                    )
                })?;
            let text = format!(
                "Started agent `{}`{} in {}. It works on its own; check on it with \
                 `agent_status`.",
                child.id.0,
                title
                    .as_deref()
                    .map(|t| format!(" \"{t}\""))
                    .unwrap_or_default(),
                place.label
            );
            Ok((
                text,
                Some(json!({
                    "session": child.id.0,
                    "workspace": place.workspace.id.0,
                    "worktree": place.label,
                })),
            ))
        })
    }
}

// ---- send_to_agent ---------------------------------------------------------

#[derive(Debug)]
struct SendToAgent;

/// Refused like an unknown session.
fn not_yours(session: &str) -> String {
    format!(
        "no open agent `{session}` that this chat started; `list_agents` with `mine: true` \
         lists them"
    )
}

impl OrchestratorTool for SendToAgent {
    fn info(&self) -> ToolInfo {
        info(
            "send_to_agent",
            "Send a follow-up prompt to an agent this chat started (`start_agent`). While the \
             agent is in a turn it is refused, unless `queue` is true: then it is sent when \
             that turn ends. Never answer the agent's questions to the user with it.",
            json!({
                "type": "object",
                "required": ["session", "message"],
                "additionalProperties": false,
                "properties": {
                    "session": {
                        "type": "string",
                        "minLength": 1,
                        "description": "The agent's session id, from `start_agent` or `list_agents`."
                    },
                    "message": {
                        "type": "string",
                        "minLength": 1,
                        "description": "What to tell it."
                    },
                    "queue": {
                        "type": "boolean",
                        "description": "If the agent is in a turn, send when the turn ends (default false)."
                    }
                }
            }),
        )
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let id = args
                .get("session")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let message = text_arg(&args, "message").ok_or("`message` is empty")?;
            let queue = args.get("queue").and_then(Value::as_bool).unwrap_or(false);
            let session = SessionId(id.clone());
            let info = cx.sessions.info(&session).map_err(|_| not_yours(&id))?;
            if info.parent.as_ref() != Some(&scope.session) || info.closed {
                return Err(not_yours(&id));
            }
            let title = info.title.as_deref().unwrap_or("(untitled)");
            match cx
                .children
                .queue
                .send(&cx.sessions, &session, message, queue)
                .await
            {
                Ok(Sent::Now) => Ok((
                    format!("Sent to \"{title}\" (`{id}`)."),
                    Some(json!({ "session": id, "sent": "now" })),
                )),
                Ok(Sent::Queued) => Ok((
                    format!("\"{title}\" (`{id}`) is in a turn; the message goes when it ends."),
                    Some(json!({ "session": id, "sent": "queued" })),
                )),
                Err(AgentError::Busy(_)) => Err(format!(
                    "\"{title}\" (`{id}`) is in a turn; pass `queue: true` to send when it ends"
                )),
                Err(AgentError::Closed(_)) => Err(not_yours(&id)),
                Err(e) => Err(e.to_string()),
            }
        })
    }
}
