// SPDX-License-Identifier: Apache-2.0

//! `propose_skeleton`: the agent proposes the skeleton of a change before
//! it writes it, for the user to review (`skeletons/*`, PLAN §7.11, ADR
//! 0036).
//!
//! The arguments are the skeleton draft itself (`skeleton.schema.json`, also
//! the MCP resource [`SCHEMA_URI`]): a map with steps on Coqo's code graph
//! (ADR 0064). The agent names the existing symbols it changes and the new
//! ones it adds, with signatures, and describes the logic as steps; Coqo
//! computes the callers and callees. There is no proposed code. The daemon
//! checks all of it (shape, references, every path against the workspace,
//! every symbol against the index) and reports every problem at once with
//! its JSON path, so the bridge does not check the arguments first.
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
    self as skm, ApprovedSkeleton, BoxChange, BoxField, BoxOrigin, ComputedGraph,
    CreateSkeletonParams, Decision, FeedbackAction, GraphEnd, LinkKind, MapBox, SCHEMA_JSON,
    SCHEMA_URI, Skeleton, SkeletonState, SkeletonVerdict, Step, StepCall, Target,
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
        (_, Some(SkeletonVerdict::Approved)) => {
            lines.push(format!(
                "The user approved {name}. It is the contract for the change: implement it as \
                 approved below."
            ));
            if let Some(note) = o.and_then(|o| o.note.as_deref()) {
                lines.push(format!("The user's note:\n{note}"));
            }
            if let Some(record) = o.and_then(|o| o.approved.as_deref()) {
                lines.push(approved_text(s, record, ws));
            } else {
                lines.push(APPROVED_END.to_owned());
            }
            if let Some(mode) = o.and_then(|o| o.mode.as_deref()) {
                lines.push(format!(
                    "Coqo switched the session to `{mode}` mode for the build; do not call \
                     ExitPlanMode."
                ));
            }
            return lines.join("\n\n");
        }
        (_, Some(SkeletonVerdict::ChangesRequested)) => lines.push(format!(
            "The user sent {name} back with changes requested. Write nothing yet: revise the \
             skeleton as asked below and call propose_skeleton again (it becomes revision {}). \
             Keep every id that still names the same thing; give a new id only to something \
             new.",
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
    let answered = answers(&s.decisions);
    if !answered.is_empty() && s.state != SkeletonState::Proposed {
        lines.push(format!(
            "Decisions answered so far:\n{}",
            answered.join("\n")
        ));
    }
    if let Some(o) = o
        && o.verdict == SkeletonVerdict::ChangesRequested
        && !o.feedback.is_empty()
    {
        let items: Vec<String> = o
            .feedback
            .iter()
            .map(|f| {
                let now = match words(s, &f.target) {
                    Some(w) => format!(" (now: \u{201c}{w}\u{201d})"),
                    None => String::new(),
                };
                let what = match &f.action {
                    FeedbackAction::Comment { text } => format!("comment: {text}"),
                    FeedbackAction::Edit { text } => {
                        format!("edit, the user's words: \u{201c}{text}\u{201d}")
                    }
                    FeedbackAction::Remove => "remove it".to_owned(),
                };
                format!("- `{}` on {}{now}: {what}", f.id, f.target.describe())
            })
            .collect();
        lines.push(format!(
            "Feedback. Apply each item, and answer every one in `responses` (`feedback`: its \
             id, `outcome`: done, done_differently or declined, `note`: one line):\n{}",
            items.join("\n")
        ));
    }
    if s.boxes.is_empty() && s.state == SkeletonState::ChangesRequested {
        lines.push(
            "That revision was written by an older Coqo as code: propose the skeleton again as \
             a map (see coqo://schemas/skeleton.json)."
                .to_owned(),
        );
    }
    lines.join("\n\n")
}

/// How the approved record's text ends (ADR 0064 §6).
pub const APPROVED_END: &str = "Nothing was written. Write the code now. Keep each box's name, \
     place and signature. If the code needs another box, signature or call, propose a new \
     revision first.";

/// Each answered decision, as "- d1 (question): answer".
fn answers(decisions: &[Decision]) -> Vec<String> {
    decisions
        .iter()
        .filter_map(|d| {
            let a = d.answer.as_ref()?;
            let answer = match (&a.option, &a.text) {
                (Some(o), Some(t)) => format!("{o} ({t})"),
                (Some(o), None) => o.clone(),
                (None, Some(t)) => t.clone(),
                (None, None) => return None,
            };
            let at = match (&d.box_id, &d.step) {
                (Some(b), Some(st)) => format!(", step `{b}/{st}`"),
                (Some(b), None) => format!(", box `{b}`"),
                _ => String::new(),
            };
            Some(format!("- `{}` ({}{at}): {answer}", d.id, d.question))
        })
        .collect()
}

/// A step of `boxes`, by box and id.
fn step_of<'a>(boxes: &'a [MapBox], box_id: &str, step: &str) -> Option<&'a Step> {
    let b = boxes.iter().find(|b| b.id == box_id)?;
    b.body
        .all_steps()
        .into_iter()
        .map(|(_, at)| at.step)
        .find(|s| s.id == step)
}

