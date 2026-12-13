// SPDX-License-Identifier: Apache-2.0

//! The UI's log (#1299): `coqo.log` in the UI's data folder
//! (`~/Library/Application Support/Coqo/ui/coqo.log` on macOS), and stderr.
//!
//! Coqo's own messages go through `eprintln!`; this catches what goes
//! through the `log` facade, above all GPUI's: why macOS refused a
//! notification, or that the app doesn't run from a bundle, is only ever
//! said there. It keeps warnings and errors of every crate, and the
//! information of Coqo's own targets and of GPUI's notification code. The
//! file starts empty with each run and stops growing at [`MAX_BYTES`].

use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

/// The most the log file grows in one run.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Whether a message of `level` from `target` is kept.
pub fn keeps(level: Level, target: &str) -> bool {
    level <= Level::Warn
        || (level <= Level::Info && (target.starts_with("coqo") || target.contains("notification")))
}

struct UiLog {
    file: Mutex<Option<File>>,
    written: AtomicU64,
}

impl Log for UiLog {
    fn enabled(&self, metadata: &Metadata) -> bool {
        keeps(metadata.level(), metadata.target())
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!(
            "{secs} {} {}: {}\n",
            record.level(),
            record.target(),
            record.args()
        );
        eprint!("{line}");
        let len = line.len() as u64;
        if self.written.fetch_add(len, Ordering::Relaxed) + len > MAX_BYTES {
            return;
        }
        if let Some(file) = self.file.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            file.write_all(line.as_bytes()).ok();
        }
    }

    fn flush(&self) {
        if let Some(file) = self.file.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            file.flush().ok();
        }
    }
}

/// Send the `log` facade to `path` (and stderr) for the rest of the run.
pub fn init(path: &Path) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let file = match File::create(path) {
        Ok(file) => Some(file),
        Err(err) => {
            eprintln!("coqo: couldn't open the log {}: {err}", path.display());
            None
        }
    };
    let logger = Box::new(UiLog {
        file: Mutex::new(file),
        written: AtomicU64::new(0),
    });
    if log::set_boxed_logger(logger).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_warnings_and_notification_information() {
        assert!(keeps(Level::Error, "wgpu"));
        assert!(keeps(Level::Warn, "gpui"));
        assert!(!keeps(Level::Info, "gpui"));
        assert!(keeps(Level::Info, "gpui_macos::system_notifications"));
        assert!(keeps(Level::Info, "coqo::notify"));
        assert!(!keeps(Level::Debug, "coqo::notify"));
    }
}
