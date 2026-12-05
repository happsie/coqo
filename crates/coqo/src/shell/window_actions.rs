// SPDX-License-Identifier: Apache-2.0

//! The actions a feature handles for every workbench window, registered
//! from the feature's own `init` rather than wired in the shell's render.
//!
//! Each registration adds handlers to the window's root element. They get
//! the window's [`Shell`] when the action is dispatched, so they use the
//! dock and workspace the window shows then ([`Shell::dock`],
//! [`Shell::workspaces`]), even after a layout replaced the dock.

use coqo_ui::gpui::{App, Context, Div, Global, Stateful};

use super::Shell;

/// Adds a feature's action handlers to a window's root element.
pub type AddActions = fn(Stateful<Div>, &mut Context<Shell>) -> Stateful<Div>;

/// The registered handlers, by feature id, in registration order.
#[derive(Default)]
struct WindowActions(Vec<(&'static str, AddActions)>);

impl Global for WindowActions {}

/// Add `actions` to every workbench window, as feature `id`'s handlers.
/// Registering an id again replaces its handlers.
pub fn register(cx: &mut App, id: &'static str, actions: AddActions) {
    let all = cx.default_global::<WindowActions>();
    match all.0.iter_mut().find(|(known, _)| *known == id) {
        Some(entry) => entry.1 = actions,
        None => all.0.push((id, actions)),
    }
}

/// The registered features' ids, in registration order.
#[cfg(test)]
pub(super) fn ids(cx: &App) -> Vec<&'static str> {
    cx.try_global::<WindowActions>()
        .map(|w| w.0.iter().map(|(id, _)| *id).collect())
        .unwrap_or_default()
}

/// `el` with every registered feature's handlers.
pub(super) fn add_all(el: Stateful<Div>, cx: &mut Context<Shell>) -> Stateful<Div> {
    let all: Vec<AddActions> = cx
        .try_global::<WindowActions>()
        .map(|w| w.0.iter().map(|(_, add)| *add).collect())
        .unwrap_or_default();
    all.into_iter().fold(el, |el, add| add(el, cx))
}
