// SPDX-License-Identifier: Apache-2.0

//! Checking a skeleton draft: every problem at once, each with its JSON
//! path and what to do about it, for the agent to fix in one go (as the
//! walkthrough's checks, ADR 0020, whose helpers this uses).
//!
//! Two passes here, both pure:
//!
//! 1. [`parse`]: the draft's shape (`skeleton.schema.json`) from raw JSON,
//!    so one bad field does not hide the rest. Unknown fields are named
//!    with the field they probably meant, fields Coqo fills in are refused
//!    as such.
//! 2. [`check`]: what the schema cannot say: unique and well-formed ids, a
//!    `shape` element with a shape and a `flow` element with a flow, what
//!    each change needs (`moved_from`; no `modify`: that is a flow), flow
//!    steps inside their anchor and in the order the code runs, decisions'
//!    options and `element_refs`, and `criteria_refs` naming the session's
//!    criteria. A skeleton is text only (#753): a `stub` is refused.
//!
//! The service adds what needs the workspace: paths inside it, targets
//! that exist (or do not, for `add` and a move's destination), and flow
//! anchors against the files as they are now.

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::agents::AcceptanceCriterion;
use coqo_protocol::methods::questions::MAX_ANCHOR_LINES;
use coqo_protocol::methods::skeletons::{
    DecisionDraft, ElementDraft, ElementKind, FlowAnchorDraft, FlowDraft, FlowStepDraft,
    MAX_DECISIONS, MAX_DETAIL, MAX_ELEMENTS, MAX_FLOW_STEPS, MAX_ID, MAX_LINE, MAX_OPTIONS,
    MAX_SHAPE_STEPS, MAX_TEXT, MAX_TITLE, ShapeChange, ShapeDraft, ShapeStepDraft, SkeletonDraft,
    SkeletonProblem,
};
use serde_json::Value;

use crate::walkthroughs::validate::{Obj, Problems, choice, index, key};

/// Fields Coqo fills in; an agent that sends them is told to leave them
/// out.
const FILLED: &[&str] = &[
    "id",
    "revision",
    "state",
    "workspace",
    "created_by",
    "created_at",
    "review",
    "outcome",
    "session_mode",
];

/// The top-level fields of a draft.
const FIELDS: &[&str] = &["title", "summary", "criteria_refs", "elements", "decisions"];

/// What parsing could not make sense of, so the later passes do not
/// report it again.
#[derive(Debug, Default)]
pub(crate) struct Broken {
    /// Elements whose `kind` is wrong.
    pub kind: HashSet<usize>,
    /// Elements whose `shape` has problems of its own.
    pub shape: HashSet<usize>,
    /// Elements whose `flow` has problems of its own.
    pub flow: HashSet<usize>,
}

/// The draft's problems as the protocol reports them.
pub(crate) fn problems(pr: Problems) -> Vec<SkeletonProblem> {
    pr.0.into_iter()
        .map(|p| SkeletonProblem {
            path: p.path,
            message: p.message,
        })
        .collect()
}

/// The changes a proposal may make to a file: `modify` is only in
/// revisions from before skeletons were text only (#753).
fn changes() -> Vec<(&'static str, ShapeChange)> {
    ShapeChange::ALL
        .iter()
        .filter(|c| **c != ShapeChange::Modify)
        .map(|c| (c.as_str(), *c))
        .collect()
}

/// What `modify` is now.
const MODIFY: &str = "`modify` is not a shape change: say what changes in an existing file with a `flow` element anchored on the code it goes into (a new public name or signature is a step there)";

