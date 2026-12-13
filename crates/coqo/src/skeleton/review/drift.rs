// SPDX-License-Identifier: Apache-2.0

//! Drift on the map of an approved revision (ADR 0064 §8, #1274): after
//! the build, the boxes and links that differ are marked where they are,
//! the items with no place on the map and the approved steps no walkthrough
//! step covers are listed in the side panel, and every item opens its
//! place in the code. A report, never a gate.
//!
//! The report comes from `skeletons/drift`, asked when an approved revision
//! opens and again when the proposing session publishes a walkthrough.
//! Before the first walkthrough there is nothing to compare yet: the side
//! panel says so, with **Check now** for a look at the work tree.

use coqo_protocol::methods::{
    skeletons::{self as skm, DriftParams, DriftReport, MapBox, Skeleton, SkeletonState},
    walkthroughs::{self as wtm, ChangeKind, ChangesParams},
};
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
        SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, px,
    },
    widgets::{ButtonKind, ButtonSize, Icon, TestSupportExt as _, button_frame_sized, icon},
};

use super::{SkeletonReview, agent_name, message, panel};
use crate::daemon::Daemon;
use crate::skeleton::{count, drift};

impl SkeletonReview {
    /// Ask `skeletons/drift` for the approved revision shown. `asked`: the
    /// user wants it before a walkthrough exists (against the work tree).
    pub fn check_drift(&mut self, asked: bool, cx: &mut Context<Self>) {
        let Some(s) = self
            .skeleton
            .as_ref()
            .filter(|s| s.state == SkeletonState::Approved)
        else {
            return;
        };
        self.drift_asked |= asked;
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let call = daemon.read(cx).request::<skm::Drift>(DriftParams {
            id: s.id.clone(),
            revision: Some(s.revision),
        });
        self.drift_busy = true;
        cx.notify();
        self._drift = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.drift_busy = false;
                match result {
                    Ok(r) => this.drift = Some(r),
                    Err(e) => this.notice = Some(message(e)),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// Check again when the proposing session publishes a walkthrough: the
    /// daemon computed a new report for it.
    pub(super) fn follow_walkthroughs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(daemon) = Daemon::global(cx).filter(|d| d.read(cx).is_connected()) else {
            return;
        };
        let subscribe = daemon
            .read(cx)
            .subscribe::<wtm::Changes>(ChangesParams { workspace: None });
        self._walkthroughs = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(mut events) = subscribe.await else {
                return;
            };
            while let Some(Ok(change)) = events.next().await {
                if change.kind == ChangeKind::Deleted {
                    continue;
                }
                let gone = this
                    .update(cx, |this, cx| {
                        let ours = this.skeleton.as_ref().is_some_and(|s| {
                            s.state == SkeletonState::Approved
                                && change
                                    .summary
                                    .as_ref()
                                    .is_some_and(|w| w.session == s.created_by.session)
                        });
                        if ours {
                            this.check_drift(false, cx);
                        }
                    })
                    .is_err();
                if gone {
                    return;
                }
            }
        }));
    }

    /// Show `r` without the daemon: tests and screenshots.
    #[cfg(test)]
    pub fn set_drift(&mut self, r: Option<DriftReport>, cx: &mut Context<Self>) {
        self.drift = r;
        cx.notify();
    }

    /// The report the map shows: of the revision shown, once a walkthrough
    /// was published since the approval or the user asked.
    pub fn drift_shown(&self) -> Option<&DriftReport> {
        let s = self.skeleton.as_ref()?;
        self.drift.as_ref().filter(|r| {
            s.state == SkeletonState::Approved
                && r.revision == s.revision
                && (r.walkthrough.is_some() || self.drift_asked)
        })
    }

    /// The header's drift chip: "2 differ · 1 can't confirm", "No drift",
    /// "Drift not checked". A click opens the side panel, where the list is.
    pub(super) fn render_drift_chip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let r = self.drift_shown()?;
        let c = r.counts();
        let p = cx.tokens().palette.clone();
        let label = drift::chip_label(&c);
        let tip = drift::headline(r);
        let chip = if c.unavailable {
            drift::mark(label, false, cx)
        } else if c.items() == 0 && c.uncovered == 0 {
            drift::mark(label, false, cx)
                .border_color(p.sage.alpha(0.5))
                .text_color(p.sage.hsla())
        } else {
            drift::mark(label, c.differs > 0, cx)
        };
        Some(
            chip.id("skeleton-drift-chip")
                .test_support()
                .cursor_pointer()
                .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                .on_click(cx.listener(|this, _, _, cx| this.set_side_folded(false, cx)))
                .into_any_element(),
        )
    }

    /// The side panel's "Drift" section, for an approved revision.
    pub(super) fn render_drift_section(
        &self,
        s: &Skeleton,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if s.state != SkeletonState::Approved {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let agent = agent_name(s);
        let check = button_frame_sized(ButtonKind::Ghost, ButtonSize::Compact, cx)
            .id("skeleton-drift-check")
            .test_support()
            .text_color(p.blue.hsla())
            .child(if self.drift_busy {
                "Checking…"
            } else if self.drift_shown().is_some() {
                "Check again"
            } else {
                "Check now"
            })
            .tooltip(|_, cx| {
                coqo_ui::widgets::tooltip(
                    "Compare the code with the approved map now. Nothing is blocked or rewritten.",
                    cx,
                )
            })
            .on_click(cx.listener(|this, _, _, cx| this.check_drift(true, cx)));
        let mut section = div()
            .id("skeleton-drift")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().child(panel::caption("Drift", None, cx)))
                    .child(check),
            );
        let line = |id: &'static str, text: String, colour| {
            div()
                .id(id)
                .test_support()
                .text_size(px(12.5))
                .line_height(px(18.))
                .text_color(colour)
                .child(text)
        };
        let Some(r) = self.drift_shown().cloned() else {
            let text = if self.drift_busy {
                "Comparing the code with the approved map…".to_owned()
            } else {
                format!(
                    "Not checked yet: the code is compared with this map when {agent} publishes its walkthrough."
                )
            };
            return Some(
                section
                    .child(line("skeleton-drift-pending", text, p.text_muted.hsla()))
                    .into_any_element(),
            );
        };
        if r.unavailable.is_some() {
            return Some(
                section
                    .child(line(
                        "skeleton-drift-unavailable",
                        drift::headline(&r),
                        p.text_muted.hsla(),
                    ))
                    .into_any_element(),
            );
        }
        if r.is_clean() {
            return Some(
                section
                    .child(
                        div()
                            .id("skeleton-drift-clean")
                            .test_support()
                            .flex()
                            .items_start()
                            .gap(px(6.))
                            .text_size(px(12.5))
                            .line_height(px(18.))
                            .text_color(p.sage.hsla())
                            .child(div().pt(px(2.)).child(icon(
                                Icon::Check,
                                px(13.),
                                p.sage.hsla(),
                            )))
                            .child(div().flex_1().min_w_0().child(drift::headline(&r))),
                    )
                    .into_any_element(),
            );
        }
        section = section.child(line(
            "skeleton-drift-headline",
            format!("{}. Flagged, not blocked.", drift::headline(&r)),
            if r.differs() > 0 {
                p.sand.hsla()
            } else {
                p.text_muted.hsla()
            },
        ));
        let on_map = r.items.len() - drift::placeless(&r, s).len();
        if on_map > 0 {
            section = section.child(line(
                "skeleton-drift-on-map",
                format!(
                    "{} marked on the map.",
                    count(on_map, "item is", "items are")
                ),
                p.text_subtle.hsla(),
            ));
        }
        let rest = drift::placeless(&r, s);
        let (facts, weak): (Vec<_>, Vec<_>) = rest.into_iter().partition(|i| drift::is_fact(i));
        for (k, item) in facts.into_iter().enumerate() {
            section = section.child(self.drift_row(("skeleton-drift-item", k), s, item, cx));
        }
        if !weak.is_empty() {
            let open = self.part_open.get("#drift-weak").copied().unwrap_or(false);
            section = section.child(
                div()
                    .id("skeleton-drift-weak")
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child(icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        px(12.),
                        p.text_subtle.hsla(),
                    ))
                    .child(format!("{} can't confirm", weak.len()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_fold("#drift-weak", cx))),
            );
            if open {
                for (k, item) in weak.into_iter().enumerate() {
                    section =
                        section.child(self.drift_row(("skeleton-drift-weak-item", k), s, item, cx));
                }
            }
        }
        if !r.uncovered.is_empty() {
            section = section.child(
                div()
                    .pt(px(4.))
                    .text_size(px(12.))
                    .text_color(p.text_subtle.hsla())
                    .child(format!(
                        "{} no walkthrough step covers",
                        count(r.uncovered.len(), "approved step", "approved steps")
                    )),
            );
            for (k, t) in r.uncovered.iter().enumerate() {
                let (Some(b), Some(step)) = (t.box_id.clone(), t.step.clone()) else {
                    continue;
                };
                let Some(mb) = s.map_box(&b) else { continue };
                let (number, words) = step_words(mb, &step);
                let tip = format!(
                    "{} · step {number}: {words}\nNo walkthrough step is anchored inside {} for it.",
                    mb.qualified(),
                    mb.qualified()
                );
                section =
                    section.child(
                        div()
                            .id(("skeleton-drift-uncovered", k))
                            .test_support()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .hover(|d| d.bg(p.surface.hsla()))
                            .text_size(px(12.5))
                            .tooltip(move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx))
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(cx.tokens().metrics.font_mono.clone())
                                    .text_size(px(11.5))
                                    .text_color(p.text_subtle.hsla())
                                    .child(number),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(words))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_box_at(&b, Some(&step), cx)
                            })),
                    );
            }
        }
        Some(section.into_any_element())
    }

    /// One item's row; a click opens its place in the code.
    pub(super) fn drift_row(
        &self,
        id: impl Into<coqo_ui::gpui::ElementId>,
        s: &Skeleton,
        item: &skm::DriftItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let workspace = s.workspace.clone();
        let it = item.clone();
        drift::row(
            id,
            item,
            agent_name(s),
            move |_, window, cx| drift::open(&workspace, &it, window, cx),
            cx,
        )
    }

    /// The items on box `b`, at the top of its panel.
    pub(super) fn render_box_drift(
        &self,
        s: &Skeleton,
        b: &MapBox,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let r = self.drift_shown()?.clone();
        let items = drift::on_box(&r, s, &b.id);
        if items.is_empty() {
            return None;
        }
        let p = cx.tokens().palette.clone();
        let mut list = div()
            .id("skeleton-box-drift")
            .test_support()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(6.))
            .py(px(6.))
            .rounded(px(10.))
            .bg(p.sand.alpha(0.06))
            .border_1()
            .border_color(p.sand.alpha(0.3))
            .child(
                div()
                    .px(px(6.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_subtle.hsla())
                    .child(format!(
                        "AFTER THE BUILD · {}",
                        count(items.len(), "DRIFT", "DRIFTS")
                    )),
            );
        for (k, item) in items.into_iter().enumerate() {
            list = list.child(self.drift_row(("skeleton-box-drift-item", k), s, item, cx));
        }
        Some(list.into_any_element())
    }

    /// The items on planned link `id`, on its card.
    pub(super) fn render_link_drift(
        &self,
        s: &Skeleton,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(r) = self.drift_shown().cloned() else {
            return Vec::new();
        };
        drift::on_link(&r, s, id)
            .into_iter()
            .enumerate()
            .map(|(k, item)| self.drift_row(("skeleton-link-drift-item", k), s, item, cx))
            .collect()
    }

    /// A box's mark on the map, and whether one of its items is a fact.
    pub fn box_drift_mark(&self, s: &Skeleton, b: &MapBox) -> Option<(String, bool, String)> {
        let r = self.drift_shown()?;
        let items = drift::on_box(r, s, &b.id);
        let (label, fact) = drift::mark_label(&items)?;
        let tip = items
            .iter()
            .map(|i| drift::tip(i, agent_name(s)))
            .collect::<Vec<_>>()
            .join("\n\n");
        Some((label, fact, tip))
    }

    /// A planned or removed link's mark on the map.
    pub fn link_drift_mark(&self, s: &Skeleton, id: &str) -> Option<(String, bool, String)> {
        let r = self.drift_shown()?;
        let items = drift::on_link(r, s, id);
        let (label, fact) = drift::link_mark_label(&items)?;
        let tip = items
            .iter()
            .map(|i| drift::tip(i, agent_name(s)))
            .collect::<Vec<_>>()
            .join("\n\n");
        Some((label, fact, tip))
    }

    /// "no walkthrough step" on a step no walkthrough step covers.
    pub(super) fn render_uncovered_mark(
        &self,
        b: &MapBox,
        step: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let r = self.drift_shown()?;
        if !drift::uncovered(r, &b.id, step) {
            return None;
        }
        Some(
            drift::mark("no walkthrough step", false, cx)
                .id(SharedString::from(format!("skeleton-uncovered-{}/{step}", b.id)))
                .test_support()
                .tooltip(|_, cx| {
                    coqo_ui::widgets::tooltip(
                        "No walkthrough step is anchored inside this box's definition for this step.",
                        cx,
                    )
                })
                .into_any_element(),
        )
    }
}

/// Step `id` of `b`: its number and words.
fn step_words(b: &MapBox, id: &str) -> (String, String) {
    panel::listed(b)
        .into_iter()
        .find(|l| l.step.id == id)
        .map(|l| (l.number, l.step.text.clone()))
        .unwrap_or_else(|| (String::new(), id.to_owned()))
}
