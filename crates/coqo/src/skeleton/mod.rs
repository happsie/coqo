// SPDX-License-Identifier: Apache-2.0

//! The skeleton review (PLAN §7.11, ADR 0064, design board 9).
//!
//! An agent proposes a skeleton before it writes a change
//! (`propose_skeleton`): a map of boxes, steps and decisions on Coqo's code
//! graph. The `skeleton` tab ([`review::SkeletonReview`]) reviews it: the
//! map in three columns ([`map`]), the decisions, Send back and Approve.
//!
//! [`OpenSkeletonReview`] opens the review: the skeleton alert and the
//! chat's skeleton card dispatch it.

pub mod drift;
#[cfg(test)]
pub(crate) mod fixture;
pub mod map;
pub mod review;
#[cfg(test)]
mod shots;
#[cfg(test)]
mod tests;

use coqo_protocol::methods::skeletons::SkeletonId;
use coqo_ui::{
    dock::{AnyTab, Dock, register_tab_kind},
    gpui::{Action, App, AppContext as _, Entity, Window},
};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

/// Open the review of skeleton `id`, at its latest revision.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = skeleton, no_json)]
pub struct OpenSkeletonReview {
    pub id: String,
}

/// Open the chat of session `session` (the decision popover's "Open in
/// chat").
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = skeleton, no_json)]
pub struct OpenSkeletonChat {
    pub session: String,
}

/// The skeleton actions every workbench window handles.
fn window_actions(
    el: coqo_ui::gpui::Stateful<coqo_ui::gpui::Div>,
    cx: &mut coqo_ui::gpui::Context<crate::shell::Shell>,
) -> coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
    use coqo_ui::gpui::InteractiveElement as _;
    el.on_action(
        cx.listener(|shell, action: &OpenSkeletonReview, window, cx| {
            open_action(shell.dock(), action, window, cx)
        }),
    )
    .on_action(cx.listener(|shell, action: &OpenSkeletonChat, window, cx| {
        let session = coqo_protocol::methods::agents::SessionId(action.session.clone());
        crate::chat::open_session(shell.dock().downgrade(), session, window, cx)
    }))
}

/// Register the `skeleton` tab kind.
pub fn init(cx: &mut App) {
    crate::shell::window_actions::register(cx, "skeleton", window_actions);
    register_tab_kind(cx, review::KIND, |state, window, cx| {
        review::restore(state, window, cx)
    });
}

/// Open (or show) the review of skeleton `id` in `dock`.
pub fn open(
    dock: &Entity<Dock>,
    id: SkeletonId,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<review::SkeletonReview>> {
    let key = review::key(&id);
    let open = dock.read(cx).find_tab(review::KIND, &key, cx);
    // Ctrl/Cmd+E lists it from now on (its title joins once it loads).
    if let Some(workspace) = crate::workspace::Workspaces::for_window(window, cx)
        .and_then(|w| w.read(cx).current().map(|w| w.id.clone()))
    {
        crate::files::finder::RecentFiles::touch_skeleton(&workspace, &id.0, "", cx);
    }
    match open {
        Some(tab) => {
            dock.update(cx, |dock, cx| dock.activate_tab(tab, window, cx));
            dock.read(cx)
                .tab(tab)
                .and_then(AnyTab::downcast::<review::SkeletonReview>)
        }
        None => {
            let tab = cx.new(|cx| review::SkeletonReview::new(id, window, cx));
            dock.update(cx, |dock, cx| {
                dock.open_tab(AnyTab::new(tab.clone()), window, cx)
            });
            Some(tab)
        }
    }
}

/// Handle [`OpenSkeletonReview`] in the window's dock.
pub fn open_action(
    dock: &Entity<Dock>,
    action: &OpenSkeletonReview,
    window: &mut Window,
    cx: &mut App,
) {
    open(dock, SkeletonId(action.id.clone()), window, cx);
}

// ---- labels -----------------------------------------------------------------

/// "1 box", "5 boxes"; "1 decision", "3 decisions"; ….
pub fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}
