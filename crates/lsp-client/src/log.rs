// SPDX-License-Identifier: Apache-2.0

//! A language server's log (#516): what it wrote to stderr and the LSP
//! messages both ways, one line each, for "Show language server log".
//!
//! One file per instance, `<data>/lsp-logs/<server>/<project>-<hash>.log`,
//! started afresh when the instance starts (the last session's moves to
//! `….previous.log`); a restart after a crash appends to it. Messages are
//! cut to [`MESSAGE_CHARS`]; when the file reaches [`MAX_BYTES`] it moves to
//! `….previous.log` and a new one begins, so the newest lines are always
//! there and both files stay small enough to open.
//!
//! Work-done progress is folded: a `begin` shows when its title changes,
//! and the rest (reports, ends, `window/workDoneProgress/create` and Coqo's
//! answers to it) is counted into one "... N progress messages" line before
//! the next line. The IntelliJ family sends thousands a minute, which
//! would otherwise push the start of the session out of the log.
//!
//! It also knows when the server last said anything (a message or a line
//! on stderr), for the manager's "isn't responding" (#516), with or
//! without a file.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The folder under Coqo's data folder holding the logs.
pub const FOLDER: &str = "lsp-logs";
/// A message's text is cut after this many characters.
pub const MESSAGE_CHARS: usize = 2_000;
/// A log moves to `….previous.log` at this size.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Which way a message went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// From Coqo to the server.
    Sent,
    /// From the server.
    Received,
}

/// A language server instance's log file.
#[derive(Debug)]
pub struct ServerLog {
    path: Option<PathBuf>,
    started: Instant,
    heard: Mutex<Instant>,
    file: Mutex<Option<(BufWriter<File>, u64)>>,
    progress: Mutex<Folded>,
}

/// Progress messages left out since the last line.
#[derive(Debug, Default)]
struct Folded {
    count: u64,
    /// Ids of `window/workDoneProgress/create` requests not answered yet.
    creating: HashSet<String>,
    /// The title of the last `begin` shown.
    title: String,
}

impl ServerLog {
    /// The log of `server`'s instance for project folder `project` (its
    /// `<name>-<hash>`) under `data_dir`, begun afresh; without a data
    /// folder, no file.
    pub fn begin(data_dir: Option<&Path>, server: &str, project: &str) -> Self {
        let path = data_dir.map(|d| d.join(FOLDER).join(server).join(format!("{project}.log")));
        let now = Instant::now();
        let log = Self {
            path,
            started: now,
            heard: Mutex::new(now),
            file: Mutex::new(None),
            progress: Mutex::default(),
        };
        log.rotate();
        log
    }

    /// Where it is, if it has a file.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The file the last session (or the start of a long one) went to.
    pub fn previous(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|p| p.with_extension("previous.log"))
    }

    /// How long since the server last said anything (or since
    /// [`restart`](Self::restart)).
    pub fn silent_for(&self) -> Duration {
        self.heard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }

    /// A new process starts: it has not been silent yet.
    pub fn restart(&self, what: &str) {
        self.heard();
        self.line("start", what);
    }

    fn heard(&self) {
        *self.heard.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    /// Move the current file aside and begin a new one.
    fn rotate(&self) {
        let (Some(path), Some(previous)) = (self.path.as_ref(), self.previous()) else {
            return;
        };
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        *file = None;
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if path.exists() {
            let _ = std::fs::rename(path, previous);
        }
        match File::create(path) {
            Ok(f) => *file = Some((BufWriter::new(f), 0)),
            Err(e) => {
                tracing::debug!(path = %path.display(), error = %e, "no language server log");
            }
        }
    }

    /// Write one line, stamped with the time since the instance began.
    pub fn line(&self, kind: &str, text: &str) {
        if self.path.is_none() {
            return;
        }
        let at = self.started.elapsed().as_secs_f64();
        let folded = std::mem::take(
            &mut self
                .progress
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .count,
        );
        let mut line = String::new();
        if folded > 0 {
            line.push_str(&format!("[{at:9.3}s] ... {folded} progress messages\n"));
        }
        line.push_str(&format!("[{at:9.3}s] {kind} {text}\n"));
        let full = {
            let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
            let Some((w, written)) = file.as_mut() else {
                return;
            };
            if w.write_all(line.as_bytes())
                .and_then(|()| w.flush())
                .is_err()
            {
                *file = None;
                return;
            }
            *written += line.len() as u64;
            *written >= MAX_BYTES
        };
        if full {
            self.rotate();
        }
    }

    /// A line the server wrote to stderr.
    pub fn stderr(&self, line: &str) {
        self.heard();
        self.line("stderr", line);
    }

    /// An LSP message.
    pub fn message(&self, direction: Direction, msg: &Value) {
        if direction == Direction::Received {
            self.heard();
        }
        if self.path.is_none() || self.fold(direction, msg) {
            return;
        }
        let arrow = match direction {
            Direction::Sent => "-->",
            Direction::Received => "<--",
        };
        let kind = match (msg.get("method"), msg.get("id")) {
            (Some(_), Some(_)) => "request",
            (Some(_), None) => "notification",
            (None, _) if msg.get("error").is_some() => "error",
            (None, _) => "response",
        };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let id = msg.get("id").map(Value::to_string).unwrap_or_default();
        let body = msg
            .get("params")
            .or_else(|| msg.get("result"))
            .or_else(|| msg.get("error"))
            .map(Value::to_string)
            .unwrap_or_default();
        let mut cut: String = body.chars().take(MESSAGE_CHARS).collect();
        if cut.len() < body.len() {
            cut.push('…');
        }
        let head = [kind, method, &id]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        self.line(arrow, &format!("{head} {cut}"));
    }
}

