// SPDX-License-Identifier: Apache-2.0

//! Fuzzy matching of symbol names.
//!
//! A query matches a name when its characters appear in it in order,
//! ignoring case (a matched character in the same case scores a little
//! more). Among the ways a query can match a name, the best is found by
//! dynamic programming over (query character, name character), like fzf's
//! v2 algorithm and `fs/find`, with bonuses for identifiers:
//!
//! - every matched character scores, more at the start of the name, after
//!   `_`, `-`, `$` or `.`, and at camelCase humps (`cs` matches
//!   `CheckoutService` at both humps);
//! - runs of consecutive characters score more, gaps cost a little;
//! - the whole name scores most, then a prefix of it;
//! - longer names lose a little.

/// A matched character.
const SCORE_MATCH: i32 = 16;
/// The first character of the name.
const BONUS_START: i32 = 12;
/// After `_`, `-`, `$`, `.` or another non-alphanumeric character.
const BONUS_BOUNDARY: i32 = 10;
/// An upper-case letter after a lower-case one, a digit after a letter, or
/// the last capital of a run before lower case (`S` in `HTTPServer`).
const BONUS_CAMEL: i32 = 9;
/// Each character right after the previous matched one.
const BONUS_CONSECUTIVE: i32 = 8;
/// A matched character in the query's own case.
const BONUS_CASE: i32 = 1;
/// The first matched character's bonus counts this many times.
const FIRST_MULTIPLIER: i32 = 2;
/// The query is the whole name (ignoring case).
const BONUS_EXACT: i32 = 120;
/// …in the same case.
const BONUS_EXACT_CASE: i32 = 30;
/// The query is a prefix of the name.
const BONUS_PREFIX: i32 = 40;
const GAP_START: i32 = 3;
const GAP_EXTENSION: i32 = 1;
/// One point off per this many characters of name.
const LENGTH_PENALTY_PER: i32 = 3;
/// Names longer than this are scored by the greedy alignment only.
const MAX_DP: usize = 128;

const NEG: i32 = i32::MIN / 4;

/// A parsed query for one name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    /// The query as typed (whitespace dropped).
    raw: Vec<char>,
    /// Folded to lower case.
    folded: Vec<char>,
    /// The folded bytes when the query is ASCII: the fast path.
    ascii: Option<Vec<u8>>,
    raw_ascii: Option<Vec<u8>>,
    pub(crate) mask: u32,
}

fn fold(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

impl Pattern {
    /// The pattern of `query`, whitespace ignored.
    pub fn new(query: &str) -> Self {
        let raw: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).collect();
        let folded: Vec<char> = raw.iter().map(|&c| fold(c)).collect();
        let ascii = folded
            .iter()
            .all(char::is_ascii)
            .then(|| folded.iter().map(|&c| c as u8).collect::<Vec<u8>>());
        let raw_ascii = ascii
            .as_ref()
            .map(|_| raw.iter().map(|&c| c as u8).collect());
        let mask = ascii.as_deref().map_or(0, crate::file::char_mask);
        Self {
            raw,
            folded,
            ascii,
            raw_ascii,
            mask,
        }
    }

    /// Whether it is empty (matches every name with score 0).
    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    /// The query's length in characters.
    pub fn len(&self) -> usize {
        self.raw.len()
    }
}

/// Reusable buffers for scoring names.
#[derive(Debug, Default)]
pub struct Matcher {
    bytes: Vec<u8>,
    chars: Vec<char>,
    offsets: Vec<u32>,
    bonus: Vec<i32>,
    scores: Vec<i32>,
    from: Vec<u32>,
}

fn bonus_at(prev: Option<char>, c: char, next: Option<char>) -> i32 {
    let Some(prev) = prev else {
        return BONUS_START;
    };
    if !prev.is_alphanumeric() {
        if c.is_alphanumeric() {
            BONUS_BOUNDARY
        } else {
            0
        }
    } else if (prev.is_lowercase() && c.is_uppercase())
        || (prev.is_alphabetic() && c.is_numeric())
        || (prev.is_uppercase() && c.is_uppercase() && next.is_some_and(char::is_lowercase))
    {
        BONUS_CAMEL
    } else {
        0
    }
}

impl Matcher {
    /// The best score of `pattern` in `name`, and with `positions` the byte
    /// offsets in `name` of the matched characters. `None` if it doesn't
    /// match.
    pub fn score(
        &mut self,
        pattern: &Pattern,
        name: &str,
        positions: Option<&mut Vec<u32>>,
    ) -> Option<i32> {
        if pattern.is_empty() {
            if let Some(p) = positions {
                p.clear();
            }
            return Some(0);
        }
        match &pattern.ascii {
            Some(q) => self.score_ascii(pattern, q, name, positions),
            None => self.score_chars(pattern, name, positions),
        }
    }

