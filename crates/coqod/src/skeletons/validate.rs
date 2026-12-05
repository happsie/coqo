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
//! 2. [`check`]: what the schema cannot say: unique and well-formed ids,
//!    what each change needs (`content`, `edits`, `moved_from`), decisions'
//!    options and `element_refs`, and `criteria_refs` naming the session's
//!    criteria.
//!
//! The service adds what needs the workspace: paths inside it, targets
//! that exist (or do not, for `add` and a move's destination), each edit's
//! `old_text` found once in the file as it is now ([`apply_edits`]), and a
//! decision's `at` in its element's proposed text (ADR 0054).

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::agents::AcceptanceCriterion;
use coqo_protocol::methods::skeletons::{
    CodeEditDraft, DecisionDraft, ElementDraft, MAX_DECISIONS, MAX_ELEMENTS, MAX_ID, MAX_LINE,
    MAX_OPTIONS, MAX_STUB, MAX_TEXT, MAX_TITLE, ShapeChange, SkeletonDraft, SkeletonProblem,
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

/// The fields of the text form (ADR 0035, 0051) that an element no longer
/// has: a skeleton is code (ADR 0054).
const TEXT_FORM: &[&str] = &["kind", "shape", "flow", "stub", "steps"];

/// What a refused text-form field is told.
const IS_CODE: &str = "a skeleton is code now (ADR 0054), not text steps: give the element `path` and `change`, and `content` (a new file) or `edits` (`old_text` / `new_text` replacements in an existing file), with real declarations and `// TODO(skeleton):` pseudo-code blocks where the logic goes";

/// What parsing could not make sense of, so the later passes do not
/// report it again.
#[derive(Debug, Default)]
pub(crate) struct Broken {
    /// Elements whose file fields (`path`, `change`, `moved_from`,
    /// `content`, `edits`) have problems of their own.
    pub file: HashSet<usize>,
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

fn changes() -> Vec<(&'static str, ShapeChange)> {
    ShapeChange::ALL.iter().map(|c| (c.as_str(), *c)).collect()
}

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
                "is empty; a skeleton needs at least one element (a file it adds, changes, removes or moves)",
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
        pr.add(o.at(name), "must be one line");
    }
    text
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
        path: String::new(),
        root: None,
        change: ShapeChange::Modify,
        moved_from: None,
        content: None,
        edits: Vec::new(),
    };
    let fields: Vec<&str> = [
        "id",
        "role",
        "path",
        "root",
        "change",
        "moved_from",
        "content",
        "edits",
    ]
    .iter()
    .chain(TEXT_FORM)
    .copied()
    .collect();
    let Some(o) = Obj::new(v, path, "an element", &fields, &[], pr) else {
        broken.file.insert(i);
        return element;
    };
    let before = pr.0.len();
    if TEXT_FORM.iter().any(|f| o.get(f).is_some()) {
        let field = TEXT_FORM.iter().find(|f| o.get(f).is_some()).expect("one");
        pr.add(o.at(field), IS_CODE);
    }
    element.id = o
        .string("id", true, pr)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    element.role = line(&o, "role", pr);
    // The rest only matters once the text form is gone.
    if pr.0.len() > before && TEXT_FORM.iter().any(|f| o.get(f).is_some()) {
        broken.file.insert(i);
        return element;
    }
    let file_before = pr.0.len();
    let file = o
        .string("path", true, pr)
        .map(str::trim)
        .unwrap_or_default();
    if o.get("path").is_some() && file.is_empty() {
        pr.add(o.at("path"), "is empty");
    }
    element.path = file.to_owned();
    element.root = o.root(pr);
    match choice(o.get("change"), &o.at("change"), "a change", &changes(), pr) {
        Some(change) => element.change = change,
        None => {
            broken.file.insert(i);
        }
    }
    let moved_from = o
        .string("moved_from", false, pr)
        .map(|s| s.trim().to_owned());
    if moved_from.as_deref() == Some("") {
        pr.add(o.at("moved_from"), "is empty");
    }
    element.moved_from = moved_from.filter(|m| !m.is_empty());
    let content = o.string("content", false, pr).map(str::to_owned);
    if let Some(content) = &content {
        if content.trim().is_empty() {
            pr.add(
                o.at("content"),
                "is empty; give the new file's code, or leave it out",
            );
        }
        if content.len() > MAX_STUB {
            pr.add(
                o.at("content"),
                format!(
                    "is {} bytes; at most {MAX_STUB}: a file this large is a reason to split the change",
                    content.len()
                ),
            );
        }
    }
    element.content = content.filter(|c| !c.trim().is_empty());
    if let Some(items) = o.array("edits", false, pr) {
        let at = o.at("edits");
        for (k, v) in items.iter().enumerate() {
            let path = index(&at, k);
            let Some(e) = Obj::new(v, &path, "an edit", &["old_text", "new_text"], &[], pr) else {
                continue;
            };
            let old = e.string("old_text", true, pr).unwrap_or_default();
            if e.get("old_text").is_some() && old.is_empty() {
                pr.add(
                    e.at("old_text"),
                    "is empty; quote the existing text the edit replaces",
                );
            }
            let new = e.string("new_text", true, pr).unwrap_or_default();
            if !old.is_empty() && old == new {
                pr.add(&path, "changes nothing: `new_text` is `old_text`");
            }
            element.edits.push(CodeEditDraft {
                old_text: old.to_owned(),
                new_text: new.to_owned(),
            });
        }
    }
    if pr.0.len() > file_before {
        broken.file.insert(i);
    }
    element
}