/// The words a target has now in `s`, if it has words.
fn words(s: &Skeleton, t: &Target) -> Option<String> {
    if let Some(d) = &t.decision {
        return s
            .decisions
            .iter()
            .find(|x| &x.id == d)
            .map(|d| d.question.clone());
    }
    if let Some(l) = &t.link {
        let graph = s.shown_graph();
        return s.links.iter().find(|x| &x.id == l).map(|l| {
            format!(
                "{} \u{2192} {}",
                end_name(&s.boxes, graph, &l.from),
                end_name(&s.boxes, graph, &l.to)
            )
        });
    }
    let b = s.map_box(t.box_id.as_deref()?)?;
    if let Some(st) = &t.step {
        return step_of(&s.boxes, &b.id, st).map(|x| x.text.clone());
    }
    if let Some(p) = &t.part {
        return b
            .body
            .parts()
            .iter()
            .find(|x| &x.id == p)
            .map(|p| p.title.clone());
    }
    match t.field {
        Some(BoxField::Signature) => b.signature.clone(),
        _ => Some(b.note.clone()).filter(|n| !n.is_empty()),
    }
}

/// An end of a link in words.
fn end_name(boxes: &[MapBox], graph: Option<&ComputedGraph>, e: &GraphEnd) -> String {
    match e {
        GraphEnd::Box(id) => boxes
            .iter()
            .find(|b| &b.id == id)
            .map_or_else(|| id.clone(), MapBox::qualified),
        GraphEnd::Node(k) => graph
            .and_then(|g| g.node(k))
            .map_or_else(|| k.clone(), |n| n.symbol.qualified()),
    }
}

