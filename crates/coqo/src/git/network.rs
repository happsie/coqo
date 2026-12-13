// SPDX-License-Identifier: Apache-2.0

//! Fetch, pull and push in the UI (#398, ADR 0034): the palette's "Git:
//! Fetch", "Git: Pull" and "Git: Push", the Git pane's buttons beside the
//! branch, and the notice that says what happened (with "Pull with rebase"
//! and "Pull with merge" when a fast-forward-only pull found the branch
//! diverged, and "Pull" when a push was rejected).
//!
//! The operations themselves run in the daemon, through the user's own
//! `git` ([`GitModel::start_remote`]). Each acts on the root the Git pane
//! shows, and one runs at a time.

use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Div, ElementId, Entity, FontWeight, InteractiveElement as _, IntoElement,
        ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _,
        Window, div, px,
    },
    widgets::{
        ButtonKind, FluentBuilder as _, Glyph, Icon, TestSupportExt as _, button_frame, glyph,
        icon, spinner,
    },
};

use super::model::{GitModel, RemoteOp, RootGit};

#[allow(unused_imports)]
use coqo_ui::gpui; // The action derive spells its paths `gpui::…`.

coqo_ui::gpui::actions!(
    git,
    [
        /// Fetch the shown repository's current remote.
        Fetch,
        /// Pull the current branch (`git.pull_mode`, fast-forward only by
        /// default).
        Pull,
        /// Push the current branch (never forced).
        Push,
    ]
);

/// Register "Git: Fetch", "Git: Pull" and "Git: Push".
pub fn init(cx: &mut App) {
    crate::commands::register(
        cx,
        [
            crate::commands::Command::new("git.fetch", "Fetch", "Git", Fetch),
            crate::commands::Command::new("git.pull", "Pull", "Git", Pull),
            crate::commands::Command::new("git.push", "Push", "Git", Push),
        ],
    );
}

/// Handle [`Fetch`], [`Pull`] and [`Push`] on the workbench: they act on
/// the window's shown root.
pub fn on_actions(el: Stateful<Div>) -> Stateful<Div> {
    el.on_action(|_: &Fetch, window, cx| run(RemoteOp::Fetch, window, cx))
        .on_action(|_: &Pull, window, cx| run(RemoteOp::Pull, window, cx))
        .on_action(|_: &Push, window, cx| run(RemoteOp::Push, window, cx))
}

fn run(op: RemoteOp, window: &mut Window, cx: &mut App) {
    let model = GitModel::for_window(window, cx);
    model.update(cx, |m, cx| {
        if let Some(root) = m.shown_root() {
            m.start_remote(root, op, None, cx);
        }
    });
}

/// The remote the branch tracks (`origin` of `origin/main`), if any.
fn tracked_remote(repo: &RootGit) -> Option<String> {
    let up = repo.status.as_ref()?.head.upstream.as_ref()?;
    Some(up.split('/').next().unwrap_or(up).to_owned())
}

/// What an operation's button says about it, or why it can't run.
pub fn describe(op: RemoteOp, repo: &RootGit) -> (SharedString, bool) {
    let head = repo.status.as_ref().map(|s| &s.head);
    let branch = head.and_then(|h| h.branch.clone());
    let upstream = head.and_then(|h| h.upstream.clone());
    let remote = tracked_remote(repo);
    let (text, ok) = match (op, branch, upstream) {
        (RemoteOp::Fetch, _, _) => (
            match remote {
                Some(r) => format!("Fetch from {r}"),
                None => "Fetch".into(),
            },
            true,
        ),
        (_, None, _) => ("Switch to a branch first: HEAD is detached".into(), false),
        (RemoteOp::Pull, Some(_), Some(up)) => (format!("Pull from {up}"), true),
        (RemoteOp::Pull, Some(b), None) => (format!("{b} has no upstream to pull from"), false),
        (RemoteOp::Push, Some(b), Some(_)) => (
            format!(
                "Push {b} to {}",
                remote.unwrap_or_else(|| "its remote".into())
            ),
            true,
        ),
        (RemoteOp::Push, Some(b), None) => (format!("Push {b} and set its upstream"), true),
    };
    (text.into(), ok)
}

/// The status bar menu's short detail of an operation: `origin`,
/// `origin/main`, `main → origin`.
pub fn detail(op: RemoteOp, repo: &RootGit) -> String {
    let head = repo.status.as_ref().map(|s| &s.head);
    let branch = head.and_then(|h| h.branch.clone());
    let upstream = head.and_then(|h| h.upstream.clone());
    match (op, branch) {
        (RemoteOp::Fetch, _) => tracked_remote(repo).unwrap_or_default(),
        (_, None) => "HEAD is detached".into(),
        (RemoteOp::Pull, Some(_)) => upstream.unwrap_or_else(|| "no upstream".into()),
        (RemoteOp::Push, Some(b)) => match tracked_remote(repo) {
            Some(r) => format!("{b} → {r}"),
            None => format!("{b}, sets its upstream"),
        },
    }
}

