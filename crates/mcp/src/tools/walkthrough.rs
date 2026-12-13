// SPDX-License-Identifier: Apache-2.0

//! `publish_walkthrough`: the agent publishes a code walkthrough of its
//! change (`walkthroughs/create`, PLAN §7.6, ADR 0020).
//!
//! The arguments are the walkthrough draft itself (`walkthrough.schema.json`,
//! also the MCP resource [`SCHEMA_URI`]). The daemon checks all of it (the
//! shape, references, every anchor against its file, the scope's git
//! revisions) and reports every problem at once with its JSON path, so the
//! bridge does not check the arguments first: its schema check would stop
//! at the first few.
//!
//! The daemon also checks coverage (#99): every changed hunk of the scope
//! must be in a step's anchors or in `trivial_hunks`. A published
//! walkthrough that leaves hunks uncovered says so first thing in the
//! result, with each hunk, so the agent can explain them and publish again
//! (`require_coverage` refuses it instead). Publishing again with the same
//! title and scope (or `replaces` naming it) replaces the walkthrough in
//! place (#253), so the reader sees one, the latest.

use coqo_protocol::ProtocolError;
use coqo_protocol::methods::codes;
use coqo_protocol::methods::skeletons::{DriftKind, DriftReport};
use coqo_protocol::methods::walkthroughs::{
    self as wtm, CreateParams, SCHEMA_JSON, SCHEMA_URI, StorageMode, Walkthrough,
    WalkthroughCoverage,
};
use serde_json::{Map, Value, json};

