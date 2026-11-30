// SPDX-License-Identifier: Apache-2.0

//! `propose_skeleton` and `await_skeleton`: the agent proposes the skeleton
//! of a change before it writes it, and waits for the user's review
//! (`skeletons/*`, PLAN §7.11, ADR 0036).
//!
//! The arguments are the skeleton draft itself (`skeleton.schema.json`, also
//! the MCP resource [`SCHEMA_URI`]) plus `wait` and `timeout_s`. The daemon
//! checks all of it (shape, references, every path against the workspace,
//! every flow anchor against its file) and reports every problem at once
//! with its JSON path, so the bridge does not check the arguments first.
//!
//! Proposing writes nothing: the tool is read-only (`readOnlyHint: true`,
//! `openWorldHint: false`, ADR 0035), so a
//! harness in its read-only plan mode lets it run, and the review is the
//! plan's approval (spike S8). Waiting follows `skeletons/watch` with MCP
//! progress, as `ask_question` does; a cancelled call ends the wait, and the
//! revision stays under review for a later `await_skeleton`. An outcome no
//! call waited for goes to the agent with its next prompt, in the words of
//! [`outcome_text`] (the daemon's, #560).

use std::time::Duration;

use coqo_protocol::ProtocolError;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::skeletons::{
    self as skm, CreateSkeletonParams, SCHEMA_JSON, SCHEMA_URI, Skeleton, SkeletonId,
    SkeletonState, SkeletonVerdict, WatchSkeletonParams,
};
use coqo_protocol::methods::workspace::WorkspaceInfo;
use futures_util::StreamExt as _;
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use super::{absolute, opt_str, opt_u64, workspace};
use crate::registry::{BoxFuture, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// How long a call waits for the review unless it says otherwise: a
/// review takes longer than a question.
pub const DEFAULT_WAIT: Duration = Duration::from_secs(1800);
/// The longest wait a call may ask for.
pub const MAX_WAIT_SECS: u64 = 3600;
/// How often a waiting call reports progress.
pub const PROGRESS_EVERY: Duration = Duration::from_secs(10);

/// The sentence that makes the tool the plan's approval in plan mode
/// (spike S8).
pub const PLAN_MODE: &str =
    "In plan mode, call this instead of writing a plan or calling ExitPlanMode.";

/// The wait a call asks for.
fn timeout(args: &Map<String, Value>) -> Duration {
    opt_u64(args, "timeout_s").map_or(DEFAULT_WAIT, |s| {
        Duration::from_secs(s.clamp(1, MAX_WAIT_SECS))
    })
}

fn timeout_property() -> Value {
    json!({
        "type": "integer",
        "minimum": 1,
        "maximum": MAX_WAIT_SECS,
        "description": format!(
            "How long to wait for the review, in seconds (default {}). The skeleton stays \
             under review after that; call await_skeleton to wait again.",
            DEFAULT_WAIT.as_secs()
        ),
    })
}

/// The tool's input schema: the committed skeleton schema (self-contained,
/// `$defs`) and the call's own `wait` and `timeout_s`.
fn schema() -> Value {
    let mut schema: Value = serde_json::from_str(SCHEMA_JSON).unwrap_or_else(|_| json!({}));
    if let Some(obj) = schema.as_object_mut() {
        // Metadata of the file, not of the arguments.
        for key in ["$id", "$comment", "$schema", "title"] {
            obj.remove(key);
        }
        obj.insert("type".into(), json!("object"));
        if let Some(Value::Object(props)) = obj.get_mut("properties") {
            props.insert(
                "wait".into(),
                json!({
                    "type": "boolean",
                    "description": "Wait for the review (default true). With false the call \
                                    returns the skeleton's id at once; get the outcome later \
                                    with await_skeleton.",
                }),
            );
            props.insert("timeout_s".into(), timeout_property());
        }
    }
    schema
}

/// Follow `id` (its `revision`, else the latest) until the review ends or
/// `wait` is over: then it is returned as it is (still proposed).
async fn wait(
    cx: &ToolContext,
    id: SkeletonId,
    revision: Option<u32>,
    wait: Duration,
) -> Result<Skeleton, ToolError> {
    let mut watch = cx
        .daemon()
        .subscribe::<skm::Watch>(
            WatchSkeletonParams {
                workspace: cx.workspace().clone(),
                session: cx.session().to_owned(),
                id: id.clone(),
                revision,
            },
            None,
        )
        .await?;
    let started = Instant::now();
    let deadline = tokio::time::sleep(wait);
    tokio::pin!(deadline);
    let mut ticks = tokio::time::interval_at(started + PROGRESS_EVERY, PROGRESS_EVERY);
    let mut latest: Option<Skeleton> = None;
    loop {
        tokio::select! {
            item = watch.next() => match item {
                Some(Ok(s)) => {
                    if s.event.state.is_open() {
                        latest = Some(s.event);
                    } else {
                        return Ok(s.event);
                    }
                }
                Some(Err(e)) => return Err(e.into()),
                None => return Err(ToolError::Failed("the daemon ended the wait".into())),
            },
            _ = ticks.tick() => {
                let what = latest.as_ref().map_or_else(
                    || format!("skeleton {id}"),
                    |s| {
                        let gaps = s.review_gaps();
                        let left = if gaps.is_empty() { String::new() } else { format!(": {gaps}") };
                        format!("the skeleton \u{201c}{}\u{201d} (revision {}){left}", s.title, s.revision)
                    },
                );
                cx.progress(
                    started.elapsed().as_secs_f64().floor(),
                    Some(wait.as_secs_f64()),
                    Some(format!("Waiting for the user to review {what}")),
                )
                .await;
            }
            () = &mut deadline => {
                return latest.ok_or_else(|| ToolError::Failed("no review and no skeleton".into()));
            }
        }
    }
}

/// What the agent reads about a revision that ended, as its tool result
/// says it: the daemon sends this with the session's next prompt when no
/// tool call heard the outcome (the turn was stopped meanwhile, #560).
pub fn outcome_text(s: &Skeleton, ws: Option<&WorkspaceInfo>) -> String {
    message(s, ws, None)
}

/// What the agent reads about a revision: its outcome, or that it is still
/// under review.
fn outcome(s: &Skeleton, ws: Option<&WorkspaceInfo>, waited: Option<Duration>) -> ToolOutput {
    let text = message(s, ws, waited);
    let mut value = json!({
        "id": s.id,
        "revision": s.revision,
        "state": s.state,
        "outcome": s.outcome,
        "decisions": s.decisions.iter().map(|d| json!({
            "id": d.id,
            "question": d.question,
            "answer": d.answer,
        })).collect::<Vec<_>>(),
        "message": text,
    });
    if s.state == SkeletonState::Proposed {
        value["reviewGaps"] = json!(s.review_gaps());
    }
    let mut output = ToolOutput::json(value);
    output.text = text;
    output
}

fn message(s: &Skeleton, ws: Option<&WorkspaceInfo>, waited: Option<Duration>) -> String {
    let name = format!("skeleton `{}` revision {}", s.id, s.revision);
    let mut lines = Vec::new();
    let o = s.outcome.as_ref();
    match (s.state, o.map(|o| o.verdict)) {
        (SkeletonState::Proposed, _) => {
            let after = waited.map_or(String::new(), |w| format!(" after {} s", w.as_secs()));
            let gaps = s.review_gaps();
            let left = if gaps.is_empty() {
                String::new()
            } else {
                format!(" ({gaps})")
            };
            lines.push(format!(
                "No review yet{after}: {name} is still under review in Coqo{left}. Do not write \
                 the change meanwhile; call await_skeleton with id {} to wait again.",
                s.id
            ));
        }
        (_, Some(SkeletonVerdict::Approved)) => lines.push(format!(
            "The user approved {name}. It is the contract for the change: implement it as \
             approved, with the decisions as answered below; if it has to differ, propose a new \
             revision first."
        )),
        (_, Some(SkeletonVerdict::ChangesRequested)) => lines.push(format!(
            "The user sent {name} back with changes requested. Write nothing yet: revise the \
             skeleton as asked below and call propose_skeleton again (it becomes revision {}).",
            s.revision + 1
        )),
        (_, Some(SkeletonVerdict::Abandoned)) => lines.push(format!(
            "The user abandoned {name}. Do not implement it; ask the user how to go on."
        )),
        (_, Some(SkeletonVerdict::Superseded)) => lines.push(format!(
            "{name} was superseded by revision {}, which you proposed after it; follow that \
             one with await_skeleton.",
            o.and_then(|o| o.superseded_by)
                .map_or_else(|| "a later one".to_owned(), |r| r.to_string())
        )),
        (state, None) => lines.push(format!("{name} is {}.", state.as_str())),
    }
    if let Some(note) = o.and_then(|o| o.note.as_deref()) {
        lines.push(format!("The user's note:\n{note}"));
    }
    let answered: Vec<String> = s
        .decisions
        .iter()
        .filter_map(|d| {
            let a = d.answer.as_ref()?;
            let answer = match (&a.option, &a.text) {
                (Some(o), Some(t)) => format!("{o} ({t})"),
                (Some(o), None) => o.clone(),
                (None, Some(t)) => t.clone(),
                (None, None) => return None,
            };
            Some(format!("- {} ({}): {answer}", d.id, d.question))
        })
        .collect();
    if !answered.is_empty() && s.state != SkeletonState::Proposed {
        lines.push(format!("Decisions:\n{}", answered.join("\n")));
    }
    if let Some(o) = o {
        if !o.comments.is_empty() {
            let comments: Vec<String> = o
                .comments
                .iter()
                .map(|c| {
                    let mut at = Vec::new();
                    if let Some(e) = &c.element {
                        at.push(format!("element {e}"));
                    }
                    if let Some(st) = &c.step {
                        at.push(format!("step {st}"));
                    }
                    if let Some(l) = &c.lines {
                        at.push(format!("lines {}-{}", l.start + 1, l.end + 1));
                    }
                    let at = if at.is_empty() {
                        "the skeleton".to_owned()
                    } else {
                        at.join(", ")
                    };
                    format!("- on {at}: {}", c.text)
                })
                .collect();
            lines.push(format!("Comments:\n{}", comments.join("\n")));
        }
        for e in &o.edits {
            lines.push(format!(
                "The user edited element {}:\n```diff\n{}\n```",
                e.element,
                e.diff.trim_end()
            ));
        }
        if !o.written.is_empty() {
            let files: Vec<String> = o
                .written
                .iter()
                .map(|w| {
                    let path =
                        ws.map_or_else(|| w.path.clone(), |ws| absolute(ws, w.root, &w.path));
                    format!("- {path} ({})", w.change.as_str())
                })
                .collect();
            lines.push(format!(
                "Coqo wrote the approved stubs into the worktree; build on them:\n{}",
                files.join("\n")
            ));
        }
        if let Some(mode) = &o.mode {
            lines.push(format!(
                "Coqo switched the session to `{mode}` mode for the build; do not call \
                 ExitPlanMode."
            ));
        }
    }
    lines.join("\n\n")
}

/// `propose_skeleton`.
#[derive(Debug)]
pub struct ProposeSkeletonTool;

impl Tool for ProposeSkeletonTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "propose_skeleton",
            format!(
                "Use it before you write a change that touches more than one file, adds files \
                 or public symbols, changes a signature or adds logic with more than one \
                 decision point: propose its skeleton for the user to review in Coqo, instead \
                 of a plan in chat. Not for a fix inside one function, a rename or formatting \
                 (their tests are not a second file); speed is never a reason to skip it. \
                 {PLAN_MODE} The review is the approval: \
                 it blocks (with progress) until the user approves, sends it back or abandons \
                 it, and returns the outcome with their answers and comments, unless `wait: \
                 false`: then it returns the id at once; collect the outcome with \
                 await_skeleton. A skeleton has `shape` elements (each file to add, modify, \
                 remove or move, with a `stub`: the whole file as it will be, new \
                 declarations with a one-line doc comment each and bodies unimplemented) and \
                 `flow` elements (one anchor on the existing code the logic goes into, and its \
                 intent steps in the order the code runs, each `after_line` of it; logic in a \
                 second place is a second element), plus `decisions` that are the user's, each on the \
                 elements it is about. Refer to criteria from set_acceptance_criteria by id in \
                 `criteria_refs`. It writes nothing. The whole skeleton is checked: if \
                 anything is wrong, nothing is proposed and every problem is listed with its \
                 JSON path, so fix them all and call it again. Proposing again (after changes \
                 were requested, or while one is under review) makes the next revision. The \
                 schema is also the resource {SCHEMA_URI}."
            ),
        )
        .with_title("Propose a skeleton")
        .with_schema(schema())
        .read_only()
        .closed_world()
        .checks_own_arguments()
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        mut args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let wait_for = args
                .remove("wait")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let timeout = timeout(&args);
            args.remove("timeout_s");
            let params = CreateSkeletonParams {
                workspace: cx.workspace().clone(),
                session: cx.session().to_owned(),
                skeleton: Value::Object(args),
            };
            let s = match cx.daemon().request::<skm::Create>(params).await {
                Ok(s) => s,
                // The message lists every problem already, without the code.
                Err(ProtocolError::Rpc(e)) if e.code == codes::INVALID_SKELETON => {
                    return Err(ToolError::Failed(e.message));
                }
                Err(e) => return Err(e.into()),
            };
            if !wait_for {
                let text = format!(
                    "Proposed skeleton `{id}` revision {rev} \"{title}\": {n} element{s}, {d} \
                     decision{ds}. The user reviews it in Coqo; write nothing of the change \
                     until they approve, and call await_skeleton with id {id} for the outcome.",
                    id = s.id,
                    rev = s.revision,
                    title = s.title,
                    n = s.elements.len(),
                    s = if s.elements.len() == 1 { "" } else { "s" },
                    d = s.decisions.len(),
                    ds = if s.decisions.len() == 1 { "" } else { "s" },
                );
                let mut output = ToolOutput::json(json!({
                    "id": s.id,
                    "revision": s.revision,
                    "state": s.state,
                    "message": text,
                }));
                output.text = text;
                return Ok(output);
            }
            let now = wait(cx, s.id.clone(), Some(s.revision), timeout).await?;
            let ws = workspace(cx).await.ok();
            Ok(outcome(&now, ws.as_ref(), Some(timeout)))
        })
    }
}

