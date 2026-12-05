// SPDX-License-Identifier: Apache-2.0

//! The `mod` tab kind: one of a mod's tabs (ADR 0055, "UI integration").
//!
//! Saved as `{ mod, tab, params }`, de-duplicated by the same triple.
//! Restoring always builds a [`ModTab`], never nothing, so a tab keeps its
//! place while its mod is off, crashed or not installed, and comes back to
//! life when the mod does: its [`ModSurface`] follows the view's state.

use coqo_ui::{
    dock::{AnyTab, TabItem},
    gpui::{
        App, AppContext as _, Context, Entity, FocusHandle, IntoElement, Render, SharedString,
        Subscription, Window,
    },
    widgets::Icon,
};
use serde_json::{Map, Value, json};

use super::surface::{ModSurface, ViewTarget};

/// The tab kind. Persisted: never change it.
pub const KIND: &str = "mod";

/// The de-duplication key of mod `mod_id`'s tab `tab` with `params`: the
/// triple, with the params' keys sorted.
pub fn key(mod_id: &str, tab: &str, params: &Value) -> String {
    format!("{mod_id}/{tab}/{}", canonical(params))
}

/// `value` as JSON with every object's keys sorted.
fn canonical(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                let mut out = Map::new();
                for k in keys {
                    out.insert(k.clone(), sorted(&map[k]));
                }
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    sorted(value).to_string()
}

/// A new tab for mod `mod_id`'s tab `tab`, opened with `params`.
pub fn new(mod_id: &str, tab: &str, params: Value, window: &mut Window, cx: &mut App) -> AnyTab {
    let target = ViewTarget::tab(mod_id, tab, params);
    AnyTab::new(cx.new(|cx| ModTab::new(target, window, cx)))
}

/// Recreate a saved tab: always a [`ModTab`], whatever its mod's state.
pub fn restore(state: &Value, window: &mut Window, cx: &mut App) -> AnyTab {
    let text = |k: &str| {
        state
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let params = state.get("params").cloned().unwrap_or(Value::Null);
    new(&text("mod"), &text("tab"), params, window, cx)
}

/// A mod's tab. See the module docs.
pub struct ModTab {
    surface: Entity<ModSurface>,
    _observe: Subscription,
}

impl std::fmt::Debug for ModTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModTab").finish_non_exhaustive()
    }
}

impl ModTab {
    pub fn new(target: ViewTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let surface = cx.new(|cx| ModSurface::new(target, window, cx));
        let observe = cx.observe(&surface, |_, _, cx| cx.notify());
        Self {
            surface,
            _observe: observe,
        }
    }

    #[cfg(test)]
    /// What the tab draws.
    pub fn surface(&self) -> &Entity<ModSurface> {
        &self.surface
    }
}

impl TabItem for ModTab {
    fn kind(&self) -> SharedString {
        KIND.into()
    }

    fn title(&self, cx: &App) -> SharedString {
        self.surface.read(cx).title(cx)
    }

    fn icon(&self, cx: &App) -> Option<Icon> {
        Some(self.surface.read(cx).icon(cx).unwrap_or(Icon::Box))
    }

    fn key(&self, cx: &App) -> Option<SharedString> {
        let t = self.surface.read(cx).target();
        Some(key(&t.mod_id, &t.view, &t.params).into())
    }

    fn save(&self, cx: &App) -> Value {
        let t = self.surface.read(cx).target();
        json!({ "mod": t.mod_id, "tab": t.view, "params": t.params })
    }

    fn focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        Some(coqo_ui::gpui::Focusable::focus_handle(
            self.surface.read(cx),
            cx,
        ))
    }
}

impl Render for ModTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.surface.clone()
    }
}
