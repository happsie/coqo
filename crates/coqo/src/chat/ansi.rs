// SPDX-License-Identifier: Apache-2.0

//! Command output with ANSI escapes, for the chat's terminal blocks (#212):
//! the text without escape sequences, and the coloured runs of its SGR
//! codes. Carriage returns overwrite their line, as a progress bar does.
//! Cursor movement, background colours and other escapes are dropped.

use std::ops::Range;

/// A foreground colour; the bright variants fold onto these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
}

impl Color {
    fn from_index(n: u16) -> Option<Self> {
        Some(match n % 8 {
            0 => Self::Black,
            1 => Self::Red,
            2 => Self::Green,
            3 => Self::Yellow,
            4 => Self::Blue,
            5 => Self::Magenta,
            6 => Self::Cyan,
            _ => Self::White,
        })
    }
}

/// How a run of text looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Option<Color>,
    pub bold: bool,
    pub dim: bool,
}

/// Text with its styled runs (byte ranges into `text`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Styled {
    pub text: String,
    pub runs: Vec<(Range<usize>, Style)>,
}

struct Builder {
    out: Styled,
    style: Style,
    run_start: usize,
    line_start: usize,
}

impl Builder {
    /// Ends the current run at the end of the text.
    fn close_run(&mut self) {
        let end = self.out.text.len();
        if self.style != Style::default() && self.run_start < end {
            self.out.runs.push((self.run_start..end, self.style));
        }
        self.run_start = end;
    }

    fn set_style(&mut self, style: Style) {
        if style != self.style {
            self.close_run();
            self.style = style;
        }
    }

    fn push(&mut self, c: char) {
        self.out.text.push(c);
        if c == '\n' {
            self.line_start = self.out.text.len();
        }
    }

    /// A carriage return: the line starts over.
    fn carriage_return(&mut self) {
        self.close_run();
        let start = self.line_start;
        self.out.text.truncate(start);
        self.out.runs.retain_mut(|(range, _)| {
            range.end = range.end.min(start);
            range.start < range.end
        });
        self.run_start = start;
    }

    fn sgr(&mut self, params: &str) {
        let mut style = self.style;
        let codes: Vec<u16> = params
            .split([';', ':'])
            .map(|p| p.parse().unwrap_or(0))
            .collect();
        let mut i = 0;
        while i < codes.len() {
            match codes[i] {
                0 => style = Style::default(),
                1 => style.bold = true,
                2 => style.dim = true,
                22 => (style.bold, style.dim) = (false, false),
                c @ 30..=37 => style.fg = Color::from_index(c - 30),
                39 => style.fg = None,
                c @ 90..=97 => style.fg = Color::from_index(c - 90),
                // 256 colours: the first 16 map onto ours; true colour is
                // dropped.
                38 => match codes.get(i + 1) {
                    Some(5) => {
                        let n = codes.get(i + 2).copied().unwrap_or(0);
                        style.fg = (n < 16).then(|| Color::from_index(n)).flatten();
                        i += 2;
                    }
                    Some(2) => i += 4,
                    _ => {}
                },
                48 => match codes.get(i + 1) {
                    Some(5) => i += 2,
                    Some(2) => i += 4,
                    _ => {}
                },
                _ => {}
            }
            i += 1;
        }
        self.set_style(style);
    }
}

/// `input` without its escape sequences, with the runs its SGR codes
/// colour.
pub fn parse(input: &str) -> Styled {
    let mut b = Builder {
        out: Styled::default(),
        style: Style::default(),
        run_start: 0,
        line_start: 0,
    };
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: parameters, then a final byte.
                Some('[') => {
                    let mut params = String::new();
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            if c == 'm' {
                                b.sgr(&params);
                            }
                            break;
                        }
                        params.push(c);
                    }
                }
                // OSC: up to BEL or ST.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => b.carriage_return(),
            '\t' => (0..4).for_each(|_| b.push(' ')),
            '\n' => b.push('\n'),
            c if c.is_control() => {}
            c => b.push(c),
        }
    }
    b.close_run();
    b.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_become_runs_and_escapes_go() {
        let s = parse("\u{1b}[1m\u{1b}[32mCompiling\u{1b}[0m shop\n\u{1b}[91merror\u{1b}[39m: no");
        assert_eq!(s.text, "Compiling shop\nerror: no");
        assert_eq!(
            s.runs,
            vec![
                (
                    0..9,
                    Style {
                        fg: Some(Color::Green),
                        bold: true,
                        dim: false
                    }
                ),
                (
                    15..20,
                    Style {
                        fg: Some(Color::Red),
                        ..Style::default()
                    }
                ),
            ]
        );
    }

    #[test]
    fn a_carriage_return_overwrites_its_line() {
        let s = parse("one\n\u{1b}[33m 10%\r 50%\r100%\u{1b}[0m\r\ndone");
        assert_eq!(s.text, "one\n100%\ndone");
        assert_eq!(s.runs.len(), 1);
        assert_eq!(s.runs[0].0, 4..8);
    }

    #[test]
    fn other_escapes_and_controls_are_dropped() {
        let s = parse("\u{1b}]0;title\u{7}a\u{1b}[2Kb\u{1b}[38;2;1;2;3mc\u{8}\u{1b}[38;5;4md");
        assert_eq!(s.text, "abcd");
        assert_eq!(s.runs.last().unwrap().1.fg, Some(Color::Blue));
    }
}
