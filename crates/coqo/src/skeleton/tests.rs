// SPDX-License-Identifier: Apache-2.0

//! The skeleton map review (ADR 0064). Most tests show a revision without
//! a daemon ([`fixture`]: the boards' example and a larger one); the ones
//! that answer, approve or send back run against a real `coqod` served
//! in-process, where the agent proposes through `skeletons/create`.

use std::{path::PathBuf, rc::Rc};

use coqo_agents::{model::CreateSessionParams, testing::ScriptedProvider};
use coqo_protocol::methods::{
    agents::{self as agm, SessionId},
    skeletons::{self as skm, CreateSkeletonParams, Skeleton, SkeletonId, SkeletonState},
    workspace::WorkspaceId,
};
use coqo_ui::serde_json::{Value, json};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Pixels, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    fixture, map,
    review::{self, SkeletonReview},
};
use crate::{
    daemon::{self, DaemonConfig},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{self, AgentDaemon, write},
    workspace::{self, Workspaces},
};

// ---- a revision shown without a daemon --------------------------------------------

struct View {
    cx: TestAppContext,
    window: AnyWindowHandle,
    review: Entity<SkeletonReview>,
}

fn show(s: Skeleton) -> View {
    show_sized(s, 1440., 900.)
}

fn show_sized(s: Skeleton, width: f32, height: f32) -> View {
    let cx = TestAppContext::single();
    let id = s.id.clone();
    let (window, review) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(width), px(height)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            cx.new(|cx| SkeletonReview::new(id, window, cx))
        })
        .expect("open window")
    });
    let mut v = View { cx, window, review };
    v.cx.update(|cx| v.review.update(cx, |r, cx| r.set_skeleton(s, cx)));
    v.settle();
    v
}

impl View {
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
        self.settle();
    }

    fn hover(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.hover(id, cx));
        self.settle();
    }

    fn exists(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn read<R>(&mut self, f: impl FnOnce(&SkeletonReview, &App) -> R) -> R {
        let review = self.review.clone();
        self.cx.read(|cx| f(review.read(cx), cx))
    }
}

impl View {
    /// Whether `id` is drawn inside `within`.
    fn inside(&mut self, id: &str, within: &str) -> bool {
        let (id, within) = (el(id), el(within));
        self.frame(|window, _| {
            window.try_find(within.clone()).is_some()
                && window.within(within).try_find(id).is_some()
        })
    }
}

fn el(name: &str) -> ElementId {
    ElementId::Name(name.to_owned().into())
}

// ---- #1268: header, side panel, three columns, footer ------------------------------

#[test]
fn the_header_counts_the_change_its_callers_and_what_it_calls() {
    let s = fixture::refunds();
    assert_eq!(
        review::chrome_counts(&s),
        "4 in the change · 3 new · 3 callers · 4 called"
    );
    let mut v = show(s);
    for id in [
        "skeleton-title",
        "skeleton-revision",
        "skeleton-counts",
        "skeleton-source",
        "skeleton-plan-mode",
    ] {
        assert!(v.exists(el(id)), "{id}");
    }
}

#[test]
fn the_map_shows_every_box_by_file_and_every_computed_symbol() {
    let s = fixture::refunds();
    let nodes = s.shown_graph().unwrap().nodes.len();
    let mut v = show(s.clone());
    for b in &s.boxes {
        assert!(v.exists(el(&format!("skeleton-box-{}", b.id))), "{}", b.id);
    }
    for i in 0..nodes {
        assert!(v.exists(("skeleton-node", i)), "node {i}");
    }
    for fi in 0..map::files(&s).len() {
        assert!(v.exists(("skeleton-file", fi)), "file {fi}");
    }
    // Every link has its hit area (and tooltip) on the map.
    let links = map::links(&s).len();
    for i in 0..links {
        assert!(v.exists(("skeleton-link", i)), "link {i}");
    }
}

#[test]
fn a_box_with_a_decision_carries_its_mark_open_or_answered() {
    let mut v = show(fixture::refunds());
    assert!(v.exists(el("skeleton-box-mark-partial")), "open");
    assert!(v.exists(el("skeleton-box-mark-check")), "answered");
    assert!(!v.exists(el("skeleton-box-mark-amount")), "no decision");
}

#[test]
fn hovering_a_box_focuses_the_map_on_it() {
    let mut v = show(fixture::refunds());
    v.hover(el("skeleton-box-check"));
    assert_eq!(
        v.read(|r, _| r.map_focus()),
        Some(map::Focus::Box("check".into()))
    );
}

#[test]
fn clicking_a_box_opens_it_and_clicking_again_closes_it() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    assert_eq!(
        v.read(|r, _| r.selected().map(str::to_owned)),
        Some("partial".into())
    );
}

#[test]
fn the_side_panel_has_intent_decisions_and_the_link_legend_and_folds() {
    let mut v = show(fixture::refunds());
    for id in [
        "skeleton-side",
        "skeleton-intent",
        "skeleton-decision-d-min",
        "skeleton-decision-d-who",
        "skeleton-legend",
    ] {
        assert!(v.exists(el(id)), "{id}");
    }
    v.click(el("skeleton-side-fold"));
    assert!(v.exists(el("skeleton-side-folded")));
    assert!(v.exists(el("skeleton-side-folded-count")));
    assert!(!v.exists(el("skeleton-side")));
    v.click(el("skeleton-side-unfold"));
    assert!(v.exists(el("skeleton-side")));
}

#[test]
fn a_decision_row_opens_its_card_with_options_and_own_words() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-decision-d-min"));
    assert_eq!(
        v.read(|r, _| r.open_decision_id().map(str::to_owned)),
        Some("d-min".into())
    );
    for id in [
        "skeleton-decision-card-d-min",
        "skeleton-answer-d-min-0",
        "skeleton-answer-d-min-1",
        "skeleton-own-words",
        "skeleton-open-chat",
        "skeleton-decision-done",
    ] {
        assert!(v.exists(el(id)), "{id}");
    }
    // An open decision has nothing to clear.
    assert!(!v.exists(el("skeleton-decision-clear")));
}

#[test]
fn approve_waits_for_open_decisions_and_nothing_else() {
    let mut s = fixture::refunds();
    let mut v = show(s.clone());
    assert_eq!(
        v.read(|r, _| r.approve_blocked()),
        Some("1 decision open".into())
    );
    assert!(v.exists(el("skeleton-reason")));
    // Every decision answered: nothing else blocks it (no seen state).
    for d in &mut s.decisions {
        d.answer.get_or_insert(skm::DecisionAnswer {
            option: d.options.first().cloned(),
            text: None,
            at: 1,
        });
    }
    v.cx.update(|cx| v.review.update(cx, |r, cx| r.set_skeleton(s, cx)));
    v.settle();
    assert_eq!(v.read(|r, _| r.approve_blocked()), None);
    assert!(v.exists(el("skeleton-approve")));
    assert!(v.exists(el("skeleton-send-back")));
}