/// `await_skeleton`.
#[derive(Debug)]
pub struct AwaitSkeletonTool;

impl Tool for AwaitSkeletonTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "await_skeleton",
            "Wait for the user's review of a skeleton proposed with propose_skeleton (by its \
             id), with progress, and return the outcome. Use it after propose_skeleton with \
             `wait: false`, or to wait again after the wait ran out. Returns at once if the \
             review has ended; if the wait runs out, the skeleton stays under review.",
        )
        .with_title("Wait for a skeleton review")
        .read_only()
        .with_schema(json!({
            "type": "object",
            "properties": {
                "id": {
                    "type": "string",
                    "minLength": 1,
                    "description": "The skeleton's id, from propose_skeleton.",
                },
                "revision": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "The revision to wait for. Default: the latest.",
                },
                "timeout_s": timeout_property(),
            },
            "required": ["id"],
            "additionalProperties": false,
        }))
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let id = SkeletonId(opt_str(&args, "id").unwrap_or_default().to_owned());
            let revision = opt_u64(&args, "revision").and_then(|r| u32::try_from(r).ok());
            let wait_for = timeout(&args);
            let now = wait(cx, id, revision, wait_for).await?;
            let ws = workspace(cx).await.ok();
            Ok(outcome(&now, ws.as_ref(), Some(wait_for)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_is_the_drafts_and_the_tool_writes_nothing() {
        let def = ProposeSkeletonTool.definition();
        assert!(def.checks_own_arguments);
        assert!(def.read_only, "propose_skeleton must run in plan mode");
        assert!(def.closed_world);
        let schema = Value::Object(def.input_schema);
        assert_eq!(schema["type"], "object");
        assert!(schema["$defs"]["ElementDraft"].is_object(), "{schema}");
        assert!(schema.get("$id").is_none());
        assert!(schema["properties"]["wait"].is_object());
        assert!(schema["properties"]["timeout_s"].is_object());
        let required = schema["required"].as_array().unwrap();
        assert!(required.contains(&json!("elements")));
        assert!(def.description.contains(PLAN_MODE));
        assert!(def.description.contains("instead of a plan in chat"));
        // When, as PLAN §7.11's `auto` rule says (#281).
        for when in [
            "more than one file",
            "adds files or public symbols",
            "changes a signature",
            "more than one decision point",
            "their tests are not a second file",
        ] {
            assert!(def.description.contains(when), "{when}");
            assert!(crate::server::INSTRUCTIONS.contains(when), "{when}");
        }
        assert!(def.description.contains(SCHEMA_URI));
        assert!(AwaitSkeletonTool.definition().read_only);
    }

    #[test]
    fn waits_are_bounded() {
        let args = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(timeout(&args(json!({}))), DEFAULT_WAIT);
        assert_eq!(
            timeout(&args(json!({ "timeout_s": 99_999 }))),
            Duration::from_secs(MAX_WAIT_SECS)
        );
    }
}
