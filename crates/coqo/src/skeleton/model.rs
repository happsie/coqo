// SPDX-License-Identifier: Apache-2.0

//! The stub diff as rows (board 9), and what the review counts.
//!
//! The review draws its body as one flat list of [`Row`]s, each a direct
//! child of the scrolled column, so the seen tracker can tell exactly which
//! rows were on screen. One card per file: a header, the code rows (context
//! far from any change folds), and, between them, a flow's steps as ghost
//! rows at their `after` anchors. Pending comments, the comment field and
//! the open decision popover are rows of their own under the row they are
//! on.
//!
//! The user's edits (#279) have rows too: a file whose stub is being edited
//! shows its header, then the stub editor ([`RowKind::StubEditor`]) in place
//! of its code rows, and a step being added is a field ([`RowKind::NewStep`])
//! at the place it goes, among the ghost rows.
//!
//! The proposing session's open questions pinned to code (#561) have a row
//! under the line they are pinned to, when that file is in the review, so
//! the user sees them where they read, not only in the Questions pane.
//!
//! Each row that must be seen carries a stable key: an element is seen
//! once every one of its keyed rows has been on screen long enough.
//! A shape's keyed rows are its file's added and removed lines (or its
//! header, if nothing changes); a flow's are its ghost rows. Comparing r2
//! with r1, only what changed counts.

use std::collections::{HashMap, HashSet};

use coqo_protocol::methods::{
    git::LineKind,
    questions::QuestionId,
    skeletons::{Decision, ReviewGaps, ShapeChange, Skeleton, SkeletonAnchor},
    workspace::RootId,
};

/// An open question of the proposing session, pinned to a line of the
/// worktree (#561).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pinned {
    pub id: QuestionId,
    pub root: RootId,
    pub path: String,
    /// The 0-based worktree line it is pinned to (its first).
    pub line: u32,
    /// The 0-based worktree line after its last (#610: the whole range is
    /// marked).
    pub end: u32,
}

use super::source::{Compare, StubFile};

/// The step id of the step being added ([`Input::new_step`]): never a real
/// one (step ids are letters, digits, `.`, `_` and `-`).
pub const NEW_STEP: &str = "+new";

/// Where a step being added goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewStepAt {
    /// The flow element (index into the skeleton's elements).
    pub element: usize,
    /// Its place in the flow's steps.
    pub index: usize,
    /// The 0-based worktree line it goes after.
    pub after: u32,
}

/// Unchanged lines kept around each change, step and comment.
pub const CONTEXT: usize = 3;
/// The shortest run of unchanged lines that folds.
pub const MIN_FOLD: usize = 4;

/// Where a pending comment is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CommentAt {
    /// A line of a file, on the new side (1-based).
    Line { path: String, line: u32 },
    /// A flow step.
    Step { element: String, step: String },
}

/// A review comment the user wrote, sent with Send back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingComment {
    pub id: u64,
    pub at: CommentAt,
    pub text: String,
}

/// How a step differs from the revision before (comparing r2 with r1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepChange {
    /// The same, or not compared.
    Same,
    /// New in this revision.
    Added,
    /// Gone in this revision (the old step).
    Removed,
    /// Reworded: the old text.
    Old,
    /// Reworded: the new text.
    New,
}

/// A flow step drawn between the code rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ghost {
    pub file: usize,
    /// The flow element (index into the skeleton's elements).
    pub element: usize,
    pub step: String,
    /// 1-based, within the element.
    pub number: usize,
    pub text: String,
    pub change: StepChange,
}

impl Ghost {
    /// Whether the step is in this revision (not the old side of a change).
    pub fn is_current(&self) -> bool {
        !matches!(self.change, StepChange::Removed | StepChange::Old)
    }
}

/// What a row is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowKind {
    /// Space between two files' cards.
    Gap,
    /// A file's header.
    Header(usize),
    /// A file that only moves: its header is all of it.
    Moved(usize),
    /// Line `line` of file `file`'s lines.
    Line {
        file: usize,
        line: usize,
    },
    /// Lines `from..to` of file `file`, folded.
    Fold {
        file: usize,
        from: usize,
        to: usize,
    },
    Ghost(Ghost),
    /// "+ Add a step here", after a flow's last step, with the flow's
    /// "edited by you" and **Revert to proposal** once edited.
    AddStep {
        file: usize,
        element: usize,
    },
    /// The field of a step being added to flow `element`.
    NewStep {
        file: usize,
        element: usize,
    },
    /// The stub editor of file `file`, in place of its code rows.
    StubEditor(usize),
    /// Pending comment `id`.
    Comment(u64),
    /// The comment field.
    Composer,
    /// Decision `id`'s popover.
    Decision(String),
    /// An open question of the proposing session, under its line.
    Question(QuestionId),
    /// The bottom of a file's card.
    End(usize),
}

