// SPDX-License-Identifier: Apache-2.0

//! The drift chip in the walkthrough player's header (ADR 0064 §8, #1274):
//! how the change this walkthrough explains compares with the session's
//! approved skeleton, from the report computed when it was published.
//!
//! It sits beside the coverage chip and works the same way: a chip in the
//! header row (`sand` while something differs, an outline in `text_subtle`
//! when nothing differs for certain, a quiet "No drift" in `sage`), and a
//! click opens a floating list: the headline ("Flagged, not blocked."),
//! one row per fact with the agent's explanation under it, the items that
//! can't be confirmed folded under their own line, the approved steps no
//! walkthrough step covers, and **Open the skeleton**. A row opens its
//! place in the code. Nothing is blocked.

use coqo_protocol::methods::walkthroughs::Walkthrough;
use coqo_ui::{
    ActiveTokens as _,
    gpui::{
        AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
        ParentElement as _, StatefulInteractiveElement as _, Styled as _, deferred, div, px,
    },
    popup::popup,
    widgets::{Icon, TestSupportExt as _, icon},
};

use super::WalkthroughPlayer;
use crate::skeleton::{OpenSkeletonReview, count, drift};

impl WalkthroughPlayer {
    /// The drift chip and its list; none without an approved skeleton.
    pub(super) fn render_drift(
        &self,
        w: &Walkthrough,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let r = w.drift.clone()?;
        let c = r.counts();
        let t = cx.tokens();
        let (p, m) = (t.palette.clone(), t.metrics.clone());
        let agent = self.agent_name(cx);
        let clean = !c.unavailable && c.items() == 0 && c.uncovered == 0;
        let headline = drift::headline(&r);
        let mut chip = drift::mark(drift::chip_label(&c), c.differs > 0, cx)
            .id("walkthrough-drift")
            .test_support()
            .h(m.control_height_compact)
            .rounded(px(7.))
            .cursor_pointer();
        if clean {
            chip = chip
                .border_color(p.sage.alpha(0.5))
                .text_color(p.sage.hsla());
        }
        let chip = chip
            .tooltip({
                let tip = headline.clone();
                move |_, cx| coqo_ui::widgets::tooltip(tip.clone(), cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if std::mem::take(&mut this.drift_out_closed) {
                        return;
                    }
                    this.drift_open = !this.drift_open;
                    cx.notify();
                }),
            );
        let list = self.drift_open.then(|| {
            let workspace = self.workspace.clone();
            let mut body = div().flex().flex_col().gap(px(4.)).child(
                div()
                    .text_color(if c.differs > 0 {
                        p.sand.hsla()
                    } else if clean {
                        p.sage.hsla()
                    } else {
                        p.text_muted.hsla()
                    })
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if clean || c.unavailable {
                        headline.clone()
                    } else {
                        format!("{headline}. Flagged, not blocked.")
                    }),
            );
            let (facts, weak): (Vec<_>, Vec<_>) = r.items.iter().partition(|i| drift::is_fact(i));
            for (k, item) in facts.into_iter().enumerate() {
                let (ws, it) = (workspace.clone(), item.clone());
                body = body.child(drift::row(
                    ("walkthrough-drift-item", k),
                    item,
                    &agent,
                    cx.listener(move |this, _, window, cx| {
                        this.drift_open = false;
                        drift::open(&ws, &it, window, cx);
                    }),
                    cx,
                ));
            }
            if !weak.is_empty() {
                let open = self.drift_weak_open;
                body = body.child(
                    div()
                        .id("walkthrough-drift-weak")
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
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.drift_weak_open = !this.drift_weak_open;
                            cx.notify();
                        })),
                );
                if open {
                    for (k, item) in weak.into_iter().enumerate() {
                        let (ws, it) = (workspace.clone(), item.clone());
                        body = body.child(drift::row(
                            ("walkthrough-drift-weak-item", k),
                            item,
                            &agent,
                            cx.listener(move |this, _, window, cx| {
                                this.drift_open = false;
                                drift::open(&ws, &it, window, cx);
                            }),
                            cx,
                        ));
                    }
                }
            }
            if !r.uncovered.is_empty() {
                let steps: Vec<String> = r.uncovered.iter().map(|t| t.id().to_owned()).collect();
                body = body.child(
                    div()
                        .id("walkthrough-drift-uncovered")
                        .test_support()
                        .px(px(6.))
                        .text_size(px(12.))
                        .text_color(p.text_subtle.hsla())
                        .child(format!(
                            "{} no walkthrough step covers: {}",
                            count(r.uncovered.len(), "approved step", "approved steps"),
                            steps.join(", ")
                        )),
                );
            }
            let id = r.skeleton.0.clone();
            body = body.child(
                div()
                    .id("walkthrough-drift-open-skeleton")
                    .test_support()
                    .pt(px(4.))
                    .px(px(6.))
                    .text_color(p.blue.hsla())
                    .cursor_pointer()
                    .child(format!("Open the skeleton (r{})", r.revision))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.drift_open = false;
                        window.dispatch_action(Box::new(OpenSkeletonReview { id: id.clone() }), cx);
                    })),
            );
            let card = popup("walkthrough-drift-list", cx)
                .test_support()
                .w(px(460.))
                .max_w_full()
                .px(px(8.))
                .py(px(8.))
                .text_size(m.text_sm)
                .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                    this.drift_open = false;
                    this.drift_out_closed = true;
                    let me = cx.entity();
                    window.defer(cx, move |_, cx| {
                        me.update(cx, |this, _| this.drift_out_closed = false)
                    });
                    cx.notify();
                }))
                .child(body);
            deferred(div().absolute().top_full().right_0().mt(px(4.)).child(card)).with_priority(4)
        });
        Some(
            div()
                .id("walkthrough-drift-group")
                .flex_none()
                .relative()
                .child(chip)
                .children(list)
                .into_any_element(),
        )
    }
}

