// SPDX-License-Identifier: Apache-2.0

//! The chat's summary row (`docs/design/declutter.md`, "Chat"; board
//! `Next-Chat`): one header row across the top of the tab with what the
//! session panel holds, short. Left to right: a chip while the session needs
//! the user, the plan's progress, the acceptance criteria met, the files the
//! agent changed with their line counts; then, at the right end, the context
//! meter, **Review diff** and the button that shows or hides the session
//! panel.
//!
//! Plan, Criteria and Changes each open the panel at their card. Every card
//! stays in the panel, with its drag edge and saved width; whether the panel
//! is open is kept in the workspace state beside its width, and a workspace
//! with no choice yet starts with it closed ([`PANEL_OPEN_BY_DEFAULT`]).
//!
//! The row never wraps: as the tab narrows the plan's bar goes first, then
//! the labels shorten to icons with counts, then the line counts go
//! ([`Fit`]); the right-hand group always stays.

use std::{cell::Cell, rc::Rc};

use coqo_protocol::methods::agents::{AgentState, CriterionStatus, EditorTools, PlanEntryStatus};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, App, Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _,
        Pixels, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _,
        WeakEntity, Window, canvas, div, prelude::FluentBuilder as _, px, relative,
    },
    serde_json::Value,
    widgets::{Icon, TestSupportExt as _, icon, raised, tooltip},
};

use super::{ChatTab, editor_tools_label};
use crate::{
    chat::{attention_label, state_color, state_name},
    workspace::Workspaces,
};

/// The workspace state entry that says whether the session panel is open.
pub const PANEL_OPEN: &str = "ui.chat.panel_open";

/// Whether the session panel starts open in a workspace that has not chosen
/// yet. Closed since the summary row carries the plan, the criteria and the
/// changes (#1163); `true` brings back the old default.
pub const PANEL_OPEN_BY_DEFAULT: bool = false;

#[cfg(not(test))]
fn shown_in_tests() -> bool {
    false
}

#[cfg(test)]
thread_local! {
    static SHOWN_IN_TESTS: Cell<bool> = const { Cell::new(false) };
}

#[cfg(test)]
fn shown_in_tests() -> bool {
    SHOWN_IN_TESTS.get()
}

/// For a test about the panel's cards: while it lives, the panel starts
/// shown in a workspace with no choice, as for a user who keeps it open.
#[cfg(test)]
pub struct PanelShownByDefault(());

#[cfg(test)]
impl PanelShownByDefault {
    pub fn new() -> Self {
        SHOWN_IN_TESTS.set(true);
        Self(())
    }
}

#[cfg(test)]
impl Drop for PanelShownByDefault {
    fn drop(&mut self) {
        SHOWN_IN_TESTS.set(false);
    }
}

/// A card of the session panel the summary row opens it at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelCard {
    /// The status card, at the top.
    Status,
    Plan,
    Criteria,
}

/// The session panel: whether it is open (and where that is kept), the
/// card to scroll to once it is drawn, and the summary row's width.
pub(super) struct PanelOpen {
    open: bool,
    workspaces: Option<WeakEntity<Workspaces>>,
    pub(super) scroll: ScrollHandle,
    pub(super) target: Cell<Option<PanelCard>>,
    row_width: Rc<Cell<f32>>,
}

