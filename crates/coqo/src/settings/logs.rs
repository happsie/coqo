// SPDX-License-Identifier: Apache-2.0

//! The Logs page of the Settings tab (#1353): the UI's log (`coqo.log`)
//! and the daemon's (`coqod.log`), read in the app. Only the end of a file
//! is read ([`TAIL_BYTES`]), newest line at the bottom, read-only, in the
//! mono font; the text scrolls both ways. **Refresh** reads it again,
//! **Copy** puts the shown text on the clipboard and **Open folder** shows
//! the file in the system file manager. Nothing is logged for this page, and
//! it shows only what the files already hold.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        App, AppContext as _, ClipboardItem, Context, InteractiveElement as _, IntoElement,
        ParentElement as _, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _,
        Styled as _, Window, div, px,
    },
    widgets::{ButtonKind, TestSupportExt as _, button_frame, panel, segment, segmented},
};

use super::page::{CustomPage, register_page};

/// The page's id in the section list.
pub const PAGE: &str = "logs";

/// The most of a log read: its last 256 KiB.
pub const TAIL_BYTES: u64 = 256 * 1024;

/// The most lines shown (the last ones).
const MAX_LINES: usize = 3000;

/// Register the page (just before About).
pub fn register(cx: &mut App) {
    register_page(
        cx,
        CustomPage::new(PAGE, "Logs", 940, |window, cx| {
            cx.new(|cx| LogsPage::new(window, cx)).into()
        }),
    );
}

/// Which log is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Ui,
    Daemon,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::Ui => "App",
            Source::Daemon => "Daemon",
        }
    }

    /// The log file of this source.
    pub fn path(self) -> Option<PathBuf> {
        match self {
            Source::Ui => Some(crate::ui_dir().join("coqo.log")),
            Source::Daemon => {
                coqo_client::data_dir(std::env::var_os(coqo_client::DATA_DIR_ENV).as_deref())
                    .map(|d| d.join(coqo_client::LOG_DIR).join(coqo_client::LOG_FILE))
            }
        }
    }
}

/// The last `max` bytes of the file at `path` as text, from the start of a
/// line (a cut-off first line is dropped), and at most [`MAX_LINES`] lines.
/// The error is a plain sentence for the page.
pub fn read_tail(path: &Path, max: u64) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "There is no log file yet".to_owned(),
        _ => format!("Couldn't open the log: {e}"),
    })?;
    let len = file
        .metadata()
        .map_err(|e| format!("Couldn't read the log: {e}"))?
        .len();
    let cut = len > max;
    if cut {
        file.seek(SeekFrom::Start(len - max))
            .map_err(|e| format!("Couldn't read the log: {e}"))?;
    }
    let mut bytes = Vec::new();
    file.take(max)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Couldn't read the log: {e}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let mut text: &str = &text;
    if cut && let Some(nl) = text.find('\n') {
        text = &text[nl + 1..];
    }
    let lines: Vec<&str> = text.lines().collect();
    let from = lines.len().saturating_sub(MAX_LINES);
    Ok(lines[from..].join("\n"))
}

/// The Logs page. See the module docs.
pub struct LogsPage {
    source: Source,
    /// Overrides the source's file (tests).
    path_override: Option<PathBuf>,
    text: Result<String, String>,
    scroll: ScrollHandle,
}

impl LogsPage {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            source: Source::Ui,
            path_override: None,
            text: Ok(String::new()),
            scroll: ScrollHandle::new(),
        };
        page.reload(cx);
        page
    }

    /// The file being shown.
    pub fn path(&self) -> Option<PathBuf> {
        self.path_override.clone().or_else(|| self.source.path())
    }

    /// The text shown, or why there is none.
    #[cfg(test)]
    pub fn text(&self) -> &Result<String, String> {
        &self.text
    }

    /// Show `source`'s log.
    pub fn select(&mut self, source: Source, cx: &mut Context<Self>) {
        self.source = source;
        self.reload(cx);
    }

    /// Read the file again and go to its end.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.text = match self.path() {
            Some(path) => read_tail(&path, TAIL_BYTES),
            None => Err("Coqo has no data folder".to_owned()),
        };
        self.scroll.scroll_to_bottom();
        cx.notify();
    }
}

impl Render for LogsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = &t.palette;
        let m = &t.metrics;
        let source = self.source;
        let switch =
            [Source::Ui, Source::Daemon]
                .into_iter()
                .fold(segmented(p.panel, cx), |switch, s| {
                    switch.child(
                        segment(
                            SharedString::from(format!("logs-source-{}", s.label().to_lowercase())),
                            s.label(),
                            s == source,
                            cx,
                        )
                        .test_support()
                        .on_click(cx.listener(move |this, _, _, cx| this.select(s, cx))),
                    )
                });
        let refresh = button_frame(ButtonKind::Raised, false, cx)
            .child("Refresh")
            .id("logs-refresh")
            .test_support()
            .on_click(cx.listener(|this, _, _, cx| this.reload(cx)));
        let copy = button_frame(ButtonKind::Raised, false, cx)
            .child("Copy")
            .id("logs-copy")
            .test_support()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Ok(text) = &this.text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }
            }));
        let folder = button_frame(ButtonKind::Raised, false, cx)
            .child("Open folder")
            .id("logs-folder")
            .test_support()
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(path) = this.path() {
                    cx.reveal_path(&path);
                }
            }));
        let path_line = self
            .path()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let body = match &self.text {
            Ok(text) if text.is_empty() => div()
                .id("logs-empty")
                .test_support()
                .text_color(p.text_muted.hsla())
                .child("The log is empty"),
            Ok(text) => div()
                .id("logs-text")
                .test_support()
                .flex()
                .flex_col()
                .font_family(m.font_mono.clone())
                .text_size(m.text_sm)
                .children(text.lines().map(|line| {
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .child(SharedString::from(line.to_owned()))
                })),
            Err(why) => div()
                .id("logs-error")
                .test_support()
                .text_color(p.text_muted.hsla())
                .child(SharedString::from(why.clone())),
        };
        panel(p.panel, cx)
            .id("settings-logs")
            .test_support()
            .size_full()
            .px(px(16.))
            .py(px(14.))
            .gap(px(10.))
            .text_size(m.text_md)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(switch)
                    .child(div().flex_1())
                    .child(refresh)
                    .child(copy)
                    .child(folder),
            )
            .child(
                div()
                    .id("logs-path")
                    .test_support()
                    .truncate()
                    .font_family(m.font_mono.clone())
                    .text_size(m.text_sm)
                    .text_color(p.text_subtle.hsla())
                    .child(SharedString::from(path_line)),
            )
            // Only the text scrolls, both ways: the bar above stays put.
            .child(
                div()
                    .id("logs-scroll")
                    .test_support()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_scroll()
                    .track_scroll(&self.scroll)
                    .rounded(px(9.))
                    .bg(p.ground.hsla())
                    .px(px(10.))
                    .py(px(8.))
                    .child(body),
            )
    }
}

#[cfg(test)]
#[path = "logs_tests.rs"]
mod tests;
