// SPDX-License-Identifier: Apache-2.0

//! The graph over time (ADR 0064 §3): a revision under review keeps the
//! graph Coqo computed when it was proposed. When the code moves on, a
//! one-line notice says so ("The code graph changed since this was
//! proposed · Refresh"), with what changed in its tooltip; **Refresh**
//! stores the graph computed now as the revision's `graph` (the proposed
//! one stays), and a touched box or a link end that is no longer in the
//! code is marked so on the map.
//!
//! The signal is the comparison itself: `skeletons/refreshGraph` without
//! `apply` computes the graph again and says how it differs from the one
//! shown. The review asks when it shows a revision under review and again
//! whenever a file of its workspace changes (`fs/changes`), one request at
//! a time.

use coqo_protocol::methods::{
    fs::{self as fsm, ChangesParams},
    skeletons::{self as skm, GraphChanges, RefreshGraphParams, Skeleton, SkeletonState, Target},
    workspace::WorkspaceId,
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
        StatefulInteractiveElement as _, Styled as _, div, px,
    },
    widgets::{ButtonKind, ButtonSize, Icon, TestSupportExt as _, button_frame_sized, icon},
};

use super::{SkeletonReview, message};
use crate::daemon::Daemon;

/// The words of a mark on what is no longer in the code.
pub const GONE: &str = "no longer in the code";

impl SkeletonReview {
    /// `skeletons/refreshGraph` for the revision under review shown:
    /// compared only, or stored (`apply`, the user's **Refresh**).
    pub(super) fn check_graph(&mut self, apply: bool, cx: &mut Context<Self>) {
        let Some(s) = self
            .skeleton
            .as_ref()
            .filter(|s| s.state == SkeletonState::Proposed && !s.boxes.is_empty())
        else {
            return;
        };
        if self.graph_busy && !apply {
            self.graph_again = true;
            return;
        }
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let revision = s.revision;
        let call = daemon
            .read(cx)
            .request::<skm::RefreshGraph>(RefreshGraphParams {
                id: s.id.clone(),
                revision,
                apply,
            });
        self.graph_busy = true;
        self.graph_again = false;
        cx.notify();
        self._graph = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.graph_busy = false;
                match result {
                    Ok(r) => match r.skeleton {
                        Some(s) => {
                            this.graph_changes = None;
                            this.show(*s, cx);
                        }
                        None => {
                            this.graph_changes =
                                Some((revision, r.changes)).filter(|(_, c)| !c.is_empty());
                        }
                    },
                    // A comparison nobody asked for fails quietly.
                    Err(e) if apply => this.notice = Some(message(e)),
                    Err(_) => {}
                }
                if this.graph_again {
                    this.check_graph(false, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Compare again whenever a file of `workspace` changes.
    pub(super) fn follow_files(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        if self.files_of.as_ref() == Some(workspace) {
            return;
        }
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        self.files_of = Some(workspace.clone());
        let subscribe = daemon.read(cx).subscribe::<fsm::Changes>(ChangesParams {
            workspace: workspace.clone(),
        });
        self._files = Some(cx.spawn(async move |this, cx| {
            let Ok(mut events) = subscribe.await else {
                return;
            };
            while let Some(Ok(_)) = events.next().await {
                if this
                    .update(cx, |this, cx| this.check_graph(false, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    /// Show `changes` without the daemon: tests and screenshots.
    #[cfg(test)]
    pub fn set_graph_changes(&mut self, changes: Option<GraphChanges>, cx: &mut Context<Self>) {
        let revision = self.skeleton.as_ref().map_or(0, |s| s.revision);
        self.graph_changes = changes.map(|c| (revision, c));
        cx.notify();
    }

    /// What changed in the code graph of the revision shown, while it is
    /// under review.
    pub fn graph_changed(&self) -> Option<&GraphChanges> {
        let s = self.skeleton.as_ref()?;
        self.graph_changes
            .as_ref()
            .filter(|(r, _)| *r == s.revision && s.state == SkeletonState::Proposed)
            .map(|(_, c)| c)
    }

    /// "The code graph changed since this was proposed · Refresh": one
    /// muted line, rose when a touched symbol or a planned link's end is
    /// gone; what changed is in its tooltip.
    pub(super) fn render_graph_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.graph_changed()?;
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let gone = !c.gone.is_empty();
        let color = if gone { p.rose } else { p.text_muted };
        let refreshed = self.skeleton.as_ref().is_some_and(|s| s.graph.is_some());
        let text = if refreshed {
            "The code graph changed since the last refresh"
        } else {
            "The code graph changed since this was proposed"
        };
        let tip = format!(
            "{}.\n\nRefresh to see the graph as the code is now. The graph {} proposed with stays on record.",
            c.describe(),
            self.skeleton
                .as_ref()
                .map_or("the agent", |s| super::agent_name(s)),
        );
        let busy = self.graph_busy;
        Some(
            div()
                .id("skeleton-graph-changed")
                .test_support()
                .mx(px(12.))
                .mt(px(6.))
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .text_size(m.text_label)
                .text_color(color.hsla())
                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                .child(icon(
                    if gone {
                        Icon::CircleAlert
                    } else {
                        Icon::RefreshCw
                    },
                    px(12.),
                    color.hsla(),
                ))
                .child(div().min_w_0().truncate().child(text))
                .child(div().text_color(p.text_subtle.hsla()).child("·"))
                .child(
                    button_frame_sized(ButtonKind::Ghost, ButtonSize::Compact, cx)
                        .id("skeleton-graph-refresh")
                        .test_support()
                        .text_color(p.blue.hsla())
                        .child(if busy { "Refreshing…" } else { "Refresh" })
                        .on_click(cx.listener(|this, _, _, cx| this.check_graph(true, cx))),
                )
                .into_any_element(),
        )
    }

    /// The box's symbol is no longer in the code, by the refreshed graph.
    pub fn box_gone(&self, s: &Skeleton, id: &str) -> bool {
        s.state == SkeletonState::Proposed
            && s.graph
                .as_ref()
                .is_some_and(|g| g.gone.contains(&Target::of_box(id)))
    }

    /// A planned or removed link's existing end is no longer in the code.
    pub fn link_gone(&self, s: &Skeleton, id: &str) -> bool {
        s.state == SkeletonState::Proposed
            && s.graph
                .as_ref()
                .is_some_and(|g| g.gone.contains(&Target::of_link(id)))
    }
}

/// The rose "no longer in the code" mark.
pub fn gone_mark(cx: &Context<SkeletonReview>) -> Div {
    let t = cx.tokens();
    let (p, m) = (&t.palette, &t.metrics);
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(m.chip_height)
        .px(px(6.))
        .rounded_full()
        .text_size(m.text_label)
        .whitespace_nowrap()
        .bg(p.rose.alpha(0.14))
        .text_color(p.rose.hsla())
        .child(GONE)
}