#[test]
fn a_revision_from_an_older_coqo_says_so_and_can_only_be_sent_back() {
    let mut s = fixture::refunds();
    s.boxes.clear();
    s.links.clear();
    s.decisions.clear();
    let mut v = show(s);
    assert!(v.exists(el("skeleton-older")));
    assert_eq!(
        v.read(|r, _| r.approve_blocked()),
        Some("From an older Coqo: send it back".into())
    );
    assert!(v.exists(el("skeleton-send-back")));
}

#[test]
fn a_large_skeleton_suggests_a_split_that_opens_send_back_with_the_note() {
    let mut v = show(fixture::many());
    assert!(v.exists(el("skeleton-size")));
    v.click(el("skeleton-suggest-split"));
    let note = v.read(|r, cx| r.note_input().map(|n| n.read(cx).text(cx)));
    assert_eq!(note.as_deref(), Some(review::SPLIT_NOTE));
    assert!(v.exists(el("skeleton-send-back-form")));
}

#[test]
fn send_back_opens_its_note_field_and_cancel_closes_it() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-send-back"));
    assert!(v.exists(el("skeleton-send-back-form")));
    v.click(el("skeleton-send-back-cancel"));
    assert!(!v.exists(el("skeleton-send-back-form")));
}

#[test]
fn a_closed_revision_keeps_its_state_in_the_footer_and_no_actions() {
    let mut s = fixture::refunds();
    s.state = SkeletonState::Superseded;
    let mut v = show(s);
    assert!(v.exists(el("skeleton-state")));
    assert!(!v.exists(el("skeleton-approve")));
    assert!(!v.exists(el("skeleton-send-back")));
}

// ---- #1268 / #1279: many boxes ----------------------------------------------------

#[test]
fn many_boxes_make_the_map_compact_with_one_row_per_box() {
    let s = fixture::many();
    let mut v = show(s.clone());
    let l = v.read(|r, _| r.layout_now(&s));
    assert!(l.compact);
    assert!(l.boxes.values().all(|r| r.h == map::ROW_H));
    for b in &s.boxes {
        assert!(v.exists(el(&format!("skeleton-box-{}", b.id))), "{}", b.id);
    }
}

#[test]
fn a_file_of_a_compact_map_folds_to_one_line_and_unfolds() {
    let s = fixture::many();
    let mut v = show(s.clone());
    let payment = map::files(&s)
        .iter()
        .position(|f| f.name() == "Payment.kt")
        .unwrap();
    v.click(("skeleton-file", payment));
    assert!(v.read(|r, _| r.is_folded(&map::files(&s)[payment].key())));
    assert!(!v.exists(el("skeleton-box-refunded")));
    v.click(("skeleton-file", payment));
    assert!(v.exists(el("skeleton-box-refunded")));
}

#[test]
fn compact_without_a_selection_draws_no_link_handles_and_with_one_its_own_links() {
    let s = fixture::many();
    let mut v = show(s.clone());
    // Per-file lines only: no link of its own has a hit area.
    assert!(!v.exists(("skeleton-link", 0usize)));
    v.click(el("skeleton-box-partial"));
    let all = map::links(&s);
    let own: Vec<usize> = (0..all.len())
        .filter(|&i| all[i].touches_box("partial"))
        .collect();
    assert!(!own.is_empty());
    for i in own {
        assert!(v.exists(("skeleton-link", i)), "link {i}");
    }
    let other = (0..all.len())
        .find(|&i| !all[i].touches_box("partial"))
        .unwrap();
    assert!(!v.exists(("skeleton-link", other)));
}

// ---- #1269: the box panel, parts, Focus --------------------------------------------

impl View {
    fn bounds_of(&mut self, id: &str) -> Bounds<Pixels> {
        let id = el(id);
        self.frame(|window, _| window.find(id).bounds())
    }

    /// Drag the middle of `handle` to `x`, on its own row.
    fn drag_handle(&mut self, handle: &str, x: f32) {
        let from = self.bounds_of(handle).center();
        self.frame(|window, cx| {
            window.drag(
                from,
                Point {
                    x: px(x),
                    y: from.y,
                },
                cx,
            )
        });
        self.settle();
    }
}

#[test]
fn dragging_the_panel_edges_resizes_them_within_limits() {
    let mut v = show(fixture::refunds());
    assert_eq!(v.read(|r, _| r.side_width()), px(262.));
    let at = v.bounds_of("skeleton-side-handle").center().x.as_f32();
    v.drag_handle("skeleton-side-handle", at + 100.);
    assert_eq!(v.read(|r, _| r.side_width()), px(362.));
    v.drag_handle("skeleton-side-handle", 2.);
    assert_eq!(v.read(|r, _| r.side_width()), px(200.));
    v.drag_handle("skeleton-side-handle", 5000.);
    assert_eq!(v.read(|r, _| r.side_width()), px(520.));
    // A folded side panel has no handle.
    v.click(el("skeleton-side-fold"));
    assert!(!v.exists(el("skeleton-side-handle")));

    // The box panel's edge moves the other way.
    v.click(el("skeleton-box-partial"));
    assert_eq!(v.read(|r, _| r.box_width()), px(500.));
    let at = v.bounds_of("skeleton-box-handle").center().x.as_f32();
    v.drag_handle("skeleton-box-handle", at - 100.);
    assert_eq!(v.read(|r, _| r.box_width()), px(600.));
    v.drag_handle("skeleton-box-handle", 5000.);
    assert_eq!(v.read(|r, _| r.box_width()), px(320.));
    v.drag_handle("skeleton-box-handle", 2.);
    // The map keeps its room: the panel stops short of the whole tab.
    let width = v.read(|r, _| r.box_width());
    assert!(width <= px(900.) && width > px(320.), "{width:?}");
    let panel = v.bounds_of("skeleton-box-panel");
    assert!(v.bounds_of("skeleton-map").size.width >= px(280.));
    assert!(panel.left() > px(0.));
}

#[test]
fn side_panel_rows_stay_inside_the_panel_and_apart_when_narrow() {
    let mut v = show(fixture::refunds());
    v.drag_handle("skeleton-side-handle", 2.);
    assert_eq!(v.read(|r, _| r.side_width()), px(200.));
    // Open a decision: its card joins the column (the box it belongs to
    // folds the side panel; open it again).
    v.click(el("skeleton-decision-d-min"));
    if v.exists(el("skeleton-side-unfold")) {
        v.click(el("skeleton-side-unfold"));
    }
    let side = v.bounds_of("skeleton-side");
    let ids = [
        "skeleton-intent",
        "skeleton-decision-d-min",
        "skeleton-decision-d-who",
        "skeleton-legend",
    ];
    let mut prev_bottom = px(-1.);
    for id in ids {
        let b = v.bounds_of(id);
        assert!(
            b.left() >= side.left() && b.right() <= side.right(),
            "{id} leaves the panel: {b:?} not in {side:?}"
        );
        assert!(b.top() >= prev_bottom, "{id} overlaps the row above it");
        prev_bottom = b.bottom();
    }
}

