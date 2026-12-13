// SPDX-License-Identifier: Apache-2.0

//! Finding out why OS notifications don't show (#1299).
//!
//! On macOS, notifications have failed to appear through three fixes (#796,
//! #881, #1117) and nothing said why: GPUI's notification code reports a
//! refused authorization or a failed delivery only through the `log`
//! facade, which the UI never wired up. This module asks
//! `UNUserNotificationCenter` directly what it thinks of this process, for
//! the UI log at start-up and for `coqo --test-notification`, which sends
//! one notification step by step and prints each step's result.

use std::fmt;

/// The target of every notification log line.
pub const TARGET: &str = "coqo::notify";

/// What macOS's notification settings for this app say
/// (`UNNotificationSettings`), as their raw values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// `UNAuthorizationStatus`.
    pub status: isize,
    /// `UNNotificationSetting` of alerts (banners).
    pub alert: isize,
    /// `UNNotificationSetting` of the Notification Center list.
    pub center: isize,
    /// `UNAlertStyle`.
    pub style: isize,
}

/// The name of a `UNAuthorizationStatus`.
pub fn status_name(raw: isize) -> &'static str {
    match raw {
        0 => "not determined",
        1 => "denied",
        2 => "authorized",
        3 => "provisional",
        4 => "ephemeral",
        _ => "unknown",
    }
}

/// The name of a `UNNotificationSetting`.
pub fn setting_name(raw: isize) -> &'static str {
    match raw {
        0 => "not supported",
        1 => "disabled",
        2 => "enabled",
        _ => "unknown",
    }
}

/// The name of a `UNAlertStyle`.
pub fn style_name(raw: isize) -> &'static str {
    match raw {
        0 => "none",
        1 => "banners",
        2 => "alerts",
        _ => "unknown",
    }
}

impl fmt::Display for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "authorization {}, alerts {}, notification center {}, style {}",
            status_name(self.status),
            setting_name(self.alert),
            setting_name(self.center),
            style_name(self.style),
        )
    }
}

impl Settings {
    /// What these settings mean for a banner, in one line.
    pub fn verdict(&self) -> &'static str {
        match self.status {
            0 => "macOS hasn't asked yet: the first notification asks, and is itself dropped",
            1 => "denied: allow Coqo in System Settings › Notifications",
            2..=4 if self.style == 0 && self.center != 2 => {
                "allowed, but the style is None and the list is off: nothing will show"
            }
            2..=4 if self.style == 0 => {
                "allowed, but the style is None: only the Notification Center list shows them"
            }
            2..=4 => "allowed: banners should show (unless a Focus mode hides them)",
            _ => "unknown authorization status",
        }
    }
}

/// Where the running binary is, and the bundle macOS takes it for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub exe: String,
    pub bundle_path: String,
    pub bundle_id: Option<String>,
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "binary {}, bundle {}, bundle id {}",
            self.exe,
            self.bundle_path,
            self.bundle_id.as_deref().unwrap_or("none"),
        )
    }
}

fn exe() -> String {
    std::env::current_exe()
        .map(|p| p.canonicalize().unwrap_or(p).display().to_string())
        .unwrap_or_else(|e| format!("unknown ({e})"))
}

/// Log who this process is to macOS's notification center and what its
/// settings say, on a thread of its own (the center can wait on its
/// service). Doesn't ask for permission.
#[cfg(all(not(test), target_os = "macos"))]
pub fn log_start() {
    std::thread::Builder::new()
        .name("coqo-notify-probe".into())
        .spawn(|| {
            let identity = probe::identity();
            log::info!(target: TARGET, "notifications from {identity}");
            if identity.bundle_id.is_none() {
                log::warn!(
                    target: TARGET,
                    "not running from an app bundle: macOS shows no notifications from this copy"
                );
                return;
            }
            match probe::settings(probe::WAIT) {
                Some(settings) => log::info!(
                    target: TARGET,
                    "macOS notification settings: {settings} ({})",
                    settings.verdict()
                ),
                None => log::warn!(target: TARGET, "macOS didn't report notification settings"),
            }
        })
        .ok();
}

