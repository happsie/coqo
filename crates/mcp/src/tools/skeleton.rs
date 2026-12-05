// SPDX-License-Identifier: Apache-2.0

//! `propose_skeleton`: the agent proposes the skeleton of a change before
//! it writes it, for the user to review (`skeletons/*`, PLAN §7.11, ADR
//! 0036).
//!
//! The arguments are the skeleton draft itself (`skeleton.schema.json`, also
//! the MCP resource [`SCHEMA_URI`]): code, one element per file (ADR
//! 0054). The daemon checks all of it (shape, references, every path
//! against the workspace, every edit against its file) and reports every
//! problem at once with its JSON path, so the bridge does not check the
//! arguments first.
//!
//! Proposing writes nothing: the tool is read-only (`readOnlyHint: true`,
//! `openWorldHint: false`, ADR 0035), so a harness in its read-only plan
//! mode lets it run, and the review is the plan's approval (spike S8).
//!
//! **The call does not wait for the review.** It returns once the revision
//! is stored, and the agent ends its turn, so the chat stays free while the
//! user reviews: the skeleton's card is all it shows of the review. The
//! outcome reaches the agent as the session's next prompt, in the words of
//! [`outcome_text`] (the daemon's, #560).

use coqo_protocol::ProtocolError;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::skeletons::{
    self as skm, CreateSkeletonParams, SCHEMA_JSON, SCHEMA_URI, Skeleton, SkeletonState,
    SkeletonVerdict,
};
use coqo_protocol::methods::workspace::WorkspaceInfo;
use serde_json::{Map, Value, json};

use super::absolute;
use crate::registry::{BoxFuture, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// The sentence that makes the tool the plan's approval in plan mode
/// (spike S8).
pub const PLAN_MODE: &str =
    "In plan mode, call this instead of writing a plan or calling ExitPlanMode.";

/// What the agent does once it has proposed: end its turn.
pub const END_TURN: &str = "End your turn now: say in a line or two that the skeleton is up \
     for review, and write nothing of the change. The review's outcome comes to you as the \
     user's next message.";

/// The tool's input schema: the committed skeleton schema (self-contained,
/// `$defs`).
fn schema() -> Value {
    let mut schema: Value = serde_json::from_str(SCHEMA_JSON).unwrap_or_else(|_| json!({}));
    if let Some(obj) = schema.as_object_mut() {
        // Metadata of the file, not of the arguments.
        for key in ["$id", "$comment", "$schema", "title"] {
            obj.remove(key);
        }
        obj.insert("type".into(), json!("object"));
    }
    schema
}

/// What the agent reads about a revision that ended: the daemon sends it
/// with the session's next prompt, since no tool call waits for a review
/// (#560).
pub fn outcome_text(s: &Skeleton, ws: Option<&WorkspaceInfo>) -> String {
    let name = format!("skeleton `{}` revision {}", s.id, s.revision);
    let mut lines = Vec::new();
    let o = s.outcome.as_ref();
    match (s.state, o.map(|o| o.verdict)) {
        (SkeletonState::Proposed, _) => {
            let gaps = s.review_gaps();
            let left = if gaps.is_empty() {
                String::new()
            } else {
                format!(" ({gaps})")
            };
            lines.push(format!(
                "{name} is still under review in Coqo{left}. Do not write the change \
                 meanwhile; its outcome comes to you once the user ends the review."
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
            "{name} was superseded by revision {}, which you proposed after it; its outcome \
             comes to you once the user ends that review.",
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
                "Coqo wrote the approved skeleton into the worktree. Build on it: replace every \
                 `TODO(skeleton):` block and not-implemented placeholder in these files with the \
                 code, and keep the approved declarations (names, signatures, placement):\n{}",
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
                 {PLAN_MODE} The review is the approval. The call returns once the skeleton \
                 is up for review, without waiting for it: then end your turn. When the user \
                 approves it, sends it back or abandons it, the outcome, with their answers \
                 and comments, comes to you as their next message. A skeleton is code, one \
                 element per file: `add` with `content` (the whole new file), `modify` with \
                 `edits` (`old_text` found once, `new_text`), `remove`, or `move` (`moved_from`). \
                 Declarations are real (types, fields, signatures); each new body is a \
                 `// TODO(skeleton):` pseudo-code comment block and the language's \
                 not-implemented placeholder (`todo!()`, never a silent default); logic inside \
                 existing code is such a block at the exact spot. Write it to compile. Coqo \
                 writes it when the user approves it. Add `decisions` that are the user's, each on the \
                 elements it is about (`at`: a line of its code). Refer to criteria from \
                 set_acceptance_criteria by id in `criteria_refs`. Proposing writes nothing. \
                 The whole skeleton is checked: if \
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
            // What the tool took while it waited for the review; an agent
            // resumed from then may still send it.
            args.remove("wait");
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
            Ok(proposed(&s))
        })
    }
}

/// What the agent reads once its revision is up for review.
fn proposed(s: &Skeleton) -> ToolOutput {
    let n = s.elements.len();
    let d = s.decisions.len();
    let text = format!(
        "Proposed skeleton `{id}` revision {rev} \"{title}\": {n} element{es}, {d} \
         decision{ds}. The user reviews it in Coqo; write nothing of the change until they \
         approve it. {END_TURN}",
        id = s.id,
        rev = s.revision,
        title = s.title,
        es = if n == 1 { "" } else { "s" },
        ds = if d == 1 { "" } else { "s" },
    );
    let mut output = ToolOutput::json(json!({
        "id": s.id,
        "revision": s.revision,
        "state": s.state,
        "message": text,
    }));
    output.text = text;
    output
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
        // It never waits for the review, so it has no wait to ask for.
        assert!(schema["properties"].get("wait").is_none());
        assert!(schema["properties"].get("timeout_s").is_none());
        assert!(def.description.contains("without waiting for it"));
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
        // A skeleton is code (ADR 0054).
        for code in [
            "A skeleton is code",
            "`// TODO(skeleton):`",
            "never a silent default",
        ] {
            assert!(def.description.contains(code), "{code}");
        }
        assert!(!def.description.contains("flow"), "{}", def.description);
    }
}