/// One row of the stub diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    /// The element the row belongs to (index into the skeleton's elements).
    pub element: Option<usize>,
    /// Set when the row is one its element needs seen: the key its time on
    /// screen is kept under.
    pub probe: Option<String>,
    /// Decisions whose chip is on this row (ids).
    pub decisions: Vec<String>,
    /// Set when the row is in the open decision's range: whether it is the
    /// range's first row and whether it is its last.
    pub range: Option<(bool, bool)>,
}

impl Row {
    fn new(kind: RowKind, element: Option<usize>) -> Self {
        Self {
            kind,
            element,
            probe: None,
            decisions: Vec::new(),
            range: None,
        }
    }
}

/// The rows of a stub diff, and where things are in them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rows {
    pub rows: Vec<Row>,
    /// Each element's first row (by element id): where the outline goes.
    pub first: HashMap<String, usize>,
    /// Each step's ghost row (by step id).
    pub steps: HashMap<String, usize>,
    /// The row each decision's chip is on (by decision id).
    pub decisions: HashMap<String, usize>,
    /// Each element's probe keys (by element id).
    pub probes: HashMap<String, Vec<String>>,
    /// The row of each question shown in the diff.
    pub questions: HashMap<QuestionId, usize>,
}

/// What the rows are built from.
pub struct Input<'a> {
    pub skeleton: &'a Skeleton,
    pub previous: Option<&'a Skeleton>,
    pub compare: Compare,
    pub files: &'a [StubFile],
    /// Folds opened, by (file, first folded line).
    pub expanded: &'a HashSet<(usize, usize)>,
    /// Fold nothing: every line of every file is a row (the review shows
    /// each file whole in a code editor, #610).
    pub whole: bool,
    pub comments: &'a [PendingComment],
    pub composer: Option<&'a CommentAt>,
    pub open_decision: Option<&'a str>,
    /// The file whose stub is being edited.
    pub editing_stub: Option<usize>,
    /// The step being added.
    pub new_step: Option<NewStepAt>,
    /// The proposing session's open questions pinned to code.
    pub questions: &'a [Pinned],
}

/// The 0-based worktree line a step goes after.
pub fn after_line(a: &SkeletonAnchor) -> u32 {
    a.resolution
        .and_then(|r| r.range)
        .unwrap_or(a.anchor.range)
        .start
        .line
}

/// The 0-based worktree lines a flow is anchored on.
fn anchor_lines(a: &SkeletonAnchor) -> std::ops::Range<u32> {
    let span = a.resolution.and_then(|r| r.range).unwrap_or(a.anchor.range);
    crate::questions::span_lines(&span)
}

/// The new-side line (1-based) that worktree line `line` (0-based) is now,
/// or the nearest one above it that is still there (0: none).
pub(crate) fn to_new(file: &StubFile, line: u32) -> u32 {
    let ix = (line as usize).min(file.worktree_to_new.len());
    file.worktree_to_new[..ix.saturating_add(1).min(file.worktree_to_new.len())]
        .iter()
        .rev()
        .find_map(|n| *n)
        .unwrap_or(0)
}

/// Where a ghost row goes: before the first line whose new-side number is
/// past `after` (1-based), so it follows the line and any lines the stub
/// removes right after it.
fn insertion(file: &StubFile, after: u32) -> usize {
    let lines = file.lines();
    lines
        .iter()
        .position(|l| l.new_line.is_some_and(|n| n > after))
        .unwrap_or(lines.len())
}

