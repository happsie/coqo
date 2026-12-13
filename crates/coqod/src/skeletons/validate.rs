// SPDX-License-Identifier: Apache-2.0

//! Checking a skeleton draft (ADR 0064 §4): every problem at once, each with
//! its JSON path and a message the agent can act on, for the agent to fix in
//! one go (as the walkthrough's checks, ADR 0020, whose helpers this uses).
//!
//! Two passes here, both pure:
//!
//! 1. [`parse`]: the draft's shape (`skeleton.schema.json`) from raw JSON,
//!    so one bad field does not hide the rest. Unknown fields are named
//!    with the field they probably meant; fields Coqo fills in are refused
//!    as such.
//! 2. [`check`]: what the schema cannot say: ids well formed, box, link
//!    and decision ids unique across the skeleton and part, step and
//!    failure ids unique within their box, `touches` or `new`, signatures and members,
//!    steps or parts, at most seven a level and three levels deep, calls
//!    naming links of their own box, every planned link named by a step,
//!    failures and decisions in their box, options, and a response to every
//!    feedback item the revision before was sent back with.
//!
//! The service adds what needs the workspace and the symbol index
//! ([`super::graph`]): paths inside the workspace, touched symbols and link
//! ends that exist, new boxes that don't, today's signatures and the
//! computed graph.

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::skeletons::{
    BoxDraft, CallRefDraft, DataDraft, DecisionDraft, EndDraft, FailureDraft, FeedbackItem,
    LinkDraft, LinkKind, MAX_BOX_STEPS, MAX_BOXES, MAX_DECISIONS, MAX_DEPTH, MAX_FAILURES, MAX_ID,
    MAX_LEVEL_STEPS, MAX_LINE, MAX_LINKS, MAX_MEMBERS, MAX_OPTIONS, MAX_SIGNATURE, MAX_TEXT,
    MAX_TITLE, Member, NewBoxDraft, NewKind, PartDraft, ResponseDraft, ResponseOutcome,
    SkeletonDraft, SkeletonProblem, StepDraft, SymbolRefDraft, TouchChange,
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
    "outcome",
    "session_mode",
    "feedback",
    "delta",
    "graph",
    "proposed_graph",
];

const FIELDS: &[&str] = &[
    "title",
    "summary",
    "boxes",
    "links",
    "decisions",
    "responses",
];

/// The draft's problems as the protocol reports them.
pub(crate) fn problems(pr: Problems) -> Vec<SkeletonProblem> {
    pr.0.into_iter()
        .map(|p| SkeletonProblem {
            path: p.path,
            message: p.message,
        })
        .collect()
}

/// What parsing could not make sense of, so the later passes do not report
/// it again.
#[derive(Debug, Default)]
pub(crate) struct Broken {
    /// Boxes whose `touches` or `new` has problems of its own.
    pub symbol: HashSet<usize>,
    /// Links whose ends have problems of their own.
    pub link: HashSet<usize>,
}

/// An id is `[a-z0-9][a-z0-9-]{0,31}` (ADR 0064 §3).
pub(crate) fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= MAX_ID
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn kinds() -> Vec<(&'static str, NewKind)> {
    [
        NewKind::Function,
        NewKind::Method,
        NewKind::Type,
        NewKind::Field,
        NewKind::Constant,
        NewKind::Module,
    ]
    .iter()
    .map(|k| (k.as_str(), *k))
    .collect()
}

/// The draft itself: an agent that wraps it in a sole top-level
/// `skeleton` object (`{ "skeleton": { "title": … } }`, the first real
/// eval run's java and php proposals) meant the inner object.
fn unwrapped(v: &Value) -> &Value {
    match v {
        Value::Object(map) if map.len() == 1 => match map.get("skeleton") {
            Some(inner @ Value::Object(_)) => inner,
            _ => v,
        },
        _ => v,
    }
}

