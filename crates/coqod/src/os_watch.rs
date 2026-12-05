// SPDX-License-Identifier: Apache-2.0

//! The OS file watcher behind `fs/changes` and `git/changes`, polling when
//! the OS has none to give (#859).
//!
//! `notify`'s recommended watcher holds an OS resource per watcher: on
//! Linux an inotify instance, of which a user has 128 by default, shared by
//! everything they run (editors, file managers, other daemons). When none
//! is left, or the OS watcher fails to start for another reason, the
//! watcher polls instead: the same paths, scanned every [`POLL_INTERVAL`],
//! so changes on disk still show, only later. Renames are then seen as a
//! removal and a creation, and a scan compares modification times to the
//! second: a file written again within the second of the scan that saw its
//! last write shows with its next one.

use std::time::Duration;

use notify::{Config, EventHandler, PollWatcher, Watcher};

/// A started watcher: the OS's, or polling.
pub(crate) type OsWatcher = Box<dyn AnyWatcher>;

/// Either kind of watcher.
pub(crate) trait AnyWatcher: Watcher + Send + std::fmt::Debug {}

impl<W: Watcher + Send + std::fmt::Debug> AnyWatcher for W {}

/// How often a polling watcher scans what it watches.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How a watcher learns of changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    /// The OS tells it (inotify, FSEvents, ReadDirectoryChangesW).
    Native,
    /// It scans every [`POLL_INTERVAL`].
    Polling,
}

/// Start a watcher calling `handler`: the OS's, or a polling one if the OS
/// has none to give. `poll` polls every so often instead, without asking
/// the OS. `what` names it in the log.
pub(crate) fn start<F>(
    handler: F,
    what: &str,
    poll: Option<Duration>,
) -> notify::Result<(OsWatcher, Backend)>
where
    F: EventHandler + Clone,
{
    if let Some(interval) = poll {
        return Ok((polling(handler, interval)?, Backend::Polling));
    }
    start_with(handler, what, |h| {
        notify::recommended_watcher(h).map(|w| Box::new(w) as OsWatcher)
    })
}

fn polling<F: EventHandler>(handler: F, interval: Duration) -> notify::Result<OsWatcher> {
    let config = Config::default().with_poll_interval(interval);
    Ok(Box::new(PollWatcher::new(handler, config)?))
}

fn start_with<F>(
    handler: F,
    what: &str,
    native: impl FnOnce(F) -> notify::Result<OsWatcher>,
) -> notify::Result<(OsWatcher, Backend)>
where
    F: EventHandler + Clone,
{
    match native(handler.clone()) {
        Ok(w) => Ok((w, Backend::Native)),
        Err(e) => {
            tracing::warn!(
                error = %e,
                interval = ?POLL_INTERVAL,
                "no OS file watcher for {what} (on Linux, fs.inotify.max_user_instances \
                 may be reached); polling instead",
            );
            Ok((polling(handler, POLL_INTERVAL)?, Backend::Polling))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use notify::RecursiveMode;

    use super::*;

    /// With no OS watcher to be had (the inotify instances are used up), the
    /// watcher polls, and still reports changes.
    #[test]
    fn polls_when_the_os_has_no_watcher_left() {
        let tmp = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let handler = move |res: notify::Result<notify::Event>| {
            let _ = tx.send(res);
        };
        let used_up = |_| Err(notify::Error::io(std::io::Error::from_raw_os_error(24)));
        let (mut w, backend) = start_with(handler, "a test", used_up).unwrap();
        assert_eq!(backend, Backend::Polling);
        w.watch(tmp.path(), RecursiveMode::NonRecursive).unwrap();
        let file = tmp.path().join("new.txt");
        std::fs::write(&file, "x").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let ev = rx
                .recv_timeout(left)
                .expect("a change while polling")
                .unwrap();
            if ev.paths.contains(&file) {
                break;
            }
        }
    }
}
