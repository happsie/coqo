// SPDX-License-Identifier: Apache-2.0

//! The user's feedback on a revision (ADR 0064 §5): comments, edits and
//! removals on a step, part, box or link (a decision takes comments only),
//! kept pending in the revision until it is sent back or approved with; and
//! the approved record, with the pending edits and removals applied and the
//! comments as notes.

use std::collections::{HashMap, HashSet};

use coqo_protocol::ErrorObject;
use coqo_protocol::methods::skeletons::{
    ApprovedSkeleton, Body, BoxField, FeedbackAction, FeedbackItem, FeedbackOp, FeedbackParams,
    FeedbackState, GraphEnd, GraphNode, GraphRole, GraphSymbol, MAX_ANSWER, MAX_LINE, MAX_TEXT,
    MapBox, Skeleton, Step, StepCall, Target,
};

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::invalid_params(message.into())
}

/// The target `p` is about: its own for `add`, its item's otherwise.
pub(super) fn target_of(p: &FeedbackParams, s: &Skeleton) -> Option<Target> {
    match p.op {
        FeedbackOp::Add => p.target.clone(),
        _ => p
            .item
            .as_ref()
            .and_then(|id| s.feedback.iter().find(|f| &f.id == id))
            .map(|f| f.target.clone()),
    }
}

/// A step of `steps` (or a branch of one), by id.
fn find_step<'a>(steps: &'a [Step], id: &str) -> Option<&'a Step> {
    steps.iter().find_map(|s| {
        (s.id == id)
            .then_some(s)
            .or_else(|| find_step(&s.steps, id))
    })
}

fn find_step_mut<'a>(steps: &'a mut [Step], id: &str) -> Option<&'a mut Step> {
    for s in steps.iter_mut() {
        if s.id == id {
            return Some(s);
        }
        if let Some(found) = find_step_mut(&mut s.steps, id) {
            return Some(found);
        }
    }
    None
}

/// Every list of top-level steps of `body`.
fn lists_mut(body: &mut Body) -> Vec<&mut Vec<Step>> {
    match body {
        Body::Steps(steps) => vec![steps],
        Body::Parts(parts) => parts.iter_mut().map(|p| &mut p.steps).collect(),
    }
}

fn box_step<'a>(b: &'a MapBox, id: &str) -> Option<&'a Step> {
    match &b.body {
        Body::Steps(steps) => find_step(steps, id),
        Body::Parts(parts) => parts.iter().find_map(|p| find_step(&p.steps, id)),
    }
}

/// Check `target` names one thing of `s` that `action` can be said of.
fn check(s: &Skeleton, target: &Target, action: &FeedbackAction) -> Result<(), ErrorObject> {
    let what = target.describe();
    let named = [
        target.step.is_some(),
        target.part.is_some(),
        target.link.is_some(),
        target.decision.is_some(),
    ]
    .iter()
    .filter(|x| **x)
    .count();
    let needs_box = target.step.is_some() || target.part.is_some();
    if named > 1
        || (needs_box && target.box_id.is_none())
        || (!needs_box && named == 1 && target.box_id.is_some())
        || (named == 0 && target.box_id.is_none())
        || (target.field.is_some() && named > 0)
    {
        return Err(invalid(
            "the target names one thing: a box (with its `field`), a step or part of a box, a link, or a decision",
        ));
    }
    match action {
        FeedbackAction::Comment { text } | FeedbackAction::Edit { text } => {
            if text.trim().is_empty() {
                return Err(invalid(format!("the {} is empty", action.as_str())));
            }
            if text.len() > MAX_ANSWER {
                return Err(invalid(format!(
                    "the {} is longer than {MAX_ANSWER} bytes",
                    action.as_str()
                )));
            }
        }
        FeedbackAction::Remove => {}
    }
    let edit = matches!(action, FeedbackAction::Edit { .. });
    let text = action.text().unwrap_or_default().trim();
    if let Some(d) = &target.decision {
        if !s.decisions.iter().any(|x| &x.id == d) {
            return Err(invalid(format!(
                "revision {} has no decision `{d}`",
                s.revision
            )));
        }
        if !matches!(action, FeedbackAction::Comment { .. }) {
            return Err(invalid(format!(
                "{what} takes comments only: answer it to choose"
            )));
        }
        return Ok(());
    }
    if let Some(l) = &target.link {
        if !s.links.iter().any(|x| &x.id == l) {
            return Err(invalid(format!(
                "revision {} has no link `{l}`",
                s.revision
            )));
        }
        return Ok(());
    }
    let Some(b) = target.box_id.as_deref().and_then(|b| s.map_box(b)) else {
        return Err(invalid(format!(
            "revision {} has no box `{}`",
            s.revision,
            target.box_id.as_deref().unwrap_or_default()
        )));
    };
    if let Some(step) = &target.step {
        if box_step(b, step).is_none() {
            return Err(invalid(format!("box `{}` has no step `{step}`", b.id)));
        }
        if edit && (text.contains('\n') || text.chars().count() > MAX_LINE) {
            return Err(invalid(format!(
                "a step is one line of at most {MAX_LINE} characters"
            )));
        }
        return Ok(());
    }
    if let Some(part) = &target.part {
        if !b.body.parts().iter().any(|p| &p.id == part) {
            return Err(invalid(format!("box `{}` has no part `{part}`", b.id)));
        }
        if edit {
            let mut lines = text.lines();
            let title = lines.next().unwrap_or_default().trim();
            let summary = lines.collect::<Vec<_>>().join(" ");
            if title.is_empty()
                || title.chars().count() > MAX_LINE
                || summary.chars().count() > MAX_LINE
            {
                return Err(invalid(format!(
                    "a part's edit is its title, then its summary on the next line, each at most {MAX_LINE} characters"
                )));
            }
        }
        return Ok(());
    }
    if edit && text.len() > MAX_TEXT {
        return Err(invalid(format!("the edit is longer than {MAX_TEXT} bytes")));
    }
    if edit && target.field != Some(BoxField::Signature) && text.contains('\n') {
        return Err(invalid("a box's note is one line"));
    }
    Ok(())
}

