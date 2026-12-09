// SPDX-License-Identifier: Apache-2.0

//! Shortcut suggestions: after a click that ran a command with keys, the
//! status bar's end shows the command and its keys for a while (`Show
//! agents` and a key cap). `appearance.suggest_shortcuts` turns it off.
//!
//! A click handler says what it ran: [`clicked`] with a command's id, or
//! [`dispatched`] with the action it dispatches. The palette does it for
//! every command picked with the mouse. Both do nothing when the last input
//! was a key, so a shortcut never suggests itself.

use std::time::Duration;

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        Action, AnyElement, App, Global, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, Styled as _, Window, div, px,
    },
    widgets::TestSupportExt as _,
};

use super::{keyfile, registry::CommandRegistry};
use crate::settings::{self, SUGGEST_SHORTCUTS};

/// How long a suggestion stays in the status bar.
const SHOWN_FOR: Duration = Duration::from_secs(10);

/// A suggestion: a command's title and its first keys, as shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub title: SharedString,
    pub keys: SharedString,
}

#[derive(Default)]
struct Hints {
    shown: Option<Hint>,
    /// Counts suggestions, so an older one's timer doesn't clear a newer one.
    generation: u64,
}

impl Global for Hints {}

fn enabled(cx: &App) -> bool {
    settings::get(cx).bool(SUGGEST_SHORTCUTS, None)
}

/// The suggestion the status bar shows now.
pub fn shown(cx: &App) -> Option<Hint> {
    if !enabled(cx) {
        return None;
    }
    cx.try_global::<Hints>()?.shown.clone()
}

/// A click in `window` ran command `id` without dispatching its action:
/// suggest its keys, if it has any.
pub fn clicked(id: &str, window: &Window, cx: &mut App) {
    if !window.last_input_was_keyboard() {
        suggest(id, cx);
    }
}

/// Suggest command `id`'s keys, if it has any and suggestions are on.
pub fn suggest(id: &str, cx: &mut App) {
    if !enabled(cx) {
        return;
    }
    let Some(registry) = cx.try_global::<CommandRegistry>() else {
        return;
    };
    let (Some(command), Some(keys)) = (registry.get(id), registry.keys_of(id).into_iter().next())
    else {
        return;
    };
    let hint = Hint {
        title: command.title.clone(),
        keys: keyfile::display(&keys, cfg!(target_os = "macos")).into(),
    };
    let hints = cx.default_global::<Hints>();
    hints.generation += 1;
    let generation = hints.generation;
    hints.shown = Some(hint);
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(SHOWN_FOR).await;
        cx.update(|cx| {
            let hints = cx.default_global::<Hints>();
            if hints.generation == generation {
                hints.shown = None;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// A click in `window` dispatched `action`: suggest the keys of the command
/// that runs it, if there is one.
pub fn dispatched(action: &dyn Action, window: &Window, cx: &mut App) {
    let id = cx
        .try_global::<CommandRegistry>()
        .and_then(|r| r.find_action(action))
        .map(|c| c.id.clone());
    if let Some(id) = id {
        clicked(&id, window, cx);
    }
}

/// The status bar's item: the suggestion, or nothing.
pub fn status_item(_: &mut Window, cx: &mut App) -> AnyElement {
    let Some(hint) = shown(cx) else {
        return div().hidden().into_any_element();
    };
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    div()
        .id("shortcut-hint")
        .test_support()
        .flex()
        .items_center()
        .gap(px(6.))
        .child(hint.title)
        .child(
            div()
                .id("shortcut-hint-keys")
                .test_support()
                .px(px(5.))
                .rounded(px(4.))
                .bg(p.surface_strong.hsla())
                .text_color(p.text.hsla())
                .font_family(m.font_mono.clone())
                .child(hint.keys),
        )
        .into_any_element()
}
