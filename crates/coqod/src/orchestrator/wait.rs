// SPDX-License-Identifier: Apache-2.0

//! `await_agent` (#992, ADR 0057): wait until agents in the caller's reach
//! are done or waiting for the user, or the timeout passes.
//!
//! `mcp/call` carries no progress (ADR 0014), so the bridge offers this
//! tool as one of its own (`coqo_mcp` `tools::await_agent`): it calls this
//! daemon tool in short slices and reports progress between them, up to
//! the agent's timeout. This tool waits on `sessions/changes`, never by
//! polling, and answers with each session's state and `met`, whether
//! `until` holds. Agents that the daemon can wake (ADR 0057, "The daemon
//! wakes the parent") don't need it; terminal-mode ones do.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use coqo_agents::model::{AgentState, SessionId, SessionInfo};
use coqo_protocol::methods::mcp::ToolInfo;
use coqo_protocol::methods::workspace::{WorkspaceId, WorkspaceParams};
use futures_util::StreamExt as _;
use serde_json::{Map, Value, json};

use super::read::{not_found, state_name, title_of};
use super::{Orchestrator, OrchestratorTool, PROVIDER, Scope, add};
use crate::mcp_tools::{McpToolService, ToolFuture};

/// The tool's name; the bridge wraps it.
pub const NAME: &str = "await_agent";
/// How long a call waits unless it says otherwise.
pub const DEFAULT_TIMEOUT_S: u64 = 600;
/// The longest wait a call may ask for.
pub const MAX_TIMEOUT_S: u64 = 3600;

/// Offer the tool.
pub fn register(mcp: &McpToolService, cx: &Arc<Orchestrator>) {
    add(mcp, cx, AwaitAgent);
}

/// What the caller waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Until {
    /// Every session is done, failed or closed.
    Done,
    /// One of them waits for the user.
    NeedsInput,
    /// One of them is done, failed, closed or waits for the user.
    Any,
}

impl Until {
    fn parse(s: Option<&str>) -> Result<Self, String> {
        match s {
            None | Some("any") => Ok(Self::Any),
            Some("done") => Ok(Self::Done),
            Some("needs_input") => Ok(Self::NeedsInput),
            Some(other) => Err(format!(
                "`until` is `done`, `needs_input` or `any`, not `{other}`"
            )),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::NeedsInput => "needs_input",
            Self::Any => "any",
        }
    }

    fn holds(self, sessions: &[SessionInfo]) -> bool {
        match self {
            Self::Done => sessions.iter().all(settled),
            Self::NeedsInput => sessions.iter().any(waiting),
            Self::Any => sessions.iter().any(|s| settled(s) || waiting(s)),
        }
    }
}

/// Nothing more happens without someone: done, failed or closed.
fn settled(s: &SessionInfo) -> bool {
    s.closed || matches!(s.state, AgentState::Done | AgentState::Error)
}

/// It waits for the user.
fn waiting(s: &SessionInfo) -> bool {
    !s.closed
        && matches!(
            s.state,
            AgentState::NeedsInput | AgentState::NeedsPermission | AgentState::Blocked
        )
}

#[derive(Debug)]
struct AwaitAgent;

/// One session's line: "*Split the parser* (`s-1`): needs_input: Which
/// cache?"
fn line(s: &SessionInfo) -> String {
    let state = if s.closed {
        "closed".to_owned()
    } else {
        state_name(s.state)
    };
    let mut line = format!("*{}* (`{}`): {state}", title_of(s), s.id.0);
    if let Some(reason) = &s.state_reason {
        let label = if s.state == AgentState::NeedsInput {
            "asks"
        } else {
            "why"
        };
        line.push_str(&format!(" ({label}: {reason})"));
    }
    if let Some(status) = &s.status {
        line.push_str(&format!(" · {}", status.text));
    }
    line
}

fn out(until: Until, met: bool, waited: Duration, sessions: &[SessionInfo]) -> (String, Value) {
    let head = if met {
        format!("`until: {}` holds.", until.name())
    } else {
        format!(
            "`until: {}` doesn't hold yet after {} s; call `await_agent` again to keep \
             waiting.",
            until.name(),
            waited.as_secs()
        )
    };
    let lines: Vec<String> = sessions.iter().map(line).collect();
    let text = format!("{head}\n{}", lines.join("\n"));
    let json = json!({
        "met": met,
        "until": until.name(),
        "sessions": sessions.iter().map(|s| json!({
            "session": s.id.0,
            "title": s.title,
            "state": state_name(s.state),
            "closed": s.closed,
            "reason": s.state_reason,
            "question": (s.state == AgentState::NeedsInput && !s.closed)
                .then(|| s.state_reason.clone())
                .flatten(),
            "status": s.status.as_ref().map(|st| st.text.clone()),
        })).collect::<Vec<_>>(),
    });
    (text, json)
}