/// Pass 1: the draft's shape. Fields that are wrong get placeholders so the
/// other passes can go on; [`Broken`] says which.
pub(crate) fn parse(v: &Value, pr: &mut Problems) -> (SkeletonDraft, Broken) {
    let v = unwrapped(v);
    let mut draft = SkeletonDraft {
        title: String::new(),
        summary: String::new(),
        boxes: Vec::new(),
        links: Vec::new(),
        decisions: Vec::new(),
        responses: Vec::new(),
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
    if let Some(items) = top.array("boxes", true, pr) {
        if items.is_empty() {
            pr.add(
                "boxes",
                "is empty; a skeleton needs at least one box: an existing symbol it `touches`, or a `new` one",
            );
        }
        if items.len() > MAX_BOXES {
            pr.add(
                "boxes",
                format!(
                    "has {} boxes; at most {MAX_BOXES}: a change this large is a reason to split the task",
                    items.len()
                ),
            );
        }
        for (i, v) in items.iter().enumerate() {
            let b = parse_box(v, &index("boxes", i), pr);
            if b.1 {
                broken.symbol.insert(i);
            }
            draft.boxes.push(b.0);
        }
    }
    if let Some(items) = top.array("links", false, pr) {
        if items.len() > MAX_LINKS {
            pr.add(
                "links",
                format!("has {} links; at most {MAX_LINKS}", items.len()),
            );
        }
        for (i, v) in items.iter().enumerate() {
            let (l, bad) = parse_link(v, &index("links", i), pr);
            if bad {
                broken.link.insert(i);
            }
            draft.links.push(l);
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
    if let Some(items) = top.array("responses", false, pr) {
        draft.responses = items
            .iter()
            .enumerate()
            .map(|(i, v)| parse_response(v, &index("responses", i), pr))
            .collect();
    }
    (draft, broken)
}

fn id_of(o: &Obj<'_>, pr: &mut Problems) -> String {
    o.string("id", true, pr)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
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

/// A symbol named by its file and dotted name. `None` (with a problem) when
/// it is not one.
pub(crate) fn parse_symbol(v: &Value, path: &str, pr: &mut Problems) -> Option<SymbolRefDraft> {
    let before = pr.0.len();
    let o = Obj::new(
        v,
        path,
        "a symbol",
        &["path", "root", "name", "line"],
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
    let name = o
        .string("name", true, pr)
        .map(str::trim)
        .unwrap_or_default();
    if o.get("name").is_some() && name.is_empty() {
        pr.add(o.at("name"), "is empty");
    }
    let root = o.root(pr);
    let line = o.integer("line", 1, pr);
    (pr.0.len() == before).then(|| SymbolRefDraft {
        path: file.to_owned(),
        root,
        name: name.to_owned(),
        line,
    })
}

/// A box, and whether its `touches` or `new` is broken.
fn parse_box(v: &Value, path: &str, pr: &mut Problems) -> (BoxDraft, bool) {
    let mut b = BoxDraft {
        id: String::new(),
        touches: None,
        change: None,
        new: None,
        note: String::new(),
        signature: None,
        members: Vec::new(),
        steps: Vec::new(),
        parts: Vec::new(),
        failures: Vec::new(),
        data: None,
    };
    let fields = [
        "id",
        "touches",
        "change",
        "new",
        "note",
        "signature",
        "members",
        "steps",
        "parts",
        "failures",
        "data",
    ];
    let Some(o) = Obj::new(v, path, "a box", &fields, &[], pr) else {
        return (b, true);
    };
    let mut bad = false;
    // A `signature` given inside `new` (the first real eval run's rust and
    // kotlin proposals) is the box's.
    let mut new_signature: Option<String> = None;
    b.id = id_of(&o, pr);
    if let Some(t) = o.get("touches") {
        b.touches = parse_symbol(t, &o.at("touches"), pr);
        bad |= b.touches.is_none();
    }
    if let Some(c) = o.get("change") {
        b.change = choice(
            Some(c),
            &o.at("change"),
            "a change of a touched box",
            &[
                ("modify", TouchChange::Modify),
                ("remove", TouchChange::Remove),
            ],
            pr,
        );
    }
    if let Some(n) = o.get("new") {
        let at = o.at("new");
        let before = pr.0.len();
        if let Some(no) = Obj::new(
            n,
            &at,
            "a new symbol",
            &["path", "root", "container", "name", "kind", "signature"],
            &[],
            pr,
        ) {
            new_signature = no
                .string("signature", false, pr)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let file = no
                .string("path", true, pr)
                .map(str::trim)
                .unwrap_or_default();
            let name = no
                .string("name", true, pr)
                .map(str::trim)
                .unwrap_or_default();
            if no.get("name").is_some() && name.is_empty() {
                pr.add(no.at("name"), "is empty");
            }
            let container = no
                .string("container", false, pr)
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_owned);
            let root = no.root(pr);
            let kind = choice(no.get("kind"), &no.at("kind"), "a kind", &kinds(), pr);
            if let Some(kind) = kind
                && pr.0.len() == before
            {
                b.new = Some(NewBoxDraft {
                    path: file.to_owned(),
                    root,
                    container,
                    name: name.to_owned(),
                    kind,
                    signature: None,
                });
            }
        }
        bad |= b.new.is_none();
    }
    b.note = line(&o, "note", pr);
    if let Some(sig) = o.string("signature", false, pr) {
        let sig = sig.trim();
        if sig.is_empty() {
            pr.add(o.at("signature"), "is empty; leave it out");
        } else if sig.len() > MAX_SIGNATURE {
            pr.add(
                o.at("signature"),
                format!(
                    "is {} bytes; a signature is at most {MAX_SIGNATURE}: only the declaration, no body",
                    sig.len()
                ),
            );
        }
        b.signature = Some(sig.to_owned()).filter(|s| !s.is_empty());
    }
    if let Some(sig) = new_signature {
        if sig.len() > MAX_SIGNATURE {
            pr.add(
                key(&o.at("new"), "signature"),
                format!(
                    "is {} bytes; a signature is at most {MAX_SIGNATURE}: only the declaration, no body",
                    sig.len()
                ),
            );
        }
        match &b.signature {
            None => b.signature = Some(sig),
            Some(on_box) if *on_box == sig => {}
            Some(_) => pr.add(
                key(&o.at("new"), "signature"),
                "differs from the box's `signature`: give the signature once, as the box's `signature`.",
            ),
        }
    }
    if let Some(items) = o.array("members", false, pr) {
        if items.len() > MAX_MEMBERS {
            pr.add(
                o.at("members"),
                format!("has {} members; at most {MAX_MEMBERS}", items.len()),
            );
        }
        for (k, v) in items.iter().enumerate() {
            let at = index(&o.at("members"), k);
            if let Some(m) = Obj::new(v, &at, "a member", &["name", "text"], &[], pr) {
                b.members.push(Member {
                    name: m.text("name", MAX_LINE, true, pr),
                    text: line(&m, "text", pr),
                });
            }
        }
    }
    if let Some(items) = o.array("steps", false, pr) {
        b.steps = parse_steps(items, &o.at("steps"), pr);
    }
    if let Some(items) = o.array("parts", false, pr) {
        for (k, v) in items.iter().enumerate() {
            let at = index(&o.at("parts"), k);
            let Some(p) = Obj::new(
                v,
                &at,
                "a part",
                &["id", "title", "summary", "steps"],
                &[],
                pr,
            ) else {
                continue;
            };
            let steps = match p.array("steps", true, pr) {
                Some(items) => parse_steps(items, &p.at("steps"), pr),
                None => Vec::new(),
            };
            b.parts.push(PartDraft {
                id: id_of(&p, pr),
                title: line(&p, "title", pr),
                summary: line(&p, "summary", pr),
                steps,
            });
        }
    }
    if let Some(items) = o.array("failures", false, pr) {
        if items.len() > MAX_FAILURES {
            pr.add(
                o.at("failures"),
                format!("has {} failures; at most {MAX_FAILURES}", items.len()),
            );
        }
        for (k, v) in items.iter().enumerate() {
            let at = index(&o.at("failures"), k);
            let Some(f) = Obj::new(
                v,
                &at,
                "a failure",
                &["id", "when", "then", "step"],
                &[],
                pr,
            ) else {
                continue;
            };
            b.failures.push(FailureDraft {
                id: id_of(&f, pr),
                when: line(&f, "when", pr),
                then: line(&f, "then", pr),
                step: f
                    .string("step", true, pr)
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default(),
            });
        }
    }
    if let Some(d) = o.get("data") {
        let at = o.at("data");
        if let Some(d) = Obj::new(d, &at, "the data", &["reads", "writes"], &[], pr) {
            b.data = Some(DataDraft {
                reads: d.strings("reads", pr),
                writes: d.strings("writes", pr),
            });
        }
    }
    (b, bad)
}

fn parse_steps(items: &[Value], at: &str, pr: &mut Problems) -> Vec<StepDraft> {
    items
        .iter()
        .enumerate()
        .filter_map(|(k, v)| {
            let path = index(at, k);
            let o = Obj::new(v, &path, "a step", &["id", "text", "call", "steps"], &[], pr)?;
            let text = o
                .string("text", true, pr)
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            if o.get("text").is_some() && text.is_empty() {
                pr.add(o.at("text"), "is empty");
            }
            let call = match o.get("call") {
                None => None,
                Some(Value::String(l)) => Some(CallRefDraft::Link(l.trim().to_owned())),
                Some(v @ Value::Object(_)) => {
                    let at = o.at("call");
                    Obj::new(v, &at, "a call", &["symbol"], &[], pr).and_then(|c| match c
                        .get("symbol")
                    {
                        Some(s) => parse_symbol(s, &c.at("symbol"), pr)
                            .map(|symbol| CallRefDraft::Symbol { symbol }),
                        None => {
                            pr.add(c.at("symbol"), "is required");
                            None
                        }
                    })
                }
                Some(_) => {
                    pr.add(
                        o.at("call"),
                        "must be a link id (`\"l4\"`) or `{ \"symbol\": … }` for a call its box makes today",
                    );
                    None
                }
            };
            let steps = match o.array("steps", false, pr) {
                Some(items) => parse_steps(items, &o.at("steps"), pr),
                None => Vec::new(),
            };
            Some(StepDraft {
                id: id_of(&o, pr),
                text,
                call,
                steps,
            })
        })
        .collect()
}

/// An end of a link, or `None` (with a problem).
fn parse_end(v: Option<&Value>, path: &str, pr: &mut Problems) -> Option<EndDraft> {
    let Some(v) = v else {
        pr.add(
            path,
            "is required: `{ \"box\": id }` or `{ \"symbol\": … }`",
        );
        return None;
    };
    let o = Obj::new(v, path, "a link end", &["box", "symbol"], &[], pr)?;
    match (o.get("box"), o.get("symbol")) {
        (Some(Value::String(b)), None) => Some(EndDraft::Box {
            id: b.trim().to_owned(),
        }),
        (None, Some(s)) => {
            parse_symbol(s, &o.at("symbol"), pr).map(|symbol| EndDraft::Symbol { symbol })
        }
        (Some(_), None) => {
            pr.add(o.at("box"), "must be a box id");
            None
        }
        _ => {
            pr.add(
                path,
                "give `box` (a box of the change) or `symbol` (an existing one), not both",
            );
            None
        }
    }
}

fn parse_link(v: &Value, path: &str, pr: &mut Problems) -> (LinkDraft, bool) {
    let mut l = LinkDraft {
        id: String::new(),
        kind: LinkKind::Planned,
        from: EndDraft::Box { id: String::new() },
        to: EndDraft::Box { id: String::new() },
    };
    let Some(o) = Obj::new(v, path, "a link", &["id", "kind", "from", "to"], &[], pr) else {
        return (l, true);
    };
    l.id = id_of(&o, pr);
    if let Some(k) = choice(
        o.get("kind"),
        &o.at("kind"),
        "a link kind",
        &[
            ("planned", LinkKind::Planned),
            ("removed", LinkKind::Removed),
        ],
        pr,
    ) {
        l.kind = k;
    }
    let from = parse_end(o.get("from"), &o.at("from"), pr);
    let to = parse_end(o.get("to"), &o.at("to"), pr);
    let bad = from.is_none() || to.is_none();
    if let Some(f) = from {
        l.from = f;
    }
    if let Some(t) = to {
        l.to = t;
    }
    (l, bad)
}

fn parse_decision(v: &Value, path: &str, pr: &mut Problems) -> DecisionDraft {
    let mut d = DecisionDraft {
        id: String::new(),
        question: String::new(),
        options: Vec::new(),
        box_id: String::new(),
        step: None,
    };
    let Some(o) = Obj::new(
        v,
        path,
        "a decision",
        &["id", "question", "options", "box", "step"],
        &[],
        pr,
    ) else {
        return d;
    };
    d.id = id_of(&o, pr);
    d.question = o.text("question", MAX_TEXT, false, pr);
    d.options = o.strings("options", pr);
    d.box_id = o
        .string("box", true, pr)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    d.step = o
        .string("step", false, pr)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    d
}

fn parse_response(v: &Value, path: &str, pr: &mut Problems) -> ResponseDraft {
    let mut r = ResponseDraft {
        feedback: String::new(),
        outcome: ResponseOutcome::Done,
        note: String::new(),
    };
    let Some(o) = Obj::new(
        v,
        path,
        "a response",
        &["feedback", "outcome", "note"],
        &[],
        pr,
    ) else {
        return r;
    };
    r.feedback = o
        .string("feedback", true, pr)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    if let Some(outcome) = choice(
        o.get("outcome"),
        &o.at("outcome"),
        "an outcome",
        &[
            ("done", ResponseOutcome::Done),
            ("done_differently", ResponseOutcome::DoneDifferently),
            ("declined", ResponseOutcome::Declined),
        ],
        pr,
    ) {
        r.outcome = outcome;
    }
    r.note = line(&o, "note", pr);
    r
}

/// A box's name as the agent gave it: `RefundService.refund`.
pub(crate) fn box_name(b: &BoxDraft) -> String {
    if let Some(t) = &b.touches {
        return t.name.clone();
    }
    match &b.new {
        Some(n) => match &n.container {
            Some(c) => format!("{c}.{}", n.name),
            None => n.name.clone(),
        },
        None => b.id.clone(),
    }
}

/// An end's name as the agent gave it.
pub(crate) fn end_name(e: &EndDraft, draft: &SkeletonDraft) -> String {
    match e {
        EndDraft::Box { id } => draft
            .boxes
            .iter()
            .find(|b| &b.id == id)
            .map_or_else(|| id.clone(), box_name),
        EndDraft::Symbol { symbol } => symbol.name.clone(),
    }
}

/// Every step of `steps` with its depth (1 at the top) and path, depth
/// first.
fn walk<'a>(
    steps: &'a [StepDraft],
    at: &str,
    depth: usize,
    out: &mut Vec<(&'a StepDraft, usize, String)>,
) {
    for (k, s) in steps.iter().enumerate() {
        let path = index(at, k);
        out.push((s, depth, path.clone()));
        walk(&s.steps, &key(&path, "steps"), depth + 1, out);
    }
}

/// A box's steps, with their depth and path, depth first.
pub(crate) fn steps_of<'a>(b: &'a BoxDraft, at: &str) -> Vec<(&'a StepDraft, usize, String)> {
    let mut out = Vec::new();
    walk(&b.steps, &key(at, "steps"), 1, &mut out);
    for (k, p) in b.parts.iter().enumerate() {
        walk(
            &p.steps,
            &key(&index(&key(at, "parts"), k), "steps"),
            1,
            &mut out,
        );
    }
    out
}

/// Pass 2: what the schema cannot say. `sent` are the feedback items the
/// revision before was sent back with (`sent_with`, its number), which
/// this revision's `responses` must answer, each once.
pub(crate) fn check(
    draft: &SkeletonDraft,
    broken: &Broken,
    sent: &[FeedbackItem],
    sent_with: Option<u32>,
    pr: &mut Problems,
) {
    check_ids(draft, pr);
    let box_ids: Vec<&str> = draft.boxes.iter().map(|b| b.id.as_str()).collect();
    let link_by_id: HashMap<&str, &LinkDraft> =
        draft.links.iter().map(|l| (l.id.as_str(), l)).collect();

    // Boxes.
    // By file, root and name (and line, or container): the box first naming it.
    let mut seen_touches: HashMap<String, &str> = HashMap::new();
    let mut seen_new: HashMap<String, &str> = HashMap::new();
    for (i, b) in draft.boxes.iter().enumerate() {
        let at = index("boxes", i);
        match (&b.touches, &b.new) {
            (Some(_), Some(_)) => pr.add(
                &at,
                "Give either `touches` (an existing symbol) or `new` (one the change adds), not both.",
            ),
            (None, None) if !broken.symbol.contains(&i) => pr.add(
                &at,
                "Give either `touches` (an existing symbol) or `new` (one the change adds), not both.",
            ),
            _ => {}
        }
        if b.new.is_some() && b.change.is_some() {
            pr.add(
                key(&at, "change"),
                "`change` goes with `touches`: a new box is added. Leave it out.",
            );
        }
        if let Some(t) = &b.touches {
            let k = format!(
                "{:?}\u{0}{}\u{0}{}\u{0}{:?}",
                t.root.map(|r| r.0),
                t.path.trim_start_matches("./"),
                t.name,
                t.line
            );
            if let Some(first) = seen_touches.get(&k) {
                pr.add(
                    key(&at, "touches"),
                    format!(
                        "`{}` is already box `{first}`: put everything about it in one box.",
                        t.name
                    ),
                );
            } else {
                seen_touches.insert(k, &b.id);
            }
        }
        if let Some(n) = &b.new {
            let k = format!(
                "{:?}\u{0}{}\u{0}{:?}\u{0}{}",
                n.root.map(|r| r.0),
                n.path.trim_start_matches("./"),
                n.container,
                n.name
            );
            if let Some(first) = seen_new.get(&k) {
                pr.add(
                    key(&at, "new"),
                    format!(
                        "`{}` is already box `{first}`: put everything about it in one box.",
                        box_name(b)
                    ),
                );
            } else {
                seen_new.insert(k, &b.id);
            }
            if n.kind.needs_signature() && b.signature.is_none() {
                pr.add(
                    key(&at, "signature"),
                    format!("A new {} needs its `signature`.", n.kind.as_str()),
                );
            }
        }
        let new_type = b.new.as_ref().is_some_and(|n| n.kind == NewKind::Type);
        if !b.members.is_empty() && !new_type && !broken.symbol.contains(&i) {
            pr.add(key(&at, "members"), "Only a new type lists `members`.");
        }
        check_body(b, &at, &link_by_id, pr);
    }

    // Links: a box's calls start at a box of the change.
    for (i, l) in draft.links.iter().enumerate() {
        if broken.link.contains(&i) {
            continue;
        }
        let at = index("links", i);
        match &l.from {
            EndDraft::Symbol { symbol } => {
                let what = match l.kind {
                    LinkKind::Removed => "removes",
                    LinkKind::Planned => "adds",
                };
                pr.add(
                    key(&at, "from"),
                    format!(
                        "Link `{}` {what} a call from `{}`, which is not a box of the change: add it as a touched box, or drop the link.",
                        l.id, symbol.name
                    ),
                );
            }
            EndDraft::Box { id } if !box_ids.contains(&id.as_str()) => pr.add(
                key(&at, "from"),
                format!(
                    "Link `{}` comes from `{id}`, which is not a box of the change. The box ids are {}.",
                    l.id,
                    box_ids.join(", ")
                ),
            ),
            EndDraft::Box { .. } => {}
        }
        if let EndDraft::Box { id } = &l.to
            && !box_ids.contains(&id.as_str())
        {
            pr.add(
                key(&at, "to"),
                format!(
                    "Link `{}` goes to `{id}`, which is neither a box nor a known symbol. Name an existing symbol as `{{ \"symbol\": … }}`.",
                    l.id
                ),
            );
        }
        // A planned link from a box with steps is named by one of them.
        if l.kind == LinkKind::Planned
            && let EndDraft::Box { id } = &l.from
            && let Some((bi, b)) = draft.boxes.iter().enumerate().find(|(_, b)| &b.id == id)
            && !(b.steps.is_empty() && b.parts.is_empty())
            && !steps_of(b, &index("boxes", bi))
                .iter()
                .any(|(s, ..)| matches!(&s.call, Some(CallRefDraft::Link(x)) if *x == l.id))
        {
            pr.add(
                &at,
                format!(
                    "Link `{}` ({} → {}) is not named by any step of `{id}`: add `call: \"{}\"` to the step that makes the call, or drop the link.",
                    l.id,
                    end_name(&l.from, draft),
                    end_name(&l.to, draft),
                    l.id
                ),
            );
        }
    }

    // Decisions.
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
        if d.box_id.is_empty() {
            continue;
        }
        let Some((bi, b)) = draft
            .boxes
            .iter()
            .enumerate()
            .find(|(_, b)| b.id == d.box_id)
        else {
            pr.add(
                key(&at, "box"),
                format!(
                    "Decision `{}` is about box `{}`, which does not exist. The box ids are {}.",
                    d.id,
                    d.box_id,
                    box_ids.join(", ")
                ),
            );
            continue;
        };
        if let Some(step) = &d.step
            && !steps_of(b, &index("boxes", bi))
                .iter()
                .any(|(s, ..)| &s.id == step)
        {
            pr.add(
                key(&at, "step"),
                format!(
                    "Decision `{}` is at step `{step}`, which is not in box `{}`.",
                    d.id, b.id
                ),
            );
        }
    }

    // Responses: one to every item sent back, none to anything else.
    let mut answered: HashMap<&str, usize> = HashMap::new();
    for (i, r) in draft.responses.iter().enumerate() {
        let at = index("responses", i);
        if r.feedback.is_empty() {
            continue;
        }
        if !sent.iter().any(|f| f.id == r.feedback) {
            let was = match (sent_with, sent.is_empty()) {
                (Some(rev), false) => format!(
                    "the items sent back with revision {rev} are {}",
                    sent.iter()
                        .map(|f| f.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                _ => "no feedback was sent back with the revision before; leave `responses` out"
                    .to_owned(),
            };
            pr.add(
                key(&at, "feedback"),
                format!(
                    "`{}` is not a feedback item the user sent back: {was}.",
                    r.feedback
                ),
            );
            continue;
        }
        if answered.insert(&r.feedback, i).is_some() {
            pr.add(
                key(&at, "feedback"),
                format!(
                    "The user's feedback `{}` has another response already: give one per item.",
                    r.feedback
                ),
            );
        }
    }
    for f in sent {
        if answered.contains_key(f.id.as_str()) {
            continue;
        }
        let said = match f.action.text() {
            Some(t) => format!(": \u{201c}{}\u{201d}", short(t)),
            None => String::new(),
        };
        pr.add(
            "responses",
            format!(
                "The user's feedback `{}` ({} on {}{said}) has no response: add one to `responses` with done, done_differently or declined and a one-line note.",
                f.id,
                f.action.as_str(),
                f.target.describe()
            ),
        );
    }
}

/// `text`'s first line, cut to 80 characters.
pub(crate) fn short(text: &str) -> String {
    let first = text.lines().next().unwrap_or("");
    if first.chars().count() > 80 || text.contains('\n') {
        let cut: String = first.chars().take(80).collect();
        format!("{cut}…")
    } else {
        first.to_owned()
    }
}

/// Ids: well formed; box, link and decision ids unique across the
/// skeleton; part, step and failure ids unique within their box (every box
/// may number its steps `s1`, `s2`, …).
fn check_ids(draft: &SkeletonDraft, pr: &mut Problems) {
    // (id, what it is, its path)
    type Inside<'a> = Vec<(&'a str, &'static str, String)>;
    let mut global: Vec<(&str, String, String)> = Vec::new();
    let mut scoped: Vec<(&str, Inside<'_>)> = Vec::new();
    for (i, b) in draft.boxes.iter().enumerate() {
        let at = index("boxes", i);
        global.push((&b.id, format!("box `{}`", b.id), key(&at, "id")));
        let mut inside: Inside<'_> = Vec::new();
        for (k, p) in b.parts.iter().enumerate() {
            inside.push((&p.id, "a part", key(&index(&key(&at, "parts"), k), "id")));
        }
        for (s, _, path) in steps_of(b, &at) {
            inside.push((&s.id, "a step", key(&path, "id")));
        }
        for (k, f) in b.failures.iter().enumerate() {
            inside.push((
                &f.id,
                "a failure",
                key(&index(&key(&at, "failures"), k), "id"),
            ));
        }
        scoped.push((&b.id, inside));
    }
    for (i, l) in draft.links.iter().enumerate() {
        global.push((
            &l.id,
            format!("link `{}`", l.id),
            key(&index("links", i), "id"),
        ));
    }
    for (i, d) in draft.decisions.iter().enumerate() {
        global.push((
            &d.id,
            format!("decision `{}`", d.id),
            key(&index("decisions", i), "id"),
        ));
    }
    let mut first: HashMap<&str, &str> = HashMap::new();
    for (id, what, path) in &global {
        if !well_formed(id, path, pr) {
            continue;
        }
        match first.get(id) {
            Some(before) => pr.add(
                path,
                format!(
                    "Id `{id}` is used twice ({before} and {what}): box, link and decision ids are unique across the skeleton."
                ),
            ),
            None => {
                first.insert(id, what);
            }
        }
    }
    for (box_id, inside) in &scoped {
        let mut first: HashMap<&str, &str> = HashMap::new();
        for (id, what, path) in inside {
            if !well_formed(id, path, pr) {
                continue;
            }
            match first.get(id) {
                Some(before) => pr.add(
                    path,
                    format!(
                        "Id `{id}` is used twice in box `{box_id}` ({before} and {what}): part, step and failure ids are unique within their box."
                    ),
                ),
                None => {
                    first.insert(id, what);
                }
            }
        }
    }
}

/// Whether `id` is empty (reported by the shape pass) or well formed;
/// reports it when it is neither.
fn well_formed(id: &str, path: &str, pr: &mut Problems) -> bool {
    if id.is_empty() {
        return false;
    }
    if !valid_id(id) {
        pr.add(
            path,
            format!(
                "Id `{id}` is not valid: use 1 to {MAX_ID} lowercase letters, digits and `-`, starting with a letter or digit (`s5`, `refund-partial`)."
            ),
        );
        return false;
    }
    true
}

/// A box's steps or parts: at most seven a level, three levels deep, 60 in
/// all, one line each; calls naming links of this box; failures at its
/// steps.
fn check_body(b: &BoxDraft, at: &str, links: &HashMap<&str, &LinkDraft>, pr: &mut Problems) {
    if !b.steps.is_empty() && !b.parts.is_empty() {
        pr.add(at, "Give `steps` or `parts`, not both.");
    }
    if b.steps.len() > MAX_LEVEL_STEPS {
        pr.add(
            key(at, "steps"),
            format!(
                "Box `{}` has {} steps at its top level: group them into `parts` of at most {MAX_LEVEL_STEPS}, each with a title and a one-line summary.",
                b.id,
                b.steps.len()
            ),
        );
    }
    if b.parts.len() > MAX_LEVEL_STEPS {
        pr.add(
            key(at, "parts"),
            format!(
                "Box `{}` has {} parts: at most {MAX_LEVEL_STEPS}. Split the box into boxes of their own.",
                b.id,
                b.parts.len()
            ),
        );
    }
    for (k, p) in b.parts.iter().enumerate() {
        let path = index(&key(at, "parts"), k);
        if p.steps.is_empty() {
            pr.add(
                key(&path, "steps"),
                format!("Part `{}` has no steps.", p.id),
            );
        }
        if p.steps.len() > MAX_LEVEL_STEPS {
            pr.add(
                key(&path, "steps"),
                format!(
                    "Part `{}` of box `{}` has {} steps: at most {MAX_LEVEL_STEPS}. Split it into two parts.",
                    p.id,
                    b.id,
                    p.steps.len()
                ),
            );
        }
    }
    let steps = steps_of(b, at);
    if steps.len() > MAX_BOX_STEPS {
        pr.add(
            at,
            format!(
                "Box `{}` has {} steps: at most {MAX_BOX_STEPS}. Split it into boxes of their own.",
                b.id,
                steps.len()
            ),
        );
    }
    let mut too_deep = false;
    for (s, depth, path) in &steps {
        if s.steps.len() > MAX_LEVEL_STEPS {
            pr.add(
                key(path, "steps"),
                format!(
                    "Step `{}` has {} branches: at most {MAX_LEVEL_STEPS}. Group them, or make the inner logic a part.",
                    s.id,
                    s.steps.len()
                ),
            );
        }
        if *depth > MAX_DEPTH && !too_deep {
            too_deep = true;
            pr.add(
                path,
                format!(
                    "Step `{}` nests {depth} levels deep: at most {MAX_DEPTH}. Make the inner logic a part, or a box of its own.",
                    s.id
                ),
            );
        }
        if s.text.contains('\n') || s.text.chars().count() > MAX_LINE {
            pr.add(
                key(path, "text"),
                format!(
                    "Step `{}` is longer than one line: split it, or nest the detail as branches.",
                    s.id
                ),
            );
        }
        if let Some(CallRefDraft::Link(l)) = &s.call {
            match links.get(l.as_str()) {
                None => pr.add(
                    key(path, "call"),
                    format!("Step `{}` calls `{l}`, which does not exist.", s.id),
                ),
                Some(link) => match &link.from {
                    EndDraft::Box { id } if *id != b.id => pr.add(
                        key(path, "call"),
                        format!(
                            "Step `{}` is in box `{}` but link `{l}` starts at `{id}`.",
                            s.id, b.id
                        ),
                    ),
                    _ if link.kind == LinkKind::Removed => pr.add(
                        key(path, "call"),
                        format!(
                            "Step `{}` calls `{l}`, a link the change removes: a step names the calls it makes.",
                            s.id
                        ),
                    ),
                    _ => {}
                },
            }
        }
    }
    for (k, f) in b.failures.iter().enumerate() {
        if f.step.is_empty() || steps.iter().any(|(s, ..)| s.id == f.step) {
            continue;
        }
        pr.add(
            key(&index(&key(at, "failures"), k), "step"),
            format!(
                "Failure `{}` is at step `{}`, which is not in box `{}`.",
                f.id, f.step, b.id
            ),
        );
    }
}
