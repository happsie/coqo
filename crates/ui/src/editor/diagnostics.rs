// SPDX-License-Identifier: Apache-2.0

//! Problems in the code (#498): what the language servers say is wrong,
//! where it is.
//!
//! [`CodeEditor::set_diagnostics`] underlines each diagnostic with a wavy
//! line (an error rose, a warning sand, information and hints subtle),
//! marks each line in the gutter strip with its worst one, and marks the
//! scrollbar. The ranges follow edits as the text changes (until the server
//! sends new ones); one whose text was deleted stays as a point and is
//! underlined on the character next to it.

use std::ops::Range;

use gpui_kit::component::input::{
    GutterDecoration, GutterDecorationCollection, OverviewRulerDecoration,
    OverviewRulerDecorationCollection, OverviewRulerLane, TextDecoration, TextDecorationCollection,
};
use gpui_kit::component::{Rope, RopeExt as _};
use gpui_kit::{App, Context, HighlightStyle, Hsla, SharedString, UnderlineStyle, px};

use super::CodeEditor;
use crate::theme::ActiveTokens as _;

/// How bad a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl Severity {
    /// Its colour: rose, sand, or subtle for information and hints.
    pub fn color(self, cx: &App) -> Hsla {
        let p = &cx.tokens().palette;
        match self {
            Severity::Error => p.rose.hsla(),
            Severity::Warning => p.sand.hsla(),
            Severity::Info | Severity::Hint => p.text_subtle.hsla(),
        }
    }

    /// The word for it.
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "Error",
            Severity::Warning => "Warning",
            Severity::Info => "Info",
            Severity::Hint => "Hint",
        }
    }
}

/// A problem in the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// UTF-8 byte range of the current text.
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: SharedString,
    /// Who found it (`rustc`, `ts`).
    pub source: Option<SharedString>,
    /// Its code (`E0308`).
    pub code: Option<SharedString>,
}

/// The diagnostics of one editor and their decorations.
#[derive(Default)]
pub(super) struct Diagnostics {
    /// By group (a server), each diagnostic's range as edits moved it.
    groups: Vec<(String, Vec<Diagnostic>)>,
    squiggles: Option<TextDecorationCollection>,
    gutter: Option<GutterDecorationCollection>,
    ruler: Option<OverviewRulerDecorationCollection>,
}

impl Diagnostics {
    pub(super) fn is_empty(&self) -> bool {
        self.groups.iter().all(|(_, d)| d.is_empty())
    }

    /// Every diagnostic, by where it starts (worst first on a tie).
    pub(super) fn all(&self) -> Vec<Diagnostic> {
        let mut all: Vec<Diagnostic> = self
            .groups
            .iter()
            .flat_map(|(_, d)| d.iter().cloned())
            .collect();
        all.sort_by_key(|d| (d.range.start, d.severity, d.range.end));
        all
    }

    /// Move every range through an edit: `range` of the text before it
    /// was replaced by `inserted` bytes.
    pub(super) fn follow(&mut self, range: &Range<usize>, inserted: usize) {
        for (_, diagnostics) in &mut self.groups {
            for d in diagnostics {
                d.range = adjust(&d.range, range, inserted);
            }
        }
    }
}

/// Where `range` is after `edited` was replaced by `inserted` bytes: text
/// typed at either edge stays outside it, and a range inside replaced text
/// shrinks to where the replacement is (as the editor's decorations move).
fn adjust(range: &Range<usize>, edited: &Range<usize>, inserted: usize) -> Range<usize> {
    let map = |offset: usize, at_end: bool| {
        if offset < edited.start || (at_end && offset == edited.start) {
            offset
        } else if offset >= edited.end {
            offset + inserted - edited.len()
        } else if at_end {
            edited.start + inserted
        } else {
            edited.start
        }
    };
    let start = map(range.start, false);
    let end = map(range.end, true).max(start);
    start..end
}

/// The range a diagnostic is drawn over: its own, or for an empty one, the
/// character after it on its line (else the one before).
fn shown(text: &Rope, range: &Range<usize>) -> Range<usize> {
    let len = text.len();
    let start = range.start.min(len);
    let end = range.end.min(len);
    if start < end {
        return start..end;
    }
    let row = text.offset_to_point(start).row;
    let line_start = text.line_start_offset(row);
    let line = text.slice_line(row).to_string();
    let col = start - line_start;
    if let Some(c) = line.get(col..).and_then(|rest| rest.chars().next()) {
        start..start + c.len_utf8()
    } else if let Some(c) = line
        .get(..col)
        .and_then(|before| before.chars().next_back())
    {
        start - c.len_utf8()..start
    } else {
        start..start
    }
}

impl CodeEditor {
    /// Replace the diagnostics of `group` (one per language server, so one
    /// server's update leaves the others' where edits moved them).
    pub fn set_diagnostics(
        &mut self,
        group: &str,
        diagnostics: Vec<Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        let groups = &mut self.problems.groups;
        match groups.iter_mut().find(|(g, _)| g == group) {
            Some((_, d)) => *d = diagnostics,
            None if diagnostics.is_empty() => return,
            None => groups.push((group.to_owned(), diagnostics)),
        }
        self.paint_diagnostics(cx);
    }

