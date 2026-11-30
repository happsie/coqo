// SPDX-License-Identifier: Apache-2.0

//! How a transient overlay (a menu, a dropdown, a popover, the palette)
//! goes away on its own. See `docs/design/workbench.md`, "Transient popups".
//!
//! Every overlay closes on a mouse-down outside it, and when its window
//! loses focus. The first is GPUI's `on_mouse_down_out` on the overlay's
//! card: it runs in the capture phase, before the clicked element handles
//! the click, so the click still lands. This module is the second: the
//! workbench calls [`window_deactivated`] and each overlay's owner listens
//! with [`on_window_deactivated`], once, when it is built.

use gpui_kit::{App, AppContext as _, Context, Entity, EventEmitter, Global};

struct Dismiss;

struct Hub;

impl EventEmitter<Dismiss> for Hub {}

struct HubGlobal(Entity<Hub>);

impl Global for HubGlobal {}

fn hub(cx: &mut App) -> Entity<Hub> {
    if let Some(hub) = cx.try_global::<HubGlobal>() {
        return hub.0.clone();
    }
    let hub = cx.new(|_| Hub);
    cx.set_global(HubGlobal(hub.clone()));
    hub
}

/// A window stopped being the active one: every overlay closes.
pub fn window_deactivated(cx: &mut App) {
    let hub = hub(cx);
    hub.update(cx, |_, cx| cx.emit(Dismiss));
}

/// Run `close` when a window loses focus. `close` must do nothing when
/// nothing is open. The listener ends with its owner.
pub fn on_window_deactivated<T: 'static>(
    cx: &mut Context<T>,
    close: impl Fn(&mut T, &mut Context<T>) + 'static,
) {
    let hub = hub(cx);
    cx.subscribe(&hub, move |this, _, _: &Dismiss, cx| close(this, cx))
        .detach();
}
