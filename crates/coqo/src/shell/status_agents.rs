// SPDX-License-Identifier: Apache-2.0

//! The status bar's agents item: how many agents work and how many wait for
//! the user, across every workspace (what the agents overview lists). A
//! click opens the overview; the tooltip lists the first sessions.

use coqo_protocol::methods::agents::SessionInfo;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, CursorStyle, InteractiveElement as _, IntoElement,
        ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div, px,
    },
    widgets::TestSupportExt as _,
};

use super::rail::{RailTooltip, TooltipSession};
use crate::{
    activity::AgentActivity,
    agents::{self, Group},
    shell::Shell,
};

/// How many sessions the tooltip lists.
const TOOLTIP_SESSIONS: usize = 5;

/// Working and waiting sessions among `sessions`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub working: usize,
    pub waiting: usize,
}

impl Summary {
    pub fn of<'a>(sessions: impl IntoIterator<Item = &'a SessionInfo>) -> Self {
        let mut summary = Self::default();
        for session in sessions.into_iter().filter(|s| !s.closed) {
            match agents::group(session.state) {
                Group::NeedsYou => summary.waiting += 1,
                Group::Working => summary.working += 1,
                Group::Error | Group::Done => {}
            }
        }
        summary
    }

    /// "1 agent working", "2 working · 1 waiting", "2 waiting", or None.
    pub fn parts(self) -> (Option<String>, Option<String>) {
        let working = match (self.working, self.waiting) {
            (0, _) => None,
            (1, 0) => Some("1 agent working".to_owned()),
            (n, 0) => Some(format!("{n} agents working")),
            (n, _) => Some(format!("{n} working")),
        };
        let waiting = (self.waiting > 0).then(|| format!("{} waiting", self.waiting));
        (working, waiting)
    }
}

pub fn render(_: &mut Window, cx: &mut App) -> AnyElement {
    let sessions: Vec<SessionInfo> = AgentActivity::global(cx)
        .map(|a| a.read(cx).sessions().cloned().collect())
        .unwrap_or_default();
    let summary = Summary::of(&sessions);
    let listed = TooltipSession::list(
        agents::ordered(&sessions)
            .into_iter()
            .take(TOOLTIP_SESSIONS),
    );
    let t = cx.tokens();
    let p = t.palette.clone();
    let (working, waiting) = summary.parts();
    let row = div()
        .id("status-agents")
        .test_support()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(6.))
        .cursor(CursorStyle::PointingHand)
        .hover(|s| s.bg(p.surface.hsla()))
        .on_click(|_, window, cx| {
            if let Some(shell) = Shell::of_window(window.window_handle(), cx) {
                shell.update(cx, |shell, cx| shell.show_agents(window, cx));
            }
        })
        .tooltip(move |_, cx| {
            let sessions = listed.clone();
            cx.new(|_| RailTooltip {
                name: "Agents".into(),
                key: None,
                sessions,
            })
            .into()
        });
    if working.is_none() && waiting.is_none() {
        return row
            .child(
                div()
                    .id("status-agents-none")
                    .test_support()
                    .child("No agents"),
            )
            .into_any_element();
    }
    row.children(working.map(|text| {
        div()
            .id("status-agents-working")
            .test_support()
            .text_color(p.blue.hsla())
            .child(text)
    }))
    .children(waiting.map(|text| {
        div()
            .id("status-agents-waiting")
            .test_support()
            .text_color(p.sand.hsla())
            .child(text)
    }))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::Summary;

    #[test]
    fn says_what_fits() {
        let s = |working, waiting| Summary { working, waiting }.parts();
        assert_eq!(s(0, 0), (None, None));
        assert_eq!(s(1, 0), (Some("1 agent working".into()), None));
        assert_eq!(s(3, 0), (Some("3 agents working".into()), None));
        assert_eq!(s(0, 2), (None, Some("2 waiting".into())));
        assert_eq!(
            s(2, 1),
            (Some("2 working".into()), Some("1 waiting".into()))
        );
    }
}
