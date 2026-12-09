// SPDX-License-Identifier: Apache-2.0

//! The chat's summary bar (`docs/design/declutter.md`, "Chat"): one line
//! across the top of the tab with what the session panel holds, short. The
//! plan's progress, the acceptance criteria met, the files the agent changed
//! with their line counts, and **Review diff**, which opens the unstaged
//! diff of the session's repository.
//!
//! A click on the bar opens or closes the session panel. Every card stays in
//! the panel, with its drag edge and saved width; whether the panel is open
//! is kept in the workspace state beside its width, and it starts open as it
//! always has.

use coqo_protocol::methods::agents::{CriterionStatus, PlanEntryStatus};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
        prelude::FluentBuilder as _, px, relative,
    },
    serde_json::Value,
    widgets::{Icon, TestSupportExt as _, icon, raised, tooltip},
};

use super::ChatTab;
use crate::workspace::Workspaces;

/// The workspace state entry that says whether the session panel is open.
pub const PANEL_OPEN: &str = "ui.chat.panel_open";

/// Whether the panel is open, and where that is kept.
pub(super) struct PanelOpen {
    open: bool,
    workspaces: Option<WeakEntity<Workspaces>>,
}

impl PanelOpen {
    /// The window's workspace's choice; open when it has none (as the panel
    /// always was before it could close).
    pub(super) fn load(window: &Window, cx: &App) -> Self {
        let workspaces = Workspaces::for_window(window, cx);
        let open = workspaces
            .as_ref()
            .and_then(|w| w.read(cx).state(PANEL_OPEN).and_then(Value::as_bool))
            .unwrap_or(true);
        Self {
            open,
            workspaces: workspaces.map(|w| w.downgrade()),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.open
    }
}

/// "1 file", "3 files".
fn files_label(n: usize) -> String {
    if n == 1 {
        "1 file".to_owned()
    } else {
        format!("{n} files")
    }
}

/// What the bar says, as text (tests and tooltips).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Plan entries done and in all.
    pub plan: Option<(usize, usize)>,
    /// Criteria met, failed and in all.
    pub criteria: Option<(usize, usize, usize)>,
    /// Files changed, lines added and removed.
    pub changes: Option<(usize, usize, usize)>,
}

impl ChatTab {
    /// Whether the session panel is open.
    pub fn panel_open(&self) -> bool {
        self.panel_open.is_open()
    }