fn op_icon(op: RemoteOp) -> Icon {
    match op {
        RemoteOp::Fetch => Icon::RefreshCw,
        RemoteOp::Pull => Icon::ArrowDown,
        RemoteOp::Push => Icon::ArrowUp,
    }
}

/// An operation's element id, `{prefix}-fetch` and so on.
pub fn op_id(prefix: &str, op: RemoteOp) -> ElementId {
    let name = match op {
        RemoteOp::Fetch => "fetch",
        RemoteOp::Pull => "pull",
        RemoteOp::Push => "push",
    };
    ElementId::Name(format!("{prefix}-{name}").into())
}

/// The pane's Fetch, Pull and Push icon buttons for `repo`. While one runs
/// it shows a loader and none can be clicked.
pub fn buttons(model: &Entity<GitModel>, repo: &RootGit, cx: &App) -> AnyElement {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let running = model.read(cx).remote_run();
    let root = repo.root;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .children([RemoteOp::Fetch, RemoteOp::Pull, RemoteOp::Push].map(|op| {
            let (tip, ok) = describe(op, repo);
            let this_runs = running.is_some_and(|r| r.op == op && r.root == root);
            let enabled = ok && running.is_none();
            let color = if this_runs {
                p.sand
            } else if enabled {
                p.text_muted
            } else {
                p.text_subtle
            };
            let model = model.clone();
            // A flat icon button, as on the board: no frame until hovered.
            div()
                .size(m.icon_button)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(m.radius_control)
                .id(op_id("git", op))
                .test_support()
                .child(glyph(
                    "git-op-spinner",
                    if this_runs {
                        Glyph::Spinner
                    } else {
                        op_icon(op).into()
                    },
                    px(13.),
                    color.hsla(),
                ))
                .when(!enabled, |b| b.opacity(0.7))
                .when(enabled, |b| {
                    b.cursor_pointer()
                        .hover(|s| s.bg(p.surface_strong.hsla()))
                        .on_click(move |_, _, cx| {
                            model.update(cx, |m, cx| m.start_remote(root, op, None, cx));
                        })
                })
                .tooltip(move |_, cx| super::pane::tooltip(tip.clone(), cx))
        }))
        .into_any_element()
}

/// The running operation ("Pulling…", when `running`), or what the last
/// one did, with its offers and a close button. `prefix` keeps the ids of
/// the pane's apart from the status bar menu's. Without `successes` only a
/// failure shows: the Git pane leaves what worked to the toast (#1299),
/// and keeps a failure, with its offers, until it is closed.
pub fn notice(
    model: &Entity<GitModel>,
    prefix: &str,
    running: bool,
    successes: bool,
    cx: &App,
) -> Option<AnyElement> {
    let t = cx.tokens();
    let (p, m) = (t.palette.clone(), t.metrics.clone());
    let state = model.read(cx);
    let band = || {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(m.radius_field)
            .text_size(m.text_xs)
    };
    let id = |name: &str| ElementId::Name(format!("{prefix}-{name}").into());
    if let Some(run) = state.remote_run().filter(|r| !r.quiet) {
        if !running {
            return None;
        }
        return Some(
            band()
                .id(id("running"))
                .test_support()
                .bg(p.surface.hsla())
                .text_color(p.text_muted.hsla())
                .child(spinner(id("running-spinner"), px(13.), p.sand.hsla()))
                .child(run.op.running())
                .into_any_element(),
        );
    }
    let notice = state
        .remote_notice()
        .filter(|n| successes || n.failed || !n.offers.is_empty())?
        .clone();
    let tone = if notice.failed { p.rose } else { p.green };
    let offers = notice.offers.iter().enumerate().map(|(ix, offer)| {
        let (offer, model) = (*offer, model.clone());
        button_frame(ButtonKind::Raised, true, cx)
            .id(ElementId::NamedInteger(
                format!("{prefix}-offer").into(),
                ix as u64,
            ))
            .test_support()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text.hsla())
            .child(offer.label())
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.take_offer(offer, cx)))
    });
    let close = {
        let model = model.clone();
        div()
            .id(id("notice-close"))
            .test_support()
            .flex_none()
            .cursor_pointer()
            .child(icon(Icon::X, px(12.), p.text_subtle.hsla()))
            .on_click(move |_, _, cx| model.update(cx, |m, cx| m.dismiss_remote_notice(cx)))
    };
    Some(
        div()
            .id(id("notice"))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(10.))
            .py(px(6.))
            .rounded(m.radius_field)
            .text_size(m.text_xs)
            .bg(if notice.failed {
                p.rose.alpha(0.12)
            } else {
                p.surface.hsla()
            })
            .text_color(p.text.hsla())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(icon(
                        if notice.failed {
                            Icon::CircleAlert
                        } else {
                            Icon::Check
                        },
                        px(13.),
                        tone.hsla(),
                    ))
                    .child(
                        div()
                            .id(id("notice-text"))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .child(notice.text),
                    )
                    .child(close),
            )
            .when(!notice.offers.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .pl(px(21.))
                        .children(offers),
                )
            })
            .into_any_element(),
    )
}
