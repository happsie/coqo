// SPDX-License-Identifier: Apache-2.0

//! What the review counts and where things go in its diff (ADR 0054): pure
//! functions over a revision and its [`SkeletonFile`]s.
//!
//! - **Probes:** what must have been on screen for an element to count as
//!   seen: every changed line of its file (an added line on the new side, a
//!   removed one on the old), or the file's header when nothing in it is a
//!   line to read (a removed file, a move alone, an older revision's flow).
//!   Comparing r2 with r1, the changed lines are those r2 changed.
//! - **Decisions** sit on their `at` line of the first element's proposed
//!   text, or on its first change ([`decision_place`]).
//! - **Pseudo-code:** the `TODO(skeleton):` blocks of the proposed text
//!   ([`todo_lines`]), drawn apart from the real code.

use std::collections::HashMap;

use coqo_protocol::methods::{
    git::{DiffLine, LineKind},
    skeletons::{Decision, ReviewGaps, ShapeChange, Skeleton},
};
use coqo_ui::diff::{LineRef, Side};

use super::source::{Compare, SkeletonFile};

/// Where a pending comment is: lines of a file's proposed text (the new
/// side, 1-based, inclusive), or the whole file.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommentAt {
    pub path: String,
    pub lines: Option<(u32, u32)>,
}

/// A review comment the user wrote, sent with Send back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingComment {
    pub id: u64,
    pub at: CommentAt,
    pub text: String,
}

/// Something that must have been on screen for its element to be seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    /// The key its time on screen is kept under.
    pub key: String,
    pub path: String,
    /// The changed line; `None` for the file's header.
    pub line: Option<LineRef>,
}

/// The key of a changed line's time on screen.
pub fn line_key(compare: Compare, at: &LineRef) -> String {
    let side = match at.side {
        Side::Old => 'o',
        Side::New => 'n',
    };
    format!("{compare:?}:{}:{side}{}", at.path, at.line)
}

/// The key of a file header's time on screen.
pub fn header_key(compare: Compare, path: &str) -> String {
    format!("{compare:?}:{path}:header")
}

/// What each element of `s` (by id) needs on screen to be seen.
pub fn probes(
    s: &Skeleton,
    files: &[SkeletonFile],
    compare: Compare,
) -> HashMap<String, Vec<Probe>> {
    let mut out: HashMap<String, Vec<Probe>> = HashMap::new();
    for f in files {
        let removed = f.change == Some(ShapeChange::Remove);
        let lines: Vec<Probe> = if removed {
            Vec::new()
        } else {
            f.lines()
                .iter()
                .filter_map(|l| changed_line(&f.path, l))
                .map(|at| Probe {
                    key: line_key(compare, &at),
                    path: f.path.clone(),
                    line: Some(at),
                })
                .collect()
        };
        let header = Probe {
            key: header_key(compare, &f.path),
            path: f.path.clone(),
            line: None,
        };
        if let Some(ix) = f.shape {
            let probes = if lines.is_empty() {
                vec![header.clone()]
            } else {
                lines
            };
            out.insert(s.elements[ix].id.clone(), probes);
        }
        // An older revision's flows have no lines of their own.
        for &ix in &f.flows {
            out.insert(s.elements[ix].id.clone(), vec![header.clone()]);
        }
    }
    out
}

/// The line a changed diff line is on screen as.
fn changed_line(path: &str, l: &DiffLine) -> Option<LineRef> {
    match (l.kind, l.old_line, l.new_line) {
        (LineKind::Added, _, Some(n)) => Some(LineRef::new(path.to_owned(), Side::New, n)),
        (LineKind::Removed, Some(o), _) => Some(LineRef::new(path.to_owned(), Side::Old, o)),
        _ => None,
    }
}

/// The file of element `ix` (an index into `files`).
pub fn file_of(files: &[SkeletonFile], ix: usize) -> Option<usize> {
    files.iter().position(|f| f.elements().any(|e| e == ix))
}

/// The line of `text` that `at` quotes, as the daemon finds it: the one
/// line equal to it (trimmed), else the one line holding it. 1-based.
pub fn find_at(text: &[&str], at: &str) -> Option<u32> {
    let want = at.trim();
    let find = |hit: &dyn Fn(&str) -> bool| -> Vec<usize> {
        (0..text.len()).filter(|&i| hit(text[i])).collect()
    };
    let mut hits = find(&|l| l.trim() == want);
    if hits.is_empty() {
        hits = find(&|l| l.contains(want));
    }
    match hits.as_slice() {
        [one] => Some(*one as u32 + 1),
        _ => None,
    }
}

