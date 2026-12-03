// SPDX-License-Identifier: Apache-2.0

//! A tool call's text content, laid out to read as output.
//!
//! Agents write tool results for a markdown renderer: the Claude adapter
//! wraps a file read or an error in a ``` fence, numbers a file's lines with
//! tabs, and passes a tool's JSON on one line. Shown as is, that is fences,
//! ragged tabs and a wall of JSON. [`format`] keeps the text and drops the
//! markup:
//!
//! - a text that is one fenced block shows its inside, as does one wrapped
//!   in a single error tag (`<tool_use_error>…</tool_use_error>`);
//! - JSON on one line is pretty-printed;
//! - numbered lines (`12\tcode`, `    12→code`) get an aligned number gutter;
//! - tabs become spaces, to the next multiple of [`TAB`].
//!
//! It reads the text's shape alone, never the tool's name
//! (`docs/design/chat.md`, "Agent neutrality").

use std::ops::Range;

/// Columns between tab stops.
const TAB: usize = 4;

/// A tool's text, formatted: the line numbers it shows are `gutter` ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Formatted {
    pub text: String,
    /// Byte ranges of `text` that are line numbers, drawn dim.
    pub gutter: Vec<Range<usize>>,
}

/// `raw`, one content block's text, laid out as output.
pub fn format(raw: &str) -> Formatted {
    let raw = raw.replace("\r\n", "\n");
    let body = unfence(&raw).unwrap_or(raw.trim_matches('\n'));
    let body = unwrap_error(body).unwrap_or(body);
    let body = pretty_json(body).unwrap_or_else(|| body.to_owned());
    numbered(&body).unwrap_or_else(|| Formatted {
        text: body.lines().map(expand_tabs).collect::<Vec<_>>().join("\n"),
        gutter: Vec::new(),
    })
}

/// The inside of `text` when it is a single fenced code block: an opening
/// fence of three or more backticks (an info string may follow), and the
/// same fence closing it on the last line.
fn unfence(text: &str) -> Option<&str> {
    let text = text.trim_matches('\n');
    let (open, rest) = text.split_once('\n')?;
    let ticks = open.len() - open.trim_start_matches('`').len();
    if ticks < 3 || open[ticks..].contains('`') {
        return None;
    }
    let (inner, close) = rest.rsplit_once('\n').unwrap_or(("", rest));
    (close.trim_end() == &open[..ticks]).then_some(inner)
}

/// The inside of `text` when one tag whose name ends in `error` wraps all
/// of it, such as `<tool_use_error>…</tool_use_error>`.
fn unwrap_error(text: &str) -> Option<&str> {
    let t = text.trim();
    let rest = t.strip_prefix('<')?;
    let (name, rest) = rest.split_once('>')?;
    if !name.ends_with("error") || !name.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
        return None;
    }
    let inner = rest
        .strip_suffix('>')?
        .strip_suffix(name)?
        .strip_suffix("</")?;
    Some(inner.trim_matches('\n'))
}

/// `text` pretty-printed, when it is a JSON object or array on one line.
fn pretty_json(text: &str) -> Option<String> {
    let t = text.trim();
    if t.contains('\n') || !(t.starts_with('{') || t.starts_with('[')) {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(t).ok()?;
    serde_json::to_string_pretty(&value).ok()
}

/// One line's number and code, for `12\tcode` and `    12→code`.
fn split_number(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_start();
    let digits = trimmed.len()
        - trimmed
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .len();
    if digits == 0 {
        return None;
    }
    let (number, rest) = trimmed.split_at(digits);
    let code = rest.strip_prefix('\t').or_else(|| rest.strip_prefix('→'))?;
    Some((number, code))
}

/// `text` with a number gutter, when its lines are numbered. A last line
/// that isn't (such as "[File truncated: …]") is kept below them.
fn numbered(text: &str) -> Option<Formatted> {
    let lines: Vec<&str> = text.lines().collect();
    let numbered: Vec<(&str, &str)> = lines.iter().map_while(|l| split_number(l)).collect();
    let tail = &lines[numbered.len()..];
    if numbered.is_empty() || tail.len() > 1 {
        return None;
    }
    let width = numbered.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
    let mut out = Formatted::default();
    for (i, (number, code)) in numbered.iter().enumerate() {
        if i > 0 {
            out.text.push('\n');
        }
        out.text.push_str(&" ".repeat(width - number.len()));
        let start = out.text.len();
        out.text.push_str(number);
        out.gutter.push(start..out.text.len());
        out.text.push_str("  ");
        out.text.push_str(&expand_tabs(code));
        out.text.truncate(out.text.trim_end().len());
    }
    for line in tail {
        out.text.push('\n');
        out.text.push_str(&expand_tabs(line));
    }
    Some(out)
}

/// `line` with each tab turned into spaces up to the next tab stop, and no
/// trailing whitespace.
fn expand_tabs(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut column = 0;
    for c in line.chars() {
        if c == '\t' {
            let n = TAB - column % TAB;
            out.extend(std::iter::repeat_n(' ', n));
            column += n;
        } else {
            out.push(c);
            column += 1;
        }
    }
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(raw: &str) -> String {
        format(raw).text
    }

    #[test]
    fn a_fenced_block_shows_its_inside() {
        assert_eq!(text("```\nerror: no such file\n```"), "error: no such file");
        assert_eq!(text("```rust\nfn main() {}\n```\n"), "fn main() {}");
        // A longer fence keeps the shorter fences inside it.
        assert_eq!(text("````\n```\nx\n```\n````"), "```\nx\n```");
        // Not one block: left as written.
        assert_eq!(text("```\na\n```\nmore"), "```\na\n```\nmore");
        assert_eq!(text("plain\ntext"), "plain\ntext");
        assert_eq!(
            text("```\n<tool_use_error>File does not exist.</tool_use_error>\n```"),
            "File does not exist."
        );
        assert_eq!(text("<b>bold</b>"), "<b>bold</b>");
    }

    #[test]
    fn numbered_lines_get_an_aligned_gutter() {
        let f = format("```\n9\tfn a() {\n10\t\tb();\n11\t}\n[File truncated]\n```");
        assert_eq!(
            f.text,
            " 9  fn a() {\n10      b();\n11  }\n[File truncated]"
        );
        assert_eq!(f.gutter, vec![1..2, 13..15, 26..28]);
        assert_eq!(&f.text[f.gutter[1].clone()], "10");
        // Claude Code's own `cat -n` style.
        assert_eq!(text("     1→use x;\n     2→"), "1  use x;\n2");
        // Lines that merely start with a number aren't a listing.
        assert_eq!(
            format("3 files\nsrc/a.rs").gutter,
            Vec::<Range<usize>>::new()
        );
    }

    #[test]
    fn one_line_json_is_pretty_printed_and_tabs_expand() {
        assert_eq!(
            text(r#"{"a":true,"b":[1]}"#),
            "{\n  \"a\": true,\n  \"b\": [\n    1\n  ]\n}"
        );
        assert_eq!(text("{not json"), "{not json");
        assert_eq!(text("a\tb\r\nabcd\te  "), "a   b\nabcd    e");
    }
}
