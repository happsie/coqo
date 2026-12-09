// SPDX-License-Identifier: Apache-2.0

//! The status bar's agents item: how many agents work and how many wait for
//! the user, across every workspace (what the agents overview lists), as
//! the overview's icon and a count per state that has any. A click opens
//! the overview; the tooltip says it in words and lists the first sessions.

use coqo_protocol::methods::agents::SessionInfo;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, AppContext as _, CursorStyle, InteractiveElement as _, IntoElement,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
        div, px,
    },
    widgets::{FluentBuilder as _, Icon, TestSupportExt as _, icon, status_dot},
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
    // Short (#1164): the overview's icon, then a count for each state that
    // has any. The words ("2 agents working", "No agents") head the tooltip.
    let name: SharedString = match (&working, &waiting) {
        (None, None) => "No agents".into(),
        (Some(w), None) => w.clone().into(),
        (None, Some(w)) => w.clone().into(),
        (Some(a), Some(b)) => format!("{a} · {b}").into(),
    };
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
            let name = name.clone();
            cx.new(|_| RailTooltip {
                name,
                key: None,
                sessions,
            })
            .into()
        })
        .child(icon(Icon::LayoutGrid, px(12.), p.text_muted.hsla()));
    if working.is_none() && waiting.is_none() {
        // A zero count: the icon alone.
        return row
            .child(div().id("status-agents-none").test_support())
            .into_any_element();
    }
    let count = |id: &'static str, n: usize, color: coqo_ui::Rgb| {
        div()
            .id(id)
            .test_support()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_color(color.hsla())
            .child(status_dot(color, false).size(px(6.)))
            .child(n.to_string())
    };
    row.when(summary.working > 0, |row| {
        row.child(count("status-agents-working", summary.working, p.blue))
    })
    .when(summary.waiting > 0, |row| {
        row.child(count("status-agents-waiting", summary.waiting, p.sand))
    })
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
