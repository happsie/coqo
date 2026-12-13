// SPDX-License-Identifier: Apache-2.0

//! OS notifications for alerts (PLAN §7.9, #554): a notification for a new
//! alert when no Coqo window has the focus, so a permission request or a
//! failure doesn't wait unseen. The daemon-side notifications for when the
//! UI is closed are #77.
//!
//! [`Notifier`] is the seam: on Linux `Desktop` sends through `notify-rust`
//! (the desktop's notification service); on macOS `System` sends through
//! GPUI's `UNUserNotificationCenter` support, which asks the user for
//! permission the first time and only works from inside `Coqo.app` (#1117);
//! tests use a fake. A notification carries the alert's title and a short
//! plain-text summary, nothing else.

use std::sync::Arc;

use coqo_protocol::methods::alerts::{Alert, AlertKind};
use coqo_ui::gpui::App;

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

/// The setting that turns notifications for alerts of `source` on or off
/// (#1116): one per kind of agent alert, and one for the rest (mods, CI).
pub fn kind_setting(source: &str) -> &'static str {
    use crate::settings as s;
    match source {
        "agents.permission" => s::NOTIFY_PERMISSION,
        "agents.question" => s::NOTIFY_QUESTION,
        "agents.skeleton" => s::NOTIFY_SKELETON,
        "agents.blocked" | "agents.error" => s::NOTIFY_BLOCKED,
        "agents.done" => s::NOTIFY_DONE,
        _ => s::NOTIFY_OTHER,
    }
}

/// The notifier to use: the desktop's, except in tests.
pub fn default_notifier(cx: &App) -> Arc<dyn Notifier> {
    #[cfg(test)]
    {
        let _ = cx;
        Arc::new(Silent)
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        Arc::new(system::System::new(cx))
    }
    #[cfg(all(not(test), not(target_os = "macos")))]
    {
        let _ = cx;
        Arc::new(Desktop::new())
    }
}

/// What the settings page says under the notification settings, if
/// anything: on macOS, where to allow them, or that this copy can't send
/// any because it doesn't run from `Coqo.app` (#1117).
pub fn platform_note(macos: bool, in_app_bundle: bool) -> Option<&'static str> {
    match (macos, in_app_bundle) {
        (false, _) => None,
        (true, true) => Some(
            "macOS asks once, with the first notification. If none arrive, allow Coqo in \
             System Settings › Notifications.",
        ),
        (true, false) => Some(
            "This copy of Coqo doesn't run from Coqo.app, so macOS shows none of its \
             notifications. Install Coqo with its install script and open Coqo.app.",
        ),
    }
}

/// Whether this process runs from inside a macOS app bundle.
pub fn in_app_bundle() -> bool {
    static IN_BUNDLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *IN_BUNDLE.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.canonicalize().ok())
            .is_some_and(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"))
    })
}

/// macOS: notifications through GPUI's `UNUserNotificationCenter` support,
/// which requests authorization with the first one. The old `notify-rust`
/// path used the deprecated `NSUserNotificationCenter`, which never asks,
/// so Coqo never appeared in System Settings › Notifications and macOS
/// dropped its notifications (#1117).
#[cfg(all(not(test), target_os = "macos"))]
mod system {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use coqo_ui::gpui::{App, SharedString, SystemNotification};
    use futures::StreamExt as _;
    use futures::channel::mpsc;

    use super::{Notice, Notifier, Shown};
    use crate::alerts::diagnose::TARGET;

    type Clicks = Arc<Mutex<HashMap<SharedString, Box<dyn FnOnce() + Send>>>>;

    /// What the main thread does with GPUI's notification center.
    enum Command {
        Show(SystemNotification),
        Dismiss(SharedString),
    }

    pub(super) struct System {
        commands: mpsc::UnboundedSender<Command>,
        clicks: Clicks,
        next: AtomicU64,
    }

