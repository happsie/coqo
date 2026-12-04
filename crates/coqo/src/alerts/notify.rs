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
    pub fn of(alert: &Alert) -> Self {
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
            title: alert.title.clone(),
            summary,
        }
    }
}

/// Sends OS notifications.
pub trait Notifier: Send + Sync {
    /// Show `notice`; call `on_click` (from any thread) if the user clicks
    /// it.
    fn notify(&self, notice: Notice, on_click: Box<dyn FnOnce() + Send>);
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
        Arc::new(Desktop)
    }
}

/// Does nothing.
#[cfg(test)]
struct Silent;

#[cfg(test)]
impl Notifier for Silent {
    fn notify(&self, _: Notice, _: Box<dyn FnOnce() + Send>) {}
}

/// The desktop's notification service, via `notify-rust`.
#[cfg(not(test))]
struct Desktop;

#[cfg(not(test))]
impl Notifier for Desktop {
    fn notify(&self, notice: Notice, on_click: Box<dyn FnOnce() + Send>) {
        // Showing and waiting for the click block, so one thread each.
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
                    Ok(handle) => handle.wait_for_action(move |action| {
                        if action == "default" || action == "Open" {
                            on_click();
                        }
                    }),
                    Err(err) => eprintln!("coqo: couldn't show a notification: {err}"),
                }
            });
        if let Err(err) = spawned {
            eprintln!("coqo: couldn't show a notification: {err}");
        }
    }
}