    /// Open or close the session panel, and keep the choice.
    pub(super) fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        let open = !self.panel_open.open;
        self.panel_open.open = open;
        cx.notify();
        let Some(workspaces) = self
            .panel_open
            .workspaces
            .as_ref()
            .and_then(|w| w.upgrade())
        else {
            return;
        };
        let write = workspaces.update(cx, |w, cx| w.set_state(PANEL_OPEN, Value::Bool(open), cx));
        cx.spawn(async move |_, _| {
            if let Err(err) = write.await {
                eprintln!("coqo: couldn't save whether the session panel is open: {err}");
            }
        })
        .detach();
    }

    /// What the summary bar counts.
    pub fn summary(&self, cx: &App) -> Summary {
        let plan = &self.transcript.plan;
        let done = plan
            .iter()
            .filter(|e| e.status == PlanEntryStatus::Completed)
            .count();
        let criteria = self.criteria(cx);
        let met = criteria
            .iter()
            .filter(|c| c.status == CriterionStatus::Met)
            .count();
        let failed = criteria
            .iter()
            .filter(|c| c.status == CriterionStatus::Failed)
            .count();
        let files = self.transcript.changed_files();
        let (added, removed) = files
            .iter()
            .fold((0, 0), |(a, r), (_, add, rem)| (a + add, r + rem));
        Summary {
            plan: (!plan.is_empty()).then_some((done, plan.len())),
            criteria: (!criteria.is_empty()).then_some((met, failed, criteria.len())),
            changes: (!files.is_empty()).then_some((files.len(), added, removed)),
        }
    }

    /// The unstaged diff of the repository the agent changed files in, to
    /// review them.
    fn review_diff_action(&self, cx: &App) -> Option<crate::threads::OpenReviewDiff> {
        let workspace = self.workspace(cx)?;
        let first = self
            .transcript
            .changed_files()
            .first()
            .map(|(p, ..)| p.as_str());
        let cwd = self.info.as_ref().map(|i| i.cwd.as_str());
        let inside = |path: &str| {
            workspace
                .roots
                .iter()
                .find(|r| path.starts_with(&r.path))
                .map(|r| r.id)
        };
        let root = first
            .and_then(inside)
            .or_else(|| cwd.and_then(inside))
            .or_else(|| workspace.roots.first().map(|r| r.id))?;
        Some(crate::threads::OpenReviewDiff {
            workspace: workspace.id.0.clone(),
            diff: crate::threads::unstaged_diff(root),
            path: None,
        })
    }

    /// The bar.
    pub(super) fn render_summary(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let summary = self.summary(cx);
        let open = self.panel_open();
        let fact = |id: &'static str, name: &'static str| {
            div()
                .id(id)
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .child(div().text_color(p.text_subtle.hsla()).child(name))
        };
        let mut facts = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(16.))
            .overflow_hidden();
        if let Some((done, total)) = summary.plan {
            let fraction = (done as f32 / total.max(1) as f32).clamp(0., 1.);
            let tip = format!("Plan: {done} of {total} done");
            facts = facts.child(
                fact("chat-summary-plan", "Plan")
                    .child(
                        div()
                            .flex_none()
                            .w(px(56.))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(p.surface_strong.hsla())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(2.))
                                    .bg(p.sage.hsla()),
                            ),
                    )
                    .child(
                        div()
                            .text_color(p.text.hsla())
                            .child(format!("{done} of {total}")),
                    )
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            );
        }
        if let Some((met, failed, total)) = summary.criteria {
            let tip = if failed > 0 {
                format!("Acceptance criteria: {met} of {total} met, {failed} failed")
            } else {
                format!("Acceptance criteria: {met} of {total} met")
            };
            facts = facts.child(
                fact("chat-summary-criteria", "Criteria")
                    .child(
                        div()
                            .text_color(p.text.hsla())
                            .child(format!("{met} of {total}")),
                    )
                    .when(failed > 0, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.))
                                .text_color(p.rose.hsla())
                                .child(icon(Icon::CircleX, px(11.), p.rose.hsla()))
                                .child(format!("{failed} failed")),
                        )
                    })
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            );
        }
        if let Some((n, added, removed)) = summary.changes {
            let tip: Vec<String> = self
                .transcript
                .changed_files()
                .iter()
                .map(|(path, a, r)| format!("{}  +{a} −{r}", self.relative(path)))
                .collect();
            let tip = tip.join("\n");
            facts = facts.child(
                fact("chat-summary-changes", "Changes")
                    .child(div().text_color(p.text.hsla()).child(files_label(n)))
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .font_family(m.font_mono.clone())
                            .text_size(m.text_xs)
                            .child(div().text_color(p.green.hsla()).child(format!("+{added}")))
                            .when(removed > 0, |d| {
                                d.child(
                                    div().text_color(p.rose.hsla()).child(format!("−{removed}")),
                                )
                            }),
                    )
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            );
        }
        let review = summary
            .changes
            .and_then(|_| self.review_diff_action(cx))
            .map(|action| {
                let focus = self.focus.clone();
                raised(
                    div()
                        .flex_none()
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(8.))
                        .text_size(m.text_xs),
                    cx,
                )
                .id("chat-review-diff")
                .test_support()
                .cursor_pointer()
                .text_color(p.text.hsla())
                .child("Review diff")
                .tooltip(|_, cx| tooltip("Open the unstaged changes in a diff", cx))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    window.focus(&focus, cx);
                    window.dispatch_action(Box::new(action.clone()), cx);
                })
            });
        let toggle_tip: SharedString = if open {
            "Hide the session panel".into()
        } else {
            "Show the session panel".into()
        };
        div()
            .id("chat-summary")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(16.))
            .h(px(36.))
            .px(px(12.))
            .border_b_1()
            .border_color(p.border.hsla())
            .text_size(m.text_xs)
            .text_color(p.text_muted.hsla())
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(cx)))
            .child(
                div()
                    .id("chat-panel-toggle")
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .hover(|s| s.bg(p.surface_selected.hsla()))
                    .text_size(m.text_sm)
                    .child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        px(12.),
                        p.text_muted.hsla(),
                    ))
                    .child("Session")
                    .tooltip(move |_, cx| tooltip(toggle_tip.clone(), cx)),
            )
            .child(facts)
            .children(review)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_counted() {
        assert_eq!(files_label(1), "1 file");
        assert_eq!(files_label(3), "3 files");
    }
}