    impl System {
        pub(super) fn new(cx: &App) -> Self {
            crate::alerts::diagnose::log_start();
            let clicks: Clicks = Arc::default();
            let clicked = clicks.clone();
            cx.on_system_notification_response(move |response, _| {
                let on_click = clicked
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&response.tag);
                if let Some(on_click) = on_click {
                    on_click();
                }
            });
            let (commands, mut pending) = mpsc::unbounded::<Command>();
            cx.spawn(async move |cx| {
                while let Some(command) = pending.next().await {
                    cx.update(|cx| match command {
                        Command::Show(notification) => cx.show_system_notification(notification),
                        Command::Dismiss(tag) => cx.dismiss_system_notification(&tag).detach(),
                    });
                }
            })
            .detach();
            Self {
                commands,
                clicks,
                next: AtomicU64::new(1),
            }
        }
    }

    impl Notifier for System {
        fn notify(&self, notice: Notice, on_click: Box<dyn FnOnce() + Send>) -> Shown {
            let n = self.next.fetch_add(1, Ordering::Relaxed);
            let tag = SharedString::from(format!("coqo-alert-{n}"));
            log::info!(
                target: TARGET,
                "posting {tag} through UNUserNotificationCenter: {:?}",
                notice.title
            );
            self.clicks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(tag.clone(), on_click);
            self.commands
                .unbounded_send(Command::Show(SystemNotification {
                    tag: tag.clone(),
                    title: notice.title.into(),
                    body: notice.summary.unwrap_or_default().into(),
                    actions: Vec::new(),
                }))
                .ok();
            Box::new(Dismiss {
                tag,
                commands: self.commands.clone(),
                clicks: self.clicks.clone(),
            })
        }
    }

    /// Removes the notification when dropped.
    struct Dismiss {
        tag: SharedString,
        commands: mpsc::UnboundedSender<Command>,
        clicks: Clicks,
    }

    impl Drop for Dismiss {
        fn drop(&mut self) {
            log::info!(
                target: TARGET,
                "removing {}: its alert was read or dismissed",
                self.tag
            );
            self.clicks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.tag);
            self.commands
                .unbounded_send(Command::Dismiss(self.tag.clone()))
                .ok();
        }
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
#[cfg(all(not(test), not(target_os = "macos")))]
const MAX_OPEN: usize = 8;

/// The desktop's notification service, via `notify-rust`.
#[cfg(all(not(test), not(target_os = "macos")))]
struct Desktop {
    open: std::sync::Mutex<std::collections::VecDeque<Arc<Slot>>>,
}

#[cfg(all(not(test), not(target_os = "macos")))]
impl Desktop {
    fn new() -> Self {
        Self {
            open: std::sync::Mutex::new(std::collections::VecDeque::new()),
        }
    }
}

/// What a notification's thread and its [`Close`] guard share.
#[cfg(all(not(test), not(target_os = "macos")))]
#[derive(Default)]
struct Slot {
    /// The notification was closed from our side.
    closed: std::sync::atomic::AtomicBool,
    /// The server's id for it, once shown (0 until then).
    server_id: std::sync::atomic::AtomicU32,
}

#[cfg(all(not(test), not(target_os = "macos")))]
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

#[cfg(all(not(test), not(target_os = "macos")))]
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
#[cfg(all(not(test), not(target_os = "macos")))]
struct Close(Arc<Slot>);

#[cfg(all(not(test), not(target_os = "macos")))]
impl Drop for Close {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[cfg(all(not(test), not(target_os = "macos")))]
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
        // Waiting for the click blocks: a thread per
        // open notification, ended when it is closed.
        let spawned = std::thread::Builder::new()
            .name("coqo-notification".into())
            .spawn(move || {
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
                    Err(err) => log::warn!(
                        target: crate::alerts::diagnose::TARGET,
                        "couldn't show a notification: {err}"
                    ),
                }
            });
        if let Err(err) = spawned {
            eprintln!("coqo: couldn't show a notification: {err}");
        }
        Box::new(Close(slot))
    }
}