/// Pass 1: the draft's shape. Fields that are wrong get placeholders so
/// the other passes can go on; [`Broken`] says which.
pub(crate) fn parse(v: &Value, pr: &mut Problems) -> (SkeletonDraft, Broken) {
    let mut draft = SkeletonDraft {
        title: String::new(),
        summary: String::new(),
        criteria_refs: Vec::new(),
        elements: Vec::new(),
        decisions: Vec::new(),
    };
    let mut broken = Broken::default();
    let allowed: Vec<&str> = FIELDS.iter().chain(FILLED).copied().collect();
    let Some(top) = Obj::new(v, "", "a skeleton", &allowed, &[], pr) else {
        return (draft, broken);
    };
    if let Value::Object(map) = v {
        for name in FILLED.iter().filter(|f| map.contains_key(**f)) {
            let hint = if matches!(*name, "id" | "revision") {
                "is filled in by Coqo; leave it out (each proposal in this session is the next revision of its skeleton)"
            } else {
                "is filled in by Coqo; leave it out"
            };
            pr.add(*name, hint);
        }
    }
    draft.title = top.text("title", MAX_TITLE, true, pr);
    draft.summary = top.text("summary", MAX_TEXT, false, pr);
    draft.criteria_refs = top.strings("criteria_refs", pr);
    if let Some(items) = top.array("elements", true, pr) {
        if items.is_empty() {
            pr.add(
                "elements",
                "is empty; a skeleton needs at least one element (a flow of steps, or a file with its steps)",
            );
        }
        if items.len() > MAX_ELEMENTS {
            pr.add(
                "elements",
                format!(
                    "has {} elements; at most {MAX_ELEMENTS}: a skeleton this large is a reason to split the task",
                    items.len()
                ),
            );
        }
        for (i, v) in items.iter().enumerate() {
            draft
                .elements
                .push(parse_element(v, i, &index("elements", i), &mut broken, pr));
        }
    }
    if let Some(items) = top.array("decisions", false, pr) {
        if items.len() > MAX_DECISIONS {
            pr.add(
                "decisions",
                format!("has {} decisions; at most {MAX_DECISIONS}", items.len()),
            );
        }
        draft.decisions = items
            .iter()
            .enumerate()
            .map(|(i, v)| parse_decision(v, &index("decisions", i), pr))
            .collect();
    }
    (draft, broken)
}

/// A one-line text: trimmed, not empty, one line, at most [`MAX_LINE`]
/// characters.
fn line(o: &Obj<'_>, name: &str, pr: &mut Problems) -> String {
    let text = o.text(name, MAX_LINE, true, pr);
    if text.contains('\n') {
        pr.add(
            o.at(name),
            "must be one line; put the longer explanation in `detail`",
        );
    }
    text
}

/// A step's optional `detail`: trimmed, at most [`MAX_DETAIL`] bytes;
/// empty is none.
fn detail(o: &Obj<'_>, pr: &mut Problems) -> Option<String> {
    let text = o.string("detail", false, pr)?.trim().to_owned();
    if text.len() > MAX_DETAIL {
        pr.add(
            o.at("detail"),
            format!(
                "is {} bytes; keep it to {MAX_DETAIL} or fewer: a few short paragraphs",
                text.len()
            ),
        );
    }
    (!text.is_empty()).then_some(text)
}