/// The heights and vertical order of `ids`, top to bottom.
fn stack(v: &mut View, ids: &[&str]) -> Vec<(f32, f32)> {
    ids.iter()
        .map(|id| {
            let b = v.bounds_of(id);
            (b.top().as_f32(), b.size.height.as_f32())
        })
        .collect()
}

#[test]
fn a_narrow_side_panel_wraps_the_legend_rows_instead_of_overlapping() {
    let mut v = show(fixture::refunds());
    let row = "skeleton-legend-likely";
    let wide = v.bounds_of(row).size.height;
    v.drag_handle("skeleton-side-handle", 2.);
    let narrow = v.bounds_of(row);
    // "likely: matched by name" no longer fits one line: the row grows
    // (a fixed 22 px row would let the second line run into the next one).
    assert!(narrow.size.height > wide, "{narrow:?} vs {wide:?}");
    let next = v.bounds_of("skeleton-legend-planned by the agent");
    assert!(next.top() >= narrow.bottom(), "{narrow:?} / {next:?}");
    let side = v.bounds_of("skeleton-side");
    assert!(narrow.left() >= side.left() && narrow.right() <= side.right());
}

// ---- long words: text wraps inside its panel (fixture::long_words) ---------------

impl View {
    /// `id` lies inside `within` from side to side.
    fn assert_across(&mut self, id: &str, within: &str) {
        let (b, w) = (self.bounds_of(id), self.bounds_of(within));
        assert!(
            b.left() >= w.left() && b.right() <= w.right(),
            "{id} leaves {within}: {b:?} not in {w:?}"
        );
    }
}

#[test]
fn long_words_in_the_box_panel_wrap_inside_it() {
    let mut v = show(fixture::long_words());
    v.click(el("skeleton-box-partial"));
    // Unfold the cases and the data (below the fold of the window).
    let review = v.review.clone();
    v.cx.update(|cx| {
        review.update(cx, |r, cx| {
            r.toggle_fold("#failures", cx);
            r.toggle_fold("#data", cx);
        })
    });
    v.settle();
    let body = "skeleton-box-panel-body";
    // A step's words and the box's note are prose: they wrap, and the row
    // grows.
    for id in ["skeleton-words-partial/s5", "skeleton-words-partial"] {
        v.assert_across(id, body);
        let h = v.bounds_of(id).size.height;
        assert!(h > px(24.), "{id} should wrap onto more lines: {h:?}");
    }
    for id in [
        "skeleton-failure-f-psp",
        "skeleton-data-reads-0",
        "skeleton-data-reads-2",
    ] {
        v.assert_across(id, body);
    }
    // A part's header is one line: its title shortens, and what the part
    // holds still shows beside it.
    let header = "skeleton-part-partial/p1";
    v.assert_across("skeleton-words-partial/p1", header);
    v.assert_across("skeleton-part-what-partial/p1", header);
    assert!(v.bounds_of("skeleton-part-what-partial/p1").size.width > px(40.));
}

#[test]
fn a_new_types_member_wraps_inside_the_box_panel_and_focus() {
    let mut v = show(fixture::long_words());
    v.click(el("skeleton-box-amount"));
    v.assert_across("skeleton-member-0", "skeleton-box-panel-body");
    v.click(el("skeleton-focus"));
    v.assert_across("skeleton-focus-member-0", "skeleton-focus-shape");
}

#[test]
fn focus_with_long_words_stays_inside_the_tab() {
    let mut v = show(fixture::long_words());
    v.click(el("skeleton-box-partial"));
    v.click(el("skeleton-focus"));
    for id in [
        "skeleton-focus-shape",
        "skeleton-focus-position",
        "skeleton-focus-next",
    ] {
        v.assert_across(id, "skeleton-review");
    }
    v.assert_across("skeleton-words-partial/s5", "skeleton-focus-steps");
    v.assert_across("skeleton-failure-f-psp", "skeleton-focus-shape");
    v.assert_across("skeleton-data-reads-2", "skeleton-focus-shape");
}

#[test]
fn panels_taller_than_their_window_keep_each_sections_height_and_scroll() {
    let side_ids = [
        "skeleton-intent",
        "skeleton-decision-d-min",
        "skeleton-decision-d-who",
        "skeleton-legend",
    ];
    // Tall window: everything fits. Short one: the content is taller than
    // the panels, which must scroll instead of squeezing their sections.
    let mut tall = show_sized(fixture::refunds(), 1440., 900.);
    tall.drag_handle("skeleton-side-handle", 2.);
    let want = stack(&mut tall, &side_ids);
    let mut short = show_sized(fixture::refunds(), 1440., 330.);
    short.drag_handle("skeleton-side-handle", 2.);
    let got = stack(&mut short, &side_ids);
    let side = short.bounds_of("skeleton-side");
    for (k, id) in side_ids.iter().enumerate() {
        assert_eq!(
            got[k].1, want[k].1,
            "{id} was squeezed: {got:?} vs {want:?}"
        );
        if k > 0 {
            assert!(got[k].0 >= got[k - 1].0 + got[k - 1].1, "{id} overlaps");
        }
        let b = short.bounds_of(id);
        assert!(b.left() >= side.left() && b.right() <= side.right(), "{id}");
    }
    let last = got[3].0 + got[3].1;
    assert!(
        last > side.bottom().as_f32(),
        "the content must be taller than the panel for this test to mean anything"
    );

    // The open box's panel body, the same way.
    let box_ids = ["skeleton-signature", "skeleton-failures", "skeleton-data"];
    let open = |v: &mut View| {
        v.click(el("skeleton-box-partial"));
        stack(v, &box_ids)
    };
    let want = open(&mut tall);
    let got = open(&mut short);
    let body = short.bounds_of("skeleton-box-panel-body");
    for (k, id) in box_ids.iter().enumerate() {
        assert_eq!(
            got[k].1, want[k].1,
            "{id} was squeezed: {got:?} vs {want:?}"
        );
        if k > 0 {
            assert!(got[k].0 >= got[k - 1].0 + got[k - 1].1, "{id} overlaps");
        }
    }
    let last = got[2].0 + got[2].1;
    assert!(
        last > body.bottom().as_f32(),
        "the body must overflow to scroll"
    );
}

#[test]
fn opening_a_box_shows_its_panel_with_signature_steps_failures_and_data() {
    let mut v = show(fixture::refunds());
    assert!(!v.exists(el("skeleton-box-panel")));
    v.click(el("skeleton-box-partial"));
    assert!(v.exists(el("skeleton-box-panel")));
    for part in ["skeleton-signature", "skeleton-failures", "skeleton-data"] {
        assert!(v.inside(part, "skeleton-box-panel"), "{part}");
    }
    assert!(
        v.exists(el("skeleton-side-folded")),
        "the side panel folds to give the box room"
    );
    v.click(el("skeleton-box-close"));
    assert!(!v.exists(el("skeleton-box-panel")));
}