/// The ghost rows of file `fi`, as (insert before line index, ghost).
fn ghosts(input: &Input, fi: usize) -> Vec<(usize, Ghost)> {
    let file = &input.files[fi];
    let s = input.skeleton;
    let mut out = Vec::new();
    for &ix in &file.flows {
        let Some(flow) = &s.elements[ix].flow else {
            continue;
        };
        let before = (input.compare == Compare::Previous)
            .then(|| {
                input
                    .previous?
                    .elements
                    .iter()
                    .find(|e| e.id == s.elements[ix].id)?
                    .flow
                    .clone()
            })
            .flatten();
        let mut placed: Vec<(usize, Ghost)> = Vec::new();
        for (k, step) in flow.steps.iter().enumerate() {
            let at = insertion(file, to_new(file, after_line(&step.after)));
            let ghost = |text: &str, change| Ghost {
                file: fi,
                element: ix,
                step: step.id.clone(),
                number: k + 1,
                text: text.to_owned(),
                change,
            };
            match &before {
                Some(old) => match old.steps.iter().find(|o| o.id == step.id) {
                    Some(o) if o.text == step.text => {
                        placed.push((at, ghost(&step.text, StepChange::Same)))
                    }
                    Some(o) => {
                        placed.push((at, ghost(&o.text, StepChange::Old)));
                        placed.push((at, ghost(&step.text, StepChange::New)));
                    }
                    None => placed.push((at, ghost(&step.text, StepChange::Added))),
                },
                None => placed.push((at, ghost(&step.text, StepChange::Same))),
            }
        }
        if let Some(old) = &before {
            for (k, o) in old.steps.iter().enumerate() {
                if flow.steps.iter().any(|s| s.id == o.id) {
                    continue;
                }
                let at = insertion(file, to_new(file, after_line(&o.after)));
                let ghost = Ghost {
                    file: fi,
                    element: ix,
                    step: o.id.clone(),
                    number: k + 1,
                    text: o.text.clone(),
                    change: StepChange::Removed,
                };
                // After the steps already at that place.
                let pos = placed
                    .iter()
                    .rposition(|(p, _)| *p <= at)
                    .map_or(0, |p| p + 1);
                placed.insert(pos, (at, ghost));
            }
        }
        if let Some(new) = input.new_step.filter(|n| n.element == ix) {
            let pos = flow
                .steps
                .get(new.index)
                .and_then(|st| placed.iter().position(|(_, g)| g.step == st.id))
                .unwrap_or(placed.len());
            let at = insertion(file, to_new(file, new.after));
            placed.insert(
                pos,
                (
                    at,
                    Ghost {
                        file: fi,
                        element: ix,
                        step: NEW_STEP.to_owned(),
                        number: new.index + 1,
                        text: String::new(),
                        change: StepChange::Same,
                    },
                ),
            );
        }
        out.extend(placed);
    }
    // Stable: by place, then in the order added.
    out.sort_by_key(|(at, _)| *at);
    out
}

/// The questions pinned in file `fi`'s worktree file, as (insert before
/// line index, question), in order: under the line they are pinned to.
fn asked(input: &Input, fi: usize) -> Vec<(usize, QuestionId)> {
    let file = &input.files[fi];
    if file.change == Some(ShapeChange::Add) {
        // Nothing in the worktree to pin to yet.
        return Vec::new();
    }
    let worktree_path = file.orig_path.as_deref().unwrap_or(&file.path);
    let mut out: Vec<(usize, QuestionId)> = input
        .questions
        .iter()
        .filter(|q| q.root == file.root && q.path == worktree_path)
        .map(|q| (insertion(file, to_new(file, q.line)), q.id))
        .collect();
    out.sort_by_key(|(at, id)| (*at, id.0));
    out
}

/// Where decision `d`'s chip goes: on its first element's first step (a
/// flow) or first changed line (a shape).
enum Host {
    Step(String),
    Line { file: usize, line: usize },
    Header(usize),
}

fn host(input: &Input, d: &Decision) -> Option<Host> {
    let s = input.skeleton;
    let ix = d
        .element_refs
        .iter()
        .find_map(|r| s.elements.iter().position(|e| &e.id == r))?;
    let e = &s.elements[ix];
    if let Some(flow) = &e.flow {
        return flow.steps.first().map(|st| Host::Step(st.id.clone()));
    }
    let fi = input.files.iter().position(|f| f.shape == Some(ix))?;
    let lines = input.files[fi].lines();
    let line = lines
        .iter()
        .position(|l| l.kind == LineKind::Added)
        .or_else(|| lines.iter().position(|l| l.kind == LineKind::Removed));
    Some(match line {
        Some(line) => Host::Line { file: fi, line },
        None => Host::Header(fi),
    })
}

