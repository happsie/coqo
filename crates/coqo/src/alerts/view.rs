// SPDX-License-Identifier: Apache-2.0

//! The bell, the alert center and the toast (board 6's alert column and
//! desktop notification, board 1's rail bell). See `docs/design/alerts.md`.

use coqo_ui::popup::popup;
use std::rc::Rc;

use coqo_protocol::methods::alerts::{Alert, AlertId, AlertKind};
use coqo_protocol::methods::workspace::WorkspaceId;
use coqo_ui::{
    ActiveTokens as _, Appearance, Rgb,
    gpui::{
        AnyElement, App, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
        prelude::FluentBuilder as _, px,
    },
    theme::Metrics,
    widgets::{
        ButtonKind, Icon, TestSupportExt as _, button_frame, corner_badge, icon, icon_button,
        popover, small_button, status_dot,
    },
};

use super::{AlertCenter, BellBadge, age, now_ms};
use crate::{activity::AgentActivity, workspace::KnownWorkspaces};

/// What the alert center's rows and buttons do.
type OnAlert = Rc<dyn Fn(&Alert, &mut Window, &mut App)>;
type OnId = Rc<dyn Fn(AlertId, &mut Window, &mut App)>;
type OnClick = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the alert center's controls do.
#[derive(Clone)]
pub struct CenterActions {
    /// A row was clicked: open where it points.
    pub open: OnAlert,
    /// A row's × was clicked.
    pub dismiss: OnId,
    /// The do-not-disturb switch was flipped.
    pub toggle_dnd: OnClick,
    /// **Dismiss all** was clicked.
    pub dismiss_all: OnClick,
}

/// The colour of an alert kind: sand needs you, rose failed, sage done,
/// blue worth knowing.
pub fn kind_color(kind: AlertKind, p: &coqo_ui::Palette) -> Rgb {
    match kind {
        AlertKind::NeedsYou => p.sand,
        AlertKind::Error => p.rose,
        AlertKind::Done => p.sage,
        AlertKind::Info => p.blue,
    }
}

fn workspace_name(id: Option<&WorkspaceId>, cx: &App) -> Option<String> {
    let id = id?;
    KnownWorkspaces::global(cx)
        .and_then(|k| k.read(cx).get(id).map(|w| w.name.clone()))
        .or_else(|| Some(id.0.clone()))
}

/// The bell's unread badge: a small count in the corner where board 1
/// puts its dot, in the most pressing kind's colour.
pub fn bell_badge(bell: BellBadge, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let p = &t.palette;
    let light = t.appearance == Appearance::Light;
    let text = if light { p.panel_raised } else { p.ground };
    let badge_kind = bell.kind;
    let id = match bell.kind {
        AlertKind::NeedsYou => "alerts-badge-needs-you",
        AlertKind::Error => "alerts-badge-error",
        AlertKind::Done => "alerts-badge-done",
        AlertKind::Info => "alerts-badge-info",
    };
    let label = if bell.unread > 9 {
        "9+".to_owned()
    } else {
        bell.unread.to_string()
    };
    // The shared count badge (16 px, 10 px bold on a tight line), with a
    // `ground` ring so it reads over the bell. It overhangs the button's
    // top-right corner, as the project buttons' badges do, so the bell
    // stays visible under it (a 30 px button holds an 18 px bell and a
    // badge as wide as the bell's right half).
    corner_badge(label, kind_color(badge_kind, p), cx)
        .id(id)
        .test_support()
        .border_1()
        .border_color(p.ground.hsla())
        .text_color(text.hsla())
        .into_any_element()
}

/// The do-not-disturb switch (board 6): the shared 30 × 18 switch, the
/// knob right and sage when on.
fn switch(on: bool, toggle: OnClick, cx: &App) -> AnyElement {
    coqo_ui::widgets::switch("alerts-dnd", on, cx)
        .test_support()
        .on_click(move |_, window, cx| toggle(window, cx))
        .into_any_element()
}