impl PanelOpen {
    /// The window's workspace's choice; [`PANEL_OPEN_BY_DEFAULT`] when it
    /// has none.
    pub(super) fn load(window: &Window, cx: &App) -> Self {
        let workspaces = Workspaces::for_window(window, cx);
        let open = workspaces
            .as_ref()
            .and_then(|w| w.read(cx).state(PANEL_OPEN).and_then(Value::as_bool))
            .unwrap_or(PANEL_OPEN_BY_DEFAULT || shown_in_tests());
        Self {
            open,
            workspaces: workspaces.map(|w| w.downgrade()),
            scroll: ScrollHandle::new(),
            target: Cell::new(None),
            row_width: Rc::new(Cell::new(0.)),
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

/// What the row says, as text (tests and tooltips).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Plan entries done and in all.
    pub plan: Option<(usize, usize)>,
    /// Criteria met, failed and in all.
    pub criteria: Option<(usize, usize, usize)>,
    /// Files changed, lines added and removed.
    pub changes: Option<(usize, usize, usize)>,
}

/// How much of the row fits, widest first. The right-hand group (meter,
/// Review diff, panel button) always stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fit {
    /// Labels, the plan's bar and every count.
    Full,
    /// Labels and counts, no plan bar.
    NoBar,
    /// An icon and the counts for each; the state chip is its dot.
    Icons,
    /// Icons and counts, without the changed lines.
    Tight,
}

/// Roughly how wide `text` is at the row's 12 px.
fn text_w(text: &str) -> f32 {
    text.chars().count() as f32 * 6.6
}

/// The widest [`Fit`] whose estimated width fits `width` (unknown, `0`,
/// counts as wide). `state` is the chip's label, `right` the right-hand
/// group's width.
fn fit(width: f32, summary: &Summary, state: Option<&str>, right: f32) -> Fit {
    if width <= 0. {
        return Fit::Full;
    }
    const GAP: f32 = 16.;
    const PAD: f32 = 32.;
    let need = |fit: Fit| {
        let labels = fit <= Fit::NoBar;
        let mut items: Vec<f32> = Vec::new();
        if let Some(state) = state {
            items.push(if labels {
                10. + 6. + text_w(state)
            } else {
                10.
            });
        }
        if let Some((done, total)) = summary.plan {
            items.push(if labels {
                text_w("Plan")
                    + 6.
                    + text_w(&format!("{done} of {total}"))
                    + if fit == Fit::Full { 6. + 64. } else { 0. }
            } else {
                12. + 4. + text_w(&format!("{done}/{total}"))
            });
        }
        if let Some((met, failed, total)) = summary.criteria {
            let failed_w = if failed > 0 {
                6. + 14.
                    + text_w(&if labels {
                        format!("{failed} failed")
                    } else {
                        failed.to_string()
                    })
            } else {
                0.
            };
            items.push(
                if labels {
                    text_w("Criteria") + 6. + text_w(&format!("{met} of {total}"))
                } else {
                    12. + 4. + text_w(&format!("{met}/{total}"))
                } + failed_w,
            );
        }
        if let Some((n, added, removed)) = summary.changes {
            let lines = text_w(&format!("+{added} −{removed}")) + 6.;
            items.push(match fit {
                Fit::Full | Fit::NoBar => text_w("Changes") + 6. + text_w(&files_label(n)) + lines,
                Fit::Icons => 12. + 4. + text_w(&n.to_string()) + lines,
                Fit::Tight => 12. + 4. + text_w(&n.to_string()),
            });
        }
        let n = items.len() as f32;
        PAD + items.iter().sum::<f32>() + GAP * n + right
    };
    [Fit::Full, Fit::NoBar, Fit::Icons]
        .into_iter()
        .find(|&f| need(f) <= width)
        .unwrap_or(Fit::Tight)
}

impl ChatTab {
    /// Whether the session panel is open.
    pub fn panel_open(&self) -> bool {
        self.panel_open.is_open()
    }

    /// The summary row's width as last drawn (`0` before it is).
    #[cfg(test)]
    pub fn summary_width(&self) -> f32 {
        self.panel_open.row_width.get()
    }

    /// Open or close the session panel, and keep the choice.
    pub(super) fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        let open = !self.panel_open.open;
        self.set_panel_open(open, cx);
    }

    /// Open the session panel at `card`.
    pub(super) fn open_panel_at(&mut self, card: PanelCard, cx: &mut Context<Self>) {
        self.panel_open.target.set(Some(card));
        if self.panel_open.open {
            cx.notify();
        } else {
            self.set_panel_open(true, cx);
        }
    }

    fn set_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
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

    /// What the summary row counts.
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

    /// The chip for a state that needs the user, and why, so a closed
    /// panel hides none of it: the state (needs input or permission,
    /// blocked, error) and editor tools that failed or are not connected.
    fn attention_chip(&self, cx: &App) -> Option<(String, coqo_ui::Rgb, String)> {
        let t = cx.tokens();
        let p = &t.palette;
        let state = self.state(cx);
        if let Some((label, color)) = attention_label(state, p) {
            let why = self
                .latest_info(cx)
                .and_then(crate::chat::status_line)
                .or_else(|| self.state_reason(cx).map(str::to_owned))
                .unwrap_or_else(|| state_name(state).to_owned());
            return Some((label.to_owned(), color, why));
        }
        let info = self.latest_info(cx)?;
        let failed = match info.editor_tools {
            Some(EditorTools::Failed) => true,
            Some(EditorTools::Disconnected) if !info.closed && state != AgentState::Done => false,
            _ => return None,
        };
        let label = editor_tools_label(info)?;
        Some((
            if failed {
                "editor tools failed".to_owned()
            } else {
                "editor tools not connected".to_owned()
            },
            if failed {
                p.rose
            } else {
                state_color(AgentState::Idle, p)
            },
            label,
        ))
    }