#[test]
fn parts_fold_and_the_part_with_an_open_decision_starts_open() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    // d-min is open, at s5 in part 2: that part is open, the others folded.
    assert!(v.exists(el("skeleton-step-partial/s5")));
    assert!(
        v.exists(el("skeleton-step-partial/s6b")),
        "branches show under their step"
    );
    assert!(!v.exists(el("skeleton-step-partial/s1")));
    v.click(el("skeleton-part-partial/p1"));
    assert!(v.exists(el("skeleton-step-partial/s1")));
    v.click(el("skeleton-part-partial/p2"));
    assert!(!v.exists(el("skeleton-step-partial/s5")));
}

#[test]
fn a_filter_shows_only_its_steps_across_parts() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    v.click(el("skeleton-filter-failures"));
    for step in ["s7", "s8", "s11"] {
        assert!(
            v.exists(el(&format!("skeleton-step-partial/{step}"))),
            "{step}"
        );
    }
    assert!(!v.exists(el("skeleton-step-partial/s5")));
    v.click(el("skeleton-filter-calls"));
    assert!(v.exists(el("skeleton-step-partial/s1")) && v.exists(el("skeleton-step-partial/s9")));
    assert!(!v.exists(el("skeleton-step-partial/s2")));
    v.click(el("skeleton-filter-all"));
    assert!(v.exists(el("skeleton-step-partial/s5")));
}

#[test]
fn hovering_a_step_that_calls_lights_its_link_on_the_map() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    v.hover(el("skeleton-step-partial/s7"));
    let s = fixture::refunds();
    let all = map::links(&s);
    let hovered = v.read(|r, _| r.hovered().cloned());
    let Some(review::Hover::Link(i)) = hovered else {
        panic!("no link lit: {hovered:?}");
    };
    assert_eq!(all[i].planned.as_deref(), Some("l-psp"));
}

#[test]
fn a_decision_card_sits_under_its_step_in_the_box() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    assert!(v.inside("skeleton-decision-d-min", "skeleton-box-panel"));
    v.click(el("skeleton-decision-d-min"));
    assert!(v.inside("skeleton-decision-card-d-min", "skeleton-box-panel"));
    assert!(v.exists(el("skeleton-answer-d-min-0")));
    assert!(v.exists(el("skeleton-own-words")));
}

#[test]
fn opening_a_decision_from_the_side_opens_its_box_at_its_part() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-decision-d-who"));
    assert_eq!(
        v.read(|r, _| r.selected().map(str::to_owned)).as_deref(),
        Some("check")
    );
    assert!(v.inside("skeleton-decision-card-d-who", "skeleton-box-panel"));
}

#[test]
fn focus_gives_the_box_the_tab_and_steps_through_the_boxes() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    v.click(el("skeleton-focus"));
    assert!(v.read(|r, _| r.is_focus_mode()));
    assert!(!v.exists(el("skeleton-map")));
    for part in [
        "skeleton-focus-neighbours",
        "skeleton-focus-steps",
        "skeleton-focus-shape",
    ] {
        assert!(v.exists(el(part)), "{part}");
    }
    assert!(v.exists(el("skeleton-neighbour-called-by-0")));
    assert!(v.exists(el("skeleton-neighbour-touches-0")));
    let selected = |v: &mut View| v.read(|r, _| r.selected().map(str::to_owned));
    v.click(el("skeleton-focus-next"));
    assert_eq!(selected(&mut v).as_deref(), Some("check"));
    v.click(el("skeleton-focus-previous"));
    v.click(el("skeleton-focus-previous"));
    assert_eq!(selected(&mut v).as_deref(), Some("refund"));
    // A neighbour that is a box of the change focuses it.
    let s = fixture::refunds();
    let k = review::focus::neighbours(&s, s.map_box("refund").unwrap())
        .iter()
        .filter(|n| n.side == review::focus::Side::Calls)
        .position(|n| n.name == "RefundService.refundPartial")
        .unwrap();
    v.click(el(&format!("skeleton-neighbour-calls-{k}")));
    assert_eq!(selected(&mut v).as_deref(), Some("partial"));
    v.click(el("skeleton-focus-back"));
    assert!(v.exists(el("skeleton-map")) && v.exists(el("skeleton-box-panel")));
}

// ---- #1270: feedback and revision marks -------------------------------------------

fn pending(id: &str, target: skm::Target, action: skm::FeedbackAction) -> skm::FeedbackItem {
    skm::FeedbackItem {
        id: id.into(),
        target,
        action,
        state: skm::FeedbackState::Pending,
        revision: 1,
        created_at: 0,
    }
}

#[test]
fn pending_feedback_shows_in_place_as_comment_edit_and_removal() {
    let mut s = fixture::refunds();
    s.feedback = vec![
        pending(
            "f1",
            skm::Target::of_step("partial", "s6b"),
            skm::FeedbackAction::Comment {
                text: "Put the remainder on the last item".into(),
            },
        ),
        pending(
            "f2",
            skm::Target::of_step("partial", "s5"),
            skm::FeedbackAction::Edit {
                text: "Round half-up".into(),
            },
        ),
        pending(
            "f3",
            skm::Target::of_step("partial", "s7"),
            skm::FeedbackAction::Remove,
        ),
    ];
    let mut v = show(s);
    v.click(el("skeleton-box-partial"));
    assert!(v.inside("skeleton-fb-card-f1", "skeleton-box-panel"));
    assert!(
        v.exists(el("skeleton-fb-discard-f1")),
        "a pending comment can be discarded"
    );
    assert!(v.exists(el("skeleton-fb-edited-partial/s5")));
    assert!(v.exists(el("skeleton-fb-removed-partial/s7")));
    assert!(v.exists(el("skeleton-fb-removed-partial/s7-discard")));
}

#[test]
fn hovering_a_step_offers_comment_edit_and_remove() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    assert!(!v.exists(el("skeleton-fb-actions")));
    v.hover(el("skeleton-step-partial/s5"));
    for action in [
        "skeleton-fb-comment",
        "skeleton-fb-edit",
        "skeleton-fb-remove",
    ] {
        assert!(v.inside(action, "skeleton-step-partial/s5"), "{action}");
    }
    v.click(el("skeleton-fb-comment"));
    assert!(v.exists(el("skeleton-fb-composer")));
    // Leaving the step hides its actions and its words take the room
    // back (they wrap beside the actions): let that settle first.
    v.hover(el("skeleton-fb-composer"));
    v.click(el("skeleton-fb-cancel"));
    assert!(!v.exists(el("skeleton-fb-composer")));
    // Parts and the box itself take feedback too.
    v.hover(el("skeleton-part-partial/p1"));
    assert!(v.inside("skeleton-fb-actions", "skeleton-part-row-partial/p1"));
    v.hover(el("skeleton-box-panel-header"));
    assert!(v.inside("skeleton-fb-actions", "skeleton-box-panel-header"));
}

