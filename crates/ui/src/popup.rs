// SPDX-License-Identifier: Apache-2.0

//! The one rule for every popup (a menu, a dropdown, a popover, the palette):
//! it never grows taller than the room the window has, its body scrolls
//! inside it, and the wheel over it never reaches what is behind it (#597).
//!
//! Build the card with [`popup`], or with [`dropdown`] for one that hangs
//! under its button ([`below`]). The window's size comes from a global kept
//! by [`track_window`], which [`crate::open_window`] calls for every window.

use gpui_kit::{
    App, AppContext as _, Deferred, Div, ElementId, Entity, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Size, Stateful, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window, deferred, div, px,
};

use crate::{theme::ActiveTokens as _, widgets::popover};

/// The gap a popup keeps from the window's edges.
pub const EDGE: f32 = 8.;

/// Size of the window popups are being built for.
struct Viewport(Size<Pixels>);

impl Global for Viewport {}

/// Holds a window's observers for as long as the app lives.
struct Tracker(#[allow(dead_code)] Vec<Subscription>);

#[derive(Default)]
struct Trackers(Vec<Entity<Tracker>>);

impl Global for Trackers {}

/// Keep the viewport size current for `window`: now, and whenever it is
/// resized or becomes the active window.
pub fn track_window(window: &mut Window, cx: &mut App) {
    cx.set_global(Viewport(window.viewport_size()));
    let tracker = cx.new(|cx| {
        Tracker(vec![
            cx.observe_window_bounds(window, |_, window, cx| {
                cx.set_global(Viewport(window.viewport_size()));
            }),
            cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    cx.set_global(Viewport(window.viewport_size()));
                }
            }),
        ])
    });
    cx.default_global::<Trackers>().0.push(tracker);
}

/// The tallest a popup may be when `used` pixels of the window's height are
/// taken by what it hangs from (the chrome above a popup that opens downward,
/// the composer and status bar under one that opens upward). `None` before
/// any window is tracked.
pub fn room(used: f32, cx: &App) -> Option<Pixels> {
    let view = cx.try_global::<Viewport>()?.0;
    let h: f32 = view.height.into();
    Some(px((h - used - 2. * EDGE).max(120.)))
}

/// A popup card: a [`popover`] that is at most the window's height (less the
/// edge gap), scrolls vertically when its content is taller, and swallows
/// the mouse so the wheel never scrolls what is behind it. Narrow it further
/// with `.max_h(room(used, cx))` when it hangs from a known place.
pub fn popup(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let card = popover(cx).id(id).occlude().overflow_y_scroll();
    match room(0., cx) {
        Some(h) => card.max_h(h),
        None => card,
    }
}

/// A dropdown's card (a form's base picker): a small raised card for a
/// filter and a list, hung under its button with [`below`]. Like [`popup`],
/// it swallows the mouse, so the wheel over it scrolls its own list and
/// never the pane it sits in, even with the list at an end (#795). The list
/// inside scrolls on its own (`.max_h(…)`, `.overflow_y_scroll()`).
pub fn dropdown(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    div()
        .id(id)
        .occlude()
        .flex()
        .flex_col()
        .gap(px(2.))
        .p(px(4.))
        .rounded(m.radius_control)
        .bg(p.panel_raised.hsla())
        .border_1()
        .border_color(p.border_strong.hsla())
}

/// Hang `card` under its button: over what follows, never moving it, and
/// out of any scroll area the button is in (#889). The button's parent is
/// the anchor: make it `.relative()`, as wide as the card should be.
pub fn below(card: impl IntoElement) -> Deferred {
    deferred(
        div()
            .absolute()
            .top_full()
            .left_0()
            .right_0()
            .mt(px(4.))
            .child(card),
    )
    .with_priority(DROPDOWN_PRIORITY)
}

/// Above the popovers a dropdown may sit in (they use 3).
const DROPDOWN_PRIORITY: usize = 4;