use crate::registry::{BoxFuture, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// `publish_walkthrough`.
#[derive(Debug)]
pub struct PublishWalkthroughTool;

/// The tool's input schema: the committed walkthrough schema, which is
/// self-contained (`$defs`).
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

/// Most uncovered hunks spelled out in the result.
const RESULT_UNCOVERED: usize = 30;

/// The coverage, for the agent: the uncovered hunks first and in full,
/// and how to publish `id` again.
fn coverage_text(c: &WalkthroughCoverage, id: &str) -> String {
    if let Some(why) = &c.unavailable {
        return format!("Coverage was not checked: {why}.");
    }
    let n = c.uncovered_count();
    let counts = format!(
        "{} of {} changed hunk{} covered ({} by steps, {} trivial)",
        c.covered + c.trivial,
        c.total,
        if c.total == 1 { "" } else { "s" },
        c.covered,
        c.trivial,
    );
    if n == 0 {
        return format!("Coverage: {counts}: every changed hunk is explained.");
    }
    let mut text = format!(
        "COVERAGE INCOMPLETE: {counts}. {n} hunk{} {} not explained by any step and not in trivial_hunks, and the user sees {} flagged:",
        if n == 1 { "" } else { "s" },
        if n == 1 { "is" } else { "are" },
        if n == 1 { "it" } else { "them" },
    );
    for h in c.uncovered.iter().take(RESULT_UNCOVERED) {
        text.push_str(&format!("\n- {} ({})", h.location(), h.change()));
        for line in h.excerpt.lines() {
            text.push_str(&format!("\n    {line}"));
        }
    }
    let listed = c.uncovered.len().min(RESULT_UNCOVERED);
    if (n as usize) > listed {
        text.push_str(&format!("\n- … and {} more", n as usize - listed));
    }
    text.push_str(&format!(
        "\nAdd each to a step's anchors (a new step, or an existing step's anchors) or to trivial_hunks with a reason, and call publish_walkthrough again with the same title and scope (or with `\"replaces\": \"{id}\"`): it replaces this walkthrough in place, so the user sees one, and keeps their progress on the steps you leave unchanged."
    ));
    text
}

/// Most drift items and uncovered steps spelled out in the result.
const RESULT_DRIFT: usize = 30;

/// The drift report, for the agent (ADR 0064 §8): `DRIFT: n items` with
/// each item's id and line, then the approved steps no walkthrough step
/// covers, and what to do. Flagged, never refused.
pub fn drift_text(r: &DriftReport) -> String {
    let skeleton = format!(
        "the approved skeleton `{}` (revision {})",
        r.skeleton, r.revision
    );
    if let Some(why) = &r.unavailable {
        return format!("Drift against {skeleton} was not checked: {why}.");
    }
    if r.is_clean() {
        return format!(
            "Drift: none. The code matches {skeleton}, and a walkthrough step covers every approved step."
        );
    }
    let plural = |n: usize, one: &str, many: &str| {
        if n == 1 {
            format!("{n} {one}")
        } else {
            format!("{n} {many}")
        }
    };
    let mut parts = Vec::new();
    if !r.items.is_empty() {
        let mut counts = vec![
            plural(r.differs(), "differs", "differ"),
            format!("{} can't be confirmed", r.cant_confirm()),
        ];
        if r.explained() > 0 {
            counts.push(format!("{} explained", r.explained()));
        }
        let mut text = format!(
            "DRIFT: {} against {skeleton} ({}). The user sees each one, flagged, not blocked. For each, fix the code, or leave it and explain why in one line in `drift_notes` ({{\"item\": \"<id>\", \"text\": \"…\"}}), then publish again:",
            plural(r.items.len(), "item", "items"),
            counts.join(", "),
        );
        for i in r.items.iter().take(RESULT_DRIFT) {
            text.push_str(&format!("\n- `{}` {}: {}", i.id, i.kind.as_str(), i.line()));
            if let (Some(want), Some(have)) = (&i.expected, &i.actual)
                && i.kind == DriftKind::SignatureChanged
            {
                text.push_str(&format!("\n    approved: {want}\n    in code:  {have}"));
            }
        }
        if r.items.len() > RESULT_DRIFT {
            text.push_str(&format!("\n- … and {} more", r.items.len() - RESULT_DRIFT));
        }
        parts.push(text);
    }
    if !r.uncovered.is_empty() {
        let listed: Vec<String> = r
            .uncovered
            .iter()
            .take(RESULT_DRIFT)
            .map(|t| match (&t.step, &t.box_id) {
                (Some(s), Some(b)) => format!("`{b}/{s}`"),
                _ => format!("`{}`", t.id()),
            })
            .collect();
        let more = r.uncovered.len().saturating_sub(RESULT_DRIFT);
        parts.push(format!(
            "UNCOVERED STEPS: {} of {skeleton} no walkthrough step covers: {}{}. Name each in `skeleton_refs` of a step anchored inside the definition its box became (`b1` covers a box's steps, `b1/p1` a part's, `b1/s2` one step: name a part or step with its box).",
            plural(r.uncovered.len(), "approved step", "approved steps"),
            listed.join(", "),
            if more > 0 { format!(" and {more} more") } else { String::new() },
        ));
    }
    parts.join("\n")
}

/// What the agent reads back.
fn published(w: &Walkthrough) -> String {
    let incomplete = w
        .coverage
        .as_ref()
        .filter(|c| c.unavailable.is_none() && c.uncovered_count() > 0);
    let mut text = String::new();
    if let Some(c) = incomplete {
        // First, so it is not missed.
        text.push_str(&coverage_text(c, &w.id.0));
        text.push_str("\n\n");
    }
    // Then the drift, so it is not missed either.
    let drift = w.drift.as_ref().filter(|d| !d.is_clean());
    if let Some(d) = drift {
        text.push_str(&drift_text(d));
        text.push_str("\n\n");
    }
    let steps = format!(
        "{} step{}",
        w.steps.len(),
        if w.steps.len() == 1 { "" } else { "s" }
    );
    if w.revision > 0 {
        text.push_str(&format!(
            "Updated walkthrough `{}` \"{}\" in place: {steps}. It replaces the one you published before (the user's progress is kept on unchanged steps); the chat says it was updated.",
            w.id, w.title,
        ));
    } else {
        text.push_str(&format!(
            "Published walkthrough `{}` \"{}\": {steps}. The user can replay it in Coqo; the chat shows a card for it.",
            w.id, w.title,
        ));
    }
    match (&w.storage.mode, &w.storage.path, &w.storage.error) {
        (StorageMode::Committed, _, Some(e)) => text.push_str(&format!(
            " This workspace commits walkthroughs, but the file could not be written ({e}); it is kept in Coqo only."
        )),
        (StorageMode::Committed, Some(path), None) => text.push_str(&format!(
            " Also written to {path} in the repository for the user to commit (do not commit it yourself unless asked)."
        )),
        (StorageMode::Pr, _, Some(e)) => text.push_str(&format!(
            " This workspace attaches walkthroughs to pull requests, but the comment could not be posted ({e}); it is kept in Coqo only."
        )),
        (StorageMode::Pr, Some(url), None) => text.push_str(&format!(
            " Also posted as a comment on the pull request ({url}); publishing it again updates that comment."
        )),
        _ if w.storage.pending_pr.is_some() => text.push_str(
            " This workspace attaches walkthroughs to pull requests; the user is asked in Coqo before the first one is posted.",
        ),
        _ => {}
    }
    if let Some(c) = w.coverage.as_ref().filter(|_| incomplete.is_none()) {
        text.push(' ');
        text.push_str(&coverage_text(c, &w.id.0));
    }
    if let Some(d) = w.drift.as_ref().filter(|d| d.is_clean()) {
        text.push(' ');
        text.push_str(&drift_text(d));
    }
    text
}

fn structured(w: &Walkthrough) -> Value {
    json!({
        "id": w.id.0,
        "title": w.title,
        "steps": w.steps.len(),
        "revision": w.revision,
        "storage": w.storage.mode,
        "path": w.storage.path,
        "baseCommit": w.scope.base_commit,
        "coverage": w.coverage,
        "drift": w.drift,
    })
}

impl Tool for PublishWalkthroughTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "publish_walkthrough",
            format!(
                "Publish a code walkthrough of the change you just made, so the user can replay \
                 it in Coqo step by step. Call it when you have finished a change (code written, \
                 tests run) and before you tell the user it is done; not for a question or a \
                 one-line fix. Order the steps the way a reader should follow the code: entry \
                 point, then flow, data model, logic, edge cases, tests. Anchor each step to the \
                 lines it explains as they are now (re-read the file first; add `text` with a \
                 line of the code to catch stale line numbers), and say what the code does, why \
                 it is done this way, and its risks. List hunks that need no \
                 explanation (formatting, imports) in `trivial_hunks`. The whole walkthrough is \
                 checked: if anything is wrong, nothing is published and every problem is listed \
                 with its JSON path, so fix them all and call it again. Coqo also diffs the scope \
                 and checks that every changed hunk is in a step's anchors or in `trivial_hunks`; \
                 the result lists any hunk that is not (set `require_coverage` to refuse the \
                 walkthrough instead), so explain those and publish again: a walkthrough with the \
                 same title and scope as one this session published (or `replaces` naming its id) \
                 replaces it in place. After building an approved skeleton, name in each step's \
                 `skeleton_refs` the skeleton's boxes, parts or steps it explains (a box as `b1`, \
                 a part or step with its box as `b1/s2`), anchored inside \
                 the definitions they became: Coqo compares the code with the approved skeleton \
                 and the result leads with `DRIFT: n items` (what differs, what it can't confirm) \
                 and any approved step no step covers. Nothing is refused: fix the code, or \
                 explain each item you leave in one line in `drift_notes`, and publish again. The \
                 schema is also the resource {SCHEMA_URI}."
            ),
        )
        .with_title("Publish walkthrough")
        .with_schema(schema())
        .checks_own_arguments()
    }

    fn call<'a>(
        &'a self,
        cx: &'a ToolContext,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let params = CreateParams {
                workspace: cx.workspace().clone(),
                session: cx.session().to_owned(),
                walkthrough: Value::Object(args),
            };
            match cx.daemon().request::<wtm::Create>(params).await {
                Ok(w) => {
                    let mut output = ToolOutput::json(structured(&w));
                    output.text = published(&w);
                    Ok(output)
                }
                // The message lists every problem already, without the code.
                Err(ProtocolError::Rpc(e)) if e.code == codes::INVALID_WALKTHROUGH => {
                    Err(ToolError::Failed(e.message))
                }
                Err(e) => Err(e.into()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_schema_is_the_drafts() {
        let def = PublishWalkthroughTool.definition();
        assert!(def.checks_own_arguments);
        let schema = Value::Object(def.input_schema);
        assert_eq!(schema["type"], "object");
        assert!(schema["$defs"]["StepDraft"].is_object(), "{schema}");
        assert!(schema.get("$id").is_none());
        let required = schema["required"].as_array().unwrap();
        assert!(required.contains(&json!("steps")));
        assert!(
            def.description
                .contains("before you tell the user it is done")
        );
        assert!(def.description.contains(SCHEMA_URI));
        assert!(def.description.contains("require_coverage"));
    }

    fn walkthrough(coverage: Option<WalkthroughCoverage>) -> Walkthrough {
        serde_json::from_value(json!({
            "id": "circle-area-0a1b2c3d",
            "workspace": "ws",
            "title": "Circle area",
            "summary": "s",
            "scope": { "kind": "worktree", "root": 0 },
            "steps": [],
            "coverage": coverage,
            "createdBy": { "session": "s", "agent": "fake" },
            "createdAt": 1,
        }))
        .unwrap()
    }

    #[test]
    fn uncovered_hunks_lead_the_result() {
        let coverage: WalkthroughCoverage = serde_json::from_value(json!({
            "total": 3, "covered": 1, "trivial": 0,
            "uncovered": [{
                "root": 0, "path": "src/main.rs",
                "newRange": { "start": 9, "end": 11 },
                "added": 3, "removed": 0, "excerpt": "+fn perimeter() {\n+    2.0",
            }, {
                "root": 0, "path": "old.rs",
                "newRange": { "start": 0, "end": 0 },
                "oldRange": { "start": 0, "end": 4 },
                "added": 0, "removed": 5, "wholeFile": "deleted", "excerpt": "-fn old() {}",
            }],
        }))
        .unwrap();
        let text = published(&walkthrough(Some(coverage)));
        assert!(
            text.starts_with("COVERAGE INCOMPLETE: 1 of 3 changed hunks covered (1 by steps, 0 trivial). 2 hunks are not explained"),
            "{text}"
        );
        assert!(
            text.contains("\n- src/main.rs:10-12 (+3)\n    +fn perimeter() {\n    +    2.0"),
            "{text}"
        );
        assert!(
            text.contains("\n- old.rs (file deleted)\n    -fn old() {}"),
            "{text}"
        );
        assert!(text.contains("call publish_walkthrough again with the same title and scope (or with `\"replaces\": \"circle-area-0a1b2c3d\"`): it replaces this walkthrough in place"), "{text}");
        assert!(
            text.contains("\n\nPublished walkthrough `circle-area-0a1b2c3d`"),
            "{text}"
        );

        let full = WalkthroughCoverage {
            total: 2,
            covered: 1,
            trivial: 1,
            ..Default::default()
        };
        let text = published(&walkthrough(Some(full.clone())));
        assert!(text.starts_with("Published walkthrough"), "{text}");
        let mut again = walkthrough(Some(full));
        again.revision = 1;
        assert!(
            published(&again).starts_with("Updated walkthrough `circle-area-0a1b2c3d` \"Circle area\" in place: 0 steps. It replaces the one you published before"),
            "{}",
            published(&again)
        );
        assert!(text.ends_with("Coverage: 2 of 2 changed hunks covered (1 by steps, 1 trivial): every changed hunk is explained."), "{text}");
        let text = published(&walkthrough(Some(WalkthroughCoverage::unavailable(
            "root 0 is not a git repository",
        ))));
        assert!(
            text.ends_with("Coverage was not checked: root 0 is not a git repository."),
            "{text}"
        );
    }

    fn drifted(drift: Value) -> Walkthrough {
        let mut w = walkthrough(None);
        w.drift = Some(serde_json::from_value(drift).unwrap());
        w
    }

    fn report(items: Value, uncovered: Value) -> Value {
        json!({
            "skeleton": "partial-refunds-1a2b3c4d", "revision": 2,
            "scope": { "kind": "worktree", "root": 0 },
            "computedAt": 1, "items": items, "uncovered": uncovered,
        })
    }

    #[test]
    fn drift_leads_the_result_with_each_item_and_the_uncovered_steps() {
        let w = drifted(report(
            json!([{
                "id": "d0a1b2c3d", "kind": "link_unplanned", "certainty": "differs",
                "text": "Box `b1` (`refund`) calls `check`, which it did not call before and no link planned.",
            }, {
                "id": "d11111111", "kind": "signature_changed", "certainty": "differs",
                "expected": "fn f(a: u64)", "actual": "fn f(a: u32)",
                "text": "Box `b2` (`f`) has another signature than the approved one.",
                "explanation": "u32 is what the ledger takes",
            }, {
                "id": "d22222222", "kind": "link_missing", "certainty": "cant_confirm",
                "text": "Planned link `l1` `refund` \u{2192} `post` is not in the code.",
                "reason": "`refund` names `post`, but the index could not tie a call to it, and no language server was ready",
            }]),
            json!([{ "box": "b1", "step": "s4" }]),
        ));
        let text = published(&w);
        assert!(
            text.starts_with("DRIFT: 3 items against the approved skeleton `partial-refunds-1a2b3c4d` (revision 2) (2 differ, 1 can't be confirmed, 1 explained). The user sees each one, flagged, not blocked."),
            "{text}"
        );
        assert!(
            text.contains("\n- `d0a1b2c3d` link_unplanned: Box `b1` (`refund`) calls `check`"),
            "{text}"
        );
        assert!(
            text.contains("\n- `d11111111` signature_changed: Box `b2` (`f`) has another signature than the approved one. Explained: u32 is what the ledger takes\n    approved: fn f(a: u64)\n    in code:  fn f(a: u32)"),
            "{text}"
        );
        assert!(text.contains("is not in the code. Can't confirm: `refund` names `post`, but the index could not tie a call to it, and no language server was ready."), "{text}");
        assert!(
            text.contains("\nUNCOVERED STEPS: 1 approved step of the approved skeleton `partial-refunds-1a2b3c4d` (revision 2) no walkthrough step covers: `b1/s4`."),
            "{text}"
        );
        assert!(
            text.contains("\n\nPublished walkthrough `circle-area-0a1b2c3d`"),
            "{text}"
        );

        // After the coverage guard's lines, when those lead.
        let mut w = w;
        w.coverage = Some(
            serde_json::from_value(json!({
                "total": 1, "covered": 0, "trivial": 0,
                "uncovered": [{ "root": 0, "path": "a.rs", "newRange": { "start": 0, "end": 0 },
                    "added": 1, "removed": 0, "excerpt": "+x" }],
            }))
            .unwrap(),
        );
        let text = published(&w);
        let coverage = text.find("COVERAGE INCOMPLETE").unwrap();
        let drift = text.find("\n\nDRIFT: 3 items").unwrap();
        assert!(coverage == 0 && drift > coverage, "{text}");
    }

    #[test]
    fn no_drift_is_said_at_the_end() {
        let text = published(&drifted(report(json!([]), json!([]))));
        assert!(text.starts_with("Published walkthrough"), "{text}");
        assert!(
            text.ends_with("Drift: none. The code matches the approved skeleton `partial-refunds-1a2b3c4d` (revision 2), and a walkthrough step covers every approved step."),
            "{text}"
        );
    }
}