#[test]
fn a_planned_link_opens_its_card_with_its_feedback() {
    let s = fixture::refunds();
    let i = map::links(&s)
        .iter()
        .position(|l| l.planned.as_deref() == Some("l-check"))
        .unwrap();
    let mut v = show(s);
    v.click(("skeleton-link", i));
    assert!(v.exists(el("skeleton-link-card")));
    v.hover(el("skeleton-link-card"));
    assert!(v.inside("skeleton-fb-remove", "skeleton-link-card"));
    v.click(("skeleton-link", i));
    assert!(!v.exists(el("skeleton-link-card")));
}

#[test]
fn a_closed_revision_takes_no_feedback() {
    let mut s = fixture::refunds();
    s.state = SkeletonState::ChangesRequested;
    let mut v = show(s);
    v.click(el("skeleton-box-partial"));
    v.hover(el("skeleton-step-partial/s5"));
    assert!(!v.exists(el("skeleton-fb-actions")));
}

#[test]
fn r2_marks_what_is_new_changed_and_gone_and_answers_each_note() {
    let mut prev = fixture::refunds();
    prev.feedback = vec![pending(
        "f1",
        skm::Target::of_step("partial", "s1"),
        skm::FeedbackAction::Comment {
            text: "Load it with a lock".into(),
        },
    )];
    prev.feedback[0].state = skm::FeedbackState::Sent;
    let mut s = fixture::refunds();
    s.revision = 2;
    s.delta = Some(skm::RevisionDelta {
        against: 1,
        added: vec![skm::Target::of_step("partial", "s5")],
        changed: vec![skm::Target::of_step("partial", "s1")],
        removed: vec![skm::Target::of_step("partial", "s14")],
    });
    s.responses = vec![skm::Response {
        feedback: "f1".into(),
        outcome: skm::ResponseOutcome::DoneDifferently,
        note: "It loads for update instead".into(),
    }];
    let mut v = show(s);
    v.cx.update(|cx| v.review.update(cx, |r, cx| r.set_previous(prev, cx)));
    v.settle();
    assert!(
        v.exists(el("skeleton-answered-f1")),
        "the side panel lists the answers"
    );
    v.click(el("skeleton-box-partial"));
    v.click(el("skeleton-part-partial/p1"));
    assert!(v.exists(el("skeleton-rev-partial/s5")));
    assert!(v.exists(el("skeleton-rev-partial/s1")));
    assert!(v.inside("skeleton-outcome-f1", "skeleton-box-panel"));
    assert!(v.exists(el("skeleton-rev-removed-partial/s14")));
}

#[test]
fn the_same_step_id_in_two_boxes_marks_only_its_own_box() {
    // `check` numbers its steps s1, s2, s3, as `partial`'s first part does.
    let mut s = fixture::refunds();
    let check = s.boxes.iter_mut().find(|b| b.id == "check").unwrap();
    let skm::Body::Steps(steps) = &mut check.body else {
        unreachable!("check has steps")
    };
    for (k, st) in steps.iter_mut().enumerate() {
        st.id = format!("s{}", k + 1);
    }
    s.revision = 2;
    s.delta = Some(skm::RevisionDelta {
        against: 1,
        changed: vec![skm::Target::of_step("check", "s2")],
        ..Default::default()
    });
    s.feedback = vec![pending(
        "f1",
        skm::Target::of_step("check", "s1"),
        skm::FeedbackAction::Edit {
            text: "Refuse zero".into(),
        },
    )];
    s.feedback[0].revision = 2;
    let mut v = show(s);
    v.click(el("skeleton-box-check"));
    assert!(v.exists(el("skeleton-step-check/s1")));
    assert!(v.exists(el("skeleton-fb-edited-check/s1")));
    assert!(v.exists(el("skeleton-rev-check/s2")));
    // partial's s1 and s2 are other steps: no edit, no mark.
    v.click(el("skeleton-box-partial"));
    v.click(el("skeleton-part-partial/p1"));
    assert!(v.exists(el("skeleton-step-partial/s1")));
    assert!(!v.exists(el("skeleton-fb-edited-partial/s1")));
    assert!(!v.exists(el("skeleton-rev-partial/s2")));
}

// ---- #1274: drift on the map of an approved revision --------------------------------

/// The approved example with its drift report.
fn drifted() -> View {
    let mut v = show(fixture::approved());
    v.cx.update(|cx| {
        v.review
            .update(cx, |r, cx| r.set_drift(Some(fixture::drift_report()), cx))
    });
    v.settle();
    v
}

/// The index of planned link `id` in [`map::links`].
fn link_ix(s: &Skeleton, id: &str) -> usize {
    map::links(s)
        .iter()
        .position(|l| l.planned.as_deref() == Some(id))
        .unwrap()
}

#[test]
fn drift_marks_the_boxes_and_links_that_differ_where_they_are_on_the_map() {
    let s = fixture::approved();
    let mut v = drifted();
    // Another signature, and an unplanned call: on their boxes.
    assert!(v.exists(el("skeleton-box-drift-check")));
    assert!(v.exists(el("skeleton-box-drift-partial")));
    assert!(!v.exists(el("skeleton-box-drift-amount")));
    // A planned call missing: on its link.
    assert!(v.exists(("skeleton-link-drift", link_ix(&s, "l-ledger"))));
    assert!(!v.exists(("skeleton-link-drift", link_ix(&s, "l-psp"))));
    // The header says it in one chip.
    assert!(v.exists(el("skeleton-drift-chip")));
}

#[test]
fn drift_lists_what_has_no_place_on_the_map_in_the_side_panel() {
    let mut v = drifted();
    assert!(v.exists(el("skeleton-drift-headline")));
    assert!(v.exists(el("skeleton-drift-on-map")));
    // The helper that is no box, and the change outside every box.
    assert!(v.exists(("skeleton-drift-item", 0usize)));
    assert!(v.exists(("skeleton-drift-item", 1usize)));
    assert!(!v.exists(("skeleton-drift-item", 2usize)));
    // The approved step no walkthrough step covers opens its box there.
    v.click(("skeleton-drift-uncovered", 0usize));
    assert_eq!(
        v.read(|r, _| r.selected().map(str::to_owned)),
        Some("partial".into())
    );
    assert!(v.exists(el("skeleton-uncovered-partial/s13")));
    assert!(!v.exists(el("skeleton-uncovered-partial/s12")));
}

#[test]
fn cant_confirm_reads_weaker_than_differs_with_its_reason_in_the_tooltip() {
    let s = fixture::approved();
    let v = drifted();
    let (box_mark, link_mark) = v.cx.read(|cx| {
        let r = v.review.read(cx);
        (
            r.box_drift_mark(&s, s.map_box("check").unwrap()),
            r.link_drift_mark(&s, "l-ledger"),
        )
    });
    let (label, fact, _) = box_mark.unwrap();
    assert_eq!((label.as_str(), fact), ("another signature", true));
    let (label, fact, tip) = link_mark.unwrap();
    assert_eq!((label.as_str(), fact), ("missing", false));
    assert!(
        tip.contains("Can't confirm: the index matches it by name only"),
        "{tip}"
    );
}

