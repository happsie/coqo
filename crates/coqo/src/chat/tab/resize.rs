// SPDX-License-Identifier: Apache-2.0

//! The session panel's width: the user drags its left edge, and the width
//! is kept in the workspace state, like the diff view's files list.

use coqo_ui::{
    gpui::{Context, DragMoveEvent, IntoElement, Pixels, Render, Window, div, px},
    serde_json::Value,
};

use super::ChatTab;
use crate::workspace::Workspaces;

/// The workspace state entry of the panel's width.
pub const PANEL_WIDTH_KEY: &str = "ui.chat.panel_width";

/// The panel's default, narrowest and widest width.
pub const PANEL_WIDTH: f32 = 300.;
pub const PANEL_WIDTH_MIN: f32 = 220.;
pub const PANEL_WIDTH_MAX: f32 = 720.;

/// The transcript keeps at least this much when the panel is dragged wide.
const TRANSCRIPT_MIN: f32 = 320.;

/// A stored panel width, clamped; anything unexpected reads as the default.
pub fn panel_width(value: Option<&Value>) -> f32 {
    value
        .and_then(Value::as_f64)
        .filter(|w| w.is_finite())
        .map_or(PANEL_WIDTH, |w| {
            (w as f32).clamp(PANEL_WIDTH_MIN, PANEL_WIDTH_MAX)
        })
}

/// The drag payload of the panel's resize handle.
#[derive(Clone, Copy, Debug)]
pub(super) struct DraggedPanelEdge;

/// What a drag shows under the pointer: nothing.
pub(super) struct EmptyDrag;

impl Render for EmptyDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl ChatTab {
    /// The stored width of the window's workspace, or the default.
    pub(super) fn stored_panel_width(window: &Window, cx: &mut Context<Self>) -> Pixels {
        let stored = Workspaces::for_window(window, cx).map_or(PANEL_WIDTH, |w| {
            panel_width(w.read(cx).state(PANEL_WIDTH_KEY))
        });
        px(stored)
    }

    /// The panel's width on screen, unless the window is too narrow for it.
    #[cfg(test)]
    pub fn panel_width(&self) -> Pixels {
        self.panel_width
    }

    /// The handle under the pointer at `e`: the tab's right edge minus the
    /// pointer is the panel's width.
    pub(super) fn resize_panel(
        &mut self,
        e: &DragMoveEvent<DraggedPanelEdge>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let max = (e.bounds.size.width - px(TRANSCRIPT_MIN)).min(px(PANEL_WIDTH_MAX));
        let width = (e.bounds.right() - e.event.position.x)
            .min(max)
            .max(px(PANEL_WIDTH_MIN));
        if width == self.panel_width {
            return;
        }
        self.panel_width = width;
        // Saved once the drag settles, not on every move.
        let workspaces = Workspaces::for_window(window, cx).map(|w| w.downgrade());
        self._save_panel_width = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let Some(workspaces) = workspaces.and_then(|w| w.upgrade()) else {
                return;
            };
            let Ok(write) = this.update(cx, |this, cx| {
                let value = f64::from(this.panel_width.as_f32()).into();
                workspaces.update(cx, |w, cx| w.set_state(PANEL_WIDTH_KEY, value, cx))
            }) else {
                return;
            };
            if let Err(err) = write.await {
                eprintln!("coqo: couldn't save the chat panel's width: {err}");
            }
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coqo_ui::serde_json::json;

    #[test]
    fn a_stored_width_is_clamped_and_junk_is_the_default() {
        assert_eq!(panel_width(None), PANEL_WIDTH);
        assert_eq!(panel_width(Some(&json!("wide"))), PANEL_WIDTH);
        assert_eq!(panel_width(Some(&json!(10.0))), PANEL_WIDTH_MIN);
        assert_eq!(panel_width(Some(&json!(5000.0))), PANEL_WIDTH_MAX);
        assert_eq!(panel_width(Some(&json!(420.0))), 420.);
    }
}
