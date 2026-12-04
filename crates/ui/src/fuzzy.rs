// SPDX-License-Identifier: Apache-2.0

//! The app's one fuzzy matcher: palettes, the file finder, @-mentions and
//! word completion all rank with it.

/// What [`fuzzy_with`] does differently.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Completion's ranking: a prefix of the candidate beats every other
    /// match (an exact-case one beats a case-folded one), and matching is
    /// always case-insensitive. Off, the case is smart (sensitive only if the
    /// query has an upper-case letter) and a prefix is just a good match.
    pub prefix_bias: bool,
}

/// Score of a prefix match with the query's own case (`prefix_bias`).
const PREFIX: i64 = 1000;
/// Score of a prefix match in any case (`prefix_bias`).
const PREFIX_ANY_CASE: i64 = 900;

/// The byte offsets of the first `n` characters of `s`.
fn prefix_positions(s: &str, n: usize) -> Vec<usize> {
    s.char_indices().take(n).map(|(i, _)| i).collect()
}

/// Score `candidate` against `query`: every query character in order
/// (smart case: case-sensitive only if the query has an upper-case letter),
/// with bonuses for runs, word and path-segment starts and the file name.
/// Returns the score and the matched byte offsets.
pub fn fuzzy(query: &str, candidate: &str) -> Option<(i64, Vec<usize>)> {
    fuzzy_with(query, candidate, Options::default())
}

/// [`fuzzy`] with `options`.
pub fn fuzzy_with(query: &str, candidate: &str, options: Options) -> Option<(i64, Vec<usize>)> {
    let query: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).collect();
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    if options.prefix_bias {
        let n = query.len();
        let cand: Vec<char> = candidate.chars().collect();
        if cand.len() >= n && cand[..n] == query[..] {
            return Some((PREFIX, prefix_positions(candidate, n)));
        }
        let fold = |c: &char| c.to_lowercase().next().unwrap_or(*c);
        if cand.len() >= n && cand[..n].iter().map(fold).eq(query.iter().map(fold)) {
            return Some((PREFIX_ANY_CASE, prefix_positions(candidate, n)));
        }
    }
    let smart = !options.prefix_bias && query.iter().any(|c| c.is_uppercase());
    let eq = |a: char, b: char| {
        if smart {
            a == b
        } else {
            a.to_lowercase().eq(b.to_lowercase())
        }
    };
    let chars: Vec<(usize, char)> = candidate.char_indices().collect();
    let name_start = candidate.rfind('/').map_or(0, |i| i + 1);
    let mut best: Option<(i64, Vec<usize>)> = None;
    let mut starts = 0;
    for start in 0..chars.len() {
        if !eq(query[0], chars[start].1) {
            continue;
        }
        starts += 1;
        if starts > 24 {
            break;
        }
        let (mut qi, mut score, mut prev) = (0, 0i64, None::<usize>);
        let mut positions = Vec::with_capacity(query.len());
        for k in start..chars.len() {
            if qi == query.len() {
                break;
            }
            let (byte, c) = chars[k];
            if !eq(query[qi], c) {
                continue;
            }
            score += 1;
            if k > 0 && prev == Some(k - 1) {
                score += 6;
            }
            let boundary = k == 0
                || matches!(chars[k - 1].1, '/' | '_' | '-' | '.' | ' ')
                || (c.is_uppercase() && chars[k - 1].1.is_lowercase());
            if boundary {
                score += 8;
            }
            if byte >= name_start {
                score += 3;
            }
            positions.push(byte);
            prev = Some(k);
            qi += 1;
        }
        if qi < query.len() {
            // Later starts can only match less.
            break;
        }
        let spread = (positions[positions.len() - 1] - positions[0]) as i64;
        score -= spread / 4 + chars.len() as i64 / 10;
        if best.as_ref().is_none_or(|(b, _)| score > *b) {
            best = Some((score, positions));
        }
    }
    best.map(|(score, p)| {
        let capped = if options.prefix_bias {
            score.min(PREFIX_ANY_CASE - 1)
        } else {
            score
        };
        (capped, p)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_file_names_and_segment_starts() {
        let (a, _) = fuzzy("main", "src/main.rs").unwrap();
        let (b, _) = fuzzy("main", "src/domain/lib.rs").unwrap();
        assert!(a > b, "{a} > {b}");
        assert!(fuzzy("xyz", "src/main.rs").is_none());
        let (_, positions) = fuzzy("sm", "src/main.rs").unwrap();
        assert_eq!(positions, [0, 4]);
        // Smart case.
        assert!(fuzzy("Main", "src/main.rs").is_none());
        assert!(fuzzy("main", "src/Main.rs").is_some());
    }

    #[test]
    fn prefix_bias_ranks_a_prefix_first_in_any_case() {
        let opts = Options { prefix_bias: true };
        let score = |q, c| fuzzy_with(q, c, opts).unwrap().0;
        assert_eq!(score("fo", "fooBar"), 1000);
        assert_eq!(score("FO", "fooBar"), 900);
        assert!(score("fB", "fooBar") < 900);
        assert!(fuzzy_with("zz", "fooBar", opts).is_none());
        assert_eq!(fuzzy_with("fo", "fooBar", opts).unwrap().1, [0, 1]);
    }
}