/// Apply `p` to `s`: a new item gets id `next`; written at `now`.
pub(super) fn apply_op(
    s: &mut Skeleton,
    p: FeedbackParams,
    next: &str,
    now: i64,
) -> Result<(), ErrorObject> {
    match p.op {
        FeedbackOp::Add => {
            let (Some(target), Some(action)) = (p.target, p.action) else {
                return Err(invalid("`add` takes a `target` and an `action`"));
            };
            check(s, &target, &action)?;
            s.feedback.push(FeedbackItem {
                id: next.to_owned(),
                target,
                action: trimmed(action),
                state: FeedbackState::Pending,
                revision: s.revision,
                created_at: now,
            });
        }
        FeedbackOp::Update | FeedbackOp::Discard => {
            let Some(id) = p.item else {
                return Err(invalid("`update` and `discard` take the `item`"));
            };
            let Some(at) = s.feedback.iter().position(|f| f.id == id) else {
                return Err(invalid(format!(
                    "revision {} has no feedback item `{id}`",
                    s.revision
                )));
            };
            if s.feedback[at].state != FeedbackState::Pending {
                return Err(invalid(format!(
                    "feedback item `{id}` was sent already; it cannot change"
                )));
            }
            if p.op == FeedbackOp::Discard {
                s.feedback.remove(at);
            } else {
                let Some(action) = p.action else {
                    return Err(invalid("`update` takes an `action`"));
                };
                let target = s.feedback[at].target.clone();
                check(s, &target, &action)?;
                s.feedback[at].action = trimmed(action);
            }
        }
    }
    Ok(())
}

fn trimmed(action: FeedbackAction) -> FeedbackAction {
    match action {
        FeedbackAction::Comment { text } => FeedbackAction::Comment {
            text: text.trim().to_owned(),
        },
        FeedbackAction::Edit { text } => FeedbackAction::Edit {
            text: text.trim().to_owned(),
        },
        FeedbackAction::Remove => FeedbackAction::Remove,
    }
}

/// Drop `id` (with its branches) from `steps`; the ids dropped go to
/// `gone`.
fn remove_step(steps: &mut Vec<Step>, id: &str, gone: &mut HashSet<String>) -> bool {
    if let Some(at) = steps.iter().position(|s| s.id == id) {
        let s = steps.remove(at);
        collect(&s, gone);
        return true;
    }
    steps
        .iter_mut()
        .any(|s| remove_step(&mut s.steps, id, gone))
}

fn collect(s: &Step, gone: &mut HashSet<String>) {
    gone.insert(s.id.clone());
    for b in &s.steps {
        collect(b, gone);
    }
}

fn clear_calls(steps: &mut [Step], links: &HashSet<String>) {
    for s in steps {
        if matches!(&s.call, Some(StepCall::Link(l)) if links.contains(l)) {
            s.call = None;
        }
        clear_calls(&mut s.steps, links);
    }
}

