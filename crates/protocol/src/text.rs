// SPDX-License-Identifier: Apache-2.0

//! Plain text from an agent's Markdown, for the one-line places that show
//! it as text (a session's status, a row, an alert, a notification): the
//! words stay, the markers go. Places with room render the Markdown instead.

/// `markdown` without its markers, line by line: emphasis (`**`, `*`, `__`,
/// `_`, `~~`), code ticks, a link's or image's destination (its text stays),
/// a heading's `#`, a quote's `>`, a list item's bullet or number, and
/// backslash escapes. An underscore inside a word (`snake_case`) and a lone
/// `*` between spaces (`2 * 3`) are text, not markers.
pub fn plain(markdown: &str) -> String {
    markdown
        .lines()
        .map(|line| inline(block(line)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `line` without its heading, quote or list marker.
fn block(line: &str) -> &str {
    let mut rest = line.trim_start();
    loop {
        let before = rest;
        if let Some(r) = rest.strip_prefix('>') {
            rest = r.trim_start();
        }
        let hashes = rest.len() - rest.trim_start_matches('#').len();
        if (1..=6).contains(&hashes) && rest[hashes..].starts_with([' ', '\t']) {
            rest = rest[hashes..].trim_start();
        }
        for bullet in ["- ", "* ", "+ "] {
            if let Some(r) = rest.strip_prefix(bullet) {
                rest = r.trim_start();
            }
        }
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") ")) {
            rest = rest[digits + 2..].trim_start();
        }
        if rest == before {
            return rest;
        }
    }
}

/// `text` without its inline markers.
fn inline(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = i.checked_sub(1).map(|j| chars[j]);
        let next = chars.get(i + 1).copied();
        match c {
            '\\' if next.is_some_and(|n| n.is_ascii_punctuation()) => {
                out.push(next.unwrap_or_default());
                i += 2;
            }
            // Code: the ticks go, what they hold stays as it is.
            '`' => {
                let ticks = chars[i..].iter().take_while(|&&t| t == '`').count();
                let body = i + ticks;
                let close = (body..chars.len()).find(|&j| {
                    chars[j..].iter().take_while(|&&t| t == '`').count() == ticks
                        && chars.get(j.wrapping_sub(1)) != Some(&'`')
                });
                match close {
                    Some(end) => {
                        out.extend(&chars[body..end]);
                        i = end + ticks;
                    }
                    None => {
                        out.extend(&chars[i..body]);
                        i = body;
                    }
                }
            }
            '!' if next == Some('[') => i += 1,
            '[' => match link_end(&chars, i) {
                Some((label_end, end)) => {
                    out.push_str(&inline(&chars[i + 1..label_end].iter().collect::<String>()));
                    i = end;
                }
                None => {
                    out.push(c);
                    i += 1;
                }
            },
            '*' | '_' | '~' => {
                let run = chars[i..].iter().take_while(|&&m| m == c).count();
                let after = chars.get(i + run).copied();
                let word = |x: Option<char>| x.is_some_and(char::is_alphanumeric);
                let space = |x: Option<char>| x.is_none_or(char::is_whitespace);
                let marker = match c {
                    // `~` marks only as a pair: `~~struck~~`.
                    '~' => run == 2,
                    // Inside a word an underscore is part of it.
                    '_' => !(word(prev) && word(after)),
                    _ => true,
                } && !(space(prev) && space(after));
                if !marker {
                    out.extend(&chars[i..i + run]);
                }
                i += run;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// For a `[` at `start`: where its label ends (the `]`) and where the
/// whole `[label](destination)` ends, if it is a link.
fn link_end(chars: &[char], start: usize) -> Option<(usize, usize)> {
    let mut depth = 0;
    let mut label_end = None;
    for (j, &c) in chars.iter().enumerate().skip(start) {
        match c {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    label_end = Some(j);
                    break;
                }
            }
            _ => {}
        }
    }
    let label_end = label_end?;
    if chars.get(label_end + 1) != Some(&'(') {
        return None;
    }
    let close = (label_end + 2..chars.len()).find(|&j| chars[j] == ')')?;
    Some((label_end, close + 1))
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn markers_go_and_words_stay() {
        assert_eq!(plain("**Test question.**"), "Test question.");
        assert_eq!(
            plain("Why is `PI` **3.14** in _cart_rs_?"),
            "Why is PI 3.14 in cart_rs?"
        );
        assert_eq!(
            plain("See [the docs](https://example.com) and ![a chart](c.png)"),
            "See the docs and a chart"
        );
        assert_eq!(plain("~~old~~ *new*"), "old new");
        assert_eq!(plain("## Pick one"), "Pick one");
        assert_eq!(plain("> - 1. **Deep**"), "Deep");
        assert_eq!(plain("two\n- lines"), "two\nlines");
    }

    #[test]
    fn text_that_only_looks_like_markers_stays() {
        assert_eq!(plain("snake_case_name"), "snake_case_name");
        assert_eq!(plain("2 * 3 = 6"), "2 * 3 = 6");
        assert_eq!(plain("a ~ b"), "a ~ b");
        assert_eq!(
            plain("[not a link] and #hashtag"),
            "[not a link] and #hashtag"
        );
        assert_eq!(plain(r"\*literal\*"), "*literal*");
        assert_eq!(plain("`a*b*c`"), "a*b*c");
        assert_eq!(plain("unclosed `tick"), "unclosed `tick");
        assert_eq!(plain("x``y``z"), "xyz");
    }
}