/// The seen key of line `l` of a file.
fn line_key(compare: Compare, path: &str, l: &coqo_protocol::methods::git::DiffLine) -> String {
    let c = match compare {
        Compare::WorkingTree => "w",
        Compare::Previous => "p",
    };
    match l.kind {
        LineKind::Removed => format!("{c}:{path}:-{}", l.old_line.unwrap_or(0)),
        _ => format!("{c}:{path}:+{}", l.new_line.unwrap_or(0)),
    }
}

fn ghost_key(compare: Compare, s: &Skeleton, g: &Ghost) -> String {
    let c = match compare {
        Compare::WorkingTree => "w",
        Compare::Previous => "p",
    };
    format!(
        "{c}:step:{}:{}:{:?}",
        s.elements[g.element].id, g.step, g.change
    )
}

/// Mark the open decision's range: every row of the elements it is about
/// (their changed lines, their current steps) and its own host row.
fn mark_range(input: &Input, out: &mut Rows) {
    let Some(open) = input.open_decision else {
        return;
    };
    let Some(d) = input.skeleton.decisions.iter().find(|d| d.id == open) else {
        return;
    };
    let elements: Vec<usize> = input
        .skeleton
        .elements
        .iter()
        .enumerate()
        .filter(|(_, e)| d.element_refs.contains(&e.id))
        .map(|(ix, _)| ix)
        .collect();
    let in_range: Vec<usize> = out
        .rows
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.decisions.iter().any(|x| x == open)
                || (r.probe.is_some()
                    && r.element.is_some_and(|e| elements.contains(&e))
                    && match &r.kind {
                        RowKind::Line { .. } => true,
                        RowKind::Ghost(g) => g.is_current(),
                        _ => false,
                    })
        })
        .map(|(ix, _)| ix)
        .collect();
    let (Some(&first), Some(&last)) = (in_range.first(), in_range.last()) else {
        return;
    };
    for ix in in_range {
        out.rows[ix].range = Some((ix == first, ix == last));
    }
}