/// The mod marker, a small bordered "Mod" chip: on every alert a mod raised
/// or proposed and above every mod view. Coqo's own never have it, so a mod
/// can't pass for Coqo whatever its name says (#995, #1023).
pub fn mod_chip(id: impl Into<coqo_ui::gpui::ElementId>, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    div()
        .id(id)
        .test_support()
        .flex()
        .flex_none()
        .items_center()
        // The chip height and a tight line, so it fits any row it sits in.
        .h(m.chip_height)
        .px(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(p.border_strong.hsla())
        .text_size(m.text_xs)
        .line_height(Metrics::tight_line(m.text_xs))
        .text_color(p.text_muted.hsla())
        .child("Mod")
        .into_any_element()
}

/// What an alert is about, for its second line: the chat it concerns (by
/// its session) and the alert's own detail, when that says something
/// more. `None` when it has neither.
pub fn subject(alert: &Alert, cx: &App) -> Option<String> {
    let chat = alert.session.as_ref().and_then(|s| {
        AgentActivity::global(cx)
            .and_then(|a| a.read(cx).title_of(s).map(str::to_owned))
            .filter(|t| !t.trim().is_empty())
    });
    let body = alert
        .body
        .as_deref()
        .and_then(|b| b.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(str::to_owned);
    match (chat, body) {
        (Some(chat), Some(body)) if body != chat => Some(format!("{chat} · {body}")),
        (Some(chat), _) => Some(chat),
        (None, body) => body,
    }
}

fn row(
    ix: usize,
    alert: &Alert,
    from: Option<String>,
    now: i64,
    actions: &CenterActions,
    cx: &App,
) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let unread = alert.is_unread();
    let mut meta = age(alert.created_at, now);
    if alert.resolved_at.is_some() {
        meta.push_str(" · resolved");
    }
    let open = Rc::clone(&actions.open);
    let dismiss = Rc::clone(&actions.dismiss);
    let clicked = alert.clone();
    let id = alert.id;
    let group: SharedString = format!("alert-row-{ix}").into();
    let about = subject(alert, cx);
    // The whole alert, its title and what it is about, in the tooltip.
    let mut full = alert.title.clone();
    for line in about.iter().chain(alert.body.iter()) {
        if !full.contains(line.as_str()) {
            full.push('\n');
            full.push_str(line);
        }
    }
    let tip = SharedString::from(full);
    let meta = match from.as_ref() {
        Some(name) => format!("{name} · {meta}"),
        None => meta,
    };
    // Two lines: the title with its age, then which chat it is about. The
    // row never shrinks in the scrolling list. Unread is its text (brighter,
    // medium weight), not a card inside the popover.
    let hover = p.surface_selected.hsla();
    div()
        .id(("alert", ix))
        .test_support()
        .group(group.clone())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(m.row_pad_x)
        .py(px(4.))
        .min_h(m.row_height)
        .rounded(px(8.))
        .cursor_pointer()
        .hover(move |r| r.bg(hover))
        .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
        .child(status_dot(kind_color(alert.kind, p), false))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .whitespace_nowrap()
                        .child(
                            div()
                                .id(("alert-title", ix))
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(m.text_sm)
                                .text_color(if unread { p.text } else { p.text_muted }.hsla())
                                .when(unread, |d| d.font_weight(FontWeight::MEDIUM))
                                .child(alert.title.clone()),
                        )
                        // A mod's alert carries the mod marker and its name.
                        .children(
                            from.as_ref()
                                .map(|_| mod_chip(("alert-mod-marker", ix), cx)),
                        )
                        .child(
                            div()
                                .flex_shrink(0.5)
                                .min_w_0()
                                .max_w(px(120.))
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(m.text_xs)
                                .text_color(p.text_subtle.hsla())
                                .child(meta),
                        ),
                )
                .children(about.map(|about| {
                    div()
                        .id(("alert-subject", ix))
                        .test_support()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(m.text_xs)
                        .line_height(Metrics::tight_line(m.text_xs))
                        .text_color(p.text_subtle.hsla())
                        .child(about)
                })),
        )
        // Over the row's end on hover, so the title keeps the room.
        .child(
            icon_button(("alert-dismiss", ix), Icon::X, true, cx)
                .test_support()
                .absolute()
                .top(px(4.))
                .right(px(4.))
                .bg(hover)
                .invisible()
                .group_hover(group, |s| s.visible())
                .tooltip(|_, cx| coqo_ui::widgets::tooltip("Dismiss", cx))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    dismiss(id, window, cx);
                }),
        )
        .on_click(move |_, window, cx| open(&clicked, window, cx))
        .into_any_element()
}

