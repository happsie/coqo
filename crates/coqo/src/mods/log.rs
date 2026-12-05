// SPDX-License-Identifier: Apache-2.0

//! The `mod-log` tab kind: a mod's log, read-only, following `mods/log`
//! (ADR 0055). The daemon replays the lines it keeps (the last 2,000)
//! first, then sends each new one; the tab keeps the last 2,000 too and
//! stays at the bottom while new lines come in, unless the user scrolled
//! up. Saved as `{ mod }`.

use std::ops::Range;

use coqo_protocol::methods::mods::{self as mm, IdParams, ModLogLine, ModLogSource};
use coqo_protocol::modwire::LogLevel;
use coqo_ui::{
    ActiveTokens as _,
    dock::{AnyTab, TabItem},
    gpui::{
        AnyElement, App, AppContext as _, Context, FocusHandle, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
        StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
        Window, div, px, uniform_list,
    },
    widgets::{Icon, TestSupportExt as _, tooltip},
};
use serde_json::{Value, json};

use super::{Mods, name_of};
use crate::daemon::{Daemon, DaemonError, DaemonEvent};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "mod-log";

/// How many lines the tab keeps, as the daemon does.
pub const MAX_LINES: usize = 2_000;

/// A new log tab for mod `mod_id`.
pub fn new(mod_id: &str, window: &mut Window, cx: &mut App) -> AnyTab {
    let mod_id = mod_id.to_owned();
    AnyTab::new(cx.new(|cx| ModLogTab::new(mod_id, window, cx)))
}

/// Recreate a saved log tab.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> Option<AnyTab> {
    let mod_id = state.get("mod")?.as_str()?;
    Some(new(mod_id, window, cx))
}

/// A mod's log. See the module docs.
pub struct ModLogTab {
    mod_id: String,
    lines: Vec<ModLogLine>,
    error: Option<String>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _stream: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ModLogTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModLogTab")
            .field("mod_id", &self.mod_id)
            .field("lines", &self.lines.len())
            .finish_non_exhaustive()
    }
}

impl ModLogTab {
    pub fn new(mod_id: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(daemon) = Daemon::global(cx) {
            subscriptions.push(cx.subscribe(&daemon, |this, _, event, cx| {
                if *event == DaemonEvent::Connected {
                    this.follow(cx);
                }
            }));
        }
        if let Some(mods) = Mods::global(cx) {
            subscriptions.push(cx.observe(&mods, |_, _, cx| cx.notify()));
        }
        let _ = window;
        let mut tab = Self {
            mod_id,
            lines: Vec::new(),
            error: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _stream: None,
            _subscriptions: subscriptions,
        };
        tab.follow(cx);
        tab
    }

    #[cfg(test)]
    /// The lines shown.
    pub fn lines(&self) -> &[ModLogLine] {
        &self.lines
    }

    /// Subscribe again: the daemon replays what it keeps, so start over.
    fn follow(&mut self, cx: &mut Context<Self>) {
        self._stream = None;
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            self.error = Some(DaemonError::NotConnected.to_string());
            cx.notify();
            return;
        };
        let subscribe = daemon.read(cx).subscribe::<mm::Log>(IdParams {
            id: self.mod_id.clone(),
        });
        self._stream = Some(cx.spawn(async move |this, cx| {
            let mut events = match subscribe.await {
                Ok(events) => {
                    let started = this.update(cx, |this, cx| {
                        this.lines.clear();
                        this.error = None;
                        cx.notify();
                    });
                    if started.is_err() {
                        return;
                    }
                    events
                }
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(e.to_string());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            while let Some(event) = events.next().await {
                let alive = this
                    .update(cx, |this, cx| match event {
                        Ok(line) => this.push(line, cx),
                        Err(e) => {
                            this.error = Some(e.to_string());
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    return;
                }
            }
        }));
    }

    fn push(&mut self, line: ModLogLine, cx: &mut Context<Self>) {
        let at_bottom = self.at_bottom();
        self.lines.push(line);
        if self.lines.len() > MAX_LINES {
            let extra = self.lines.len() - MAX_LINES;
            self.lines.drain(..extra);
        }
        if at_bottom {
            self.scroll
                .scroll_to_item(self.lines.len() - 1, ScrollStrategy::Bottom);
        }
        cx.notify();
    }

    /// Whether the last line is in view (or the lines fit).
    fn at_bottom(&self) -> bool {
        self.scroll.is_scrolled_to_end().unwrap_or(true)
    }

    fn render_lines(&self, range: Range<usize>, cx: &App) -> Vec<AnyElement> {
        let t = cx.tokens();
        let p = &t.palette;
        range
            .filter_map(|i| self.lines.get(i).map(|l| (i, l)))
            .map(|(i, l)| {
                let color = match (l.level, l.source) {
                    (Some(LogLevel::Error), _) => p.rose,
                    (Some(LogLevel::Warn), _) => p.sand,
                    (_, ModLogSource::Coqo) => p.text_muted,
                    (Some(LogLevel::Debug), _) => p.text_subtle,
                    _ => p.text,
                };
                let source = match l.source {
                    ModLogSource::Coqo => "coqo",
                    ModLogSource::Stderr => "stderr",
                    ModLogSource::Stdout => "stdout",
                    ModLogSource::Mod => "mod",
                };
                let mut text = l.text.clone();
                if l.cut {
                    text.push_str(" …");
                }
                let full: SharedString = text.clone().into();
                div()
                    .id(("mod-log-line", i))
                    .test_support()
                    .h(px(LINE_H))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .whitespace_nowrap()
                    .aria_label(full.clone())
                    .tooltip(move |_, cx| tooltip(full.clone(), cx))
                    .child(
                        div()
                            .w(px(48.))
                            .flex_none()
                            .text_color(p.text_subtle.hsla())
                            .child(source),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(color.hsla())
                            .child(text),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

/// A line's height.
const LINE_H: f32 = 20.;

impl TabItem for ModLogTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, cx: &App) -> SharedString {
        format!("{} log", name_of(&self.mod_id, cx)).into()
    }

    fn icon(&self, _: &App) -> Option<Icon> {
        Some(Icon::FileText)
    }

    fn key(&self, _: &App) -> Option<SharedString> {
        Some(self.mod_id.clone().into())
    }

    fn save(&self, _: &App) -> Value {
        json!({ "mod": self.mod_id })
    }

    fn focus_handle(&self, _: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for ModLogTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.tokens();
        let p = &t.palette;
        let empty = self.lines.is_empty();
        div()
            .id("mod-log")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .py(px(8.))
            .font_family(t.metrics.font_mono.clone())
            .text_size(t.metrics.text_sm)
            .bg(p.ground.hsla())
            .children(self.error.clone().map(|e| {
                div()
                    .id("mod-log-error")
                    .test_support()
                    .px(px(12.))
                    .pb(px(6.))
                    .truncate()
                    .text_color(p.text_subtle.hsla())
                    .child(format!("The log stopped following: {e}"))
            }))
            .children(empty.then(|| {
                div()
                    .id("mod-log-empty")
                    .test_support()
                    .px(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child("Nothing logged yet.")
            }))
            .child(
                uniform_list(
                    "mod-log-lines",
                    self.lines.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| this.render_lines(range, cx)),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .min_h_0(),
            )
    }
}
