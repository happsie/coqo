// SPDX-License-Identifier: Apache-2.0

//! A run's output as plain text lines, for agents (`run_logs`,
//! `run_wait_ready`; ADR 0066, #1320).
//!
//! The terminal keeps the screen for the user; this keeps what the program
//! printed, one line per line, with escape sequences (colours, cursor
//! moves, titles) left out and a carriage return without a newline
//! starting the line again, as a progress bar redraws it. Lines are
//! numbered from the run's start, so a reader asks for what came after the
//! last line it saw (`since`) even once old lines have been dropped. The
//! newest [`MAX_LINES`] are kept.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use tokio::sync::watch;

/// Lines kept per run; older ones are dropped.
pub const MAX_LINES: usize = 10_000;

/// The longest line kept, in bytes; the rest of a longer line is cut.
const MAX_LINE_BYTES: usize = 16 * 1024;

/// Where the escape-sequence filter is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Esc {
    #[default]
    Text,
    /// After `ESC`.
    Escape,
    /// `ESC` then one of `( ) * + - . /`: one more byte names a charset.
    Charset,
    /// `ESC [` up to a final byte.
    Csi,
    /// `ESC ]`, `ESC P`, `ESC X`, `ESC ^` or `ESC _`, up to `BEL` or `ESC \`.
    String,
    /// `ESC` inside a string: `\` ends it.
    StringEscape,
}

#[derive(Debug, Default)]
struct Lines {
    /// The kept lines; `lines[0]` is line number `first`.
    lines: VecDeque<String>,
    first: u64,
    /// The line being written.
    partial: Vec<u8>,
    /// A carriage return was the last byte: a newline next ends the line,
    /// anything else starts it again.
    cr: bool,
    esc: Esc,
}

impl Lines {
    fn total(&self) -> u64 {
        self.first + self.lines.len() as u64
    }

    fn push_line(&mut self) {
        let line = String::from_utf8_lossy(&self.partial).into_owned();
        self.partial.clear();
        self.lines.push_back(line);
        while self.lines.len() > MAX_LINES {
            self.lines.pop_front();
            self.first += 1;
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            match self.esc {
                Esc::Text => {}
                Esc::Escape => {
                    self.esc = match b {
                        b'[' => Esc::Csi,
                        b']' | b'P' | b'X' | b'^' | b'_' => Esc::String,
                        b'(' | b')' | b'*' | b'+' | b'-' | b'.' | b'/' => Esc::Charset,
                        _ => Esc::Text,
                    };
                    continue;
                }
                Esc::Charset => {
                    self.esc = Esc::Text;
                    continue;
                }
                Esc::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        self.esc = Esc::Text;
                    }
                    continue;
                }
                Esc::String => {
                    match b {
                        0x07 => self.esc = Esc::Text,
                        0x1b => self.esc = Esc::StringEscape,
                        _ => {}
                    }
                    continue;
                }
                Esc::StringEscape => {
                    self.esc = if b == b'\\' { Esc::Text } else { Esc::String };
                    continue;
                }
            }
            if self.cr && b != b'\n' {
                self.partial.clear();
            }
            self.cr = false;
            match b {
                b'\n' => self.push_line(),
                b'\r' => self.cr = true,
                0x1b => self.esc = Esc::Escape,
                b'\t' => self.add(b'\t'),
                // Other controls (bell, backspace, shifts) print nothing.
                0..=0x1f | 0x7f => {}
                _ => self.add(b),
            }
        }
    }

    fn add(&mut self, b: u8) {
        if self.partial.len() < MAX_LINE_BYTES {
            self.partial.push(b);
        }
    }
}

/// Some of a run's output, as [`OutputLog::read`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    /// The line number of `lines[0]`.
    pub from: u64,
    /// Whole lines, oldest first.
    pub lines: Vec<String>,
    /// The line being written (no newline yet), if any.
    pub partial: Option<String>,
    /// The number to pass as `since` next time: every whole line before it
    /// has been read.
    pub next: u64,
    /// Lines that were asked for but are no longer kept.
    pub dropped: u64,
}

impl Read {
    /// The text: the lines, then the unfinished one.
    pub fn text(&self) -> String {
        let mut out = self.lines.join("\n");
        if let Some(partial) = &self.partial {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(partial);
        }
        out
    }
}

/// One run's output as lines. See the module docs.
#[derive(Debug)]
pub struct OutputLog {
    lines: Mutex<Lines>,
    /// Bumped on every write, for waiters.
    changed: watch::Sender<u64>,
}