/// The steps array of a shape or a flow at `at`, each with the fields in
/// `fields`, parsed by `step`.
fn steps<T>(
    o: &Obj<'_>,
    max: usize,
    what: &str,
    fields: &[&str],
    pr: &mut Problems,
    mut step: impl FnMut(&Obj<'_>, &mut Problems) -> T,
) -> Vec<T> {
    let mut out = Vec::new();
    let Some(items) = o.array("steps", true, pr) else {
        return out;
    };
    let at = o.at("steps");
    if items.is_empty() {
        pr.add(&at, format!("is empty; {what} has at least one step"));
    }
    if items.len() > max {
        pr.add(
            &at,
            format!(
                "has {} steps; at most {max} (steps are what the user could disagree with, not details)",
                items.len()
            ),
        );
    }
    for (k, v) in items.iter().enumerate() {
        let path = index(&at, k);
        if let Some(s) = Obj::new(v, &path, "a step", fields, &[], pr) {
            out.push(step(&s, pr));
        }
    }
    out
}

fn step_id(s: &Obj<'_>, pr: &mut Problems) -> String {
    s.string("id", true, pr)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

fn parse_element(
    v: &Value,
    i: usize,
    path: &str,
    broken: &mut Broken,
    pr: &mut Problems,
) -> ElementDraft {
    let mut element = ElementDraft {
        id: String::new(),
        role: String::new(),
        kind: ElementKind::Shape,
        shape: None,
        flow: None,
    };
    let Some(o) = Obj::new(
        v,
        path,
        "an element",
        &["id", "role", "kind", "shape", "flow"],
        &[],
        pr,
    ) else {
        broken.kind.insert(i);
        broken.shape.insert(i);
        broken.flow.insert(i);
        return element;
    };
    element.id = o
        .string("id", true, pr)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    element.role = line(&o, "role", pr);
    let kinds = [("shape", ElementKind::Shape), ("flow", ElementKind::Flow)];
    match choice(o.get("kind"), &o.at("kind"), "an element kind", &kinds, pr) {
        Some(kind) => element.kind = kind,
        None => {
            broken.kind.insert(i);
            if o.get("flow").is_some() {
                element.kind = ElementKind::Flow;
            }
        }
    }
    if let Some(v) = o.get("shape") {
        let before = pr.0.len();
        element.shape = parse_shape(v, &o.at("shape"), pr);
        if pr.0.len() > before {
            broken.shape.insert(i);
        }
    }
    if let Some(v) = o.get("flow") {
        let before = pr.0.len();
        element.flow = parse_flow(v, &o.at("flow"), pr);
        if pr.0.len() > before {
            broken.flow.insert(i);
        }
    }
    element
}

fn parse_shape(v: &Value, path: &str, pr: &mut Problems) -> Option<ShapeDraft> {
    let o = Obj::new(
        v,
        path,
        "a shape",
        &["path", "root", "change", "moved_from", "stub", "steps"],
        &[],
        pr,
    )?;
    let file = o
        .string("path", true, pr)
        .map(str::trim)
        .unwrap_or_default();
    if o.get("path").is_some() && file.is_empty() {
        pr.add(o.at("path"), "is empty");
    }
    let root = o.root(pr);
    let change = if o.get("change").and_then(Value::as_str) == Some("modify") {
        pr.add(o.at("change"), MODIFY);
        None
    } else {
        choice(o.get("change"), &o.at("change"), "a change", &changes(), pr)
    };
    let moved_from = o
        .string("moved_from", false, pr)
        .map(|s| s.trim().to_owned());
    if moved_from.as_deref() == Some("") {
        pr.add(o.at("moved_from"), "is empty");
    }
    if o.get("stub").is_some() {
        pr.add(
            o.at("stub"),
            "a skeleton is text only, with no code: leave the stub out and say what the file holds in `steps`, each public name and signature in words",
        );
    }
    let steps = steps(
        &o,
        MAX_SHAPE_STEPS,
        "a shape element",
        &["id", "text", "detail"],
        pr,
        |s, pr| ShapeStepDraft {
            id: step_id(s, pr),
            text: line(s, "text", pr),
            detail: detail(s, pr),
        },
    );
    Some(ShapeDraft {
        path: file.to_owned(),
        root,
        change: change.unwrap_or(ShapeChange::Add),
        moved_from: moved_from.filter(|m| !m.is_empty()),
        steps,
    })
}

fn parse_flow(v: &Value, path: &str, pr: &mut Problems) -> Option<FlowDraft> {
    let o = Obj::new(v, path, "a flow", &["anchor", "steps"], &[], pr)?;
    let anchor = match o.get("anchor") {
        None => {
            pr.add(
                o.at("anchor"),
                "is required: the existing code the logic goes into ({\"path\", \"start_line\", \"end_line\", \"text\"})",
            );
            None
        }
        Some(v) => parse_anchor(v, &o.at("anchor"), pr),
    };
    let steps = steps(
        &o,
        MAX_FLOW_STEPS,
        "a flow element",
        &["id", "text", "detail", "after_line"],
        pr,
        |s, pr| FlowStepDraft {
            id: step_id(s, pr),
            text: line(s, "text", pr),
            detail: detail(s, pr),
            after_line: s.integer("after_line", 1, pr),
        },
    );
    Some(FlowDraft {
        anchor: anchor?,
        steps,
    })
}

fn parse_anchor(v: &Value, path: &str, pr: &mut Problems) -> Option<FlowAnchorDraft> {
    let o = Obj::new(
        v,
        path,
        "an anchor",
        &["path", "root", "start_line", "end_line", "text"],
        &[],
        pr,
    )?;
    let file = o
        .string("path", true, pr)
        .map(str::trim)
        .unwrap_or_default();
    if o.get("path").is_some() && file.is_empty() {
        pr.add(o.at("path"), "is empty");
    }
    let root = o.root(pr);
    let start = o.integer("start_line", 1, pr);
    if start.is_none() && o.get("start_line").is_none() {
        pr.add(o.at("start_line"), "is required (1-based)");
    }
    let end = o.integer("end_line", 1, pr);
    if let (Some(start), Some(end)) = (start, end) {
        if end < start {
            pr.add(
                o.at("end_line"),
                format!("{end} is before start_line {start}"),
            );
        } else if end - start >= MAX_ANCHOR_LINES {
            pr.add(
                path,
                format!(
                    "spans {} lines; anchor at most {MAX_ANCHOR_LINES} (the function the logic goes into)",
                    end - start + 1
                ),
            );
        }
    }
    let text = o
        .string("text", false, pr)
        .map(str::to_owned)
        .filter(|t| !t.trim().is_empty());
    Some(FlowAnchorDraft {
        path: file.to_owned(),
        root,
        start_line: start.unwrap_or(1),
        end_line: end,
        text,
    })
}

fn parse_decision(v: &Value, path: &str, pr: &mut Problems) -> DecisionDraft {
    let mut decision = DecisionDraft {
        id: String::new(),
        question: String::new(),
        options: Vec::new(),
        element_refs: Vec::new(),
    };
    let Some(o) = Obj::new(
        v,
        path,
        "a decision",
        &["id", "question", "options", "element_refs"],
        &[],
        pr,
    ) else {
        return decision;
    };
    decision.id = o
        .string("id", true, pr)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    decision.question = o.text("question", MAX_TEXT, false, pr);
    decision.options = o.strings("options", pr);
    if o.get("element_refs").is_none() {
        pr.add(
            o.at("element_refs"),
            "is required: the elements (ids) the decision is about",
        );
    }
    decision.element_refs = o.strings("element_refs", pr);
    decision
}

pub(crate) fn valid_id(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.chars().count())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Checks `id` at `path` is well formed and not taken in `ids`.
fn unique<'a>(
    ids: &mut HashMap<&'a str, String>,
    id: &'a str,
    path: String,
    what: &str,
    example: &str,
    pr: &mut Problems,
) {
    if id.is_empty() {
        return;
    }
    if !valid_id(id) {
        pr.add(
            path,
            format!(
                "`{id}` is not a valid {what} id: use 1 to {MAX_ID} letters, digits, `.`, `_` or `-` (e.g. `{example}`)"
            ),
        );
        return;
    }
    if let Some(first) = ids.get(id) {
        pr.add(
            path,
            format!("`{id}` is also the id of {first}; {what} ids must be unique"),
        );
        return;
    }
    ids.insert(id, path.trim_end_matches(".id").to_owned());
}

/// Pass 2: what the schema cannot say. `session` is the proposing
/// session's acceptance criteria.
pub(crate) fn check(
    draft: &SkeletonDraft,
    broken: &Broken,
    session: &[AcceptanceCriterion],
    pr: &mut Problems,
) {
    // Ids: elements, steps (across the skeleton) and decisions.
    let mut elements = HashMap::new();
    let mut steps = HashMap::new();
    for (i, e) in draft.elements.iter().enumerate() {
        let at = index("elements", i);
        unique(
            &mut elements,
            &e.id,
            key(&at, "id"),
            "element",
            &format!("e{}", i + 1),
            pr,
        );
        if let Some(flow) = &e.flow {
            for (k, s) in flow.steps.iter().enumerate() {
                let path = key(&index(&key(&key(&at, "flow"), "steps"), k), "id");
                unique(&mut steps, &s.id, path, "step", &format!("s{}", k + 1), pr);
            }
        }
        if let Some(shape) = &e.shape {
            for (k, s) in shape.steps.iter().enumerate() {
                let path = key(&index(&key(&key(&at, "shape"), "steps"), k), "id");
                unique(&mut steps, &s.id, path, "step", &format!("p{}", k + 1), pr);
            }
        }
    }
    let mut decisions = HashMap::new();
    for (i, d) in draft.decisions.iter().enumerate() {
        unique(
            &mut decisions,
            &d.id,
            key(&index("decisions", i), "id"),
            "decision",
            &format!("d{}", i + 1),
            pr,
        );
    }

    for (i, e) in draft.elements.iter().enumerate() {
        let at = index("elements", i);
        if !broken.kind.contains(&i) {
            check_kind(e, &at, broken, i, pr);
        }
        if let Some(shape) = e.shape.as_ref().filter(|_| !broken.shape.contains(&i)) {
            check_shape(shape, &key(&at, "shape"), pr);
        }
        if let Some(flow) = e.flow.as_ref().filter(|_| !broken.flow.contains(&i)) {
            check_steps(flow, &key(&at, "flow"), pr);
        }
    }

    // Decisions.
    // The valid ids, each once, in element order.
    let mut element_ids: Vec<&str> = Vec::new();
    for e in &draft.elements {
        if elements.contains_key(e.id.as_str()) && !element_ids.contains(&e.id.as_str()) {
            element_ids.push(&e.id);
        }
    }
    for (i, d) in draft.decisions.iter().enumerate() {
        let at = index("decisions", i);
        let n = d.options.len();
        if n == 1 || n > MAX_OPTIONS {
            pr.add(
                key(&at, "options"),
                format!(
                    "has {n} option{}; give none (a free-text answer) or 2 to {MAX_OPTIONS}",
                    if n == 1 { "" } else { "s" }
                ),
            );
        }
        let mut seen = HashSet::new();
        for (k, o) in d.options.iter().enumerate() {
            let path = index(&key(&at, "options"), k);
            if o.is_empty() {
                pr.add(path, "is empty; give the option a short label");
            } else if o.chars().count() > MAX_LINE || o.contains('\n') {
                pr.add(
                    path,
                    format!("must be one line of at most {MAX_LINE} characters"),
                );
            } else if !seen.insert(o.as_str()) {
                pr.add(path, format!("`{o}` is offered twice"));
            }
        }
        let refs_at = key(&at, "element_refs");
        if d.element_refs.is_empty() {
            pr.add(
                &refs_at,
                "is empty; name the element (id) the decision is about, so it is asked there",
            );
        }
        let mut seen = HashSet::new();
        for (k, r) in d.element_refs.iter().enumerate() {
            let path = index(&refs_at, k);
            if !seen.insert(r.as_str()) {
                pr.add(path, format!("`{r}` is listed twice"));
            } else if !element_ids.contains(&r.as_str()) {
                pr.add(
                    path,
                    format!(
                        "no element has id `{r}`; the element ids are {}",
                        element_ids.join(", ")
                    ),
                );
            }
        }
    }

    // Acceptance criteria (ADR 0017).
    let known: Vec<&str> = session.iter().map(|c| c.id.as_str()).collect();
    let mut seen = HashSet::new();
    for (k, r) in draft.criteria_refs.iter().enumerate() {
        let path = index("criteria_refs", k);
        if !seen.insert(r.as_str()) {
            pr.add(path, format!("`{r}` is listed twice"));
        } else if !known.contains(&r.as_str()) {
            let hint = if known.is_empty() {
                "this session has none: set them with set_acceptance_criteria first".to_owned()
            } else {
                format!("this session's are {}", known.join(", "))
            };
            pr.add(path, format!("no acceptance criterion `{r}`; {hint}"));
        }
    }
}

/// A `shape` element has a shape and no flow; a `flow` element the other
/// way round.
fn check_kind(e: &ElementDraft, at: &str, broken: &Broken, i: usize, pr: &mut Problems) {
    let has_shape = e.shape.is_some() || broken.shape.contains(&i);
    let has_flow = e.flow.is_some() || broken.flow.contains(&i);
    match e.kind {
        ElementKind::Shape => {
            if !has_shape {
                pr.add(
                    key(at, "shape"),
                    "is required for a `shape` element: {\"path\", \"change\", \"steps\"}",
                );
            }
            if has_flow {
                pr.add(
                    key(at, "flow"),
                    "only a `flow` element has a flow; drop it, or make it an element of its own with kind `flow`",
                );
            }
        }
        ElementKind::Flow => {
            if !has_flow {
                pr.add(
                    key(at, "flow"),
                    "is required for a `flow` element: {\"anchor\", \"steps\"}",
                );
            }
            if has_shape {
                pr.add(
                    key(at, "shape"),
                    "only a `shape` element has a shape; drop it, or make it an element of its own with kind `shape`",
                );
            }
        }
    }
}

/// What each change needs.
fn check_shape(s: &ShapeDraft, at: &str, pr: &mut Problems) {
    let change = s.change.as_str();
    if s.change != ShapeChange::Move && s.moved_from.is_some() {
        pr.add(
            key(at, "moved_from"),
            format!("only a `move` has moved_from; this change is `{change}`"),
        );
    }
    match s.change {
        ShapeChange::Modify => pr.add(key(at, "change"), MODIFY),
        ShapeChange::Move => match &s.moved_from {
            None => pr.add(
                key(at, "moved_from"),
                "is required for `move`: the file it moves from",
            ),
            Some(from) if from.trim_start_matches("./") == s.path.trim_start_matches("./") => {
                pr.add(
                    key(at, "moved_from"),
                    "is the same as path; what changes in a file that stays where it is is a `flow` element",
                );
            }
            Some(_) => {}
        },
        _ => {}
    }
}

/// Steps inside their anchor, in the order the code runs.
fn check_steps(flow: &FlowDraft, at: &str, pr: &mut Problems) {
    let start = flow.anchor.start_line;
    let end = flow.anchor.end_line.unwrap_or(start).max(start);
    let mut last: Option<(usize, u32)> = None;
    for (k, s) in flow.steps.iter().enumerate() {
        let Some(line) = s.after_line else {
            continue;
        };
        let path = key(&index(&key(at, "steps"), k), "after_line");
        if line < start || line > end {
            pr.add(
                path,
                format!(
                    "{line} is outside the anchor (lines {start}-{end}); a step goes after a line of the code it is anchored to"
                ),
            );
            continue;
        }
        if let Some((j, before)) = last
            && line < before
        {
            pr.add(
                path,
                format!(
                    "{line} is before steps[{j}]'s line {before}; list the steps in the order the code runs"
                ),
            );
        }
        last = Some((k, line));
    }
}

/// The 1-based line each step of `flow` goes after: its own, else the step
/// before's, else the anchor's first line.
pub(crate) fn step_lines(flow: &FlowDraft) -> Vec<u32> {
    let mut at = flow.anchor.start_line;
    flow.steps
        .iter()
        .map(|s| {
            if let Some(line) = s.after_line {
                at = line;
            }
            at
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::agents::{CriterionAuthor, CriterionStatus};
    use serde_json::json;

    use super::*;

    fn draft() -> Value {
        json!({
            "title": "Partial refunds",
            "summary": "Refunds may be partial.",
            "criteria_refs": ["AC1"],
            "elements": [{
                "id": "api", "role": "The entry point", "kind": "shape",
                "shape": { "path": "src/refund.rs", "change": "add", "steps": [
                    { "id": "p1", "text": "`refund(order, amount)`", "detail": "Partial or whole." },
                ] },
            }, {
                "id": "checks", "role": "Guard the amount", "kind": "flow",
                "flow": {
                    "anchor": { "path": "src/orders.rs", "start_line": 3, "end_line": 9 },
                    "steps": [
                        { "id": "s1", "text": "Reject over-refunds" },
                        { "id": "s2", "text": "Same currency", "after_line": 5 },
                        { "id": "s3", "text": "Record it" },
                    ],
                },
            }],
            "decisions": [{ "id": "d1", "question": "Allow late refunds?", "options": ["Yes", "No"], "element_refs": ["checks"] }],
        })
    }

    fn criteria() -> Vec<AcceptanceCriterion> {
        vec![AcceptanceCriterion {
            id: "AC1".into(),
            text: "Partial refunds work".into(),
            status: CriterionStatus::Pending,
            evidence: Vec::new(),
            changed_by: CriterionAuthor::Agent,
            updated_at: 0,
        }]
    }

    fn run(v: &Value) -> (SkeletonDraft, Vec<String>) {
        let mut pr = Problems::default();
        let (draft, broken) = parse(v, &mut pr);
        check(&draft, &broken, &criteria(), &mut pr);
        (draft, pr.0.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn a_good_draft_parses_as_serde_would() {
        let v = draft();
        let (draft, problems) = run(&v);
        assert!(problems.is_empty(), "{problems:?}");
        let serde: SkeletonDraft = serde_json::from_value(v).unwrap();
        assert_eq!(draft, serde);
        assert_eq!(
            step_lines(draft.elements[1].flow.as_ref().unwrap()),
            [3, 5, 5]
        );
    }

    #[test]
    fn every_problem_is_reported_with_its_path() {
        let mut v = draft();
        v["id"] = json!("x");
        v["title"] = json!(" ");
        v["criteria_refs"] = json!(["AC1", "AC9"]);
        v["elements"][0]["shape"]["stub"] = json!("pub fn refund() {}");
        v["elements"][0]["shape"]["steps"][0]["detail"] = json!("x".repeat(5000));
        v["criteriaRefs"] = json!(["AC1"]);
        v["elements"][1]["id"] = json!("api");
        v["elements"][1]["flow"]["steps"][1]["after_line"] = json!(12);
        v["elements"][1]["flow"]["steps"][2]["id"] = json!("s1");
        v["elements"][1]["shape"] =
            json!({ "path": "x.rs", "change": "add", "steps": [{ "id": "x1", "text": "x" }] });
        v["elements"].as_array_mut().unwrap().push(json!({
            "id": "bad id!", "role": "two\nlines", "kind": "shape",
        }));
        v["decisions"][0]["options"] = json!(["Only"]);
        v["decisions"][0]["element_refs"] = json!(["nope"]);
        let (_, problems) = run(&v);
        let want = [
            "id: is filled in by Coqo; leave it out (each proposal in this session is the next revision of its skeleton)",
            "title: is empty",
            "criteriaRefs: unknown field; did you mean `criteria_refs`?",
            "elements[2].role: must be one line",
            "elements[1].id: `api` is also the id of elements[0]; element ids must be unique",
            "elements[1].flow.steps[2].id: `s1` is also the id of elements[1].flow.steps[0]; step ids must be unique",
            "elements[2].id: `bad id!` is not a valid element id",
            "elements[0].shape.stub: a skeleton is text only, with no code",
            "elements[0].shape.steps[0].detail: is 5000 bytes; keep it to 4096 or fewer",
            "elements[1].shape: only a `shape` element has a shape",
            "elements[1].flow.steps[1].after_line: 12 is outside the anchor (lines 3-9)",
            "elements[2].shape: is required for a `shape` element",
            "decisions[0].options: has 1 option; give none (a free-text answer) or 2 to 6",
            "decisions[0].element_refs[0]: no element has id `nope`; the element ids are api",
            "criteria_refs[1]: no acceptance criterion `AC9`; this session's are AC1",
        ];
        for w in want {
            assert!(
                problems.iter().any(|p| p.starts_with(w)),
                "{w:?} not in {problems:#?}"
            );
        }
        assert_eq!(problems.len(), want.len(), "{problems:#?}");
    }

    #[test]
    fn each_change_needs_its_fields() {
        let shape = |mut s: Value| {
            if s.get("steps").is_none() {
                s["steps"] = json!([{ "id": "p1", "text": "Why" }]);
            }
            let mut v = draft();
            v["elements"][0]["shape"] = s;
            run(&v).1
        };
        assert_eq!(
            shape(json!({ "path": "a.rs", "change": "modify" })),
            [format!("elements[0].shape.change: {MODIFY}")]
        );
        assert_eq!(
            shape(json!({ "path": "a.rs", "change": "add", "steps": [] })),
            ["elements[0].shape.steps: is empty; a shape element has at least one step"]
        );
        assert_eq!(
            shape(json!({ "path": "a.rs", "change": "move" })),
            ["elements[0].shape.moved_from: is required for `move`: the file it moves from"]
        );
        assert_eq!(
            shape(json!({ "path": "a.rs", "change": "move", "moved_from": "./a.rs" })),
            [
                "elements[0].shape.moved_from: is the same as path; what changes in a file that stays where it is is a `flow` element"
            ]
        );
        assert_eq!(
            shape(json!({ "path": "a.rs", "change": "add", "moved_from": "b.rs" })),
            ["elements[0].shape.moved_from: only a `move` has moved_from; this change is `add`"]
        );
        assert!(
            shape(json!({ "path": "a.rs", "change": "move", "moved_from": "b.rs" })).is_empty()
        );
        assert!(shape(json!({ "path": "a.rs", "change": "remove" })).is_empty());
        // A bad change is said once.
        assert_eq!(
            shape(json!({ "path": "a.rs", "change": "edit" })),
            ["elements[0].shape.change: `edit` is not a change; use one of add, remove, move"]
        );
    }

    #[test]
    fn steps_run_in_code_order() {
        let mut v = draft();
        v["elements"][1]["flow"]["steps"] = json!([
            { "id": "s1", "text": "a", "after_line": 6 },
            { "id": "s2", "text": "b", "after_line": 4 },
        ]);
        assert_eq!(
            run(&v).1,
            [
                "elements[1].flow.steps[1].after_line: 4 is before steps[0]'s line 6; list the steps in the order the code runs"
            ]
        );
        let mut v = draft();
        v["elements"][1]["flow"]["steps"] = json!([]);
        v["elements"][1]["flow"]["anchor"] =
            json!({ "path": "a.rs", "start_line": 5, "end_line": 2 });
        assert_eq!(
            run(&v).1,
            [
                "elements[1].flow.anchor.end_line: 2 is before start_line 5",
                "elements[1].flow.steps: is empty; a flow element has at least one step",
            ]
        );
    }

    #[test]
    fn criteria_need_the_sessions() {
        let mut pr = Problems::default();
        let (draft, broken) = parse(&draft(), &mut pr);
        check(&draft, &broken, &[], &mut pr);
        assert_eq!(
            pr.0[0].to_string(),
            "criteria_refs[0]: no acceptance criterion `AC1`; this session has none: set them with set_acceptance_criteria first"
        );
    }
}