/// Where decision `d`'s card sits: the file of its first element and the
/// new-side line (`None`: under the file's header, for a file with no
/// proposed text or no change).
pub fn decision_place(
    s: &Skeleton,
    d: &Decision,
    files: &[SkeletonFile],
) -> Option<(String, Option<u32>)> {
    let ix = s
        .elements
        .iter()
        .position(|e| d.element_refs.first() == Some(&e.id))?;
    let f = &files[file_of(files, ix)?];
    if f.shape != Some(ix) || f.diff.new.is_none() {
        return Some((f.path.clone(), None));
    }
    let new: Vec<&str> = f
        .lines()
        .iter()
        .filter(|l| l.new_line.is_some())
        .map(|l| l.text.as_str())
        .collect();
    let at =
        d.at.as_deref()
            .and_then(|at| find_at(&new, at))
            .or_else(|| first_change(f));
    Some((f.path.clone(), at))
}

/// The new-side line of `f`'s first change: its first added line, or the
/// line after its first removal.
fn first_change(f: &SkeletonFile) -> Option<u32> {
    let lines = f.lines();
    let ix = lines.iter().position(|l| l.kind != LineKind::Context)?;
    lines[ix..]
        .iter()
        .find_map(|l| l.new_line)
        .or_else(|| lines[..ix].iter().rev().find_map(|l| l.new_line))
}

/// The line comment tokens a `TODO(skeleton):` block is written in.
const LINE_COMMENTS: &[&str] = &["//", "#", "--"];

/// The lines (1-based, as numbered) of the `TODO(skeleton):` blocks among
/// `lines`, a file's text in order: a line comment that starts with the
/// marker, and the line comments right under it.
pub fn todo_lines<'a>(lines: impl IntoIterator<Item = (u32, &'a str)>) -> Vec<u32> {
    let mut out = Vec::new();
    let mut open: Option<&str> = None;
    for (n, text) in lines {
        let code = text.trim_start();
        if let Some(token) = open
            && code.starts_with(token)
            && !code[token.len()..]
                .trim_start()
                .starts_with("TODO(skeleton):")
        {
            out.push(n);
            continue;
        }
        open = LINE_COMMENTS
            .iter()
            .find(|t| {
                code.strip_prefix(**t)
                    .is_some_and(|rest| rest.trim_start().starts_with("TODO(skeleton):"))
            })
            .copied();
        if open.is_some() {
            out.push(n);
        }
    }
    out
}

/// Whether `s` is in the text form of an older Coqo (ADR 0051): a flow
/// element, or a new or changed file with no code. It can be sent back but
/// not approved (ADR 0054).
pub fn is_text_form(s: &Skeleton) -> bool {
    s.elements.iter().any(|e| {
        e.flow.is_some()
            || e.shape.as_ref().is_none_or(|sh| {
                matches!(sh.change, ShapeChange::Add | ShapeChange::Modify) && sh.stub.is_none()
            })
    })
}

/// The footer's reason, or `None` when nothing is missing: "2 decisions to
/// answer · 1 file not seen yet"; in a later revision, when only changed
/// elements are unseen, "2 changed files not seen yet".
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
            (true, 1) => "changed file",
            (true, _) => "changed files",
            (false, 1) => "file",
            (false, _) => "files",
        };
        parts.push(format!("{n} {what} not seen yet"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The skeleton's size: (changed lines, files).
pub fn size(files: &[SkeletonFile]) -> (u32, usize) {
    (files.iter().map(|f| f.changed_lines).sum(), files.len())
}

/// Whether the review suggests a split.
pub fn too_large(files: &[SkeletonFile]) -> bool {
    let (lines, n) = size(files);
    lines > super::SPLIT_LINES || n > super::SPLIT_FILES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todo_blocks_are_the_marked_comment_and_the_comments_under_it() {
        let text = [
            "fn refund() {",
            "    let order = load();",
            "    // TODO(skeleton):",
            "    // reject an amount above what is left",
            "    // and a currency that differs",
            "    gateway.refund();",
            "    // an ordinary comment",
            "    # TODO(skeleton): in Python",
            "    # what it does",
            "    -- TODO(skeleton): in SQL",
            "    // TODO(skeleton): right after another",
            "}",
        ];
        let lines = text.iter().enumerate().map(|(i, t)| (i as u32 + 1, *t));
        assert_eq!(todo_lines(lines), [3, 4, 5, 8, 9, 10, 11]);
    }

    #[test]
    fn at_finds_the_one_line_it_quotes() {
        let text = [
            "fn a() {",
            "    // TODO(skeleton): check",
            "}",
            "fn b() {",
            "}",
        ];
        assert_eq!(find_at(&text, "// TODO(skeleton): check"), Some(2));
        assert_eq!(find_at(&text, "check"), Some(2));
        assert_eq!(find_at(&text, "}"), None, "twice");
        assert_eq!(find_at(&text, "nowhere"), None);
    }
}
