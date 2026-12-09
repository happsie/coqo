// SPDX-License-Identifier: Apache-2.0

//! The session panel's width: the user drags its left edge, and the width
//! is kept in the workspace state, like the diff view's files list (the
//! shared part is `crate::resize`).

use coqo_ui::gpui::{Context, DragMoveEvent, px};

use super::ChatTab;
use crate::resize::Spec;

/// The panel's width: its workspace state entry, default, narrowest and
/// widest.
pub const PANEL_WIDTH: Spec = Spec {
    key: "ui.chat.panel_width",
    default: 300.,
    min: 220.,
    max: 720.,
};

/// The transcript keeps at least this much when the panel is dragged wide.
const TRANSCRIPT_MIN: f32 = 320.;

/// The drag payload of the panel's resize handle.
#[derive(Clone, Copy, Debug)]
pub(super) struct DraggedPanelEdge;

impl ChatTab {
    /// The panel's width on screen, unless the window is too narrow for it.
    #[cfg(test)]
    pub fn panel_width(&self) -> coqo_ui::gpui::Pixels {
        self.panel_width.get()
    }

    /// The handle under the pointer at `e`: the tab's right edge minus the
    /// pointer is the panel's width.
    pub(super) fn resize_panel(
        &mut self,
        e: &DragMoveEvent<DraggedPanelEdge>,
        cx: &mut Context<Self>,
    ) {
        self.panel_width.drag_from_end(e, px(TRANSCRIPT_MIN), cx);
    }
}