    /// Every diagnostic in the editor, where it is now, by where it starts.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        self.problems.all()
    }

    /// The diagnostics whose drawn range contains `offset`, worst first.
    pub fn diagnostics_at(&self, offset: usize, cx: &App) -> Vec<Diagnostic> {
        let text = self.state.read(cx).text();
        let mut hit: Vec<Diagnostic> = self
            .problems
            .all()
            .into_iter()
            .filter(|d| {
                let r = shown(text, &d.range);
                r.start <= offset && offset < r.end.max(r.start + 1)
            })
            .collect();
        hit.sort_by_key(|d| d.severity);
        hit
    }

    /// The range `diagnostic` is drawn over (an empty one takes a
    /// character next to it).
    pub fn diagnostic_shown_range(&self, diagnostic: &Diagnostic, cx: &App) -> Range<usize> {
        shown(self.state.read(cx).text(), &diagnostic.range)
    }

    /// Move the diagnostics through an edit made in the editor.
    pub(super) fn follow_diagnostics(
        &mut self,
        edits: &[(Range<usize>, usize)],
        cx: &mut Context<Self>,
    ) {
        if self.problems.is_empty() {
            return;
        }
        for (range, inserted) in edits {
            self.problems.follow(range, *inserted);
        }
        self.paint_diagnostics(cx);
    }

    /// Set the squiggles, gutter marks and scrollbar marks from the
    /// diagnostics.
    fn paint_diagnostics(&mut self, cx: &mut Context<Self>) {
        let all = self.problems.all();
        let (squiggles, gutter, ruler) = {
            let text = self.state.read(cx).text();
            let squiggles: Vec<TextDecoration> = all
                .iter()
                // Worst last, so it is the one drawn where they overlap.
                .rev()
                .map(|d| {
                    let color = d.severity.color(cx);
                    TextDecoration::new(
                        shown(text, &d.range),
                        HighlightStyle {
                            underline: Some(UnderlineStyle {
                                color: Some(color),
                                thickness: px(1.),
                                wavy: true,
                            }),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            // One mark per line, in its worst severity.
            let mut lines: Vec<(usize, Severity)> = Vec::new();
            for d in &all {
                let r = shown(text, &d.range);
                let first = text.offset_to_point(r.start).row;
                let last = text
                    .offset_to_point(r.end.max(r.start + 1) - 1)
                    .row
                    .max(first);
                for row in first..=last {
                    lines.push((row, d.severity));
                }
            }
            lines.sort();
            lines.dedup_by_key(|(row, _)| *row);
            let gutter: Vec<GutterDecoration> = lines
                .iter()
                .map(|(row, severity)| {
                    let start = text.line_start_offset(*row);
                    let end = text.line_end_offset(*row).max(start + 1).min(text.len());
                    GutterDecoration::new(start..end.max(start)).with_color(severity.color(cx))
                })
                .collect();
            let ruler: Vec<OverviewRulerDecoration> = all
                .iter()
                .filter(|d| d.severity <= Severity::Warning)
                .map(|d| {
                    OverviewRulerDecoration::new(shown(text, &d.range))
                        .with_lane(OverviewRulerLane::Right)
                        .with_color(d.severity.color(cx))
                })
                .collect();
            (squiggles, gutter, ruler)
        };
        match (
            &self.problems.squiggles,
            &self.problems.gutter,
            &self.problems.ruler,
        ) {
            (Some(s), Some(g), Some(r)) => {
                s.set(squiggles, cx);
                g.set(gutter, cx);
                r.set(ruler, cx);
            }
            _ => {
                if all.is_empty() {
                    return;
                }
                let (s, g, r) = self.state.update(cx, |state, cx| {
                    (
                        state.create_decorations_collection(squiggles, cx),
                        state.create_gutter_decorations_collection(gutter, cx),
                        state.create_overview_ruler_decorations_collection(ruler, cx),
                    )
                });
                self.problems.squiggles = Some(s);
                self.problems.gutter = Some(g);
                self.problems.ruler = Some(r);
            }
        }
    }

    /// The gutter marks of the diagnostics: each marked line's range and
    /// colour. For tests and the screenshots.
    pub fn diagnostic_gutter_marks(&self, cx: &App) -> Vec<Range<usize>> {
        self.problems
            .gutter
            .as_ref()
            .map(|g| g.get_ranges(cx))
            .unwrap_or_default()
    }

    /// The squiggles' ranges as drawn. For tests.
    pub fn squiggles(&self, cx: &App) -> Vec<Range<usize>> {
        let mut ranges = self
            .problems
            .squiggles
            .as_ref()
            .map(|s| s.get_ranges(cx))
            .unwrap_or_default();
        ranges.sort_by_key(|r| (r.start, r.end));
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_follow_edits_like_decorations() {
        // Typing before moves it; at its start or end leaves it outside.
        assert_eq!(adjust(&(10..14), &(0..0), 3), 13..17);
        assert_eq!(adjust(&(10..14), &(10..10), 2), 12..16);
        assert_eq!(adjust(&(10..14), &(14..14), 2), 10..14);
        // Typing inside grows it; deleting it leaves a point.
        assert_eq!(adjust(&(10..14), &(12..12), 1), 10..15);
        assert_eq!(adjust(&(10..14), &(9..15), 0), 9..9);
        // Deleting a line above.
        assert_eq!(adjust(&(10..14), &(2..6), 0), 6..10);
        // After it: untouched.
        assert_eq!(adjust(&(10..14), &(20..25), 0), 10..14);
    }

    #[test]
    fn an_empty_range_is_drawn_on_a_neighbour() {
        let text = Rope::from("let x = ;\nfoo\n");
        assert_eq!(shown(&text, &(8..8)), 8..9);
        assert_eq!(shown(&text, &(9..9)), 8..9);
        assert_eq!(shown(&text, &(0..3)), 0..3);
    }
}
