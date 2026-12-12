// SPDX-License-Identifier: Apache-2.0

//! The Questions tab's badge in the sidebar (#1164): how many open questions
//! wait for the user in the window's workspace
//! ([`WorkspaceQuestions::open_count`]: agents' and mods' open questions,
//! not notes and not the user's own threads), in `sand` as the Git tab's
//! count. Nothing at zero. A view kept per window: it follows the window's
//! workspace and re-renders as questions are asked, answered or dismissed.

use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, AnyWindowHandle, App, AppContext as _, Context, Empty, Entity, Global,
        InteractiveElement as _, IntoElement, Render, StatefulInteractiveElement as _, Styled as _,
        Subscription, Window, px,
    },
    widgets::TestSupportExt as _,
};

use crate::{
    questions::{self, WorkspaceQuestions},
    workspace::{Workspaces, WorkspacesEvent},
};

/// The badge of one window.
pub struct QuestionsBadge {
    workspaces: Option<Entity<Workspaces>>,
    /// The questions of the workspace shown, and the workspace.
    store: Option<(WorkspaceId, Entity<WorkspaceQuestions>)>,
    _store: Option<Subscription>,
    _workspaces: Option<Subscription>,
}

#[derive(Default)]
struct BadgeViews(Vec<(AnyWindowHandle, Entity<QuestionsBadge>)>);

impl Global for BadgeViews {}

/// The Questions tab's badge in `window` (a `SidebarPane` badge).
pub fn badge(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    Some(QuestionsBadge::for_window(window, cx).into_any_element())
}

impl QuestionsBadge {
    /// `window`'s badge, made on first use.
    pub fn for_window(window: &mut Window, cx: &mut App) -> Entity<QuestionsBadge> {
        let handle = window.window_handle();
        // The window being drawn is not in `cx.windows()` while it draws.
        let open = cx.windows();
        let views = cx.default_global::<BadgeViews>();
        views.0.retain(|(h, _)| *h == handle || open.contains(h));
        if let Some((_, view)) = views.0.iter().find(|(h, _)| *h == handle) {
            return view.clone();
        }
        let workspaces = Workspaces::for_window(window, cx);
        let view = cx.new(|cx| {
            let follow = workspaces.as_ref().map(|w| {
                cx.subscribe(w, |this: &mut Self, _, event, cx| {
                    if *event == WorkspacesEvent::CurrentChanged {
                        this.follow(cx);
                    }
                })
            });
            let mut this = Self {
                workspaces,
                store: None,
                _store: None,
                _workspaces: follow,
            };
            this.follow(cx);
            this
        });
        cx.default_global::<BadgeViews>()
            .0
            .push((handle, view.clone()));
        view
    }

    /// Follow the questions of the window's current workspace.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let current = self
            .workspaces
            .as_ref()
            .and_then(|w| Some(w.read(cx).current()?.id.clone()));
        if current.as_ref() == self.store.as_ref().map(|(id, _)| id) {
            return;
        }
        self.store = current.and_then(|id| {
            let store = questions::questions_for(&id, cx)?;
            Some((id, store))
        });
        self._store = self
            .store
            .as_ref()
            .map(|(_, store)| cx.observe(store, |_, _, cx| cx.notify()));
        cx.notify();
    }

    /// The number shown: open questions, `None` at zero.
    pub fn count(&self, cx: &App) -> Option<usize> {
        let (_, store) = self.store.as_ref()?;
        Some(store.read(cx).open_count()).filter(|n| *n > 0)
    }
}

impl Render for QuestionsBadge {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.tokens().palette.clone();
        match self.count(cx) {
            // A pill at the tab's top right corner, as on the boards: it
            // takes no room of its own, so the tab keeps its 30 px.
            Some(n) => coqo_ui::widgets::badge(n.to_string(), p.sand, cx)
                .id("sidebar-questions-badge")
                .aria_label(match n {
                    1 => "1 open question".to_owned(),
                    n => format!("{n} open questions"),
                })
                .test_support()
                .absolute()
                .top(px(1.))
                .right(px(0.))
                .into_any_element(),
            None => Empty.into_any_element(),
        }
    }
}
