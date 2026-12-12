// SPDX-License-Identifier: Apache-2.0

//! The About page of the Settings tab (issue #479): which Coqo is
//! installed. The app's version (the updater's [`crate::update::VERSION`]),
//! the running daemon's version (its handshake build id), a plain line when
//! they differ (an old daemon after an update), and **Copy version info**:
//! one line for a bug report.

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        App, AppContext as _, ClipboardItem, Context, FontWeight, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
        Styled as _, Subscription, Window, div, prelude::FluentBuilder as _, px,
    },
    widgets::{ButtonKind, TestSupportExt as _, button_frame, logo_mark, panel},
};

use super::page::{CustomPage, OpenSettingsAt, register_page};
use crate::commands::{self, Command};
use crate::daemon::{BUILD, ConnectionState, Daemon, DaemonEvent};

/// The page's id in the section list.
pub const PAGE: &str = "about";

/// The command that opens this page.
pub const OPEN_COMMAND: &str = "settings.open_about";

/// Register the page (last in the list) and the palette command.
pub fn register(cx: &mut App) {
    register_page(
        cx,
        CustomPage::new(PAGE, "About", 950, |window, cx| {
            cx.new(|cx| AboutPage::new(window, cx)).into()
        }),
    );
    commands::register(
        cx,
        [Command::new(
            OPEN_COMMAND,
            "About Coqo",
            "Help",
            OpenSettingsAt {
                section: PAGE.into(),
            },
        )],
    );
}

/// The app's headline: "Coqo 0.2.0".
pub fn app_line() -> String {
    format!("Coqo {}", crate::update::VERSION)
}

/// What to say when the running daemon is not this build: "daemon 0.1.1
/// is still running; it restarts on next launch". `None` when they match
/// (or no daemon is connected).
pub fn mismatch(app_build: &str, daemon_build: Option<&str>) -> Option<String> {
    let daemon = daemon_build.filter(|d| *d != app_build)?;
    Some(format!(
        "daemon {daemon} is still running; it restarts on next launch"
    ))
}

/// The line "Copy version info" copies: app, daemon, OS and architecture.
pub fn info_line(app_build: &str, daemon_build: Option<&str>, os: &str, arch: &str) -> String {
    format!(
        "Coqo {app_build}, coqod {}, {os} {arch}",
        daemon_build.unwrap_or("not connected")
    )
}

/// The daemon line under the app's: "Daemon 0.5.1".
pub fn daemon_text(daemon_build: Option<&str>) -> String {
    match daemon_build {
        Some(d) => format!("Daemon {d}"),
        None => "Daemon not connected".to_owned(),
    }
}

/// The build id of the daemon we are connected to.
fn daemon_build(cx: &App) -> Option<String> {
    let daemon = Daemon::global(cx)?;
    match daemon.read(cx).state() {
        ConnectionState::Connected { build, .. } => Some(build.clone()),
        _ => None,
    }
}

/// The About page. See the module docs.
pub struct AboutPage {
    /// Overrides the daemon's build id (tests).
    #[cfg(test)]
    pub daemon_for_tests: Option<Option<String>>,
    _subscriptions: Vec<Subscription>,
}

impl AboutPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |_: &mut Self, _, event, cx| {
                if matches!(event, DaemonEvent::Connected | DaemonEvent::Disconnected) {
                    cx.notify();
                }
            }));
        }
        Self {
            #[cfg(test)]
            daemon_for_tests: None,
            _subscriptions: subscriptions,
        }
    }

    fn daemon(&self, cx: &App) -> Option<String> {
        #[cfg(test)]
        if let Some(d) = &self.daemon_for_tests {
            return d.clone();
        }
        daemon_build(cx)
    }

    /// The line the button copies.
    pub fn info(&self, cx: &App) -> String {
        info_line(
            BUILD,
            self.daemon(cx).as_deref(),
            std::env::consts::OS,
            std::env::consts::ARCH,
        )
    }
}

impl Render for AboutPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = &t.palette;
        let daemon = self.daemon(cx);
        let note = mismatch(BUILD, daemon.as_deref());
        let daemon_text = daemon_text(daemon.as_deref());
        let copy = button_frame(ButtonKind::Raised, false, cx)
            .child("Copy version info")
            .id("about-copy")
            .test_support()
            .on_click(cx.listener(|this, _, _, cx| {
                let line = this.info(cx);
                cx.write_to_clipboard(ClipboardItem::new_string(line));
            }));
        panel(p.panel, cx)
            .id("settings-about")
            .test_support()
            .size_full()
            .px(px(16.))
            .py(px(14.))
            .gap(px(10.))
            .text_size(t.metrics.text_md)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .child(logo_mark(px(44.), cx).id("about-mark").test_support())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .id("about-app")
                                    .test_support()
                                    .text_size(cx.tokens().metrics.text_title)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(SharedString::from(app_line())),
                            )
                            .child(
                                div()
                                    .id("about-daemon")
                                    .test_support()
                                    .text_color(p.text_muted.hsla())
                                    .child(daemon_text),
                            ),
                    ),
            )
            .when_some(note, |d, note| {
                d.child(
                    div()
                        .id("about-mismatch")
                        .test_support()
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(9.))
                        .bg(p.surface.mix(p.rose, 0.14).hsla())
                        .border_1()
                        .border_color(p.rose.alpha(0.35))
                        .text_size(t.metrics.text_sm)
                        .child(note),
                )
            })
            .child(div().flex().child(copy))
    }
}

#[cfg(test)]
#[path = "about_tests.rs"]
mod tests;