/// The alerts grouped by workspace: the groups ordered by their newest
/// alert, each newest first. Alerts about no workspace come under `None`.
pub fn groups<'a>(alerts: &[&'a Alert]) -> Vec<(Option<WorkspaceId>, Vec<&'a Alert>)> {
    let mut out: Vec<(Option<WorkspaceId>, Vec<&'a Alert>)> = Vec::new();
    for alert in alerts {
        match out.iter_mut().find(|(w, _)| *w == alert.workspace) {
            Some((_, list)) => list.push(alert),
            None => out.push((alert.workspace.clone(), vec![alert])),
        }
    }
    out
}

/// The alert center popover (board 6's alert column).
pub fn center(center: &AlertCenter, actions: &CenterActions, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let now = now_ms();
    let alerts = center.alerts();
    let mut list = div()
        .id("alerts-list")
        .flex()
        .flex_col()
        .gap(px(2.))
        .max_h(px(520.))
        .overflow_y_scroll();
    let mut ix = 0;
    for (workspace, group) in groups(&alerts) {
        let label = workspace_name(workspace.as_ref(), cx).unwrap_or_else(|| "Other".to_owned());
        list = list.child(
            div()
                .pt(px(4.))
                .pb(px(2.))
                .text_size(m.text_label)
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text_subtle.hsla())
                .child(label),
        );
        for alert in group {
            list = list.child(row(ix, alert, center.mod_name(alert, cx), now, actions, cx));
            ix += 1;
        }
    }
    if alerts.is_empty() {
        list = list.child(
            div()
                .id("alerts-empty")
                .test_support()
                .py(px(18.))
                .text_size(m.text_sm)
                .text_color(p.text_subtle.hsla())
                .child("Nothing needs you right now."),
        );
    }
    let dismiss_all = Rc::clone(&actions.dismiss_all);
    popup("alerts-center", cx)
        .when_some(coqo_ui::popup::room(48., cx), |d, h| d.max_h(h))
        .test_support()
        // The shared popover surface, as every popover.
        .w(px(340.))
        .p(px(12.))
        .gap(px(8.))
        .text_size(m.text_md)
        .text_color(p.text.hsla())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .text_size(m.text_title)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Alerts"),
                )
                .child(
                    div()
                        .text_size(m.text_xs)
                        .text_color(p.text_muted.hsla())
                        .child("Do not disturb"),
                )
                .child(switch(
                    center.do_not_disturb(),
                    Rc::clone(&actions.toggle_dnd),
                    cx,
                )),
        )
        .child(list)
        .when(!alerts.is_empty(), |card| {
            card.child(
                div().flex().justify_end().child(
                    small_button("alerts-dismiss-all", "Dismiss all", ButtonKind::Ghost, cx)
                        .test_support()
                        .on_click(move |_, window, cx| dismiss_all(window, cx)),
                ),
            )
        })
        .into_any_element()
}

fn button(
    id: &'static str,
    label: &'static str,
    cx: &App,
) -> coqo_ui::gpui::Stateful<coqo_ui::gpui::Div> {
    button_frame(ButtonKind::Raised, false, cx)
        .id(id)
        .flex_1()
        .child(label)
}

/// The toast for a new alert that needs you (board 6's desktop
/// notification, in the window): where, what, and **Open** / **Later**.
pub fn toast(alert: &Alert, open: OnAlert, later: OnClick, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    let app = AlertCenter::global(cx)
        .and_then(|c| c.read(cx).mod_name(alert, cx))
        .unwrap_or_else(|| "Coqo".to_owned());
    let is_mod = AlertCenter::global(cx).is_some_and(|c| c.read(cx).mod_name(alert, cx).is_some());
    let place = workspace_name(alert.workspace.as_ref(), cx)
        .map_or_else(|| app.clone(), |w| format!("{app} · {w}"));
    let clicked = alert.clone();
    let opened = alert.clone();
    let open_row = Rc::clone(&open);
    popover(cx)
        .id("alerts-toast")
        .occlude()
        .test_support()
        .w(px(340.))
        .px(px(12.))
        .py(px(10.))
        .gap(px(6.))
        .text_size(m.text_md)
        .text_color(p.text.hsla())
        .cursor_pointer()
        .on_click(move |_, window, cx| open_row(&clicked, window, cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(m.text_xs)
                .text_color(p.text_muted.hsla())
                .child(icon(Icon::Bell, px(14.), kind_color(alert.kind, p).hsla()))
                .children(is_mod.then(|| mod_chip("alert-toast-mod-marker", cx)))
                .child(div().flex_1().truncate().child(place))
                .child("now"),
        )
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(alert.title.clone()),
        )
        .children(alert.body.clone().map(|body| {
            div()
                .text_size(m.text_sm)
                .text_color(p.text_muted.hsla())
                .line_clamp(2)
                .child(body)
        }))
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    button("alerts-toast-open", "Open", cx)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            open(&opened, window, cx);
                        })
                        .test_support(),
                )
                .child(
                    button("alerts-toast-later", "Later", cx)
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            later(window, cx);
                        })
                        .test_support(),
                ),
        )
        .into_any_element()
}

/// The element id of the `ix`th row of the alert center, top to bottom.
#[cfg(test)]
pub fn row_id(ix: usize) -> coqo_ui::gpui::ElementId {
    ("alert", ix).into()
}