/// The sessions `ids` names, each open and in `scope`'s reach, and not the
/// caller.
async fn resolve(
    cx: &Orchestrator,
    scope: &Scope,
    ids: &[String],
) -> Result<Vec<SessionInfo>, String> {
    let mut out: Vec<SessionInfo> = Vec::new();
    for id in ids {
        if out.iter().any(|s| s.id.0 == *id) {
            continue;
        }
        if *id == scope.session.0 {
            return Err("you can't wait for yourself".to_owned());
        }
        let info = cx
            .sessions
            .info(&SessionId(id.clone()))
            .map_err(|_| not_found(id))?;
        let workspace = match &info.workspace {
            Some(ws) => cx
                .workspaces
                .get(WorkspaceParams {
                    id: WorkspaceId(ws.clone()),
                })
                .await
                .ok(),
            None => None,
        };
        if info.closed || !scope.allows_session(&info, workspace.as_ref()) {
            return Err(not_found(id));
        }
        out.push(info);
    }
    Ok(out)
}

impl OrchestratorTool for AwaitAgent {
    fn info(&self) -> ToolInfo {
        ToolInfo {
            name: NAME.to_owned(),
            title: None,
            description: format!(
                "Wait until agents are done or wait for the user, or until `timeout_s` passes \
                 (default {DEFAULT_TIMEOUT_S}, at most {MAX_TIMEOUT_S}). `until`: `done` (every \
                 one is done, failed or closed), `needs_input` (one waits for the user) or \
                 `any` (one of those, the default). Returns each agent's state, and the \
                 question for one that needs input; answer nothing for the user, tell them \
                 where to look. Coqo tells this chat when its agents are done or waiting, as a \
                 prompt, so don't poll: only wait when you can't end your turn."
            ),
            input_schema: match json!({
                "type": "object",
                "required": ["sessions"],
                "additionalProperties": false,
                "properties": {
                    "sessions": {
                        "type": "array",
                        "minItems": 1,
                        "items": { "type": "string", "minLength": 1 },
                        "description": "The agents' session ids, from `start_agent` or `list_agents`."
                    },
                    "until": {
                        "type": "string",
                        "enum": ["done", "needs_input", "any"],
                        "description": "What to wait for (default `any`)."
                    },
                    "timeout_s": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_TIMEOUT_S,
                        "description": format!("How long to wait, in seconds (default {DEFAULT_TIMEOUT_S}).")
                    }
                }
            }) {
                Value::Object(o) => o,
                _ => Map::new(),
            },
            read_only: true,
            provider: PROVIDER.to_owned(),
        }
    }

    fn run<'a>(
        &'a self,
        cx: &'a Orchestrator,
        scope: Scope,
        args: Map<String, Value>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let until = Until::parse(args.get("until").and_then(Value::as_str))?;
            let timeout = Duration::from_secs(
                args.get("timeout_s")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_TIMEOUT_S)
                    .clamp(1, MAX_TIMEOUT_S),
            );
            let ids: Vec<String> = args
                .get("sessions")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            // Follow first, so no change after the first look is missed.
            let mut feed = cx
                .sessions
                .changes(None, None)
                .map_err(|e| e.message)?
                .events;
            let started = tokio::time::Instant::now();
            let mut sessions = resolve(cx, &scope, &ids).await?;
            let index: HashMap<SessionId, usize> = sessions
                .iter()
                .enumerate()
                .map(|(i, s)| (s.id.clone(), i))
                .collect();
            let deadline = started + timeout;
            let met = loop {
                if until.holds(&sessions) {
                    break true;
                }
                match tokio::time::timeout_at(deadline, feed.next()).await {
                    Err(_) => break false,
                    Ok(Some(Ok(change))) => {
                        if let Some(&i) = index.get(&change.event.id) {
                            sessions[i] = change.event;
                        }
                    }
                    Ok(Some(Err(e))) => return Err(e.message),
                    Ok(None) => return Err("the daemon is stopping".to_owned()),
                }
            };
            let (text, json) = out(until, met, started.elapsed(), &sessions);
            Ok((text, Some(json)))
        })
    }
}
