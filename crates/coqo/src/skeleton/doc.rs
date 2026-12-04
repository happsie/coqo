// SPDX-License-Identifier: Apache-2.0

//! The stub diff of one file as the text of a code editor (#610).
//!
//! The review shows each stub file in a read-only
//! [`CodeEditor`](coqo_ui::editor::CodeEditor), as file tabs show code, so
//! decisions, steps and comments get the same markers and in-code card. The
//! editor's text is the file's unified diff, built from the [`Rows`]: one
//! line per code row (context, removed, added) and one per ghost row (a
//! flow step, indented as the code under it). Every other row (a comment,
//! the open decision, a pinned question, the step being added) is not text:
//! it sits under the line before it ([`Doc::at_row`]) and shows as a marker
//! or in the card.

use std::collections::HashMap;

use coqo_protocol::methods::git::LineKind;

use super::{
    model::{Ghost, RowKind, Rows, StepChange},
    source::StubFile,
};

/// What a line of the text is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocKind {
    /// Line `line` of the file's diff lines.
    Code { line: usize, kind: LineKind },
    /// A flow step.
    Step(Ghost),
}

/// One line of a file's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocLine {
    /// The row it shows.
    pub row: usize,
    /// Its byte range in the text, without the line break.
    pub start: usize,
    pub len: usize,
    pub kind: DocKind,
    /// A step's indentation (bytes), before its words.
    pub indent: usize,
}

/// One file's text and what each line of it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    pub text: String,
    pub lines: Vec<DocLine>,
    /// For every row of the file: the line it shows, or the line it sits
    /// under (its file's first line for a header).
    pub at_row: HashMap<usize, usize>,
}

impl Doc {
    /// The line that shows (or holds) row `row`.
    pub fn line_of_row(&self, row: usize) -> Option<usize> {
        self.at_row.get(&row).copied()
    }

    /// The line of step `step` (as it is now, not an old side).
    pub fn step_line(&self, step: &str) -> Option<usize> {
        self.lines
            .iter()
            .position(|l| matches!(&l.kind, DocKind::Step(g) if g.step == step && g.is_current()))
    }

    /// The line of the file's new-side line `line` (1-based).
    pub fn new_line(&self, file: &StubFile, line: u32) -> Option<usize> {
        let lines = file.lines();
        self.lines.iter().position(|l| match l.kind {
            DocKind::Code { line: i, .. } => lines.get(i).and_then(|d| d.new_line) == Some(line),
            DocKind::Step(_) => false,
        })
    }

    /// The labels in place of line numbers: the old and new numbers of a
    /// code line and its sign (`+`, `−`), nothing on a step.
    pub fn labels(&self, file: &StubFile) -> Vec<String> {
        let lines = file.lines();
        let width = lines
            .iter()
            .flat_map(|l| [l.old_line, l.new_line])
            .flatten()
            .max()
            .unwrap_or(0)
            .to_string()
            .len()
            .max(2);
        let num = |n: Option<u32>| match n {
            Some(n) => format!("{n:>width$}"),
            None => " ".repeat(width),
        };
        self.lines
            .iter()
            .map(|l| match l.kind {
                DocKind::Code { line, kind } => {
                    let Some(d) = lines.get(line) else {
                        return String::new();
                    };
                    let sign = match kind {
                        LineKind::Added => '+',
                        LineKind::Removed => '−',
                        LineKind::Context => ' ',
                    };
                    format!("{} {} {sign}", num(d.old_line), num(d.new_line))
                }
                DocKind::Step(_) => String::new(),
            })
            .collect()
    }
}

/// The texts of every file: `None` for a file with no text to show (a file
/// that only moves, or whose stub is open in the stub editor).
pub fn docs(rows: &Rows, files: &[StubFile]) -> Vec<Option<Doc>> {
    let mut out: Vec<Option<Doc>> = vec![None; files.len()];
    let mut current: Option<usize> = None;
    for (ix, row) in rows.rows.iter().enumerate() {
        match &row.kind {
            RowKind::Header(fi) => {
                current = Some(*fi);
                out[*fi] = Some(Doc::default());
            }
            RowKind::Moved(fi) | RowKind::StubEditor(fi) => {
                out[*fi] = None;
                current = None;
            }
            RowKind::End(_) | RowKind::Gap => current = None,
            _ => {}
        }
        let Some(fi) = current else {
            continue;
        };
        let Some(doc) = out[fi].as_mut() else {
            continue;
        };
        let file = &files[fi];
        match &row.kind {
            RowKind::Line { line, .. } => {
                let Some(l) = file.lines().get(*line) else {
                    continue;
                };
                push(
                    doc,
                    ix,
                    &l.text,
                    DocKind::Code {
                        line: *line,
                        kind: l.kind,
                    },
                    0,
                );
            }
            RowKind::Ghost(g) => {
                let indent = indent_at(rows, ix, fi, file);
                let text = format!("{indent}{}", g.text);
                push(doc, ix, &text, DocKind::Step(g.clone()), indent.len());
            }
            _ => {
                let at = doc.lines.len().saturating_sub(1);
                doc.at_row.insert(ix, at);
            }
        }
    }
    out
}

fn push(doc: &mut Doc, row: usize, text: &str, kind: DocKind, indent: usize) {
    if !doc.lines.is_empty() {
        doc.text.push('\n');
    }
    let start = doc.text.len();
    doc.text.push_str(text);
    doc.at_row.insert(row, doc.lines.len());
    doc.lines.push(DocLine {
        row,
        start,
        len: text.len(),
        kind,
        indent,
    });
}

/// A step's indentation: the code line's after it (else before it).
fn indent_at(rows: &Rows, ix: usize, fi: usize, file: &StubFile) -> String {
    let lines = file.lines();
    let code = |r: &super::model::Row| match r.kind {
        RowKind::Line { file, line } if file == fi => Some(line),
        _ => None,
    };
    let at = rows.rows[ix..]
        .iter()
        .take_while(|r| !matches!(r.kind, RowKind::End(_)))
        .find_map(code)
        .or_else(|| rows.rows[..ix].iter().rev().find_map(code));
    at.and_then(|i| lines.get(i))
        .map(|l| l.text.chars().take_while(|c| c.is_whitespace()).collect())
        .unwrap_or_default()
}

/// Whether a step line shows its text struck through (an old side, r2 vs
/// r1).
pub fn struck(g: &Ghost) -> bool {
    matches!(g.change, StepChange::Removed | StepChange::Old)
}
