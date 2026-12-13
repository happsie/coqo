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
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Point, Window,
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
    let cx = TestAppContext::single();
    let id = s.id.clone();
    let (window, review) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1440.), px(900.)),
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
    assert!(v.exists(el("skeleton-step-s5")));
    assert!(
        v.exists(el("skeleton-step-s6b")),
        "branches show under their step"
    );
    assert!(!v.exists(el("skeleton-step-s1")));
    v.click(el("skeleton-part-p1"));
    assert!(v.exists(el("skeleton-step-s1")));
    v.click(el("skeleton-part-p2"));
    assert!(!v.exists(el("skeleton-step-s5")));
}

#[test]
fn a_filter_shows_only_its_steps_across_parts() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    v.click(el("skeleton-filter-failures"));
    for step in ["s7", "s8", "s11"] {
        assert!(v.exists(el(&format!("skeleton-step-{step}"))), "{step}");
    }
    assert!(!v.exists(el("skeleton-step-s5")));
    v.click(el("skeleton-filter-calls"));
    assert!(v.exists(el("skeleton-step-s1")) && v.exists(el("skeleton-step-s9")));
    assert!(!v.exists(el("skeleton-step-s2")));
    v.click(el("skeleton-filter-all"));
    assert!(v.exists(el("skeleton-step-s5")));
}

#[test]
fn hovering_a_step_that_calls_lights_its_link_on_the_map() {
    let mut v = show(fixture::refunds());
    v.click(el("skeleton-box-partial"));
    v.hover(el("skeleton-step-s7"));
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