/// Build the rows. See the module docs.
pub fn rows(input: &Input) -> Rows {
    let s = input.skeleton;
    let mut out = Rows::default();
    // Decision hosts.
    let mut step_hosts: HashMap<String, Vec<String>> = HashMap::new();
    let mut line_hosts: HashMap<(usize, usize), Vec<String>> = HashMap::new();
    let mut header_hosts: HashMap<usize, Vec<String>> = HashMap::new();
    for d in &s.decisions {
        match host(input, d) {
            Some(Host::Step(step)) => step_hosts.entry(step).or_default().push(d.id.clone()),
            Some(Host::Line { file, line }) => {
                line_hosts
                    .entry((file, line))
                    .or_default()
                    .push(d.id.clone());
            }
            Some(Host::Header(file)) => header_hosts.entry(file).or_default().push(d.id.clone()),
            None => {}
        }
    }
    let comments_at = |at: &CommentAt| -> Vec<u64> {
        input
            .comments
            .iter()
            .filter(|c| &c.at == at)
            .map(|c| c.id)
            .collect()
    };
    // After a row: its comments, the field, the open popover.
    let attach =
        |out: &mut Rows, at: Option<CommentAt>, decisions: &[String], element: Option<usize>| {
            if let Some(at) = &at {
                for id in comments_at(at) {
                    out.rows.push(Row::new(RowKind::Comment(id), element));
                }
                if input.composer == Some(at) {
                    out.rows.push(Row::new(RowKind::Composer, element));
                }
            }
            if let Some(open) = input.open_decision
                && decisions.iter().any(|d| d == open)
            {
                out.rows
                    .push(Row::new(RowKind::Decision(open.to_owned()), element));
            }
        };
    for (fi, file) in input.files.iter().enumerate() {
        if fi > 0 {
            out.rows.push(Row::new(RowKind::Gap, None));
        }
        let shape = file.shape;
        let shape_id = shape.map(|ix| s.elements[ix].id.clone());
        let header_decisions = header_hosts.remove(&fi).unwrap_or_default();
        if file.moved_only() && input.editing_stub != Some(fi) {
            let mut row = Row::new(RowKind::Moved(fi), shape);
            row.probe = shape_id.as_ref().map(|id| format!("moved:{id}"));
            row.decisions = header_decisions.clone();
            if let Some(id) = &shape_id {
                out.first.entry(id.clone()).or_insert(out.rows.len());
            }
            for d in &header_decisions {
                out.decisions.insert(d.clone(), out.rows.len());
            }
            out.rows.push(row);
            attach(&mut out, None, &header_decisions, shape);
            continue;
        }
        // Header.
        let lines = file.lines();
        let changed: Vec<usize> = (0..lines.len())
            .filter(|&i| lines[i].kind != LineKind::Context)
            .collect();
        let mut header = Row::new(RowKind::Header(fi), shape);
        if let Some(id) = &shape_id {
            out.first.entry(id.clone()).or_insert(out.rows.len());
            if changed.is_empty() && file.change.is_some() {
                header.probe = Some(format!("header:{id}"));
            }
        }
        for d in &header_decisions {
            out.decisions.insert(d.clone(), out.rows.len());
        }
        header.decisions = header_decisions.clone();
        out.rows.push(header);
        attach(&mut out, None, &header_decisions, shape);
        if input.editing_stub == Some(fi) {
            out.rows.push(Row::new(RowKind::StubEditor(fi), shape));
            out.rows.push(Row::new(RowKind::End(fi), None));
            continue;
        }
        // Which lines show.
        let ghosts = ghosts(input, fi);
        let asked = asked(input, fi);
        let mut keep = vec![false; lines.len()];
        let mark = |at: usize, keep: &mut Vec<bool>| {
            let lo = at.saturating_sub(CONTEXT);
            let hi = (at + CONTEXT + 1).min(keep.len());
            keep[lo..hi].iter_mut().for_each(|k| *k = true);
        };
        for &i in &changed {
            mark(i, &mut keep);
        }
        for at in ghosts
            .iter()
            .map(|(at, _)| at)
            .chain(asked.iter().map(|(at, _)| at))
        {
            // Around the place: the line before it and the one after.
            mark(at.saturating_sub(1), &mut keep);
            if *at < lines.len() {
                mark(*at, &mut keep);
            }
        }
        for &ix in &file.flows {
            if let Some(flow) = &s.elements[ix].flow {
                let span = anchor_lines(&flow.anchor);
                let (lo, hi) = (
                    to_new(file, span.start),
                    to_new(file, span.end.saturating_sub(1)),
                );
                for (i, l) in lines.iter().enumerate() {
                    if l.new_line.is_some_and(|n| n >= lo.max(1) && n <= hi) {
                        keep[i] = true;
                    }
                }
            }
        }
        for c in input.comments.iter().map(|c| &c.at).chain(input.composer) {
            if let CommentAt::Line { path, line } = c
                && path == &file.path
                && let Some(i) = lines.iter().position(|l| l.new_line == Some(*line))
            {
                mark(i, &mut keep);
            }
        }
        // Runs too short to fold show.
        let mut i = 0;
        while i < keep.len() {
            if keep[i] {
                i += 1;
                continue;
            }
            let start = i;
            while i < keep.len() && !keep[i] {
                i += 1;
            }
            if input.whole || i - start < MIN_FOLD || input.expanded.contains(&(fi, start)) {
                keep[start..i].iter_mut().for_each(|k| *k = true);
            }
        }
        // Emit.
        let mut g = 0;
        let mut q = 0;
        let mut i = 0;
        let last_ghost: HashMap<usize, usize> = ghosts
            .iter()
            .enumerate()
            .filter(|(_, (_, gh))| gh.is_current() && gh.step != NEW_STEP)
            .map(|(k, (_, gh))| (gh.element, k))
            .collect();
        let adding = input.new_step.map(|n| n.element);
        loop {
            while g < ghosts.len() && ghosts[g].0 == i {
                let ghost = ghosts[g].1.clone();
                let element = ghost.element;
                if ghost.step == NEW_STEP {
                    out.rows.push(Row::new(
                        RowKind::NewStep { file: fi, element },
                        Some(element),
                    ));
                    g += 1;
                    continue;
                }
                let eid = s.elements[element].id.clone();
                let mut row = Row::new(RowKind::Ghost(ghost.clone()), Some(element));
                row.probe = Some(ghost_key(input.compare, s, &ghost));
                let decisions = if ghost.is_current() {
                    step_hosts.remove(&ghost.step).unwrap_or_default()
                } else {
                    Vec::new()
                };
                for d in &decisions {
                    out.decisions.insert(d.clone(), out.rows.len());
                }
                row.decisions = decisions.clone();
                out.first.entry(eid.clone()).or_insert(out.rows.len());
                if ghost.is_current() {
                    out.steps.insert(ghost.step.clone(), out.rows.len());
                }
                out.rows.push(row);
                let at = ghost.is_current().then(|| CommentAt::Step {
                    element: eid,
                    step: ghost.step.clone(),
                });
                attach(&mut out, at, &decisions, Some(element));
                if last_ghost.get(&element) == Some(&g) && adding != Some(element) {
                    out.rows.push(Row::new(
                        RowKind::AddStep { file: fi, element },
                        Some(element),
                    ));
                }
                g += 1;
            }
            while q < asked.len() && asked[q].0 == i {
                let id = asked[q].1;
                out.questions.insert(id, out.rows.len());
                out.rows.push(Row::new(RowKind::Question(id), None));
                q += 1;
            }
            if i >= lines.len() {
                break;
            }
            if !keep[i] {
                let start = i;
                while i < lines.len()
                    && !keep[i]
                    && !(g < ghosts.len() && ghosts[g].0 == i)
                    && !(q < asked.len() && asked[q].0 == i)
                {
                    i += 1;
                }
                out.rows.push(Row::new(
                    RowKind::Fold {
                        file: fi,
                        from: start,
                        to: i,
                    },
                    None,
                ));
                continue;
            }
            let l = &lines[i];
            let element = if l.kind == LineKind::Context {
                None
            } else {
                shape
            };
            let mut row = Row::new(RowKind::Line { file: fi, line: i }, element.or(shape));
            if l.kind != LineKind::Context && shape.is_some() {
                row.probe = Some(line_key(input.compare, &file.path, l));
            }
            let decisions = line_hosts.remove(&(fi, i)).unwrap_or_default();
            for d in &decisions {
                out.decisions.insert(d.clone(), out.rows.len());
            }
            row.decisions = decisions.clone();
            out.rows.push(row);
            let at = l.new_line.map(|line| CommentAt::Line {
                path: file.path.clone(),
                line,
            });
            attach(&mut out, at, &decisions, shape);
            i += 1;
        }
        out.rows.push(Row::new(RowKind::End(fi), None));
    }
    mark_range(input, &mut out);
    // Probes by element: in r2 against r1 only what changed counts; a flow
    // whose steps did not change counts all of them.
    for row in &out.rows {
        let (Some(ix), Some(key)) = (row.element, &row.probe) else {
            continue;
        };
        if let RowKind::Ghost(g) = &row.kind
            && input.compare == Compare::Previous
            && g.change == StepChange::Same
        {
            continue;
        }
        out.probes
            .entry(s.elements[ix].id.clone())
            .or_default()
            .push(key.clone());
    }
    if input.compare == Compare::Previous {
        for row in &out.rows {
            if let (Some(ix), Some(key), RowKind::Ghost(_)) = (row.element, &row.probe, &row.kind) {
                let id = &s.elements[ix].id;
                if !out.probes.contains_key(id) && super::is_changed(s, id) {
                    out.probes.entry(id.clone()).or_default().push(key.clone());
                }
            }
        }
    }
    out
}