fn parse_decision(v: &Value, path: &str, pr: &mut Problems) -> DecisionDraft {
    let mut decision = DecisionDraft {
        id: String::new(),
        question: String::new(),
        options: Vec::new(),
        element_refs: Vec::new(),
        at: None,
    };
    let Some(o) = Obj::new(
        v,
        path,
        "a decision",
        &["id", "question", "options", "element_refs", "at"],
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
    let at = o.string("at", false, pr).map(str::trim);
    if at == Some("") {
        pr.add(
            o.at("at"),
            "is empty; quote a line of the element's code, or leave it out",
        );
    } else if at.is_some_and(|a| a.contains('\n')) {
        pr.add(o.at("at"), "must be one line of the element's code");
    }
    decision.at = at.filter(|a| !a.is_empty()).map(str::to_owned);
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
    // Ids: elements and decisions.
    let mut elements = HashMap::new();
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
        if !broken.file.contains(&i) {
            check_change(e, &index("elements", i), pr);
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

/// What each change needs.
fn check_change(e: &ElementDraft, at: &str, pr: &mut Problems) {
    let change = e.change.as_str();
    if e.change != ShapeChange::Move && e.moved_from.is_some() {
        pr.add(
            key(at, "moved_from"),
            format!("only a `move` has moved_from; this change is `{change}`"),
        );
    }
    if e.change != ShapeChange::Add && e.content.is_some() {
        let hint = match e.change {
            ShapeChange::Remove => "a removed file has no code; leave it out",
            _ => "only an `add` has content; change an existing file with `edits`",
        };
        pr.add(key(at, "content"), hint);
    }
    match e.change {
        ShapeChange::Add => {
            if e.content.is_none() {
                pr.add(
                    key(at, "content"),
                    "is required for `add`: the whole new file, its declarations real and each body a `// TODO(skeleton):` pseudo-code block with a not-implemented placeholder",
                );
            }
            if !e.edits.is_empty() {
                pr.add(
                    key(at, "edits"),
                    "a new file has no edits; give the whole file as `content`",
                );
            }
        }
        ShapeChange::Modify if e.edits.is_empty() => pr.add(
            key(at, "edits"),
            "is required for `modify`: `old_text` / `new_text` replacements in the file as it is now",
        ),
        ShapeChange::Remove if !e.edits.is_empty() => pr.add(
            key(at, "edits"),
            "a removed file has no edits; leave them out",
        ),
        ShapeChange::Move => match &e.moved_from {
            None => pr.add(
                key(at, "moved_from"),
                "is required for `move`: the file it moves from",
            ),
            Some(from) if from.trim_start_matches("./") == e.path.trim_start_matches("./") => {
                pr.add(
                    key(at, "moved_from"),
                    "is the same as path; a file that stays where it is is `modify`",
                );
            }
            Some(_) => {}
        },
        _ => {}
    }
}

/// `text` with `edits` applied in order, each `old_text` found exactly once
/// in the text the edits before it left. Every edit that cannot be applied
/// is a problem at `at.edits[k]`; `None` then.
pub(crate) fn apply_edits(
    text: &str,
    edits: &[CodeEditDraft],
    at: &str,
    file: &str,
    pr: &mut Problems,
) -> Option<String> {
    let mut out = text.to_owned();
    let mut ok = true;
    for (k, e) in edits.iter().enumerate() {
        if e.old_text.is_empty() {
            ok = false;
            continue;
        }
        let path = key(&index(&key(at, "edits"), k), "old_text");
        let found = out.match_indices(e.old_text.as_str()).count();
        match found {
            1 => out = out.replacen(e.old_text.as_str(), &e.new_text, 1),
            0 => {
                ok = false;
                let hint = if k == 0 {
                    "quote it exactly as it is now, whitespace included".to_owned()
                } else {
                    "quote it as it is after the edits before this one, whitespace included"
                        .to_owned()
                };
                pr.add(path, format!("is not in {file}; {hint}"));
            }
            n => {
                ok = false;
                pr.add(
                    path,
                    format!(
                        "occurs {n} times in {file}; include enough of the lines around it to make it unique"
                    ),
                );
            }
        }
    }
    if ok && out == text {
        pr.add(
            key(at, "edits"),
            format!("leave {file} as it is; drop the element, or change the file"),
        );
        return None;
    }
    if ok && out.len() > MAX_STUB {
        pr.add(
            key(at, "edits"),
            format!(
                "make {file} {} bytes; at most {MAX_STUB}: a file this large is a reason to split the change",
                out.len()
            ),
        );
        return None;
    }
    ok.then_some(out)
}

/// The line of `text` a decision's `at` names: the 0-based line that is
/// `at` (whitespace around it ignored), else the line that contains it,
/// when exactly one does; otherwise how many did.
pub(crate) fn find_at(text: &str, at: &str) -> Result<u32, usize> {
    let want = at.trim();
    let lines: Vec<&str> = text.lines().collect();
    let find = |hit: &dyn Fn(&str) -> bool| -> Vec<usize> {
        (0..lines.len()).filter(|&i| hit(lines[i])).collect()
    };
    let mut hits = find(&|l| l.trim() == want);
    if hits.is_empty() {
        hits = find(&|l| l.contains(want));
    }
    match hits.as_slice() {
        [one] => Ok(*one as u32),
        _ => Err(hits.len()),
    }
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
                "id": "api", "role": "The entry point",
                "path": "src/refund.rs", "change": "add",
                "content": "pub fn refund() {\n    // TODO(skeleton): check, then pay back\n    todo!()\n}\n",
            }, {
                "id": "checks", "role": "Guard the amount",
                "path": "src/orders.rs", "change": "modify",
                "edits": [{ "old_text": "let order = load(id)?;", "new_text": "let order = load(id)?;\n    // TODO(skeleton): reject over-refunds" }],
            }],
            "decisions": [{ "id": "d1", "question": "Allow late refunds?", "options": ["Yes", "No"], "element_refs": ["checks"], "at": "// TODO(skeleton): reject over-refunds" }],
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
    }

    #[test]
    fn every_problem_is_reported_with_its_path() {
        let mut v = draft();
        v["id"] = json!("x");
        v["title"] = json!(" ");
        v["criteria_refs"] = json!(["AC1", "AC9"]);
        v["elements"][0]["change"] = json!("remove");
        v["criteriaRefs"] = json!(["AC1"]);
        v["elements"][1]["id"] = json!("api");
        v["elements"][1]["edits"][0]["new_text"] = json!("let order = load(id)?;");
        v["elements"].as_array_mut().unwrap().push(json!({
            "id": "bad id!", "role": "two\nlines", "path": "a.rs", "change": "modify",
        }));
        v["decisions"][0]["options"] = json!(["Only"]);
        v["decisions"][0]["element_refs"] = json!(["nope"]);
        let (_, problems) = run(&v);
        let want = [
            "id: is filled in by Coqo; leave it out (each proposal in this session is the next revision of its skeleton)",
            "title: is empty",
            "criteriaRefs: unknown field; did you mean `criteria_refs`?",
            "elements[1].edits[0]: changes nothing: `new_text` is `old_text`",
            "elements[2].role: must be one line",
            "elements[1].id: `api` is also the id of elements[0]; element ids must be unique",
            "elements[2].id: `bad id!` is not a valid element id",
            "elements[0].content: a removed file has no code; leave it out",
            "elements[2].edits: is required for `modify`",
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
    fn the_text_form_is_refused_as_such() {
        let mut v = draft();
        v["elements"][0] = json!({
            "id": "api", "role": "The entry point", "kind": "shape",
            "shape": { "path": "src/refund.rs", "change": "add", "steps": [{ "id": "s1", "text": "A type" }] },
        });
        let (_, problems) = run(&v);
        assert_eq!(problems.len(), 1, "{problems:#?}");
        assert!(
            problems[0].starts_with("elements[0].kind: a skeleton is code now (ADR 0054)"),
            "{problems:#?}"
        );
    }

    #[test]
    fn each_change_needs_its_fields() {
        let element = |e: Value| {
            let mut v = draft();
            let mut base = json!({ "id": "api", "role": "A file" });
            for (k, x) in e.as_object().unwrap() {
                base[k] = x.clone();
            }
            v["elements"][0] = base;
            run(&v).1
        };
        assert_eq!(
            element(json!({ "path": "a.rs", "change": "add" })),
            [
                "elements[0].content: is required for `add`: the whole new file, its declarations real and each body a `// TODO(skeleton):` pseudo-code block with a not-implemented placeholder"
            ]
        );
        assert_eq!(
            element(json!({ "path": "a.rs", "change": "modify", "content": "x" })),
            [
                "elements[0].content: only an `add` has content; change an existing file with `edits`",
                "elements[0].edits: is required for `modify`: `old_text` / `new_text` replacements in the file as it is now",
            ]
        );
        assert_eq!(
            element(json!({ "path": "a.rs", "change": "move" })),
            ["elements[0].moved_from: is required for `move`: the file it moves from"]
        );
        assert_eq!(
            element(json!({ "path": "a.rs", "change": "move", "moved_from": "./a.rs" })),
            [
                "elements[0].moved_from: is the same as path; a file that stays where it is is `modify`"
            ]
        );
        assert_eq!(
            element(
                json!({ "path": "a.rs", "change": "add", "content": "x", "moved_from": "b.rs" })
            ),
            ["elements[0].moved_from: only a `move` has moved_from; this change is `add`"]
        );
        assert!(
            element(json!({ "path": "a.rs", "change": "move", "moved_from": "b.rs" })).is_empty()
        );
        assert!(
            element(json!({ "path": "a.rs", "change": "move", "moved_from": "b.rs", "edits": [{ "old_text": "a", "new_text": "b" }] })).is_empty()
        );
        assert!(element(json!({ "path": "a.rs", "change": "remove" })).is_empty());
        // A bad change is said once, not again as missing code.
        assert_eq!(
            element(json!({ "path": "a.rs", "change": "edit" })),
            ["elements[0].change: `edit` is not a change; use one of add, modify, remove, move"]
        );
    }

    #[test]
    fn edits_apply_in_order_each_found_once() {
        let edit = |old: &str, new: &str| CodeEditDraft {
            old_text: old.into(),
            new_text: new.into(),
        };
        let text = "fn a() {\n    one();\n}\nfn b() {\n    one();\n}\n";
        let mut pr = Problems::default();
        let out = apply_edits(
            text,
            &[
                edit(
                    "fn a() {\n    one();",
                    "fn a() {\n    one();\n    // TODO(skeleton): two",
                ),
                // Sees the first edit's result.
                edit(
                    "// TODO(skeleton): two",
                    "// TODO(skeleton): two, then three",
                ),
            ],
            "elements[0]",
            "a.rs",
            &mut pr,
        );
        assert!(pr.is_empty(), "{:?}", pr.0);
        assert_eq!(
            out.unwrap(),
            "fn a() {\n    one();\n    // TODO(skeleton): two, then three\n}\nfn b() {\n    one();\n}\n"
        );

        let mut pr = Problems::default();
        let out = apply_edits(
            text,
            &[edit("one();", "x"), edit("missing", "y")],
            "elements[0]",
            "a.rs",
            &mut pr,
        );
        assert!(out.is_none());
        let problems: Vec<String> = pr.0.iter().map(ToString::to_string).collect();
        assert_eq!(
            problems,
            [
                "elements[0].edits[0].old_text: occurs 2 times in a.rs; include enough of the lines around it to make it unique",
                "elements[0].edits[1].old_text: is not in a.rs; quote it as it is after the edits before this one, whitespace included",
            ]
        );

        let mut pr = Problems::default();
        assert!(apply_edits(text, &[edit("fn a", "fn a")], "e", "a.rs", &mut pr).is_none());
        assert_eq!(
            pr.0[0].to_string(),
            "e.edits: leave a.rs as it is; drop the element, or change the file"
        );
    }

    #[test]
    fn a_decision_sits_on_a_line_found_once() {
        let text =
            "fn a() {\n    // TODO(skeleton): check it\n    todo!()\n}\nfn b() {\n    todo!()\n}\n";
        assert_eq!(find_at(text, "  // TODO(skeleton): check it "), Ok(1));
        // Part of a line is enough when one line has it.
        assert_eq!(find_at(text, "check it"), Ok(1));
        assert_eq!(find_at(text, "todo!()"), Err(2));
        assert_eq!(find_at(text, "nowhere"), Err(0));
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