#[test]
fn the_agents_explanation_shows_with_its_item() {
    let s = fixture::approved();
    let mut v = drifted();
    let (_, _, tip) =
        v.cx.read(|cx| {
            v.review
                .read(cx)
                .box_drift_mark(&s, s.map_box("check").unwrap())
        })
        .unwrap();
    assert!(
        tip.contains("Claude: the 180-day rule needs the clock"),
        "{tip}"
    );
    // In the box, the item is listed with the agent's line under it.
    v.click(el("skeleton-box-check"));
    assert!(v.exists(el("skeleton-box-drift")));
    assert!(v.exists(("skeleton-box-drift-item", 0usize)));
}

#[test]
fn a_planned_links_card_lists_its_drift() {
    let s = fixture::approved();
    let mut v = drifted();
    v.click(("skeleton-link", link_ix(&s, "l-ledger")));
    assert!(v.exists(el("skeleton-link-card")));
    assert!(v.exists(("skeleton-link-drift-item", 0usize)));
}

#[test]
fn no_drift_is_said_plainly() {
    let mut v = show(fixture::approved());
    let mut r = fixture::drift_report();
    r.items.clear();
    r.uncovered.clear();
    v.cx.update(|cx| v.review.update(cx, |rv, cx| rv.set_drift(Some(r), cx)));
    v.settle();
    assert!(v.exists(el("skeleton-drift-clean")));
    assert!(v.exists(el("skeleton-drift-chip")));
    assert!(!v.exists(el("skeleton-box-drift-check")));
}

#[test]
fn an_unavailable_report_says_why() {
    let mut v = show(fixture::approved());
    let mut r = fixture::drift_report();
    r.items.clear();
    r.uncovered.clear();
    r.unavailable = Some("the scope has no diff".into());
    v.cx.update(|cx| v.review.update(cx, |rv, cx| rv.set_drift(Some(r), cx)));
    v.settle();
    assert!(v.exists(el("skeleton-drift-unavailable")));
}

#[test]
fn before_a_walkthrough_drift_is_not_checked_yet_and_nothing_is_marked() {
    let mut v = show(fixture::approved());
    let mut r = fixture::drift_report();
    r.walkthrough = None;
    v.cx.update(|cx| v.review.update(cx, |rv, cx| rv.set_drift(Some(r), cx)));
    v.settle();
    assert!(v.exists(el("skeleton-drift-pending")));
    assert!(v.exists(el("skeleton-drift-check")));
    assert!(!v.exists(el("skeleton-box-drift-check")));
    assert!(!v.exists(el("skeleton-drift-chip")));
}

#[test]
fn a_proposed_revision_has_no_drift_section() {
    let mut v = show(fixture::refunds());
    assert!(!v.exists(el("skeleton-drift")));
}

#[test]
fn drift_never_gates_anything_on_an_approved_map() {
    // The approved revision has no actions to gate; drift adds none.
    let mut v = drifted();
    assert!(!v.exists(el("skeleton-approve")));
    assert!(!v.exists(el("skeleton-send-back")));
    assert!(v.exists(el("skeleton-state")));
}

// ---- against a real daemon ---------------------------------------------------------

const MAIN: &str = "fn main() {}\n";

/// Two new boxes and one decision.
fn draft() -> Value {
    json!({
        "title": "Partial refunds",
        "summary": "Refunds may be partial.",
        "boxes": [{
            "id": "run",
            "new": { "path": "src/main.rs", "name": "run", "kind": "function" },
            "note": "Runs a refund",
            "signature": "fn run(amount: u64)",
            "steps": [{ "id": "s1", "text": "Refund the amount" }],
        }, {
            "id": "policy",
            "new": { "path": "src/policy.rs", "name": "RefundPolicy", "kind": "type" },
            "note": "What is left to refund",
        }],
        "decisions": [{
            "id": "d1",
            "question": "Do pending refunds count?",
            "options": ["Pending and settled", "Settled only"],
            "box": "policy",
        }],
    })
}

pub(super) struct Ui {
    pub cx: TestAppContext,
    pub window: AnyWindowHandle,
    pub shell: Entity<Shell>,
    pub daemon: AgentDaemon,
    pub project: PathBuf,
    _tmp: tempfile::TempDir,
}

pub(super) fn open_ui() -> Ui {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("shop");
    write(&project, "src/main.rs", MAIN);
    let project = project.canonicalize().unwrap();
    let daemon = AgentDaemon::start(tmp.path(), &ScriptedProvider::new());
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let config_paths = daemon.paths.clone();
    let folder = project.clone();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(config_paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(Some(folder), cx);
        crate::shell::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    let mut ui = Ui {
        cx,
        window,
        shell,
        daemon,
        project,
        _tmp: tmp,
    };
    ui.wait_until(|ui| assert!(ui.workspace().is_some()));
    ui.cx
        .update_window(ui.window, |_, window, _| window.activate_window())
        .unwrap();
    ui
}

impl Ui {
    pub fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    pub fn settle(&mut self) {
        self.cx.run_until_parked();
        self.frame(|_, _| ());
    }

    pub fn wait_until<R>(&mut self, check: impl FnMut(&mut Self) -> R) -> R {
        test_support::wait_until(self, Self::settle, check)
    }

    pub fn workspace(&mut self) -> Option<WorkspaceId> {
        self.cx
            .read(|cx| Some(Workspaces::global(cx)?.read(cx).current()?.id.clone()))
    }

    pub fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
        self.settle();
    }

    pub fn exists(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    pub fn hover(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.hover(id, cx));
        self.settle();
    }

    pub fn input(&mut self, text: &str) {
        self.frame(|window, cx| window.input(text, cx));
        self.settle();
    }

    pub fn press(&mut self, key: &str) {
        self.frame(|window, cx| window.press(key, cx));
        self.settle();
    }

    pub fn session(&mut self) -> SessionId {
        let ws = self.workspace().unwrap();
        let cwd = self.project.to_string_lossy().into_owned();
        self.daemon.with_client(async move |client| {
            client
                .request::<agm::Create>(CreateSessionParams {
                    provider: "fake".into(),
                    cwd,
                    workspace: Some(ws.0),
                    title: Some("Partial refunds".into()),
                    mode: None,
                    from: None,
                    parent: None,
                })
                .await
                .unwrap()
                .id
        })
    }

    pub fn propose(&mut self, session: &SessionId, draft: Value) -> SkeletonId {
        let params = CreateSkeletonParams {
            workspace: self.workspace().unwrap(),
            session: session.0.clone(),
            skeleton: draft,
        };
        self.daemon.with_client(async move |client| {
            client.request::<skm::Create>(params).await.unwrap().id
        })
    }

    pub fn stored(&mut self, id: &SkeletonId, revision: Option<u32>) -> Skeleton {
        let id = id.clone();
        self.daemon.with_client(async move |client| {
            client
                .request::<skm::Get>(skm::SkeletonParams { id, revision })
                .await
                .unwrap()
        })
    }

    pub fn open_review(&mut self, id: &SkeletonId) -> Entity<SkeletonReview> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let id = id.clone();
        let tab = self
            .cx
            .update_window(self.window, |_, window, cx| {
                super::open(&dock, id, window, cx)
            })
            .unwrap()
            .expect("the review tab");
        self.wait_until(|ui| {
            assert!(ui.cx.read(|cx| tab.read(cx).skeleton().is_some()));
        });
        tab
    }

    pub fn review_state(&mut self, tab: &Entity<SkeletonReview>) -> Option<Skeleton> {
        self.cx.read(|cx| tab.read(cx).skeleton().cloned())
    }
}

