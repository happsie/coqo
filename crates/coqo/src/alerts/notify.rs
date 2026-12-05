// SPDX-License-Identifier: Apache-2.0

//! OS notifications for alerts (PLAN §7.9, #554): a notification for a new
//! alert when no Coqo window has the focus, so a permission request or a
//! failure doesn't wait unseen. The daemon-side notifications for when the
//! UI is closed are #77.
//!
//! [`Notifier`] is the seam: `Desktop` sends through `notify-rust` (the
//! desktop's notification service on Linux, the bundle `dev.coqo.Coqo` on
//! macOS), tests use a fake. A notification carries the alert's title and
//! a short plain-text summary, nothing else.

use std::sync::Arc;

use coqo_protocol::methods::alerts::{Alert, AlertKind};

/// The most characters of an alert's body in a notification.
const SUMMARY_MAX: usize = 160;

/// What a notification says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub summary: Option<String>,
}

impl Notice {
    /// The notice for `alert`: its title, and the first line of its body.
    #[cfg(test)]
    pub fn of(alert: &Alert) -> Self {
        Self::from_source(alert, None)
    }

    /// As [`Notice::of`], for an alert raised by the mod `from`: the title
    /// starts with the mod marker and its name.
    pub fn from_source(alert: &Alert, from: Option<&str>) -> Self {
        let summary = alert
            .body
            .as_deref()
            .and_then(|b| b.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(|line| {
                if line.chars().count() > SUMMARY_MAX {
                    let cut: String = line.chars().take(SUMMARY_MAX).collect();
                    format!("{}…", cut.trim_end())
                } else {
                    line.to_owned()
                }
            });
        Self {
            title: match from {
                Some(name) => format!("Mod · {name}: {}", alert.title),
                None => alert.title.clone(),
            },
            summary,
        }
    }
}

/// A shown notification. Dropping it closes the notification, so the
/// owner keeps one per unread alert and drops it when the alert is read or
/// dismissed.
pub type Shown = Box<dyn Send>;

/// Sends OS notifications.
pub trait Notifier: Send + Sync {
    /// Show `notice`; call `on_click` (from any thread) if the user clicks
    /// it. The notification stays until the returned handle is dropped (or
    /// the user closes it).
    fn notify(&self, notice: Notice, on_click: Box<dyn FnOnce() + Send>) -> Shown;
}

/// Whether a new `alert` raises an OS notification: no Coqo window has the
/// focus, the setting is on, do-not-disturb is off, and the alert isn't
/// only information.
pub fn should_notify(alert: &Alert, focused: bool, enabled: bool, do_not_disturb: bool) -> bool {
    enabled && !do_not_disturb && !focused && alert.kind != AlertKind::Info
}

/// The notifier to use: the desktop's, except in tests.
pub fn default_notifier() -> Arc<dyn Notifier> {
    #[cfg(test)]
    {
        Arc::new(Silent)
    }
    #[cfg(not(test))]
    {
        Arc::new(Desktop::new())
    }
}

/// Does nothing.
#[cfg(test)]
struct Silent;

#[cfg(test)]
impl Notifier for Silent {
    fn notify(&self, _: Notice, _: Box<dyn FnOnce() + Send>) -> Shown {
        Box::new(())
    }
}

/// Most notifications a [`Desktop`] keeps open at once; showing one more
/// closes the oldest. Each open one has a thread waiting for its click (the
/// notification libraries only offer a blocking wait), so this bounds them.
#[cfg(not(test))]
const MAX_OPEN: usize = 8;

/// The desktop's notification service, via `notify-rust`.
#[cfg(not(test))]
struct Desktop {
    open: std::sync::Mutex<std::collections::VecDeque<Arc<Slot>>>,
}

#[cfg(not(test))]
impl Desktop {
    fn new() -> Self {
        Self {
            open: std::sync::Mutex::new(std::collections::VecDeque::new()),
        }
    }
}

/// What a notification's thread and its [`Close`] guard share.
#[cfg(not(test))]
#[derive(Default)]
struct Slot {
    /// The notification was closed from our side.
    closed: std::sync::atomic::AtomicBool,
    /// The server's id for it, once shown (0 until then).
    server_id: std::sync::atomic::AtomicU32,
}

#[cfg(not(test))]
impl Slot {
    /// Close the notification: replace it with one that expires at once,
    /// which makes the server report it closed and ends the click wait.
    fn close(&self) {
        use std::sync::atomic::Ordering;
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        let id = self.server_id.load(Ordering::SeqCst);
        if id != 0 {
            replace_with_expired(id);
        }
        // Not shown yet: the thread sees `closed` and closes it itself.
    }
}

#[cfg(not(test))]
fn replace_with_expired(id: u32) {
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut n = notify_rust::Notification::new();
        n.appname("Coqo")
            .id(id)
            .summary("")
            .timeout(notify_rust::Timeout::Milliseconds(1))
            .hint(notify_rust::Hint::Transient(true));
        n.show().ok();
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let _ = id;
}

/// Closes the notification when dropped.
#[cfg(not(test))]
struct Close(Arc<Slot>);

#[cfg(not(test))]
impl Drop for Close {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[cfg(not(test))]
impl Notifier for Desktop {
    fn notify(&self, notice: Notice, on_click: Box<dyn FnOnce() + Send>) -> Shown {
        use std::sync::atomic::Ordering;
        let slot = Arc::new(Slot::default());
        {
            let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
            open.retain(|s| !s.closed.load(Ordering::SeqCst));
            while open.len() >= MAX_OPEN {
                if let Some(oldest) = open.pop_front() {
                    oldest.close();
                }
            }
            open.push_back(slot.clone());
        }
        let thread_slot = slot.clone();
        // Showing (macOS) and waiting for the click block: a thread per
        // open notification, ended when it is closed.
        let spawned = std::thread::Builder::new()
            .name("coqo-notification".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                {
                    // The installed .app is this bundle; from a bare binary
                    // this makes the notification Coqo's.
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    // It fails when no app with this bundle id is
                    // installed; then macOS shows nothing, so say so.
                    ONCE.call_once(|| {
                        if let Err(err) = notify_rust::set_application(crate::windows::APP_ID) {
                            eprintln!(
                                "coqo: notifications need Coqo.app ({}) installed: {err}",
                                crate::windows::APP_ID
                            );
                        }
                    });
                }
                if thread_slot.closed.load(Ordering::SeqCst) {
                    return;
                }
                let mut n = notify_rust::Notification::new();
                n.appname("Coqo").summary(&notice.title);
                if let Some(summary) = &notice.summary {
                    n.body(summary);
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                n.action("default", "Open")
                    .icon(crate::windows::APP_ID)
                    .hint(notify_rust::Hint::DesktopEntry(
                        crate::windows::APP_ID.into(),
                    ));
                match n.show() {
                    Ok(handle) => {
                        #[cfg(all(unix, not(target_os = "macos")))]
                        thread_slot.server_id.store(handle.id(), Ordering::SeqCst);
                        // Closed while it was being shown.
                        if thread_slot.closed.load(Ordering::SeqCst) {
                            #[cfg(all(unix, not(target_os = "macos")))]
                            handle.close();
                            return;
                        }
                        handle.wait_for_action(move |action| {
                            if action == "default" || action == "Open" {
                                on_click();
                            }
                        });
                    }
                    Err(err) => eprintln!("coqo: couldn't show a notification: {err}"),
                }
            });
        if let Err(err) = spawned {
            eprintln!("coqo: couldn't show a notification: {err}");
        }
        Box::new(Close(slot))
    }
}
