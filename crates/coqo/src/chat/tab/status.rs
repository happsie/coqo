// SPDX-License-Identifier: Apache-2.0

//! The status strip: the session's status in one line on top of the
//! composer (#1285, `docs/design/chat.md`).
//!
//! The line has the state's dot and name, the agent's status line (else
//! why it waits, else a quiet line), its progress (the status's, else the
//! plan's) and the editor tools' dot. A click unfolds the rest above it:
//! who started the session and the Coqo tools it called. The strip and the
//! composer are one card; while the agent works, the card's top edge
//! breathes.

use coqo_protocol::methods::agents::{AgentState, EditorTools, PlanEntry, PlanEntryStatus};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement as _,
        ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, div,
        prelude::FluentBuilder as _, px, relative,
    },
    widgets::{Icon, TestSupportExt as _, icon, tooltip},
};

use super::{ChatTab, composer::COMPOSER_RADIUS, editor_tools_label, tool_use_label};
use crate::chat::{state_color, state_name};

impl ChatTab {
    /// Show or hide the strip's details.
    pub(super) fn toggle_status(&mut self, cx: &mut Context<Self>) {
        self.status_open = !self.status_open;
        cx.notify();
    }

    /// Show the strip's details (the summary row's state chip).
    pub(super) fn open_status(&mut self, cx: &mut Context<Self>) {
        if !self.status_open {
            self.status_open = true;
            cx.notify();
        }
    }

    /// The strip, its details above its line when they are open.
    pub(super) fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let state = self.state(cx);
        let color = state_color(state, &p);
        let info = self.latest_info(cx);
        let status = info.and_then(|i| i.status.as_ref());
        let text = status
            .map(|s| s.text.clone())
            .or_else(|| self.state_reason(cx).map(str::to_owned))
            .filter(|t| !t.is_empty());
        let plan = &self.transcript.plan;
        let quiet = quiet_line(state, self.transcript.running, plan);
        let progress = status
            .and_then(|s| s.progress)
            .map(|p| (p.current, p.total, false))
            .or_else(|| {
                let done = plan
                    .iter()
                    .filter(|e| e.status == PlanEntryStatus::Completed)
                    .count() as u64;
                (!plan.is_empty() && state != AgentState::Idle).then_some((
                    done,
                    plan.len() as u64,
                    true,
                ))
            });
        let tools = info.and_then(|i| {
            let label = editor_tools_label(i)?;
            let dot = match i.editor_tools {
                Some(EditorTools::Connected) => p.sage,
                Some(EditorTools::Failed) => p.rose,
                _ => p.text_subtle,
            };
            Some((label, dot))
        });