impl WalkthroughPlayer {
    /// Show `w` without the daemon: tests.
    #[cfg(test)]
    pub fn set_walkthrough(
        &mut self,
        w: coqo_protocol::methods::walkthroughs::Walkthrough,
        window: &mut coqo_ui::gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.loaded(w, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use coqo_protocol::methods::{
        skeletons::DriftReport,
        walkthroughs::{Walkthrough, WalkthroughId},
        workspace::WorkspaceId,
    };
    use coqo_ui::{
        Appearance,
        gpui::{
            AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, Point, WindowBounds,
            WindowOptions, px, size,
        },
        serde_json::{self, json},
        test::{TestAppContext, TestWindowExt as _},
    };

    use super::WalkthroughPlayer;
    use crate::skeleton::drift;

    struct View {
        cx: TestAppContext,
        window: AnyWindowHandle,
        player: Entity<WalkthroughPlayer>,
    }

    impl View {
        fn exists(&mut self, id: impl Into<ElementId>) -> bool {
            let id = id.into();
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    window.try_find(id).is_some()
                })
                .unwrap()
        }

        fn click(&mut self, id: impl Into<ElementId>) {
            let id = id.into();
            self.cx
                .update_window(self.window, |_, window, cx| {
                    window.render_frame(cx);
                    window.click(id, cx)
                })
                .unwrap();
            self.cx.run_until_parked();
        }
    }

    /// A walkthrough without steps, with `drift`.
    fn walkthrough(drift: Option<DriftReport>) -> Walkthrough {
        let mut w: Walkthrough = serde_json::from_value(json!({
            "id": "w-1", "workspace": "ws", "title": "Partial refunds", "summary": "",
            "scope": { "kind": "worktree", "root": 0, "base": "HEAD" },
            "steps": [],
            "createdBy": { "session": "s-1", "agent": "claude-code" },
            "createdAt": 1,
        }))
        .expect("a walkthrough");
        w.drift = drift;
        w
    }

    fn show(drift: Option<DriftReport>) -> View {
        let cx = TestAppContext::single();
        let (window, player) = cx.update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(1440.), px(900.)),
                })),
                ..Default::default()
            };
            coqo_ui::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    WalkthroughPlayer::new(
                        WorkspaceId("ws".into()),
                        WalkthroughId("w-1".into()),
                        None,
                        window,
                        cx,
                    )
                })
            })
            .expect("open window")
        });
        let mut v = View { cx, window, player };
        let w = walkthrough(drift);
        let player = v.player.clone();
        v.cx.update_window(v.window, |_, window, cx| {
            player.update(cx, |p, cx| p.set_walkthrough(w, window, cx))
        })
        .unwrap();
        v.cx.run_until_parked();
        v
    }

    #[test]
    fn the_player_shows_drift_as_a_chip_whose_list_has_each_item_and_the_agents_line() {
        let mut v = show(Some(crate::skeleton::fixture::drift_report()));
        assert!(v.exists("walkthrough-drift"));
        assert!(!v.exists("walkthrough-drift-list"));
        v.click("walkthrough-drift");
        assert!(v.exists("walkthrough-drift-list"));
        // The four facts, then the one that can't be confirmed, folded.
        for k in 0..4usize {
            assert!(v.exists(("walkthrough-drift-item", k)), "{k}");
        }
        assert!(v.exists("walkthrough-drift-weak"));
        assert!(!v.exists(("walkthrough-drift-weak-item", 0usize)));
        v.click("walkthrough-drift-weak");
        assert!(v.exists(("walkthrough-drift-weak-item", 0usize)));
        assert!(v.exists("walkthrough-drift-uncovered"));
        assert!(v.exists("walkthrough-drift-open-skeleton"));
    }

    #[test]
    fn the_player_says_no_drift_plainly_and_nothing_without_an_approved_skeleton() {
        let mut r = crate::skeleton::fixture::drift_report();
        r.items.clear();
        r.uncovered.clear();
        assert_eq!(drift::chip_label(&r.counts()), "No drift");
        let mut v = show(Some(r));
        assert!(v.exists("walkthrough-drift"));
        let mut v = show(None);
        assert!(!v.exists("walkthrough-drift"));
    }
}
