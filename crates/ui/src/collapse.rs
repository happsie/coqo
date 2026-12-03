// SPDX-License-Identifier: Apache-2.0

//! Panels and headers that fold away on a small screen (#769).
//!
//! A [`Collapse`] says whether a side panel or a header is folded. The user
//! folds and unfolds it with a [`toggle`] button; on its own it folds while
//! its view has less room than a threshold ([`Collapse::fit`], fed by a
//! [`probe`] or the window's size). A choice the user made holds until the
//! room crosses the threshold again, so it isn't overruled while the window
//! stays as it is, and a resize past the threshold still adapts.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{
    App, ClickEvent, ElementId, EntityId, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, Size, StatefulInteractiveElement as _, Styled as _, Window, canvas, div,
    px,
};

use crate::{
    theme::ActiveTokens as _,
    widgets::{Icon, TestSupportExt as _, icon, tooltip},
};

/// Whether a panel is folded: the user's choice, else whether it has room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Collapse {
    /// What the user chose, until the room crosses the threshold.
    choice: Option<bool>,
    /// Whether the room was short at the last [`fit`](Self::fit).
    narrow: Option<bool>,
}

impl Collapse {
    /// A panel the user (or a saved layout) set to `choice`.
    pub fn with_choice(choice: Option<bool>) -> Self {
        Self {
            choice,
            narrow: None,
        }
    }

    /// Whether the panel is folded.
    pub fn collapsed(&self) -> bool {
        self.choice.unwrap_or(self.narrow == Some(true))
    }

    /// The user's choice, if one holds: what a layout saves.
    pub fn choice(&self) -> Option<bool> {
        self.choice
    }

    /// Fold or unfold, as the user asked.
    pub fn set(&mut self, collapsed: bool) {
        self.choice = Some(collapsed);
    }

    /// Fold an unfolded panel and the reverse.
    pub fn toggle(&mut self) {
        self.set(!self.collapsed());
    }

    /// Record whether the room is short. When that changes, the user's
    /// choice gives way. Returns whether [`collapsed`](Self::collapsed)
    /// changed.
    pub fn fit(&mut self, narrow: bool) -> bool {
        let before = self.collapsed();
        if self.narrow.is_some_and(|was| was != narrow) {
            self.choice = None;
        }
        self.narrow = Some(narrow);
        before != self.collapsed()
    }
}

/// A [`Collapse`] shared with the [`probe`] that measures its view.
pub type SharedCollapse = Rc<Cell<Collapse>>;

/// An invisible element filling its parent (which must be `relative`) that
/// feeds the parent's size to `collapse`: it is short when `narrow` says so.
/// When that folds or unfolds the panel, the view `view` renders again.
pub fn probe(
    collapse: SharedCollapse,
    view: EntityId,
    narrow: impl Fn(Size<Pixels>) -> bool + 'static,
) -> impl IntoElement {
    canvas(
        move |bounds, _, cx| {
            let mut c = collapse.get();
            let changed = c.fit(narrow(bounds.size));
            collapse.set(c);
            if changed {
                // Drawing ignores a notify: render again once it is done.
                cx.defer(move |cx| cx.notify(view));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// What a [`toggle`] folds: a side panel (left) or a header (up).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fold {
    Side,
    Header,
}

/// The fold / unfold button: a small flat icon button with a tooltip, that
/// runs `on_click`.
pub fn toggle(
    id: impl Into<ElementId>,
    fold: Fold,
    collapsed: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let (glyph, tip): (Icon, SharedString) = match (fold, collapsed) {
        (Fold::Side, false) => (Icon::PanelLeftClose, "Hide panel".into()),
        (Fold::Side, true) => (Icon::PanelLeftOpen, "Show panel".into()),
        (Fold::Header, false) => (Icon::ChevronUp, "Collapse header".into()),
        (Fold::Header, true) => (Icon::ChevronDown, "Expand header".into()),
    };
    div()
        .id(id)
        .size(px(26.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(m.radius_control)
        .cursor_pointer()
        .hover(|s| s.bg(p.surface.hsla()))
        .child(icon(glyph, px(15.), p.text_muted.hsla()))
        .tooltip(move |_, cx| tooltip(tip.clone(), cx))
        .on_click(on_click)
        .test_support()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_by_default_and_folds_when_short() {
        let mut c = Collapse::default();
        assert!(!c.collapsed());
        assert!(c.fit(true));
        assert!(c.collapsed());
        assert!(!c.fit(true));
        assert!(c.fit(false));
        assert!(!c.collapsed());
    }

    #[test]
    fn a_choice_holds_until_the_room_crosses_the_threshold() {
        let mut c = Collapse::default();
        c.fit(true);
        c.toggle();
        assert!(!c.collapsed(), "the user opened it while short");
        assert!(!c.fit(true), "still short: the choice holds");
        assert!(!c.collapsed());
        c.toggle();
        assert!(c.collapsed());
        assert!(c.fit(false), "room again: the choice gives way");
        assert!(!c.collapsed());
        assert_eq!(c.choice(), None);
    }

    #[test]
    fn a_saved_choice_survives_the_first_fit() {
        let mut c = Collapse::with_choice(Some(true));
        assert!(!c.fit(false));
        assert!(c.collapsed());
        let mut c = Collapse::with_choice(Some(false));
        assert!(!c.fit(true));
        assert!(!c.collapsed());
    }
}