    /// The row.
    pub(super) fn render_summary(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let summary = self.summary(cx);
        let open = self.panel_open();
        let chip = self.attention_chip(cx);
        let review = summary.changes.and_then(|_| self.review_diff_action(cx));
        let meter = self.render_meter(cx);
        // The right-hand group: meter, Review diff, panel button.
        let right_w = if meter.is_some() { 36. + 8. } else { 0. }
            + if review.is_some() {
                text_w("Review diff") + 20. + 8.
            } else {
                0.
            }
            + 26.;
        let fit = fit(
            self.panel_open.row_width.get(),
            &summary,
            chip.as_ref().map(|(label, ..)| label.as_str()),
            right_w,
        );
        let labels = fit <= Fit::NoBar;
        let fact = |id: &'static str, name: &'static str, glyph: Icon, card: PanelCard| {
            div()
                .id(id)
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(if labels { 6. } else { 4. }))
                .px(px(4.))
                .py(px(2.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(p.surface_selected.hsla()))
                .map(|d| {
                    if labels {
                        d.child(name)
                    } else {
                        d.child(icon(glyph, px(12.), p.text_muted.hsla()))
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.open_panel_at(card, cx)
                }))
        };
        let mut row = div()
            .id("chat-summary")
            .test_support()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(16.))
            .h(px(36.))
            .px(px(16.))
            .border_b_1()
            .border_color(p.border.hsla())
            .text_size(px(12.))
            .text_color(p.text_muted.hsla())
            .whitespace_nowrap()
            .overflow_hidden();
        // Measures the row: a new width picks the fit again.
        let width = Rc::clone(&self.panel_open.row_width);
        row = row.child(
            canvas(
                move |bounds: Bounds<Pixels>, window, _| {
                    let w = bounds.size.width / px(1.);
                    if (width.get() - w).abs() > 1. {
                        width.set(w);
                        window.refresh();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .left_0()
            .top_0()
            .size_full(),
        );
        if let Some((label, color, why)) = chip {
            row = row.child(
                div()
                    .id("chat-summary-state")
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .px(px(4.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.surface_selected.hsla()))
                    .text_color(color.hsla())
                    .child(
                        div()
                            .flex_none()
                            .size(px(7.))
                            .rounded_full()
                            .bg(color.hsla()),
                    )
                    .when(labels, |d| d.child(label))
                    .tooltip(move |_, cx| tooltip(why.clone(), cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_panel_at(PanelCard::Status, cx)
                    })),
            );
        }
        if let Some((done, total)) = summary.plan {
            let fraction = (done as f32 / total.max(1) as f32).clamp(0., 1.);
            let steps: Vec<String> = self
                .transcript
                .plan
                .iter()
                .map(|e| {
                    let mark = match e.status {
                        PlanEntryStatus::Completed => "✓",
                        PlanEntryStatus::InProgress => "•",
                        PlanEntryStatus::Pending => "○",
                    };
                    format!("{mark} {}", e.content)
                })
                .collect();
            let tip = format!("Plan: {done} of {total} done\n{}", steps.join("\n"));
            row = row.child(
                fact("chat-summary-plan", "Plan", Icon::ListTree, PanelCard::Plan)
                    .when(fit == Fit::Full, |d| {
                        d.child(
                            div()
                                .id("chat-summary-plan-bar")
                                .test_support()
                                .flex_none()
                                .w(px(64.))
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(p.surface_strong.hsla())
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(fraction))
                                        .rounded(px(2.))
                                        .bg(p.sand.hsla()),
                                ),
                        )
                    })
                    .child(div().text_color(p.text.hsla()).child(if labels {
                        format!("{done} of {total}")
                    } else {
                        format!("{done}/{total}")
                    }))
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            );
        }
        if let Some((met, failed, total)) = summary.criteria {
            let lines: Vec<String> = self
                .criteria(cx)
                .iter()
                .map(|c| {
                    let mark = match c.status {
                        CriterionStatus::Met => "✓",
                        CriterionStatus::Failed => "✗",
                        _ => "○",
                    };
                    format!("{mark} {}", c.text)
                })
                .collect();
            let head = if failed > 0 {
                format!("Acceptance criteria: {met} of {total} met, {failed} failed")
            } else {
                format!("Acceptance criteria: {met} of {total} met")
            };
            let tip = format!("{head}\n{}", lines.join("\n"));
            row = row.child(
                fact(
                    "chat-summary-criteria",
                    "Criteria",
                    Icon::Check,
                    PanelCard::Criteria,
                )
                .child(div().text_color(p.text.hsla()).child(if labels {
                    format!("{met} of {total}")
                } else {
                    format!("{met}/{total}")
                }))
                .when(failed > 0, |d| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(3.))
                            .text_color(p.rose.hsla())
                            .child(icon(Icon::CircleX, px(11.), p.rose.hsla()))
                            .child(if labels {
                                format!("{failed} failed")
                            } else {
                                failed.to_string()
                            }),
                    )
                })
                .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            );
        }
        if let Some((n, added, removed)) = summary.changes {
            let files: Vec<String> = self
                .transcript
                .changed_files()
                .iter()
                .map(|(path, a, r)| format!("{}  +{a} −{r}", self.relative(path)))
                .collect();
            let tip = format!("Changes: {}\n{}", files_label(n), files.join("\n"));
            row = row.child(
                fact(
                    "chat-summary-changes",
                    "Changes",
                    Icon::FilePen,
                    PanelCard::Status,
                )
                .child(div().text_color(p.text.hsla()).child(if labels {
                    files_label(n)
                } else {
                    n.to_string()
                }))
                .when(fit < Fit::Tight, |d| {
                    d.child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .font_family(m.font_mono.clone())
                            .text_size(px(11.5))
                            .child(div().text_color(p.green.hsla()).child(format!("+{added}")))
                            .child(div().text_color(p.rose.hsla()).child(format!("−{removed}"))),
                    )
                })
                .tooltip(move |_, cx| tooltip(tip.clone(), cx)),
            );
        }
        row = row.child(div().flex_1().min_w_0());
        let review = review.map(|action| {
            let focus = self.focus.clone();
            raised(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(9.))
                    .text_size(px(12.)),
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
            "Hide session".into()
        } else {
            "Show session".into()
        };
        let toggle = div()
            .id("chat-panel-toggle")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(px(8.))
            .cursor_pointer()
            .border_1()
            .border_color(coqo_ui::gpui::transparent_black())
            .hover(|s| s.bg(p.surface_selected.hsla()))
            .when(open, |d| {
                d.bg(p.surface_selected.hsla())
                    .border_color(p.border_strong.hsla())
            })
            .child(icon(
                Icon::PanelRight,
                px(15.),
                if open {
                    p.text.hsla()
                } else {
                    p.text_muted.hsla()
                },
            ))
            .tooltip(move |_, cx| tooltip(toggle_tip.clone(), cx))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_panel(cx)
            }));
        row.child(
            div()
                .id("chat-summary-right")
                .test_support()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .children(meter)
                .children(review)
                .child(toggle),
        )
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

    #[test]
    fn the_row_narrows_in_steps_and_never_past_the_icons() {
        let s = Summary {
            plan: Some((2, 4)),
            criteria: Some((1, 1, 3)),
            changes: Some((3, 14, 2)),
        };
        let right = 36. + 8. + text_w("Review diff") + 28. + 26.;
        let state = Some("needs permission");
        assert_eq!(fit(0., &s, state, right), Fit::Full, "unmeasured");
        assert_eq!(fit(1200., &s, state, right), Fit::Full);
        let steps: Vec<Fit> = (300..1200)
            .step_by(20)
            .map(|w| fit(w as f32, &s, state, right))
            .collect();
        // Wider never fits less.
        assert!(steps.windows(2).all(|w| w[0] >= w[1]), "{steps:?}");
        assert!(steps.contains(&Fit::NoBar) && steps.contains(&Fit::Icons));
        assert_eq!(fit(300., &s, state, right), Fit::Tight);
    }
}