    fn score_ascii(
        &mut self,
        pattern: &Pattern,
        q: &[u8],
        name: &str,
        positions: Option<&mut Vec<u32>>,
    ) -> Option<i32> {
        let bytes = name.as_bytes();
        // Quick subsequence check. Non-ASCII bytes never match an ASCII
        // query, so every match is on a character boundary.
        {
            let mut qi = 0;
            for &b in bytes {
                if b.to_ascii_lowercase() == q[qi] {
                    qi += 1;
                    if qi == q.len() {
                        break;
                    }
                }
            }
            if qi < q.len() {
                return None;
            }
        }
        let n = bytes.len();
        self.bytes.clear();
        self.bytes.extend(bytes.iter().map(u8::to_ascii_lowercase));
        self.bonus.clear();
        for j in 0..n {
            let c = bytes[j];
            let prev = (j > 0).then(|| bytes[j - 1] as char);
            let next = bytes.get(j + 1).map(|&b| b as char);
            let mut b = if c.is_ascii() {
                bonus_at(prev.filter(char::is_ascii), c as char, next)
            } else {
                0
            };
            if prev.is_some_and(|p| !p.is_ascii()) && c.is_ascii_alphanumeric() {
                b = 0;
            }
            self.bonus.push(b);
        }
        let raw = pattern.raw_ascii.as_deref().unwrap_or(q);
        let case = |j: usize, i: usize| bytes[j] == raw[i];
        let offset = |j: usize| j as u32;
        let score = if n <= MAX_DP {
            align(
                &mut self.scores,
                &mut self.from,
                &self.bytes,
                q,
                &self.bonus,
                case,
                offset,
                positions,
            )
        } else {
            greedy(&self.bytes, q, &self.bonus, case, offset, positions)
        }?;
        let exact = self.bytes == q;
        let prefix = self.bytes.starts_with(q);
        Some(finish(score, exact, exact && bytes == raw, prefix, n))
    }

    fn score_chars(
        &mut self,
        pattern: &Pattern,
        name: &str,
        positions: Option<&mut Vec<u32>>,
    ) -> Option<i32> {
        self.chars.clear();
        self.offsets.clear();
        let mut original = Vec::new();
        for (off, c) in name.char_indices() {
            self.chars.push(fold(c));
            original.push(c);
            self.offsets.push(off as u32);
        }
        let n = self.chars.len();
        self.bonus.clear();
        for j in 0..n {
            let prev = (j > 0).then(|| original[j - 1]);
            self.bonus
                .push(bonus_at(prev, original[j], original.get(j + 1).copied()));
        }
        let raw = &pattern.raw;
        let case = |j: usize, i: usize| original[j] == raw[i];
        let offsets = &self.offsets;
        let offset = |j: usize| offsets[j];
        let score = if n <= MAX_DP {
            align(
                &mut self.scores,
                &mut self.from,
                &self.chars,
                &pattern.folded,
                &self.bonus,
                case,
                offset,
                positions,
            )
        } else {
            greedy(
                &self.chars,
                &pattern.folded,
                &self.bonus,
                case,
                offset,
                positions,
            )
        }?;
        let exact = self.chars == pattern.folded;
        let prefix = self.chars.starts_with(&pattern.folded);
        Some(finish(score, exact, exact && original == *raw, prefix, n))
    }
}

fn finish(score: i32, exact: bool, exact_case: bool, prefix: bool, n: usize) -> i32 {
    let mut s = score;
    if exact {
        s += BONUS_EXACT;
    } else if prefix {
        s += BONUS_PREFIX;
    }
    if exact_case {
        s += BONUS_EXACT_CASE;
    }
    s - n as i32 / LENGTH_PENALTY_PER
}

