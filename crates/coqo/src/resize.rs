// SPDX-License-Identifier: Apache-2.0

//! A panel's width that the user drags and the workspace remembers: the one
//! place the diff view's files list, the chat's session panel, the skeleton
//! review's side panel, the walkthrough's steps and Settings' section list
//! get their limits, their saving and their pointer maths from. The drag
//! strip itself is `coqo_ui::resize::edge`.

use std::time::Duration;

use coqo_ui::{
    gpui::{Context, DragMoveEvent, Pixels, Task, WeakEntity, Window, px},
    serde_json::Value,
};

use crate::workspace::Workspaces;

/// How long a drag has to rest before its width is saved.
const SAVE_DELAY: Duration = Duration::from_millis(300);

/// Where a panel's width is kept, and what it may be (logical pixels).
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    /// The workspace state entry.
    pub key: &'static str,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

impl Spec {
    /// A stored width, clamped; anything unexpected reads as the default.
    pub fn read(&self, value: Option<&Value>) -> f32 {
        value
            .and_then(Value::as_f64)
            .filter(|w| w.is_finite())
            .map_or(self.default, |w| (w as f32).clamp(self.min, self.max))
    }
}

/// One panel's width.
pub struct PanelSize {
    spec: &'static Spec,
    width: Pixels,
    workspaces: Option<WeakEntity<Workspaces>>,
    _save: Option<Task<()>>,
}

impl PanelSize {
    /// The stored width of the window's workspace, or the default.
    pub fn load(spec: &'static Spec, window: &Window, cx: &coqo_ui::gpui::App) -> Self {
        let workspaces = Workspaces::for_window(window, cx);
        let stored = workspaces
            .as_ref()
            .map_or(spec.default, |w| spec.read(w.read(cx).state(spec.key)));
        Self {
            spec,
            width: px(stored),
            workspaces: workspaces.map(|w| w.downgrade()),
            _save: None,
        }
    }

    /// The width now.
    pub fn get(&self) -> Pixels {
        self.width
    }

    /// The narrowest the panel may be.
    pub fn min(&self) -> Pixels {
        px(self.spec.min)
    }

    /// The panel sits before the handle, at the start of the container the
    /// drag is measured in; the handle is `grip` wide and its middle is under
    /// the pointer.
    pub fn drag_from_start<T: 'static, V: 'static>(
        &mut self,
        e: &DragMoveEvent<T>,
        grip: Pixels,
        cx: &mut Context<V>,
    ) -> bool {
        let width = e.event.position.x - e.bounds.left() - grip / 2.;
        self.set(width, self.max(), cx)
    }

    /// The panel sits after the handle, at the end of the container; the
    /// handle's middle is under the pointer. `room` is what the rest of the
    /// container must keep.
    pub fn drag_from_end<T: 'static, V: 'static>(
        &mut self,
        e: &DragMoveEvent<T>,
        room: Pixels,
        cx: &mut Context<V>,
    ) -> bool {
        let width = e.bounds.right() - e.event.position.x;
        let max = (e.bounds.size.width - room).min(self.max());
        self.set(width, max, cx)
    }

    fn max(&self) -> Pixels {
        px(self.spec.max)
    }

    /// Show `width` clamped to the limits (and `max`, when that is tighter),
    /// and keep it once the drag settles. Whether it changed.
    fn set<V: 'static>(&mut self, width: Pixels, max: Pixels, cx: &mut Context<V>) -> bool {
        let width = width.min(max).max(self.min());
        if width == self.width {
            return false;
        }
        self.width = width;
        let workspaces = self.workspaces.clone();
        let key = self.spec.key;
        self._save = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let Some(workspaces) = workspaces.and_then(|w| w.upgrade()) else {
                return;
            };
            let value: Value = f64::from(width.as_f32()).into();
            let write = workspaces.update(cx, |w, cx| w.set_state(key, value, cx));
            if let Err(err) = write.await {
                eprintln!("coqo: couldn't save a panel's width ({key}): {err}");
            }
        }));
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coqo_ui::serde_json::json;

    const SPEC: Spec = Spec {
        key: "ui.test.width",
        default: 300.,
        min: 200.,
        max: 500.,
    };

    #[test]
    fn a_stored_width_is_clamped_and_junk_is_the_default() {
        assert_eq!(SPEC.read(None), 300.);
        assert_eq!(SPEC.read(Some(&json!("wide"))), 300.);
        assert_eq!(SPEC.read(Some(&json!(10.0))), 200.);
        assert_eq!(SPEC.read(Some(&json!(5000.0))), 500.);
        assert_eq!(SPEC.read(Some(&json!(420.0))), 420.);
    }
}