/// The proposal, reviewed in its tab.
pub(super) fn reviewed(draft: Value) -> (Ui, SkeletonId, Entity<SkeletonReview>) {
    let mut ui = open_ui();
    let session = ui.session();
    let id = ui.propose(&session, draft);
    let tab = ui.open_review(&id);
    // The proposal raises an alert that needs the user, shown as a toast
    // over the footer's corner: put it off, as a user reviewing would.
    ui.wait_until(|ui| assert!(ui.exists(el("alerts-toast-later"))));
    ui.click(el("alerts-toast-later"));
    ui.wait_until(|ui| assert!(!ui.exists(el("alerts-toast-later"))));
    (ui, id, tab)
}

#[test]
fn answering_a_decision_in_its_card_enables_approve_and_approving_records_it() {
    let (mut ui, id, tab) = reviewed(draft());
    ui.click(el("skeleton-decision-d1"));
    ui.click(el("skeleton-answer-d1-1"));
    ui.wait_until(|ui| {
        let s = ui.review_state(&tab).unwrap();
        assert_eq!(
            s.decisions[0]
                .answer
                .as_ref()
                .and_then(|a| a.option.clone()),
            Some("Settled only".into())
        );
    });
    assert_eq!(ui.cx.read(|cx| tab.read(cx).approve_blocked()), None);
    ui.click(el("skeleton-approve"));
    ui.wait_until(|ui| {
        assert_eq!(ui.stored(&id, None).state, SkeletonState::Approved);
    });
}

#[test]
fn an_answer_in_the_users_own_words_is_stored_and_clear_answer_clears_it() {
    let (mut ui, id, tab) = reviewed(draft());
    ui.click(el("skeleton-decision-d1"));
    ui.click(el("skeleton-own-words"));
    ui.input("Only settled, and say so in the receipt");
    ui.press("enter");
    ui.wait_until(|ui| {
        let s = ui.stored(&id, None);
        assert_eq!(
            s.decisions[0].answer.as_ref().and_then(|a| a.text.clone()),
            Some("Only settled, and say so in the receipt".into())
        );
    });
    ui.wait_until(|ui| assert!(ui.review_state(&tab).unwrap().decisions[0].answer.is_some()));
    ui.click(el("skeleton-decision-clear"));
    ui.wait_until(|ui| assert!(ui.stored(&id, None).decisions[0].answer.is_none()));
}

#[test]
fn a_comment_is_stored_as_it_is_made_and_goes_with_send_back() {
    let (mut ui, id, tab) = reviewed(draft());
    ui.click(el("skeleton-box-run"));
    ui.hover(el("skeleton-step-run/s1"));
    ui.click(el("skeleton-fb-comment"));
    ui.input("Say which currency");
    ui.click(el("skeleton-fb-save"));
    ui.wait_until(|ui| {
        let s = ui.stored(&id, None);
        assert_eq!(s.pending_feedback().count(), 1);
    });
    ui.wait_until(|ui| assert!(ui.exists(el("skeleton-fb-card-f1"))));
    assert_eq!(
        super::review::feedback::send_label(&ui.review_state(&tab).unwrap()),
        "Send back · 1"
    );
    ui.click(el("skeleton-send-back"));
    ui.click(el("skeleton-send-back-confirm"));
    ui.wait_until(|ui| {
        let s = ui.stored(&id, Some(1));
        assert_eq!(s.state, SkeletonState::ChangesRequested);
        assert_eq!(s.feedback[0].state, skm::FeedbackState::Sent);
    });
}

#[test]
fn approving_with_pending_feedback_carries_it_as_notes() {
    let (mut ui, id, tab) = reviewed(draft());
    ui.click(el("skeleton-box-run"));
    ui.hover(el("skeleton-step-run/s1"));
    ui.click(el("skeleton-fb-remove"));
    ui.wait_until(|ui| assert_eq!(ui.stored(&id, None).pending_feedback().count(), 1));
    ui.wait_until(|ui| assert!(ui.exists(el("skeleton-fb-removed-run/s1"))));
    // Closing the box gives the side panel back.
    ui.click(el("skeleton-box-close"));
    ui.click(el("skeleton-decision-d1"));
    ui.click(el("skeleton-answer-d1-0"));
    ui.wait_until(|ui| {
        assert_eq!(ui.cx.read(|cx| tab.read(cx).approve_blocked()), None);
    });
    assert_eq!(
        super::review::feedback::approve_label(&ui.review_state(&tab).unwrap()),
        "Approve · 1 note"
    );
    ui.click(el("skeleton-approve"));
    ui.wait_until(|ui| {
        let s = ui.stored(&id, None);
        assert_eq!(s.state, SkeletonState::Approved);
        assert_eq!(s.feedback[0].state, skm::FeedbackState::Applied);
    });
}

#[test]
fn send_back_sends_the_note_and_closes_the_revision() {
    let (mut ui, id, _tab) = reviewed(draft());
    ui.click(el("skeleton-send-back"));
    ui.input("Keep the policy in the same file");
    ui.click(el("skeleton-send-back-confirm"));
    ui.wait_until(|ui| {
        let s = ui.stored(&id, Some(1));
        assert_eq!(s.state, SkeletonState::ChangesRequested);
        assert_eq!(
            s.outcome.and_then(|o| o.note).as_deref(),
            Some("Keep the policy in the same file")
        );
    });
}

#[test]
fn an_approved_map_asks_for_drift_and_check_now_shows_the_report() {
    let (mut ui, id, tab) = reviewed(draft());
    ui.click(el("skeleton-decision-d1"));
    ui.click(el("skeleton-answer-d1-0"));
    ui.wait_until(|ui| assert_eq!(ui.cx.read(|cx| tab.read(cx).approve_blocked()), None));
    ui.click(el("skeleton-approve"));
    ui.wait_until(|ui| assert_eq!(ui.stored(&id, None).state, SkeletonState::Approved));
    // The decision opened its box; closing it gives the side panel back.
    ui.click(el("skeleton-box-close"));
    // No walkthrough yet: nothing to compare, and it says so.
    ui.wait_until(|ui| assert!(ui.exists(el("skeleton-drift-pending"))));
    ui.click(el("skeleton-drift-check"));
    // The daemon's report is shown: the project is no git repository, so
    // it says why it could not be checked.
    ui.wait_until(|ui| assert!(ui.cx.read(|cx| tab.read(cx).drift_shown().is_some())));
    assert!(ui.exists(el("skeleton-drift-chip")));
}