/// The approved record of `s`: its pending edits and removals applied (a
/// link edit's new end from `ends`, by item id), its pending comments as
/// notes. Also the items, now `applied`.
pub(super) fn approved_record(
    s: &Skeleton,
    ends: &HashMap<String, (GraphEnd, Option<GraphSymbol>)>,
) -> (ApprovedSkeleton, Vec<FeedbackItem>) {
    let mut boxes = s.boxes.clone();
    let mut links = s.links.clone();
    let mut decisions = s.decisions.clone();
    let mut graph = s.shown_graph().cloned().unwrap_or_default();
    let mut notes = Vec::new();
    let mut edited = Vec::new();
    let pending: Vec<FeedbackItem> = s
        .pending_feedback()
        .cloned()
        .map(|mut f| {
            f.state = FeedbackState::Applied;
            f
        })
        .collect();
    // Edits first, then removals, so an edit of something removed is moot.
    for f in &pending {
        let FeedbackAction::Edit { text } = &f.action else {
            continue;
        };
        let t = &f.target;
        let b = t
            .box_id
            .as_deref()
            .and_then(|id| boxes.iter_mut().find(|b| b.id == id));
        match (b, &t.step, &t.part, &t.link) {
            (Some(b), Some(step), _, _) => {
                for list in lists_mut(&mut b.body) {
                    if let Some(st) = find_step_mut(list, step) {
                        st.text.clone_from(text);
                    }
                }
            }
            (Some(b), None, Some(part), _) => {
                if let Body::Parts(parts) = &mut b.body
                    && let Some(p) = parts.iter_mut().find(|p| &p.id == part)
                {
                    let mut lines = text.lines();
                    p.title = lines.next().unwrap_or_default().trim().to_owned();
                    p.summary = lines.collect::<Vec<_>>().join(" ").trim().to_owned();
                }
            }
            (Some(b), None, None, _) => match t.field {
                Some(BoxField::Signature) => b.signature = Some(text.clone()),
                _ => b.note.clone_from(text),
            },
            (None, _, _, Some(link)) => {
                if let (Some(l), Some((end, symbol))) =
                    (links.iter_mut().find(|l| &l.id == link), ends.get(&f.id))
                {
                    l.to = end.clone();
                    l.on_graph = None;
                    if let (GraphEnd::Node(k), Some(symbol)) = (end, symbol)
                        && graph.node(k).is_none()
                    {
                        graph.nodes.push(GraphNode {
                            key: k.clone(),
                            symbol: symbol.clone(),
                            role: GraphRole::Target,
                            test: false,
                            more_callers: 0,
                        });
                    }
                }
            }
            _ => continue,
        }
        edited.push(t.clone());
    }
    let mut gone_links: HashSet<String> = HashSet::new();
    for f in &pending {
        if f.action != FeedbackAction::Remove {
            continue;
        }
        let t = &f.target;
        if let Some(link) = &t.link {
            links.retain(|l| &l.id != link);
            gone_links.insert(link.clone());
        } else if let Some(bid) = &t.box_id {
            let Some(b) = boxes.iter_mut().find(|b| &b.id == bid) else {
                continue;
            };
            let mut gone_steps = HashSet::new();
            if let Some(step) = &t.step {
                for list in lists_mut(&mut b.body) {
                    if remove_step(list, step, &mut gone_steps) {
                        break;
                    }
                }
            } else if let Some(part) = &t.part {
                if let Body::Parts(parts) = &mut b.body
                    && let Some(at) = parts.iter().position(|p| &p.id == part)
                {
                    for st in &parts.remove(at).steps {
                        collect(st, &mut gone_steps);
                    }
                }
            } else {
                boxes.retain(|b| &b.id != bid);
                let from_box = GraphEnd::Box(bid.clone());
                for l in links
                    .iter()
                    .filter(|l| l.from == from_box || l.to == from_box)
                {
                    gone_links.insert(l.id.clone());
                }
                links.retain(|l| l.from != from_box && l.to != from_box);
                decisions.retain(|d| d.box_id.as_deref() != Some(bid.as_str()));
                edited.push(t.clone());
                continue;
            }
            b.failures.retain(|x| !gone_steps.contains(&x.step));
            for d in decisions
                .iter_mut()
                .filter(|d| d.box_id.as_deref() == Some(bid.as_str()))
            {
                if d.step.as_ref().is_some_and(|st| gone_steps.contains(st)) {
                    d.step = None;
                }
            }
        }
        edited.push(t.clone());
    }
    for b in &mut boxes {
        for list in lists_mut(&mut b.body) {
            clear_calls(list, &gone_links);
        }
    }
    for f in &pending {
        if matches!(f.action, FeedbackAction::Comment { .. }) {
            notes.push(f.clone());
        }
    }
    (
        ApprovedSkeleton {
            revision: s.revision,
            boxes,
            links,
            decisions,
            notes,
            edited,
            graph,
        },
        pending,
    )
}
