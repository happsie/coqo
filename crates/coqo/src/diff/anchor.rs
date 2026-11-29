// SPDX-License-Identifier: Apache-2.0

//! Keeping the reader's place when the shown file's diff is refreshed
//! (#245): an agent edited the file, a hunk was staged, a walkthrough step
//! moved on. The place is a line at the top of the body plus the unchanged
//! runs the reader opened; it is mapped through the new diff by the text
//! of the lines, not their numbers, because an edit above shifts those.
//!
//! - A line is found again when the same text stands at the same spot, which
//!   means its neighbours match, or it is the only such line.
//! - A line that is gone snaps to the nearest line around it that survived.
//! - An opened run stays open only when both of its ends survive.

use std::collections::HashMap;

use coqo_protocol::methods::git::{FileDiff, LineKind};
use coqo_ui::diff::{LineRef, Place, Side};

/// How far from a vanished line to look for one that survived.
const SNAP_LIMIT: usize = 4_000;

/// One side's lines (number and text), in file order.
type Lines = Vec<(u32, String)>;

/// The lines of a diff's two sides, as far as the diff has them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SideLines {
    old: Lines,
    new: Lines,
}

impl SideLines {
    pub fn of(diff: &FileDiff) -> Self {
        let mut lines = Self::default();
        for hunk in &diff.hunks {
            for l in &hunk.lines {
                if l.kind != LineKind::Added
                    && let Some(n) = l.old_line
                {
                    lines.old.push((n, l.text.clone()));
                }
                if l.kind != LineKind::Removed
                    && let Some(n) = l.new_line
                {
                    lines.new.push((n, l.text.clone()));
                }
            }
        }
        lines
    }

    fn side(&self, side: Side) -> &[(u32, String)] {
        match side {
            Side::Old => &self.old,
            Side::New => &self.new,
        }
    }
}

/// Finds the lines of an old diff in a new one.
struct Mapper<'a> {
    old: &'a SideLines,
    new: &'a SideLines,
    /// Each side's texts to the indexes they stand at in the new diff.
    index: [HashMap<&'a str, Vec<usize>>; 2],
}

fn slot(side: Side) -> usize {
    match side {
        Side::Old => 0,
        Side::New => 1,
    }
}

impl<'a> Mapper<'a> {
    fn new(old: &'a SideLines, new: &'a SideLines) -> Self {
        let build = |lines: &'a [(u32, String)]| {
            let mut index: HashMap<&str, Vec<usize>> = HashMap::new();
            for (i, (_, text)) in lines.iter().enumerate() {
                index.entry(text).or_default().push(i);
            }
            index
        };
        Self {
            old,
            new,
            index: [build(&new.old), build(&new.new)],
        }
    }

    /// Where old line `at` of `side` (an index into the old lines) stands
    /// in the new lines, if it survived.
    fn survivor(&self, side: Side, at: usize) -> Option<usize> {
        let old = self.old.side(side);
        let new = self.new.side(side);
        let text = &old.get(at)?.1;
        let candidates = self.index[slot(side)].get(text.as_str())?;
        fn around(lines: &[(u32, String)], i: Option<usize>) -> Option<&str> {
            i.and_then(|i| lines.get(i)).map(|(_, t)| t.as_str())
        }
        let (before, after) = (around(old, at.checked_sub(1)), around(old, Some(at + 1)));
        let score = |k: usize| {
            usize::from(before.is_some() && before == around(new, k.checked_sub(1)))
                + usize::from(after.is_some() && after == around(new, Some(k + 1)))
        };
        // The best neighbours, then the nearest to where it was.
        let best = candidates
            .iter()
            .copied()
            .max_by_key(|&k| (score(k), std::cmp::Reverse(k.abs_diff(at))))?;
        if score(best) > 0 {
            return Some(best);
        }
        // No neighbour matches: trust a text that is the only one of its
        // kind, and nothing else (a lone `}` could be any `}`).
        let unique_old = old.iter().filter(|(_, t)| t == text).take(2).count() == 1;
        (candidates.len() == 1 && unique_old && !text.trim().is_empty()).then_some(best)
    }

    /// The new line number of old line `line`, only if it survived.
    fn exact(&self, side: Side, line: u32) -> Option<u32> {
        let at = self
            .old
            .side(side)
            .binary_search_by_key(&line, |(n, _)| *n)
            .ok()?;
        let k = self.survivor(side, at)?;
        Some(self.new.side(side)[k].0)
    }

    /// The new line number of old line `line`: itself if it survived, else
    /// the nearest surviving line around it, else the line numbered closest.
    fn snapped(&self, side: Side, line: u32) -> Option<u32> {
        let new = self.new.side(side);
        let old = self.old.side(side);
        if let Ok(at) = old.binary_search_by_key(&line, |(n, _)| *n) {
            for d in 0..=SNAP_LIMIT.min(old.len()) {
                for j in [at.checked_sub(d), Some(at + d)].into_iter().flatten() {
                    if j < old.len()
                        && let Some(k) = self.survivor(side, j)
                    {
                        return Some(new[k].0);
                    }
                    if d == 0 {
                        break;
                    }
                }
            }
        }
        new.iter().map(|(n, _)| *n).min_by_key(|n| n.abs_diff(line))
    }
}