impl ServerLog {
    /// Whether `msg` is progress noise to count rather than write.
    fn fold(&self, direction: Direction, msg: &Value) -> bool {
        let mut f = self.progress.lock().unwrap_or_else(|e| e.into_inner());
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").map(Value::to_string);
        let noise = match (direction, method) {
            (Direction::Received, Some("window/workDoneProgress/create")) => {
                if let Some(id) = id {
                    f.creating.insert(id);
                }
                true
            }
            (Direction::Received, Some("$/progress")) => {
                let value = msg.pointer("/params/value");
                let begin =
                    value.and_then(|v| v.get("kind")).and_then(Value::as_str) == Some("begin");
                let title = value
                    .and_then(|v| v.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if begin && title != f.title {
                    f.title = title.to_owned();
                    false
                } else {
                    true
                }
            }
            (Direction::Sent, None) => id.is_some_and(|id| f.creating.remove(&id)),
            _ => false,
        };
        if noise {
            f.count += 1;
        }
        noise
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn it_logs_stderr_and_messages_and_keeps_the_last_session() {
        let tmp = tempfile::tempdir().unwrap();
        let log = ServerLog::begin(Some(tmp.path()), "kotlin-lsp", "shop-1");
        assert_eq!(
            log.path().unwrap(),
            tmp.path().join("lsp-logs/kotlin-lsp/shop-1.log")
        );
        log.stderr("Starting server");
        log.message(
            Direction::Sent,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"a": 1}}),
        );
        log.message(
            Direction::Received,
            &json!({"jsonrpc": "2.0", "id": 1, "result": {"capabilities": {}}}),
        );
        log.message(
            Direction::Received,
            &json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {"message": "x"}}),
        );
        let text = read(log.path().unwrap());
        let lines: Vec<&str> = text
            .lines()
            .map(|l| &l[l.find(']').unwrap() + 2..])
            .collect();
        assert_eq!(
            lines,
            [
                "stderr Starting server",
                r#"--> request initialize 1 {"a":1}"#,
                r#"<-- response 1 {"capabilities":{}}"#,
                r#"<-- notification window/logMessage {"message":"x"}"#,
            ]
        );
        // The next session moves this one aside.
        let again = ServerLog::begin(Some(tmp.path()), "kotlin-lsp", "shop-1");
        again.stderr("second");
        assert!(read(&again.previous().unwrap()).contains("Starting server"));
        assert!(!read(again.path().unwrap()).contains("Starting server"));
    }

    #[test]
    fn long_messages_are_cut_and_a_full_log_moves_aside() {
        let tmp = tempfile::tempdir().unwrap();
        let log = ServerLog::begin(Some(tmp.path()), "s", "p");
        let big = "x".repeat(MESSAGE_CHARS * 2);
        log.message(Direction::Received, &json!({"method": "m", "params": big}));
        let text = read(log.path().unwrap());
        assert!(text.trim_end().ends_with('…'));
        assert!(text.len() < MESSAGE_CHARS + 100);
        let line = "y".repeat(1000);
        for _ in 0..(MAX_BYTES / 1000 + 10) {
            log.stderr(&line);
        }
        let now = std::fs::metadata(log.path().unwrap()).unwrap().len();
        let before = std::fs::metadata(log.previous().unwrap()).unwrap().len();
        assert!(now < MAX_BYTES && before >= MAX_BYTES, "{now} {before}");
    }

    /// Progress noise is counted, not written; a new title shows (#516).
    #[test]
    fn progress_is_folded_into_a_count() {
        let tmp = tempfile::tempdir().unwrap();
        let log = ServerLog::begin(Some(tmp.path()), "s", "p");
        let progress = |token: &str, value: Value| json!({"method": "$/progress", "params": {"token": token, "value": value}});
        let begin = |title: &str| json!({"kind": "begin", "title": title});
        for i in 0..3 {
            log.message(
                Direction::Received,
                &json!({"id": i, "method": "window/workDoneProgress/create", "params": {"token": i}}),
            );
            log.message(Direction::Sent, &json!({"id": i, "result": null}));
            log.message(Direction::Received, &progress("t", begin("Indexing")));
            log.message(Direction::Received, &progress("t", json!({"kind": "end"})));
        }
        log.message(Direction::Received, &progress("u", begin("Importing")));
        log.message(Direction::Sent, &json!({"id": 9, "result": null}));
        let text = read(log.path().unwrap());
        let lines: Vec<&str> = text
            .lines()
            .map(|l| &l[l.find(']').unwrap() + 2..])
            .collect();
        assert_eq!(
            lines,
            [
                "... 2 progress messages",
                r#"<-- notification $/progress {"token":"t","value":{"kind":"begin","title":"Indexing"}}"#,
                "... 9 progress messages",
                r#"<-- notification $/progress {"token":"u","value":{"kind":"begin","title":"Importing"}}"#,
                "--> response 9 null",
            ]
        );
    }

    #[test]
    fn it_knows_when_the_server_last_said_anything() {
        let log = ServerLog::begin(None, "s", "p");
        assert_eq!(log.path(), None);
        let step = Duration::from_millis(30);
        std::thread::sleep(step);
        assert!(log.silent_for() >= step);
        log.message(Direction::Sent, &json!({"method": "m"}));
        assert!(
            log.silent_for() >= step,
            "what Coqo sends is not the server"
        );
        log.message(Direction::Received, &json!({"method": "m"}));
        assert!(log.silent_for() < step);
    }
}