/// The approved record as the agent's instructions (ADR 0064 §6); also the
/// resource `coqo://skeletons/approved`.
pub fn approved_text(s: &Skeleton, r: &ApprovedSkeleton, ws: Option<&WorkspaceInfo>) -> String {
    let graph = Some(&r.graph);
    let mut out = vec![format!(
        "Approved skeleton `{}` revision {}: \u{201c}{}\u{201d}.",
        s.id, r.revision, s.title
    )];
    if !s.summary.is_empty() {
        out.push(s.summary.clone());
    }
    for b in &r.boxes {
        let (root, rel) = b.file();
        let path = ws.map_or_else(|| rel.to_owned(), |ws| absolute(ws, root, rel));
        let change = match (&b.origin, b.change) {
            (BoxOrigin::New { kind, new_file, .. }, _) => format!(
                "add a new {}{}",
                kind.as_str(),
                if *new_file { " in a new file" } else { "" }
            ),
            (_, BoxChange::Remove) => "remove it".to_owned(),
            _ => "change it".to_owned(),
        };
        let mut lines = vec![format!(
            "## Box `{}`: `{}` in {path} ({change})",
            b.id,
            b.qualified()
        )];
        if !b.note.is_empty() {
            lines.push(b.note.clone());
        }
        if let Some(sig) = &b.signature {
            lines.push(format!("Signature: `{sig}`"));
        }
        for m in &b.members {
            lines.push(format!("- member `{}`: {}", m.name, m.text));
        }
        let parts = b.body.parts();
        let numbered = b.body.numbered();
        let mut part_at = 0;
        for (number, step) in &numbered {
            // A part's heading before its first step.
            if let Some(p) = parts.get(part_at)
                && p.steps.first().is_some_and(|first| first.id == step.id)
            {
                lines.push(format!(
                    "Part `{}/{}`: {} ({})",
                    b.id, p.id, p.title, p.summary
                ));
                part_at += 1;
            }
            let depth = number.matches('.').count();
            let call = match &step.call {
                Some(StepCall::Link(l)) => r
                    .links
                    .iter()
                    .find(|x| &x.id == l)
                    .map(|l| {
                        format!(
                            " [calls `{}`, link `{}`]",
                            end_name(&r.boxes, graph, &l.to),
                            l.id
                        )
                    })
                    .unwrap_or_default(),
                Some(StepCall::Computed(k)) => format!(
                    " [keeps calling `{}`]",
                    end_name(&r.boxes, graph, &GraphEnd::Node(k.clone()))
                ),
                None => String::new(),
            };
            // Named with its box, as `skeleton_refs` names it: step ids
            // repeat across boxes.
            lines.push(format!(
                "{}{number}. {} (`{}/{}`){call}",
                "   ".repeat(depth),
                step.text,
                b.id,
                step.id
            ));
        }
        for f in &b.failures {
            lines.push(format!(
                "Failure `{}` at step `{}`: when {}, then {}",
                f.id, f.step, f.when, f.then
            ));
        }
        if let Some(d) = &b.data {
            if !d.reads.is_empty() {
                lines.push(format!("Reads: {}", d.reads.join(", ")));
            }
            if !d.writes.is_empty() {
                lines.push(format!("Writes: {}", d.writes.join(", ")));
            }
        }
        out.push(lines.join("\n"));
    }
    if !r.links.is_empty() {
        let links: Vec<String> = r
            .links
            .iter()
            .map(|l| {
                let verb = match l.kind {
                    LinkKind::Planned => "add the call",
                    LinkKind::Removed => "remove the call",
                };
                format!(
                    "- `{}`: {verb} {} \u{2192} {}",
                    l.id,
                    end_name(&r.boxes, graph, &l.from),
                    end_name(&r.boxes, graph, &l.to)
                )
            })
            .collect();
        out.push(format!("Links:\n{}", links.join("\n")));
    }
    let answered = answers(&r.decisions);
    if !answered.is_empty() {
        out.push(format!(
            "Decisions, as the user answered them:\n{}",
            answered.join("\n")
        ));
    }
    if !r.notes.is_empty() {
        let notes: Vec<String> = r
            .notes
            .iter()
            .map(|n| {
                format!(
                    "- `{}` on {}: {}",
                    n.id,
                    n.target.describe(),
                    n.action.text().unwrap_or_default()
                )
            })
            .collect();
        out.push(format!(
            "The user's notes, approved with: follow each, or say why not:\n{}",
            notes.join("\n")
        ));
    }
    if !r.edited.is_empty() {
        let applied = s
            .outcome
            .as_ref()
            .map(|o| o.feedback.as_slice())
            .unwrap_or_default();
        let edited: Vec<String> = r
            .edited
            .iter()
            .map(|t| {
                let removed = applied
                    .iter()
                    .any(|f| &f.target == t && f.action == FeedbackAction::Remove);
                if removed {
                    format!("- the user removed {}", t.describe())
                } else {
                    let now = words_in(r, t).unwrap_or_default();
                    format!("- the user rewrote {}: \u{201c}{now}\u{201d}", t.describe())
                }
            })
            .collect();
        out.push(format!("Written by the user:\n{}", edited.join("\n")));
    }
    out.push(APPROVED_END.to_owned());
    out.join("\n\n")
}