impl Default for OutputLog {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputLog {
    pub fn new() -> Self {
        Self {
            lines: Mutex::new(Lines::default()),
            changed: watch::channel(0).0,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take what the program wrote.
    pub fn feed(&self, bytes: &[u8]) {
        self.lock().feed(bytes);
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Drop the kept lines, as the user's **Clear** empties the screen.
    /// Numbering goes on, so a reader's `since` still holds.
    pub fn clear(&self) {
        {
            let mut lines = self.lock();
            let total = lines.total();
            lines.lines.clear();
            lines.first = total;
            lines.partial.clear();
            lines.cr = false;
        }
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// The lines from number `since` on (all kept ones when `None`), at
    /// most the last `tail` of them, and the unfinished line.
    pub fn read(&self, since: Option<u64>, tail: Option<usize>) -> Read {
        let lines = self.lock();
        let total = lines.total();
        let wanted = since.unwrap_or(0).min(total);
        let start = wanted.max(lines.first);
        let mut from = start;
        let mut skip = usize::try_from(start - lines.first).unwrap_or(usize::MAX);
        let count = lines.lines.len().saturating_sub(skip);
        if let Some(tail) = tail
            && count > tail
        {
            skip += count - tail;
            from += (count - tail) as u64;
        }
        let partial = (!lines.partial.is_empty())
            .then(|| String::from_utf8_lossy(&lines.partial).into_owned());
        Read {
            from,
            lines: lines.lines.iter().skip(skip).cloned().collect(),
            partial,
            next: total,
            dropped: since.map_or(0, |_| lines.first.saturating_sub(wanted)),
        }
    }

    /// A receiver that changes whenever output arrives.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(bytes: &[u8]) -> OutputLog {
        let log = OutputLog::new();
        log.feed(bytes);
        log
    }

    #[test]
    fn escapes_are_dropped_and_lines_split() {
        let log = log(b"\x1b[1;32mready\x1b[0m on :8080\r\n\x1b]0;title\x07second\r\nthird");
        let read = log.read(None, None);
        assert_eq!(read.lines, ["ready on :8080", "second"]);
        assert_eq!(read.partial.as_deref(), Some("third"));
        assert_eq!(read.next, 2);
        assert_eq!(read.text(), "ready on :8080\nsecond\nthird");
    }

    #[test]
    fn sequences_split_across_writes_are_still_dropped() {
        let log = OutputLog::new();
        for part in [
            &b"a\x1b"[..],
            b"[3",
            b"1m",
            b"b\x1b]8;;http://x\x1b",
            b"\\c\n",
        ] {
            log.feed(part);
        }
        assert_eq!(log.read(None, None).lines, ["abc"]);
    }

    #[test]
    fn a_carriage_return_redraws_the_line() {
        let log = log(b"10%\r50%\r100%\r\ndone\n");
        assert_eq!(log.read(None, None).lines, ["100%", "done"]);
    }

    #[test]
    fn charset_and_osc_with_st_are_dropped() {
        let log = log(b"\x1b(Bx\x1bP1$r\x1b\\y\n");
        assert_eq!(log.read(None, None).lines, ["xy"]);
    }

    #[test]
    fn since_and_tail() {
        let log = log(b"a\nb\nc\nd\n");
        let r = log.read(Some(2), None);
        assert_eq!(
            (r.from, r.lines.clone(), r.next),
            (2, vec!["c".into(), "d".into()], 4)
        );
        let r = log.read(None, Some(1));
        assert_eq!((r.from, r.lines), (3, vec!["d".to_owned()]));
        let r = log.read(Some(4), None);
        assert!(r.lines.is_empty());
        assert_eq!(r.next, 4);
        // A `since` past the end is the end.
        assert_eq!(log.read(Some(99), None).next, 4);
    }

    #[test]
    fn old_lines_go_but_numbers_hold() {
        let log = OutputLog::new();
        for i in 0..MAX_LINES + 5 {
            log.feed(format!("{i}\n").as_bytes());
        }
        let r = log.read(Some(0), Some(2));
        assert_eq!(r.dropped, 5);
        assert_eq!(
            r.lines,
            [format!("{}", MAX_LINES + 3), format!("{}", MAX_LINES + 4)]
        );
        assert_eq!(r.next, (MAX_LINES + 5) as u64);
    }

    #[test]
    fn clear_keeps_the_numbering() {
        let log = log(b"a\nb\n");
        log.clear();
        log.feed(b"c\n");
        let r = log.read(Some(1), None);
        assert_eq!(
            (r.from, r.lines.clone(), r.next),
            (2, vec!["c".to_owned()], 3)
        );
        assert_eq!(r.dropped, 1);
    }

    #[test]
    fn invalid_utf8_is_replaced_not_lost() {
        let log = log(b"caf\xc3\xa9 \xff\n");
        assert_eq!(log.read(None, None).lines, ["café \u{fffd}"]);
    }
}
