// SPDX-License-Identifier: Apache-2.0

//! A mod's log (`mods/log`): its stderr, the lines it wrote on stdout that
//! aren't JSON-RPC, its `log` notifications and what Coqo says about it.
//! The last [`LOG_LINES`](super::runtime::LOG_LINES) lines are kept, each
//! cut at [`MAX_LOG_LINE_BYTES`], and every line is also written to the
//! daemon's tracing log with target `mod` and the mod's id.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use coqo_protocol::SeqLog;
use coqo_protocol::methods::mods::{ModLogLine, ModLogSource};
use coqo_protocol::modwire::LogLevel;

use super::runtime::LOG_LINES;

/// Longest line kept, in bytes; longer ones are cut at a character
/// boundary and marked `cut`.
pub const MAX_LOG_LINE_BYTES: usize = 8 * 1024;

/// One mod's log.
#[derive(Debug)]
pub(crate) struct ModLog {
    id: String,
    lines: Arc<SeqLog<ModLogLine>>,
}

impl ModLog {
    pub(crate) fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            lines: Arc::new(SeqLog::new(LOG_LINES)),
        }
    }

    /// The lines, for `mods/log`.
    pub(crate) fn lines(&self) -> Arc<SeqLog<ModLogLine>> {
        Arc::clone(&self.lines)
    }

    /// Add a line.
    pub(crate) fn push(&self, source: ModLogSource, level: Option<LogLevel>, text: &str) {
        let (text, cut) = cut(text, MAX_LOG_LINE_BYTES);
        let id = self.id.as_str();
        let source_name = match source {
            ModLogSource::Coqo => "coqo",
            ModLogSource::Stderr => "stderr",
            ModLogSource::Stdout => "stdout",
            ModLogSource::Mod => "mod",
        };
        match level {
            Some(LogLevel::Error) => {
                tracing::error!(target: "mod", id, source = source_name, "{text}");
            }
            Some(LogLevel::Warn) => {
                tracing::warn!(target: "mod", id, source = source_name, "{text}");
            }
            Some(LogLevel::Debug) => {
                tracing::debug!(target: "mod", id, source = source_name, "{text}");
            }
            Some(LogLevel::Info) | None => {
                tracing::info!(target: "mod", id, source = source_name, "{text}");
            }
        }
        let time_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        self.lines.publish(ModLogLine {
            time_ms,
            source,
            level,
            text,
            cut,
        });
    }

    /// A line from Coqo about the mod.
    pub(crate) fn coqo(&self, level: LogLevel, text: &str) {
        self.push(ModLogSource::Coqo, Some(level), text);
    }
}

/// `text` cut to at most `max` bytes at a character boundary, and whether
/// it was.
pub(crate) fn cut(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt as _;

    #[test]
    fn long_lines_are_cut_at_a_character_boundary() {
        assert_eq!(cut("short", 8), ("short".into(), false));
        assert_eq!(cut("abcdefgh", 8), ("abcdefgh".into(), false));
        // `é` is two bytes: cutting through it keeps the whole character out.
        assert_eq!(cut("abcdeéfg", 6), ("abcde".into(), true));
    }

    #[tokio::test]
    async fn lines_are_kept_in_order_and_cut() {
        let log = ModLog::new("me.notes");
        log.coqo(LogLevel::Info, "Started");
        log.push(ModLogSource::Stderr, None, &"x".repeat(10 * 1024));
        let mut feed = log.lines().subscribe_retained();
        let first = feed.events.next().await.unwrap().unwrap();
        assert_eq!(
            (first.seq, first.event.source, first.event.text.as_str()),
            (1, ModLogSource::Coqo, "Started")
        );
        let second = feed.events.next().await.unwrap().unwrap().event;
        assert_eq!(second.text.len(), MAX_LOG_LINE_BYTES);
        assert!(second.cut);
    }
}