/// A target's words in the approved record.
fn words_in(r: &ApprovedSkeleton, t: &Target) -> Option<String> {
    if let Some(l) = &t.link {
        return r.links.iter().find(|x| &x.id == l).map(|l| {
            format!(
                "{} \u{2192} {}",
                end_name(&r.boxes, Some(&r.graph), &l.from),
                end_name(&r.boxes, Some(&r.graph), &l.to)
            )
        });
    }
    let b = r.boxes.iter().find(|b| Some(&b.id) == t.box_id.as_ref())?;
    if let Some(st) = &t.step {
        return step_of(&r.boxes, &b.id, st).map(|x| x.text.clone());
    }
    if let Some(p) = &t.part {
        return b
            .body
            .parts()
            .iter()
            .find(|x| &x.id == p)
            .map(|p| format!("{}: {}", p.title, p.summary));
    }
    match t.field {
        Some(BoxField::Signature) => b.signature.clone(),
        _ => Some(b.note.clone()),
    }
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
                 and feedback, comes to you as their next message. A skeleton is a map \
                 on Coqo's code graph, with no code but signatures. Call map_symbols first, \
                 on the code you will change: name symbols as it does. `boxes`: each \
                 existing symbol you change (`touches`: `path`, dotted `name`, `line` if the \
                 name is defined more than once; `change`: modify or remove; a `signature` \
                 only if it changes) or each new one (`new`: `path`, `container`, `name`, \
                 `kind`, and a `signature` for a function, method or field; `members` for a \
                 type; never the name of a symbol already in that container). Coqo computes \
                 who calls a touched symbol and what it calls: do not list those. `links`: \
                 only calls the change adds (`planned`) or removes (`removed`), from a box to \
                 a box or an existing `symbol`. A box's logic is `steps` (one line each, at \
                 most 7 at a level, branches nested at most 3 deep) or `parts` (at most 7, \
                 each with a title, a one-line summary and at most 7 steps); a step that \
                 makes a call names it (`call`: a link id, or `{{ \"symbol\": … }}` for a \
                 call its box already makes), and every planned link from a box with steps \
                 is named by one of them. `failures` sit at a step of their box. Add \
                 `decisions` that are the user's, each on a `box` (and a `step`), with no \
                 options or 2 to 6. Ids (`b1`, `s4`, `l2`, `d1`: lowercase letters, digits \
                 and `-`): box, link and decision ids are unique across the skeleton; part, \
                 step and failure ids are unique within their box, so every box may number \
                 its steps `s1`, `s2`, …; keep an id when its thing stays \
                 the same in the next revision. After feedback was sent back, answer every \
                 item in `responses` (done, done_differently or declined, with a line). \
                 Proposing writes nothing, and neither does approving: once approved, write \
                 the code keeping each box's name, place and signature, and if it needs \
                 another box, signature or call, propose a new revision first. When it is \
                 built, publish_walkthrough names the skeleton's boxes in `skeleton_refs` \
                 (`b1`, and a part or step with its box: `b1/s2`), and \
                 its result lists the drift from the skeleton: fix or explain each item. The \
                 whole skeleton is checked: if anything is wrong, nothing is proposed and \
                 every problem is listed with its JSON path, so fix them all and call it \
                 again. Proposing again (after changes were requested, or while one is under \
                 review) makes the next revision. The schema is also the resource \
                 {SCHEMA_URI}."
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
    let n = s.boxes.len();
    let steps: usize = s.boxes.iter().map(MapBox::step_count).sum();
    let d = s.decisions.len();
    let mut text = format!(
        "Proposed skeleton `{id}` revision {rev} \"{title}\": {n} box{es}, {steps} step{ss}, \
         {d} decision{ds}.",
        id = s.id,
        rev = s.revision,
        title = s.title,
        es = if n == 1 { "" } else { "es" },
        ss = if steps == 1 { "" } else { "s" },
        ds = if d == 1 { "" } else { "s" },
    );
    if let Some(g) = &s.proposed_graph {
        text.push_str(&format!(
            " Coqo computed {} caller{} and callee{} of the touched boxes.",
            g.nodes.len(),
            if g.nodes.len() == 1 { "" } else { "s" },
            if g.nodes.len() == 1 { "" } else { "s" },
        ));
    }
    if !s.warnings.is_empty() {
        text.push_str("\nWarnings (not refused; propose again if you want to change it):");
        for w in &s.warnings {
            text.push_str("\n- ");
            text.push_str(w);
        }
        text.push('\n');
    }
    text.push_str(&format!(
        " The user reviews it in Coqo; write nothing of the change until they approve it. \
         {END_TURN}"
    ));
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
        assert!(schema["$defs"]["BoxDraft"].is_object(), "{schema}");
        assert!(schema.get("$id").is_none());
        // It never waits for the review, so it has no wait to ask for.
        assert!(schema["properties"].get("wait").is_none());
        assert!(schema["properties"].get("timeout_s").is_none());
        assert!(def.description.contains("without waiting for it"));
        let required = schema["required"].as_array().unwrap();
        assert!(required.contains(&json!("boxes")));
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
        // A skeleton is a map (ADR 0064), and Codex has only this text.
        for map in [
            "A skeleton is a map",
            "no code but signatures",
            "Call map_symbols first",
            "at most 7 at a level",
            "never the name of a symbol already in that container",
            "every planned link from a box with steps is named by one of them",
            "lowercase letters, digits and `-`",
            "keep an id when its thing stays the same",
            "answer every item in `responses`",
            "neither does approving",
            "keeping each box's name, place and signature",
            "propose a new revision first",
            "`skeleton_refs`",
            "fix or explain each item",
        ] {
            assert!(def.description.contains(map), "{map}");
        }
        // Codex has no skill and no guide (ADR 0060): the server's
        // instructions carry the form's rules too.
        for rule in [
            "Call map_symbols first",
            "keeping each box's name, place and signature, or propose a new revision first",
            "skeleton_refs",
            "fix or explain each drift item",
        ] {
            assert!(crate::server::INSTRUCTIONS.contains(rule), "{rule}");
        }
        assert!(
            !def.description.contains("TODO(skeleton)"),
            "{}",
            def.description
        );
    }
}