/// `place`, taken in the diff of `old`, in the diff of `new`.
pub fn map_place(old: &SideLines, new: &SideLines, place: &Place) -> Place {
    let mapper = Mapper::new(old, new);
    let top = place.top.as_ref().and_then(|top| {
        mapper
            .snapped(top.side, top.line)
            .map(|line| LineRef::new(top.path.clone(), top.side, line))
    });
    let opened = place
        .opened
        .iter()
        .filter_map(|(first, last)| {
            let a = mapper.exact(first.side, first.line)?;
            let b = mapper.exact(last.side, last.line)?;
            (first.side != last.side || a <= b).then(|| {
                (
                    LineRef::new(first.path.clone(), first.side, a),
                    LineRef::new(last.path.clone(), last.side, b),
                )
            })
        })
        .collect();
    Place { top, opened }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(texts: &[&str]) -> Lines {
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| (i as u32 + 1, (*t).to_owned()))
            .collect()
    }

    /// Old and new differ on the new side only.
    fn sides(old: &[&str], new: &[&str]) -> (SideLines, SideLines) {
        let old = SideLines {
            old: lines(old),
            new: lines(old),
        };
        let new = SideLines {
            old: old.old.clone(),
            new: lines(new),
        };
        (old, new)
    }

    fn place(top: u32, runs: &[(u32, u32)]) -> Place {
        let at = |n| LineRef::new("f", Side::New, n);
        Place {
            top: Some(at(top)),
            opened: runs.iter().map(|(a, b)| (at(*a), at(*b))).collect(),
        }
    }

    #[test]
    fn lines_are_found_by_text_when_numbers_shift() {
        let (old, new) = sides(
            &["a", "b", "c", "d", "e"],
            &["a", "x", "y", "b", "c", "d", "e"],
        );
        let mapped = map_place(&old, &new, &place(4, &[(3, 5)]));
        assert_eq!(mapped.top.unwrap().line, 6);
        assert_eq!(mapped.opened.len(), 1);
        assert_eq!((mapped.opened[0].0.line, mapped.opened[0].1.line), (5, 7));
    }

    #[test]
    fn a_gone_line_snaps_to_a_survivor_and_its_run_closes() {
        let (old, new) = sides(
            &["a", "b", "c", "d", "e", "f"],
            &["a", "b", "C", "d", "e", "f"],
        );
        // `c` is gone: the top snaps to `b`, above it; a run ending at `c`
        // does not survive.
        let mapped = map_place(&old, &new, &place(3, &[(2, 3), (4, 6)]));
        assert_eq!(mapped.top.unwrap().line, 2);
        assert_eq!(mapped.opened.len(), 1);
        assert_eq!(mapped.opened[0].0.line, 4);
    }

    #[test]
    fn a_repeated_text_needs_its_neighbours() {
        let (old, new) = sides(
            &["}", "fn a()", "}", "fn b()", "}"],
            &["}", "fn a()", "}", "fn new()", "}", "fn b()", "}"],
        );
        // The last `}` follows `fn b()`: it is the final line, not the
        // first one with that text.
        let mapped = map_place(&old, &new, &place(5, &[]));
        assert_eq!(mapped.top.unwrap().line, 7);
    }
}