/// `coqo --test-notification`: send one notification step by step and
/// print each step's result. Returns whether it was accepted.
pub fn test_notification() -> bool {
    println!("binary: {}", exe());
    #[cfg(target_os = "macos")]
    {
        test_macos()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut n = notify_rust::Notification::new();
        n.appname("Coqo")
            .summary("Coqo test notification")
            .body("If you can read this, Coqo's notifications reach you.");
        match n.show() {
            Ok(_) => {
                println!("sent: the desktop's notification service accepted it");
                true
            }
            Err(err) => {
                println!("failed: {err}");
                false
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn test_macos() -> bool {
    let identity = probe::identity();
    println!(
        "bundle: {} (id {})",
        identity.bundle_path,
        identity.bundle_id.as_deref().unwrap_or("none")
    );
    if identity.bundle_id.is_none() {
        println!(
            "failed: this binary isn't inside Coqo.app, and macOS only notifies for app \
             bundles. Run ~/Applications/Coqo.app/Contents/MacOS/coqo --test-notification"
        );
        return false;
    }
    match probe::settings(probe::WAIT) {
        Some(s) => println!("settings before: {s}"),
        None => println!("settings before: no answer from macOS"),
    }
    println!("asking for permission (answer the prompt if one shows)…");
    match probe::request_authorization(probe::PROMPT_WAIT) {
        Ok(true) => println!("permission: granted"),
        Ok(false) => println!("permission: not granted"),
        Err(err) => println!("permission: failed: {err}"),
    }
    let after = probe::settings(probe::WAIT);
    match after {
        Some(s) => println!("settings after: {s}\nverdict: {}", s.verdict()),
        None => println!("settings after: no answer from macOS"),
    }
    match probe::post(
        "coqo-test-notification",
        "Coqo test notification",
        "If you can read this, Coqo's notifications reach you.",
        probe::WAIT,
    ) {
        Ok(()) => {
            println!("sent: macOS accepted the notification");
            true
        }
        Err(err) => {
            println!("failed: macOS refused the notification: {err}");
            false
        }
    }
}

/// Direct calls to `UNUserNotificationCenter`. Only call them with a bundle
/// identifier: the framework aborts the process without one.
// The completion handlers get raw pointers from macOS; reading them needs
// `unsafe` (each use has its SAFETY note).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod probe {
    use std::ptr::NonNull;
    use std::sync::mpsc;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
        UNNotificationSettings, UNUserNotificationCenter,
    };

    use super::{Identity, Settings};

    /// How long to wait for the notification service's answer.
    pub const WAIT: Duration = Duration::from_secs(10);
    /// How long to wait for the user to answer the permission prompt.
    pub const PROMPT_WAIT: Duration = Duration::from_secs(120);

    pub fn identity() -> Identity {
        let bundle = NSBundle::mainBundle();
        Identity {
            exe: super::exe(),
            bundle_path: bundle.bundlePath().to_string(),
            bundle_id: bundle.bundleIdentifier().map(|id| id.to_string()),
        }
    }

    fn describe(error: &NSError) -> String {
        format!(
            "{} (domain {}, code {})",
            error.localizedDescription(),
            error.domain(),
            error.code()
        )
    }

    /// This app's notification settings, `None` if macOS didn't answer.
    pub fn settings(wait: Duration) -> Option<Settings> {
        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: macOS passes a valid settings object for the call.
            let s = unsafe { settings.as_ref() };
            tx.send(Settings {
                status: s.authorizationStatus().0,
                alert: s.alertSetting().0,
                center: s.notificationCenterSetting().0,
                style: s.alertStyle().0,
            })
            .ok();
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .getNotificationSettingsWithCompletionHandler(&block);
        rx.recv_timeout(wait).ok()
    }

    /// Ask for permission to show alerts and play sounds: whether it was
    /// granted, or the error macOS gave.
    pub fn request_authorization(wait: Duration) -> Result<bool, String> {
        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            // SAFETY: when non-null, `error` is valid for the call.
            let result = match unsafe { error.as_ref() } {
                Some(error) => Err(describe(error)),
                None => Ok(granted.as_bool()),
            };
            tx.send(result).ok();
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &block,
            );
        rx.recv_timeout(wait)
            .unwrap_or_else(|_| Err(format!("no answer in {}s", wait.as_secs())))
    }

    /// Post a notification now: `Ok` once macOS accepted it.
    pub fn post(tag: &str, title: &str, body: &str, wait: Duration) -> Result<(), String> {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(tag),
            &content,
            None,
        );
        let (tx, rx) = mpsc::channel();
        let block = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: when non-null, `error` is valid for the call.
            tx.send(unsafe { error.as_ref() }.map(describe)).ok();
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&block));
        match rx.recv_timeout(wait) {
            Ok(None) => Ok(()),
            Ok(Some(err)) => Err(err),
            Err(_) => Err(format!("no answer in {}s", wait.as_secs())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(status: isize, center: isize, style: isize) -> Settings {
        Settings {
            status,
            alert: 2,
            center,
            style,
        }
    }

    #[test]
    fn names_the_raw_values() {
        let s = settings(1, 2, 1);
        assert_eq!(
            s.to_string(),
            "authorization denied, alerts enabled, notification center enabled, style banners"
        );
        assert_eq!(status_name(9), "unknown");
    }

    #[test]
    fn verdict_says_what_stops_a_banner() {
        assert!(settings(0, 2, 1).verdict().contains("hasn't asked"));
        assert!(settings(1, 2, 1).verdict().contains("System Settings"));
        assert!(settings(2, 1, 0).verdict().contains("nothing will show"));
        assert!(
            settings(2, 2, 0)
                .verdict()
                .contains("only the Notification Center")
        );
        assert!(settings(2, 2, 1).verdict().starts_with("allowed: banners"));
    }

    #[test]
    fn identity_says_when_there_is_no_bundle() {
        let id = Identity {
            exe: "/usr/local/bin/coqo".into(),
            bundle_path: "/usr/local/bin".into(),
            bundle_id: None,
        };
        assert!(id.to_string().ends_with("bundle id none"));
    }
}
