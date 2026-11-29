// SPDX-License-Identifier: Apache-2.0

//! LSP snippets (`$1`, `${2:name}`, `${3|a,b|}`, `$0`) as plain text and
//! tab stops, for completions that insert one (#504).
//!
//! The editor has no snippet engine, so a snippet is inserted as the text
//! its placeholders show, and the editor walks its tab stops with Tab and
//! Shift+Tab ([`super::completion`]). Variables (`$TM_FILENAME`,
//! `${CLIPBOARD:default}`) insert their default, or nothing.

use std::ops::Range;

/// A snippet's text and its tab stops.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Expanded {
    pub text: String,
    /// The tab stops in the order Tab visits them (`$1`, `$2`, …, then
    /// `$0`), as byte ranges of `text`: a placeholder's text, or empty. A
    /// stop that appears twice is visited at its first place.
    pub stops: Vec<Range<usize>>,
}

/// Expand `snippet`.
pub(super) fn expand(snippet: &str) -> Expanded {
    let chars: Vec<char> = snippet.chars().collect();
    let mut parser = Parser {
        chars: &chars,
        at: 0,
        out: String::new(),
        stops: Vec::new(),
    };
    parser.body(false);
    let mut stops = parser.stops;
    // First appearance of each number; `$0` last.
    stops.sort_by_key(|(n, range)| (*n == 0, *n, range.start));
    stops.dedup_by_key(|(n, _)| *n);
    Expanded {
        text: parser.out,
        stops: stops.into_iter().map(|(_, r)| r).collect(),
    }
}

struct Parser<'a> {
    chars: &'a [char],
    at: usize,
    out: String,
    stops: Vec<(u32, Range<usize>)>,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    /// Text up to the end, or (inside a placeholder) up to its `}`.
    fn body(&mut self, nested: bool) {
        while let Some(c) = self.peek() {
            match c {
                '\\' => {
                    self.at += 1;
                    if let Some(next) = self.peek() {
                        self.out.push(next);
                        self.at += 1;
                    }
                }
                '}' if nested => return,
                '$' => self.dollar(),
                _ => {
                    self.out.push(c);
                    self.at += 1;
                }
            }
        }
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        (self.at > start)
            .then(|| self.chars[start..self.at].iter().collect::<String>())
            .and_then(|s| s.parse().ok())
    }

    fn name(&mut self) -> String {
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.at += 1;
        }
        self.chars[start..self.at].iter().collect()
    }

    fn dollar(&mut self) {
        self.at += 1;
        match self.peek() {
            Some(c) if c.is_ascii_digit() => {
                let n = self.number().unwrap_or(0);
                let here = self.out.len();
                self.stops.push((n, here..here));
            }
            Some('{') => {
                self.at += 1;
                if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                    let n = self.number().unwrap_or(0);
                    let start = self.out.len();
                    match self.peek() {
                        Some(':') => {
                            self.at += 1;
                            self.body(true);
                        }
                        Some('|') => {
                            self.at += 1;
                            self.choice();
                        }
                        _ => {}
                    }
                    self.close();
                    self.stops.push((n, start..self.out.len()));
                } else {
                    // A variable: its default, if it has one.
                    let name = self.name();
                    if name.is_empty() {
                        self.out.push_str("${");
                        return;
                    }
                    if self.peek() == Some(':') {
                        self.at += 1;
                        self.body(true);
                    } else {
                        // `${VAR/regex/format/}` and the like: skip it.
                        while self.peek().is_some_and(|c| c != '}') {
                            self.at += 1;
                        }
                    }
                    self.close();
                }
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                // `$VAR`: no value.
                self.name();
            }
            _ => self.out.push('$'),
        }
    }

    /// `a,b,c|`: the first choice.
    fn choice(&mut self) {
        let mut first = true;
        while let Some(c) = self.peek() {
            self.at += 1;
            match c {
                '|' => return,
                ',' => first = false,
                '\\' => {
                    if let Some(next) = self.peek() {
                        self.at += 1;
                        if first {
                            self.out.push(next);
                        }
                    }
                }
                _ if first => self.out.push(c),
                _ => {}
            }
        }
    }

    fn close(&mut self) {
        if self.peek() == Some('}') {
            self.at += 1;
        }
    }
}

/// Where `range` goes when `edit` (a byte range of the old text and its
/// replacement) is applied. `own`: the range is the stop being typed in, so
/// text typed at its ends joins it; other stops move out of the way.
pub(super) fn map_range(
    range: &Range<usize>,
    edit: &(Range<usize>, String),
    own: bool,
) -> Range<usize> {
    let (r, text) = edit;
    let delta = text.len() as isize - r.len() as isize;
    let point = |p: usize, stick_right: bool| -> usize {
        if p < r.start || (p == r.start && !stick_right && !r.is_empty()) {
            p
        } else if p > r.end || (p == r.end && (stick_right || !r.is_empty())) {
            (p as isize + delta) as usize
        } else if p == r.start && r.is_empty() {
            // An insert exactly here.
            if stick_right { p + text.len() } else { p }
        } else {
            // Inside replaced text.
            if stick_right {
                r.start + text.len()
            } else {
                r.start
            }
        }
    };
    let start = point(range.start, !own);
    let end = point(range.end, true).max(start);
    start..end
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_become_text_and_stops_in_tab_order() {
        let e = expand("beta(${1:x}, ${2:y})$0");
        assert_eq!(e.text, "beta(x, y)");
        assert_eq!(e.stops, [5..6, 8..9, 10..10]);
    }

    #[test]
    fn plain_stops_choices_variables_and_escapes() {
        let e = expand("for ${1|i,j|} in $2 {\\$x $TM_FILENAME ${TM_SELECTED_TEXT:sel}}");
        assert_eq!(e.text, "for i in  {$x  sel}");
        assert_eq!(e.stops, [4..5, 9..9]);
    }

    #[test]
    fn nested_placeholders_keep_their_text() {
        let e = expand("${1:outer ${2:inner}} $1");
        assert_eq!(e.text, "outer inner ");
        assert_eq!(e.stops, [0..11, 6..11]);
    }

    #[test]
    fn stops_follow_typing_in_and_around_them() {
        // `f(x, y)`: replacing `x` with `abc` grows the first stop and moves
        // the second.
        let first = 2..3;
        let second = 5..6;
        let edit = (2..3, "abc".to_owned());
        assert_eq!(map_range(&first, &edit, true), 2..5);
        assert_eq!(map_range(&second, &edit, false), 7..8);
        // Typing at the end of the stop being edited joins it.
        let edit = (5..5, "d".to_owned());
        assert_eq!(map_range(&(2..5), &edit, true), 2..6);
        // A stop that starts where the user types elsewhere moves right.
        assert_eq!(map_range(&(5..5), &edit, false), 6..6);
    }
}