/// The dynamic programme: `scores[i * n + j]` is the best score of the first
/// `i + 1` query characters with the last at name character `j`.
#[allow(clippy::too_many_arguments)]
fn align<T: PartialEq>(
    scores: &mut Vec<i32>,
    from: &mut Vec<u32>,
    t: &[T],
    q: &[T],
    bonus: &[i32],
    case: impl Fn(usize, usize) -> bool,
    offset: impl Fn(usize) -> u32,
    positions: Option<&mut Vec<u32>>,
) -> Option<i32> {
    let (m, n) = (q.len(), t.len());
    if m > n {
        return None;
    }
    scores.clear();
    scores.resize(m * n, NEG);
    let want = positions.is_some();
    if want {
        from.clear();
        from.resize(m * n, u32::MAX);
    }
    let cb = |j: usize, i: usize| if case(j, i) { BONUS_CASE } else { 0 };
    for j in 0..n {
        if t[j] == q[0] {
            scores[j] = SCORE_MATCH + bonus[j] * FIRST_MULTIPLIER + cb(j, 0);
        }
    }
    for i in 1..m {
        let (prev_row, row) = scores.split_at_mut(i * n);
        let prev_row = &prev_row[(i - 1) * n..];
        let row = &mut row[..n];
        let (mut run, mut run_k) = (NEG, u32::MAX);
        for j in i..n {
            if j >= 2 {
                let k = j - 2;
                let open = prev_row[k] - GAP_START;
                let extended = run - GAP_EXTENSION;
                if open >= extended {
                    (run, run_k) = (open, k as u32);
                } else {
                    run = extended;
                }
            }
            if t[j] != q[i] {
                continue;
            }
            let diagonal = prev_row[j - 1];
            let diagonal = if diagonal > NEG {
                diagonal + BONUS_CONSECUTIVE
            } else {
                NEG
            };
            let (best, k) = if diagonal >= run {
                (diagonal, (j - 1) as u32)
            } else {
                (run, run_k)
            };
            if best <= NEG {
                continue;
            }
            row[j] = best + SCORE_MATCH + bonus[j] + cb(j, i);
            if want {
                from[i * n + j] = k;
            }
        }
    }
    let last = &scores[(m - 1) * n..];
    let (end, &best) = last
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(&a.0)))?;
    if best <= NEG {
        return None;
    }
    if let Some(positions) = positions {
        positions.clear();
        positions.resize(m, 0);
        let mut j = end;
        for i in (0..m).rev() {
            positions[i] = offset(j);
            if i > 0 {
                j = from[i * n + j] as usize;
            }
        }
    }
    Some(best)
}

/// For very long names: the first match of each character, scored the same
/// way.
fn greedy<T: PartialEq>(
    t: &[T],
    q: &[T],
    bonus: &[i32],
    case: impl Fn(usize, usize) -> bool,
    offset: impl Fn(usize) -> u32,
    positions: Option<&mut Vec<u32>>,
) -> Option<i32> {
    let mut score = 0;
    let mut prev: Option<usize> = None;
    let mut at = Vec::with_capacity(q.len());
    let mut j = 0;
    for (i, c) in q.iter().enumerate() {
        while j < t.len() && t[j] != *c {
            j += 1;
        }
        if j == t.len() {
            return None;
        }
        let b = bonus[j] * if i == 0 { FIRST_MULTIPLIER } else { 1 };
        score += SCORE_MATCH + b + if case(j, i) { BONUS_CASE } else { 0 };
        match prev {
            Some(p) if p + 1 == j => score += BONUS_CONSECUTIVE,
            Some(p) => score -= GAP_START + GAP_EXTENSION * (j - p - 2) as i32,
            None => {}
        }
        at.push(offset(j));
        prev = Some(j);
        j += 1;
    }
    if let Some(positions) = positions {
        *positions = at;
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(q: &str, name: &str) -> Option<i32> {
        Matcher::default().score(&Pattern::new(q), name, None)
    }

    fn positions(q: &str, name: &str) -> Vec<u32> {
        let mut p = Vec::new();
        Matcher::default()
            .score(&Pattern::new(q), name, Some(&mut p))
            .unwrap();
        p
    }

    #[test]
    fn matches_subsequences_ignoring_case() {
        assert!(score("cs", "CheckoutService").is_some());
        assert!(score("CHECK", "checkout").is_some());
        assert!(score("xyz", "checkout").is_none());
        assert!(score("tuokcehc", "checkout").is_none());
        assert_eq!(score("", "anything"), Some(0));
    }

    #[test]
    fn prefers_exact_then_prefix_then_humps() {
        let exact = score("place", "place").unwrap();
        let prefix = score("place", "placeOrder").unwrap();
        let humps = score("place", "replaceAll").unwrap();
        assert!(exact > prefix && prefix > humps, "{exact} {prefix} {humps}");
        // Humps beat a scattered match.
        let hump = score("cs", "CheckoutService").unwrap();
        let scattered = score("cs", "checkups").unwrap();
        assert!(hump > scattered, "{hump} {scattered}");
        // The query's own case wins a tie.
        assert!(score("Place", "Place").unwrap() > score("Place", "place").unwrap());
        // Snake case boundaries count like humps.
        assert!(score("po", "place_order").unwrap() > score("po", "pillow").unwrap());
    }

    #[test]
    fn positions_are_the_best_alignment() {
        assert_eq!(positions("cs", "CheckoutService"), [0, 8]);
        assert_eq!(positions("serv", "CheckoutService"), [8, 9, 10, 11]);
        assert_eq!(positions("ord", "place_order"), [6, 7, 8]);
    }

    #[test]
    fn non_ascii_names_and_queries() {
        assert!(score("ü", "Über").is_some());
        assert_eq!(positions("ber", "Über"), [2, 3, 4]);
        assert!(score("as", "çaSe").is_some());
        assert_eq!(positions("se", "çaSe"), [3, 4]);
    }
}
