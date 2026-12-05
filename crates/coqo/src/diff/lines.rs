// SPDX-License-Identifier: Apache-2.0

//! Line diffs Coqo computes itself, not git: a pull request's files (both
//! sides read from the host), a skeleton's proposed code, and the edits a
//! chat's tool call proposes. One implementation, so a change to how lines
//! are split or numbered reaches every one of them.
//!
//! Every diff runs with a [`DEADLINE`]: a pathological pair of texts (two
//! large files with little in common) gets a coarser diff, still correct,
//! instead of holding up whatever waits for it.

use std::time::{Duration, Instant};

use coqo_protocol::methods::git::{DiffLine, LineKind};
use similar::{ChangeTag, TextDiff};

/// How long a diff may search for the smallest set of changes before it
/// settles for a coarser one.
pub const DEADLINE: Duration = Duration::from_millis(500);

/// The line diff of `old` against `new`, giving up on the smallest diff
/// after [`DEADLINE`].
pub fn text_diff<'a>(old: &'a str, new: &'a str) -> TextDiff<'a, 'a, 'a, str> {
    text_diff_until(old, new, Instant::now() + DEADLINE)
}

fn text_diff_until<'a>(old: &'a str, new: &'a str, deadline: Instant) -> TextDiff<'a, 'a, 'a, str> {
    TextDiff::configure()
        .deadline(deadline)
        .diff_lines(old, new)
}

/// Every line of `old` against `new`, numbered, with the added and removed
/// counts.
pub fn line_diff(old: &str, new: &str) -> (Vec<DiffLine>, u32, u32) {
    numbered(&text_diff(old, new))
}

fn numbered<'a>(diff: &TextDiff<'a, 'a, 'a, str>) -> (Vec<DiffLine>, u32, u32) {
    let (mut o, mut n, mut adds, mut dels) = (0u32, 0u32, 0u32, 0u32);
    let mut lines = Vec::new();
    for change in diff.iter_all_changes() {
        let value = change.value();
        let newline = value.ends_with('\n');
        let text = value.trim_end_matches(['\n', '\r']).to_owned();
        let (kind, old_line, new_line) = match change.tag() {
            ChangeTag::Equal => {
                o += 1;
                n += 1;
                (LineKind::Context, Some(o), Some(n))
            }
            ChangeTag::Delete => {
                o += 1;
                dels += 1;
                (LineKind::Removed, Some(o), None)
            }
            ChangeTag::Insert => {
                n += 1;
                adds += 1;
                (LineKind::Added, None, Some(n))
            }
        };
        lines.push(DiffLine {
            kind,
            old_line,
            new_line,
            text,
            newline,
        });
    }
    (lines, adds, dels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_diff_numbers_both_sides() {
        let (lines, adds, dels) = line_diff("a\nb\nc\n", "a\nB\nc\nd\n");
        assert_eq!((adds, dels), (2, 1));
        let kinds: Vec<_> = lines
            .iter()
            .map(|l| (l.kind, l.old_line, l.new_line))
            .collect();
        assert_eq!(
            kinds,
            [
                (LineKind::Context, Some(1), Some(1)),
                (LineKind::Removed, Some(2), None),
                (LineKind::Added, None, Some(2)),
                (LineKind::Context, Some(3), Some(3)),
                (LineKind::Added, None, Some(4)),
            ]
        );
    }

    /// The text of one side, put back together from the diff's lines.
    fn side(lines: &[DiffLine], old: bool) -> String {
        lines
            .iter()
            .filter(|l| {
                if old {
                    l.old_line.is_some()
                } else {
                    l.new_line.is_some()
                }
            })
            .map(|l| format!("{}{}", l.text, if l.newline { "\n" } else { "" }))
            .collect()
    }

    #[test]
    fn a_diff_past_its_deadline_is_coarser_but_still_whole() {
        // Two texts with a little in common, interleaved: the smallest
        // diff takes a search; one whose deadline has passed gives up at
        // once.
        let old: String = (0..400).map(|i| format!("line {}\n", i * 3)).collect();
        let new: String = (0..400).map(|i| format!("line {}\n", i * 2)).collect();
        let (full, adds, dels) = numbered(&text_diff(&old, &new));
        let (rushed, rushed_adds, rushed_dels) =
            numbered(&text_diff_until(&old, &new, Instant::now()));
        // Both diffs describe both texts, every line numbered once.
        for lines in [&full, &rushed] {
            assert_eq!(side(lines, true), old);
            assert_eq!(side(lines, false), new);
        }
        assert_eq!(
            i64::from(adds) - i64::from(dels),
            i64::from(rushed_adds) - i64::from(rushed_dels)
        );
        assert!(
            rushed_adds >= adds,
            "the rushed diff is coarser ({rushed_adds} additions), never finer than {adds}"
        );
    }
}