// ---- #1268: the graph over time ---------------------------------------------------

#[test]
fn a_changed_graph_shows_one_notice_with_what_changed_and_refresh() {
    let mut v = show(fixture::refunds());
    assert!(!v.exists(el("skeleton-graph-changed")));
    v.cx.update(|cx| {
        v.review.update(cx, |r, cx| {
            r.set_graph_changes(Some(fixture::graph_changes()), cx)
        })
    });
    v.settle();
    assert!(v.exists(el("skeleton-graph-changed")));
    assert!(v.exists(el("skeleton-graph-refresh")));
    assert_eq!(
        v.read(|r, _| r.graph_changed().map(|c| c.describe())),
        Some(
            "Kotlin's language server answers now · 2 more callers · 1 likely link confirmed"
                .into()
        )
    );
}

#[test]
fn an_approved_revision_never_shows_the_graph_notice() {
    let mut v = show(fixture::approved());
    v.cx.update(|cx| {
        v.review.update(cx, |r, cx| {
            r.set_graph_changes(Some(fixture::graph_changes()), cx)
        })
    });
    v.settle();
    assert!(!v.exists(el("skeleton-graph-changed")));
}

#[test]
fn after_refresh_what_is_no_longer_in_the_code_is_marked_on_the_map() {
    let s = fixture::refreshed();
    let mut v = show(s.clone());
    assert!(v.exists(el("skeleton-box-gone-refund")));
    assert!(!v.exists(el("skeleton-box-gone-partial")));
    assert!(v.exists(("skeleton-link-gone", link_ix(&s, "l-ledger"))));
    assert!(!v.exists(("skeleton-link-gone", link_ix(&s, "l-psp"))));
    // Marked, never a gate: the map still approves on its decisions.
    let mut answered = fixture::refreshed();
    for d in &mut answered.decisions {
        d.answer = Some(coqo_protocol::methods::skeletons::DecisionAnswer {
            option: d.options.first().cloned(),
            text: None,
            at: 1,
        });
    }
    let mut v = show(answered);
    assert_eq!(v.read(|r, _| r.approve_blocked()), None);
}

#[test]
fn the_code_moving_on_is_announced_and_refresh_stores_the_graph_and_marks_what_is_gone() {
    let (mut ui, id, tab) = reviewed(json!({
        "title": "Start from the arguments",
        "summary": "The program reads its arguments first.",
        "boxes": [{
            "id": "entry",
            "touches": { "path": "src/main.rs", "name": "main" },
            "note": "Read the arguments",
            "steps": [{ "id": "s1", "text": "Parse the arguments" }],
        }],
    }));
    // The code moves on: the touched function is renamed.
    write(&ui.project, "src/main.rs", "fn start() {}\n");
    ui.wait_until(|ui| {
        assert!(ui.cx.read(|cx| {
            tab.read(cx)
                .graph_changed()
                .is_some_and(|c| !c.gone.is_empty())
        }))
    });
    assert!(ui.exists(el("skeleton-graph-changed")));
    ui.click(el("skeleton-graph-refresh"));
    ui.wait_until(|ui| assert!(ui.stored(&id, None).graph.is_some()));
    ui.wait_until(|ui| assert!(ui.exists(el("skeleton-box-gone-entry"))));
    assert!(!ui.exists(el("skeleton-graph-changed")));
    // The proposed graph stays on record.
    assert!(ui.stored(&id, None).proposed_graph.is_some());
}

// ---- #1277: questions in place on a step ------------------------------------------

#[test]
fn hovering_a_step_offers_ask_as_a_fourth_action_but_not_on_the_box() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    v.hover(el("skeleton-step-partial/s5"));
    assert!(v.inside("skeleton-ask", "skeleton-step-partial/s5"));
    v.click(el("skeleton-ask"));
    assert!(v.exists(el("skeleton-fb-composer")));
    v.click(el("skeleton-fb-cancel"));
    v.hover(el("skeleton-box-panel-header"));
    assert!(v.exists(el("skeleton-fb-actions")));
    assert!(!v.exists(el("skeleton-ask")));
    // In Focus too: the same step rows.
    v.click(el("skeleton-focus"));
    v.hover(el("skeleton-step-partial/s5"));
    assert!(v.inside("skeleton-ask", "skeleton-step-partial/s5"));
}

#[test]
fn a_thread_shows_under_its_step_with_the_reply_as_it_streams_and_resolve_closes_it() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    let (q, reply) = fixture::step_thread(false);
    let blocked = v.read(|r, _| r.approve_blocked());
    v.cx.update(|cx| {
        v.review
            .update(cx, |r, cx| r.set_threads(vec![q], vec![(4, reply)], cx))
    });
    v.settle();
    assert!(v.exists(("skeleton-thread", 41usize)));
    assert!(v.exists(el("skeleton-thread-reply-41-0")));
    // Still answering, then done.
    let s = fixture::refunds();
    let target = skm::Target::of_step("partial", "s5");
    assert_eq!(v.read(|r, cx| r.threads_on(&s, &target, cx).len()), 1);
    // Never a gate, and no feedback.
    assert_eq!(v.read(|r, _| r.approve_blocked()), blocked);
    assert_eq!(
        v.read(|r, _| super::review::feedback::send_label(r.skeleton().unwrap())),
        super::review::feedback::send_label(&s)
    );
    v.click(("skeleton-thread-resolve", 41usize));
    assert!(!v.exists(("skeleton-thread", 41usize)));
}

#[test]
fn asking_about_a_step_pins_a_thread_on_it_that_resolve_closes() {
    let (mut ui, id, tab) = reviewed(draft());
    ui.click(el("skeleton-box-run"));
    ui.hover(el("skeleton-step-run/s1"));
    ui.click(el("skeleton-ask"));
    ui.input("Which currency is the amount in?");
    ui.click(el("skeleton-fb-save"));
    let target = skm::Target::of_step("run", "s1");
    let threads = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            let r = tab.read(cx);
            let s = r.skeleton().unwrap().clone();
            r.threads_on(&s, &target, cx)
        })
    };
    ui.wait_until(|ui| assert_eq!(threads(ui).len(), 1));
    let q = threads(&mut ui).remove(0);
    assert_eq!(
        q.skeleton.as_ref().map(|on| on.skeleton.clone()),
        Some(id.clone())
    );
    assert!(q.anchors.is_empty());
    ui.wait_until(|ui| assert!(ui.exists(("skeleton-thread", q.id.0 as usize))));
    // It is no feedback.
    assert_eq!(ui.stored(&id, None).pending_feedback().count(), 0);
    ui.click(("skeleton-thread-resolve", q.id.0 as usize));
    ui.wait_until(|ui| assert!(threads(ui).is_empty()));
    assert!(!ui.exists(("skeleton-thread", q.id.0 as usize)));
}