/// The footer's reason, or `None` when nothing is missing: "2 decisions to
/// answer · 1 element not seen yet"; in a later revision, when only
/// changed elements are unseen, "2 changed elements not seen yet".
pub fn reason(s: &Skeleton, gaps: &ReviewGaps) -> Option<String> {
    let mut parts = Vec::new();
    let n = gaps.unanswered.len();
    if n > 0 {
        parts.push(format!(
            "{n} {} to answer",
            if n == 1 { "decision" } else { "decisions" }
        ));
    }
    let n = gaps.unseen.len();
    if n > 0 {
        let changed = s.revision > 1 && gaps.unseen.iter().all(|e| super::is_changed(s, e));
        let what = match (changed, n) {
            (true, 1) => "changed element",
            (true, _) => "changed elements",
            (false, 1) => "element",
            (false, _) => "elements",
        };
        parts.push(format!("{n} {what} not seen yet"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The skeleton's size: (changed stub lines, files).
pub fn size(files: &[StubFile]) -> (u32, usize) {
    (files.iter().map(|f| f.stub_changes).sum(), files.len())
}

/// Whether the review suggests a split.
pub fn too_large(files: &[StubFile]) -> bool {
    let (lines, n) = size(files);
    lines > super::SPLIT_LINES || n > super::SPLIT_FILES
}