        // The details: only what the line has no room for.
        let started_by = self.render_started_by(cx);
        let tool_use = info.and_then(|i| tool_use_label(&i.tool_use));
        let has_details = started_by.is_some() || tool_use.is_some();
        let open = self.status_open && has_details;
        let radius = px(COMPOSER_RADIUS);
        let details = open.then(|| {
            div()
                .id("chat-status-details")
                .test_support()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(12.))
                .pt(px(10.))
                .pb(px(6.))
                .text_size(m.text_sm)
                .children(started_by)
                .children(tool_use.map(|label| {
                    div()
                        .id("chat-tool-use")
                        .test_support()
                        .px_1()
                        .text_size(m.text_label)
                        .text_color(p.text_muted.hsla())
                        .child(label)
                }))
        });

        let shown: SharedString = text.clone().unwrap_or_else(|| quiet.to_owned()).into();
        let line = div()
            .id("chat-status-line")
            .test_support()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .py(px(6.))
            .text_size(px(12.))
            .text_color(p.text_muted.hsla())
            .whitespace_nowrap()
            .when(!open, |d| d.rounded_t(radius))
            .when(has_details, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(p.surface_selected.hsla()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_status(cx)
                    }))
            })
            .child(
                div()
                    .flex_none()
                    .size(px(7.))
                    .rounded_full()
                    .bg(color.hsla()),
            )
            .child(
                div()
                    .id("chat-status-pill")
                    .test_support()
                    .flex_none()
                    .text_color(color.hsla())
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(state_name(state)),
            )
            .child(
                div()
                    .id("chat-status-text")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if text.is_some() {
                        p.text.hsla()
                    } else {
                        p.text_subtle.hsla()
                    })
                    .child(shown.clone())
                    .tooltip(move |_, cx| tooltip(shown.clone(), cx)),
            )
            .children(progress.map(|(current, total, from_plan)| {
                let fraction = if total == 0 {
                    0.
                } else {
                    (current as f32 / total as f32).clamp(0., 1.)
                };
                let tip: SharedString = if from_plan {
                    format!("Plan: {current} of {total} done").into()
                } else {
                    format!("{current} of {total} done").into()
                };
                div()
                    .id("chat-status-progress")
                    .test_support()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .w(px(56.))
                            .h(px(4.))
                            .rounded(px(2.))
                            .bg(p.surface_strong.hsla())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(fraction))
                                    .rounded(px(2.))
                                    .bg(color.hsla()),
                            ),
                    )
                    .child(
                        div()
                            .text_color(p.text.hsla())
                            .child(format!("{current} of {total}")),
                    )
                    .tooltip(move |_, cx| tooltip(tip.clone(), cx))
            }))
            .children(tools.map(|(label, dot)| {
                let label: SharedString = label.into();
                div()
                    .id("chat-editor-tools")
                    .test_support()
                    .flex_none()
                    .p(px(3.))
                    .child(div().size(px(6.)).rounded_full().bg(dot.hsla()))
                    .tooltip(move |_, cx| tooltip(label.clone(), cx))
            }))
            .when(has_details, |d| {
                d.child(icon(
                    if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronUp
                    },
                    px(12.),
                    p.text_subtle.hsla(),
                ))
            });

        div()
            .id("chat-status")
            .test_support()
            .flex()
            .flex_col()
            .rounded_t(radius)
            .bg(p.surface.hsla())
            .border_b_1()
            .border_color(p.border.hsla())
            .children(details)
            .child(line)
            .into_any_element()
    }
}

/// The strip's line when the agent says nothing (#1354). An agent can work
/// with no prompt turn `running`, after a background task of its own ended.
/// A turn that ended with steps of its plan still open says it stopped: its
/// progress shows beside it, and "finished" would say the opposite.
fn quiet_line(state: AgentState, running: bool, plan: &[PlanEntry]) -> &'static str {
    match state {
        AgentState::Idle => "Ready for a prompt",
        AgentState::Working if running => "Working on your prompt",
        AgentState::Working => "Working in the background",
        AgentState::NeedsInput => "Waiting for your answer",
        AgentState::NeedsPermission => "Waiting for your permission",
        AgentState::Blocked => "Needs your help to go on",
        AgentState::Error => "The last turn failed",
        AgentState::Done if plan.iter().any(|e| e.status != PlanEntryStatus::Completed) => {
            "Stopped before the plan was done"
        }
        AgentState::Done => "Finished the last turn",
    }
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::agents::PlanPriority;

    use super::*;

    fn entry(status: PlanEntryStatus) -> PlanEntry {
        PlanEntry {
            content: "Build step 1".into(),
            priority: PlanPriority::Medium,
            status,
        }
    }

    #[test]
    fn a_turn_that_stopped_mid_plan_says_so() {
        use PlanEntryStatus as P;
        let open = [entry(P::Completed), entry(P::InProgress), entry(P::Pending)];
        assert_eq!(
            quiet_line(AgentState::Done, false, &open),
            "Stopped before the plan was done"
        );
        assert_eq!(
            quiet_line(AgentState::Done, false, &[entry(P::Completed)]),
            "Finished the last turn"
        );
        assert_eq!(
            quiet_line(AgentState::Done, false, &[]),
            "Finished the last turn"
        );
        assert_eq!(
            quiet_line(AgentState::Working, true, &open),
            "Working on your prompt"
        );
        assert_eq!(
            quiet_line(AgentState::Working, false, &open),
            "Working in the background"
        );
    }
}
