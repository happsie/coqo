// SPDX-License-Identifier: Apache-2.0

//! The skeleton review against a real `coqod` served in-process: the
//! skeleton is proposed with `skeletons/create` (what the bridge's
//! `propose_skeleton` sends) for a scripted agent's session, and reviewed
//! in the UI.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_agents::{model::CreateSessionParams, testing::ScriptedProvider};
use coqo_protocol::methods::{
    agents::{self as agm, SessionId},
    git::LineKind,
    skeletons::{
        self as skm, CreateSkeletonParams, Skeleton, SkeletonId, SkeletonParams, SkeletonState,
    },
    workspace::WorkspaceId,
};
use coqo_ui::serde_json::{Value, json};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, Bounds, ElementId, Entity, Focusable as _, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    model::{CommentAt, RowKind, StepChange},
    review::{self, SEEN_AFTER, SkeletonReview, TICK},
    source::{self, Compare},
    *,
};
use crate::{
    daemon::{self, DaemonConfig},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{AgentDaemon, TIMEOUT, write},
    workspace::{self, Workspaces},
};

// ---- the fixture --------------------------------------------------------------------

const ORDERS: &str = "\
pub struct Order {
    pub paid: u64,
}

pub fn process_refund(order: &Order) -> Result<(), String> {
    let paid = order.paid;
    record(paid)?;
    Ok(())
}

fn record(_: u64) -> Result<(), String> {
    Ok(())
}
";

/// `src/orders.rs` as the stub has it: the refund takes an amount.
const ORDERS_STUB: &str = "\
pub struct Order {
    pub paid: u64,
}

/// Refunds part or all of what was paid.
pub fn process_refund(order: &Order, amount: u64) -> Result<(), String> {
    let paid = order.paid;
    record(paid)?;
    Ok(())
}

fn record(_: u64) -> Result<(), String> {
    Ok(())
}
";

const POLICY: &str = "\
/// What can still be refunded on an order.
pub struct RefundPolicy;

impl RefundPolicy {
    /// The paid total minus refunds already made.
    pub fn remaining(&self) -> u64 {
        todo!()
    }
}
";

/// A skeleton for partial refunds: a changed file, a new one, a removed
/// one, a flow of two steps and two decisions.
fn draft(policy: &str) -> Value {
    json!({
        "title": "Partial refunds",
        "summary": "Refunds may be partial, never above what was paid.",
        "elements": [{
            "id": "refund-api",
            "role": "The refund takes an amount",
            "kind": "shape",
            "shape": { "path": "src/orders.rs", "change": "modify", "stub": ORDERS_STUB },
        }, {
            "id": "policy",
            "role": "What is left to refund",
            "kind": "shape",
            "shape": { "path": "src/policy.rs", "change": "add", "stub": policy },
        }, {
            "id": "old",
            "role": "The full-refund check goes",
            "kind": "shape",
            "shape": { "path": "src/old.rs", "change": "remove" },
        }, {
            "id": "checks",
            "role": "Guard the amount",
            "kind": "flow",
            "flow": {
                "anchor": { "path": "src/orders.rs", "start_line": 5, "end_line": 9, "text": "pub fn process_refund" },
                "steps": [
                    { "id": "s1", "text": "Reject an amount above what is left to refund", "after_line": 6 },
                    { "id": "s2", "text": "Record the partial refund with the order's currency", "after_line": 7 },
                ],
            },
        }],
        "decisions": [{
            "id": "d1",
            "question": "Do pending refunds count against what is left?",
            "options": ["Count pending and settled", "Settled only"],
            "element_refs": ["checks"],
        }, {
            "id": "d2",
            "question": "Where should the policy be configured?",
            "options": [],
            "element_refs": ["policy"],
        }],
    })
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open_ui(project: &Path, daemon: &AgentDaemon) -> Ui {
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let config_paths = daemon.paths.clone();
    let folder: PathBuf = project.to_path_buf();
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
    let mut ui = Ui { cx, window, shell };
    ui.wait_for("the workspace", |ui| ui.workspace().is_some());
    ui.cx
        .update_window(ui.window, |_, window, _| window.activate_window())
        .unwrap();
    ui
}

impl Ui {
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.cx.run_until_parked();
            self.frame(|_, _| ());
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn workspace(&mut self) -> Option<WorkspaceId> {
        self.cx
            .read(|cx| Some(Workspaces::global(cx)?.read(cx).current()?.id.clone()))
    }

    fn click(&mut self, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
    }

    fn exists(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn dock(&mut self) -> Entity<coqo_ui::dock::Dock> {
        self.cx.read(|cx| self.shell.read(cx).dock().clone())
    }

    fn review(&mut self, id: &SkeletonId) -> Option<Entity<SkeletonReview>> {
        let dock = self.dock();
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            let tab = dock.find_tab(review::KIND, &review::key(id), cx)?;
            dock.tab(tab)?.downcast::<SkeletonReview>()
        })
    }

    /// Open the review through its action, as the alert and the chat card
    /// do, and wait for its rows.
    fn open_review(&mut self, id: &SkeletonId) -> Entity<SkeletonReview> {
        let action = OpenSkeletonReview { id: id.0.clone() };
        let shell = self.shell.clone();
        self.frame(|window, cx| {
            let focus = shell.read(cx).dock().read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            window.dispatch_action(Box::new(action), cx);
        });
        self.wait_for("the review", |ui| ui.review(id).is_some());
        let review = self.review(id).unwrap();
        self.wait_for("the stub diff", |ui| {
            ui.cx.read(|cx| !review.read(cx).rows().rows.is_empty())
        });
        review
    }

    /// Let `time` pass on the app's clock, a tick at a time, drawing.
    fn pass(&mut self, time: Duration) {
        let mut left = time;
        while !left.is_zero() {
            let step = left.min(TICK);
            self.cx.executor().advance_clock(step);
            self.cx.run_until_parked();
            self.frame(|_, _| ());
            left -= step;
        }
    }

    fn scroll_to_row(&mut self, review: &Entity<SkeletonReview>, ix: usize) {
        self.cx
            .read(|cx| review.read(cx).scroll_handle().scroll_to_top_of_item(ix));
        self.frame(|_, _| ());
        self.frame(|_, _| ());
    }

    /// Scroll through the whole diff, a screenful at a time, staying on each
    /// a little over a second.
    fn read_through(&mut self, review: &Entity<SkeletonReview>) {
        let n = self.cx.read(|cx| review.read(cx).rows().rows.len());
        let mut ix = 0;
        while ix < n {
            self.scroll_to_row(review, ix);
            self.pass(SEEN_AFTER + TICK * 2);
            ix += 12;
        }
        self.cx.run_until_parked();
    }

    /// The proposal's alert toast sits over the footer's right end: put it
    /// off with **Later**.
    fn dismiss_toast(&mut self) {
        self.wait_for("the proposal's toast", |ui| ui.exists("alerts-toast-later"));
        self.click("alerts-toast-later");
        self.wait_for("no toast", |ui| !ui.exists("alerts-toast"));
    }

    fn seen(&mut self, review: &Entity<SkeletonReview>, id: &str) -> bool {
        self.cx.read(|cx| review.read(cx).is_seen(id))
    }

    fn blocked(&mut self, review: &Entity<SkeletonReview>) -> Option<String> {
        self.cx.read(|cx| review.read(cx).approve_blocked())
    }
}

fn fixture() -> (tempfile::TempDir, PathBuf, AgentDaemon) {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("shop");
    write(&project, "src/orders.rs", ORDERS);
    write(&project, "src/old.rs", "pub fn require_full_refund() {}\n");
    write(&project, "src/lib.rs", "pub mod orders;\npub mod old;\n");
    let project = project.canonicalize().unwrap();
    let daemon = AgentDaemon::start(tmp.path(), &ScriptedProvider::new());
    (tmp, project, daemon)
}

/// A session of the fake agent in the UI's workspace.
fn session(ui: &mut Ui, daemon: &AgentDaemon, project: &Path) -> SessionId {
    let ws = ui.workspace().unwrap();
    let cwd = project.to_string_lossy().into_owned();
    daemon.with_client(async move |client| {
        client
            .request::<agm::Create>(CreateSessionParams {
                provider: "fake".into(),
                cwd,
                workspace: Some(ws.0),
                title: Some("Partial refunds".into()),
                mode: None,
                from: None,
            })
            .await
            .unwrap()
            .id
    })
}

/// The agent proposes `draft` (the next revision of the session's skeleton).
fn propose(ui: &mut Ui, daemon: &AgentDaemon, session: &SessionId, draft: Value) -> SkeletonId {
    let params = CreateSkeletonParams {
        workspace: ui.workspace().unwrap(),
        session: session.0.clone(),
        skeleton: draft,
    };
    daemon.with_client(async move |client| client.request::<skm::Create>(params).await.unwrap().id)
}

fn get(daemon: &AgentDaemon, id: &SkeletonId, revision: Option<u32>) -> Skeleton {
    let id = id.clone();
    daemon.with_client(async move |client| {
        client
            .request::<skm::Get>(SkeletonParams { id, revision })
            .await
            .unwrap()
    })
}

fn proposed(ui: &mut Ui, daemon: &AgentDaemon, project: &Path) -> (SessionId, SkeletonId) {
    let session = session(ui, daemon, project);
    let id = propose(ui, daemon, &session, draft(POLICY));
    (session, id)
}

/// The index of `step`'s ghost row.
fn ghost_row(review: &SkeletonReview, step: &str) -> usize {
    review.rows().steps[step]
}

fn line_text(review: &SkeletonReview, ix: usize) -> Option<String> {
    match review.rows().rows.get(ix)?.kind {
        RowKind::Line { file, line } => Some(review.files()[file].lines()[line].text.clone()),
        _ => None,
    }
}

// ---- pure ---------------------------------------------------------------------------

#[test]
fn element_labels_name_the_symbol() {
    let tmp_skeleton = |stub: &str, path: &str| -> coqo_protocol::methods::skeletons::Element {
        coqo_ui::serde_json::from_value(json!({
            "id": "e1", "role": "r", "kind": "shape",
            "shape": { "root": 0, "path": path, "change": "add", "stub": stub },
        }))
        .unwrap()
    };
    assert_eq!(
        element_label(&tmp_skeleton(POLICY, "src/policy.rs")),
        ("RefundPolicy".to_owned(), "C")
    );
    assert_eq!(
        element_label(&tmp_skeleton(
            "/// The type of a fn.\npub fn remaining() {}\n",
            "src/a.rs"
        )),
        ("remaining".to_owned(), "ƒ")
    );
    assert_eq!(
        element_label(&tmp_skeleton("#[test]\nfn caps() {}\n", "tests/caps.rs")).1,
        "T"
    );
    assert_eq!(change_tag(skm::ShapeChange::Move), "MOVED");
}

#[test]
fn a_line_diff_numbers_both_sides() {
    let (lines, adds, dels) = source::line_diff("a\nb\nc\n", "a\nB\nc\nd\n");
    assert_eq!((adds, dels), (2, 1));
    let kinds: Vec<_> = lines
        .iter()
        .map(|l| (l.kind, l.old_line, l.new_line))
        .collect();
    assert_eq!(
        kinds,
        [
            (LineKind::Context, Some(1), Some(1)),
            (LineKind::Removed, Some(2), None),
            (LineKind::Added, None, Some(2)),
            (LineKind::Context, Some(3), Some(3)),
            (LineKind::Added, None, Some(4)),
        ]
    );
    assert_eq!(
        source::line_map("a\nb\nc\n", "x\na\nc\n"),
        [Some(2), None, Some(3)]
    );
}

// ---- the review ---------------------------------------------------------------------

#[test]
fn the_outline_and_the_diff_show_every_element_with_steps_at_their_anchors() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);

    // The header.
    assert!(ui.exists("skeleton-title"));
    let facts = ui.cx.read(|cx| review.read(cx).facts(cx));
    for part in [
        "r1",
        "3 files",
        "4 elements",
        "2 flow steps",
        "2 decisions",
        "nothing is written until you approve",
    ] {
        assert!(facts.contains(part), "{part:?} in {facts:?}");
    }
    assert_eq!(ui.cx.read(|cx| review.read(cx).counts()), (0, 2, 0, 4));

    // The outline: files, their elements with tags, the flow's steps.
    for ix in 0..4usize {
        assert!(ui.exists(("skeleton-outline-element", ix)), "element {ix}");
    }
    for ix in 0..3usize {
        assert!(ui.exists(("skeleton-outline-file", ix)), "file {ix}");
    }
    let s = ui
        .cx
        .read(|cx| review.read(cx).skeleton().cloned().unwrap());
    let tags: Vec<_> = s
        .elements
        .iter()
        .filter_map(|e| e.shape.as_ref().map(|sh| change_tag(sh.change)))
        .collect();
    assert_eq!(tags, ["CHANGED", "NEW", "REMOVED"]);
    assert_eq!(
        element_label(&s.elements[1]).0,
        "RefundPolicy",
        "the shape's symbol"
    );
    assert!(ui.exists(("skeleton-decision-card", 0usize)));
    assert!(ui.exists(("skeleton-decision-card", 1usize)));
    assert!(ui.exists("skeleton-outline-step-checks-0"));
    assert!(ui.exists("skeleton-outline-step-checks-1"));

    // The diff: one card per file, in proposal order, with the stub's
    // changes against the worktree.
    let files = ui.cx.read(|cx| review.read(cx).files().to_vec());
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["src/orders.rs", "src/policy.rs", "src/old.rs"]);
    assert_eq!((files[0].diff.additions, files[0].diff.deletions), (2, 1));
    assert_eq!(files[1].diff.additions as usize, POLICY.lines().count());
    assert_eq!(files[2].diff.deletions, 1);
    assert_eq!(files[0].flows.len(), 1);
    for fi in 0..3usize {
        assert!(ui.exists(("skeleton-file", fi)), "file card {fi}");
    }

    // The steps are ghost rows right after their anchor lines (the stub
    // adds a line above, so worktree line 6 is line 7 of the stub), and
    // nothing of them is in either side of the file.
    ui.cx.read(|cx| {
        let r = review.read(cx);
        let s1 = ghost_row(r, "s1");
        assert_eq!(
            line_text(r, s1 - 1).as_deref(),
            Some("    let paid = order.paid;")
        );
        assert_eq!(line_text(r, s1 + 1).as_deref(), Some("    record(paid)?;"));
        let s2 = ghost_row(r, "s2");
        assert_eq!(line_text(r, s2 - 1).as_deref(), Some("    record(paid)?;"));
        let RowKind::Ghost(g) = &r.rows().rows[s1].kind else {
            panic!("s1 is a ghost row");
        };
        assert_eq!((g.number, g.change), (1, StepChange::Same));
        assert!(
            files[0]
                .lines()
                .iter()
                .all(|l| !l.text.contains("Reject an amount")),
            "steps are never lines of the file"
        );
        // d1's chip is on the flow's first step; d2's on the policy's
        // first new line.
        assert_eq!(r.rows().decisions["d1"], s1);
        let d2 = r.rows().decisions["d2"];
        assert!(matches!(
            r.rows().rows[d2].kind,
            RowKind::Line { file: 1, .. }
        ));
    });
    assert!(ui.exists((
        "skeleton-step-text",
        ui.cx.read(|cx| ghost_row(review.read(cx), "s1"))
    )));
    assert!(ui.exists(("skeleton-chip", 0usize)));
}

#[test]
fn approve_waits_for_every_decision_and_every_element_seen() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    assert!(ui.frame(|window, cx| review.read(cx).is_watched(window, cx)));

    // Nothing is answered or seen: Approve is disabled with the reason.
    assert_eq!(
        ui.blocked(&review).as_deref(),
        Some("2 decisions to answer · 4 elements not seen yet")
    );
    assert!(ui.exists("skeleton-reason"));
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).reason_text()),
        "2 decisions to answer · 4 elements not seen yet"
    );
    ui.click("skeleton-approve");
    ui.cx.run_until_parked();
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).busy()),
        None,
        "a disabled Approve sends nothing"
    );

    // Opening an element from the outline only goes there.
    ui.click(("skeleton-outline-element", 1usize));
    ui.frame(|_, _| ());
    assert!(!ui.seen(&review, "policy"), "navigating is not seeing");
    // Its lines on screen for a second make it seen; less does not.
    ui.pass(SEEN_AFTER / 2);
    assert!(!ui.seen(&review, "policy"));
    ui.pass(SEEN_AFTER);
    ui.wait_for("policy seen", |ui| ui.seen(&review, "policy"));
    let s = get(&daemon, &id, None);
    assert!(
        s.review.seen.contains(&"policy".to_owned()),
        "reported to the daemon"
    );

    // Not while the tab is out of focus.
    let unseen = ui.cx.read(|cx| review.read(cx).gaps().unseen);
    assert!(!unseen.is_empty());
    let review_focus = ui.cx.read(|cx| review.focus_handle(cx));
    ui.frame(|window, cx| window.blur(cx));
    ui.scroll_to_row(&review, 0);
    ui.pass(SEEN_AFTER * 2);
    assert!(!ui.frame(|window, cx| review.read(cx).is_watched(window, cx)));
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).gaps().unseen),
        unseen,
        "nothing is seen while the tab is not focused"
    );
    ui.frame(|window, cx| window.focus(&review_focus, cx));

    // Scrolling through the diff sees the rest.
    ui.read_through(&review);
    ui.wait_for("every element seen", |ui| {
        ["refund-api", "policy", "old", "checks"]
            .iter()
            .all(|e| ui.seen(&review, e))
    });
    assert_eq!(
        ui.blocked(&review).as_deref(),
        Some("2 decisions to answer")
    );
    assert_eq!(ui.cx.read(|cx| review.read(cx).counts()).2, 4);

    // d1: an option, in the popover on its step.
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.open_decision("d1", window, cx))
        })
        .unwrap()
    });
    ui.wait_for("the popover", |ui| ui.exists("skeleton-decision"));
    assert!(ui.exists("skeleton-decision-needed"));
    assert!(ui.exists("skeleton-decision-question"));
    ui.click(("skeleton-option", 0usize));
    ui.wait_for("d1 answered", |ui| {
        ui.cx.read(|cx| {
            review.read(cx).skeleton().is_some_and(|s| {
                s.decisions[0]
                    .answer
                    .as_ref()
                    .and_then(|a| a.option.as_deref())
                    == Some("Count pending and settled")
            })
        })
    });
    assert_eq!(ui.blocked(&review).as_deref(), Some("1 decision to answer"));

    // d2: the user's own words, with Done.
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.open_decision("d2", window, cx))
        })
        .unwrap()
    });
    ui.wait_for("d2's popover", |ui| {
        ui.cx
            .read(|cx| review.read(cx).shown_decision() == Some("d2"))
    });
    let words = ui
        .cx
        .read(|cx| review.read(cx).own_words().cloned().unwrap());
    ui.frame(|window, cx| {
        words.update(cx, |w, cx| {
            w.set_text("In the shop's settings, per currency", window, cx)
        })
    });
    ui.click("skeleton-decision-done");
    ui.wait_for("ready", |ui| ui.blocked(&review).is_none());
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).reason_text()),
        "Every decision answered and every element seen"
    );
    assert_eq!(ui.cx.read(|cx| review.read(cx).counts()).0, 2);
    let s = get(&daemon, &id, None);
    assert!(s.review_gaps().is_empty(), "the daemon's gate agrees");
    assert_eq!(
        s.decisions[1]
            .answer
            .as_ref()
            .and_then(|a| a.text.as_deref()),
        Some("In the shop's settings, per currency")
    );
}

/// Comment `text` at `at` through the field, as the user does.
fn comment(ui: &mut Ui, review: &Entity<SkeletonReview>, at: CommentAt, text: &str) {
    let window = ui.window;
    let before = ui.cx.read(|cx| review.read(cx).comments().len());
    ui.cx.update(|cx| {
        cx.update_window(window, |_, window, cx| {
            review.update(cx, |r, cx| r.open_composer(at, None, window, cx))
        })
        .unwrap()
    });
    ui.wait_for("the field", |ui| ui.exists("skeleton-composer"));
    let input = ui
        .cx
        .read(|cx| review.read(cx).composer_input().cloned().unwrap());
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text(text, window, cx)));
    ui.click("skeleton-composer-save");
    ui.wait_for("the pending comment", |ui| {
        ui.cx
            .read(|cx| review.read(cx).comments().len() == before + 1)
    });
}

#[test]
fn comments_stay_pending_and_mark_what_they_are_on_seen() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);

    // A comment on a stub line: pending, on its element and line.
    let line = CommentAt::Line {
        path: "src/orders.rs".into(),
        line: 6,
    };
    comment(
        &mut ui,
        &review,
        line,
        "Make amount optional: none refunds all",
    );
    assert!(ui.exists(("skeleton-comment", 1usize)));
    let comments = ui.cx.read(|cx| review.read(cx).outgoing_comments());
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].element.as_deref(), Some("refund-api"));
    assert_eq!(comments[0].lines.map(|l| (l.start, l.end)), Some((5, 5)));
    assert_eq!(
        get(&daemon, &id, None).state,
        SkeletonState::Proposed,
        "nothing is sent before Send back"
    );

    // Comments on both steps of the flow: the step's, and with them the
    // flow is seen without waiting (the clock has not moved).
    assert!(!ui.seen(&review, "checks"));
    for (step, text) in [("s1", "Say how much is left"), ("s2", "And log it")] {
        let at = CommentAt::Step {
            element: "checks".into(),
            step: step.into(),
        };
        comment(&mut ui, &review, at, text);
    }
    let comments = ui.cx.read(|cx| review.read(cx).outgoing_comments());
    assert_eq!(
        (comments[2].element.as_deref(), comments[2].step.as_deref()),
        (Some("checks"), Some("s2"))
    );
    ui.wait_for("the flow seen", |ui| ui.seen(&review, "checks"));
    assert!(
        get(&daemon, &id, None)
            .review
            .seen
            .contains(&"checks".to_owned()),
        "reported to the daemon"
    );

    // Discard.
    ui.click(("skeleton-comment-discard", 3usize));
    ui.wait_for("two comments", |ui| {
        ui.cx.read(|cx| review.read(cx).comments().len() == 2)
    });
}

#[test]
fn send_back_works_at_any_time_with_the_comments_and_the_note() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    // Nothing seen or answered: Approve is disabled, Send back is not.
    assert!(ui.blocked(&review).is_some());
    let at = CommentAt::Step {
        element: "checks".into(),
        step: "s1".into(),
    };
    comment(&mut ui, &review, at, "Say how much is left");

    ui.dismiss_toast();
    ui.click("skeleton-send-back");
    ui.wait_for("the send-back field", |ui| {
        ui.exists("skeleton-send-back-form")
    });
    let note = ui
        .cx
        .read(|cx| review.read(cx).note_input().cloned().unwrap());
    ui.frame(|window, cx| note.update(cx, |n, cx| n.set_text("Split the policy out", window, cx)));
    ui.click("skeleton-send-back-confirm");
    ui.wait_for("sent back", |ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .skeleton()
                .is_some_and(|s| s.state == SkeletonState::ChangesRequested)
        })
    });
    let s = get(&daemon, &id, None);
    let outcome = s.outcome.expect("an outcome");
    assert_eq!(outcome.note.as_deref(), Some("Split the policy out"));
    assert_eq!(outcome.comments.len(), 1);
    assert_eq!(outcome.comments[0].step.as_deref(), Some("s1"));
    assert_eq!(outcome.comments[0].text, "Say how much is left");
    assert!(
        ui.cx.read(|cx| review.read(cx).comments().is_empty()),
        "they went with it"
    );
    assert!(
        !ui.exists("skeleton-approve"),
        "a closed revision has no actions"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("src/orders.rs")).unwrap(),
        ORDERS
    );
}

#[test]
fn approve_writes_the_stubs_once_reviewed_and_shows_the_daemons_refusals() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    ui.dismiss_toast();

    // The daemon's gate holds whatever the tab thinks (2304).
    let s = ui
        .cx
        .read(|cx| review.read(cx).skeleton().cloned().unwrap());
    ui.frame(|window, cx| review.update(cx, |r, cx| r.request_approve(&s, window, cx)));
    ui.wait_for("the refusal", |ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .notice()
                .is_some_and(|n| n.contains("didn't approve"))
        })
    });
    assert!(ui.exists("skeleton-notice"));
    assert_eq!(get(&daemon, &id, None).state, SkeletonState::Proposed);

    // Reviewed: seen and answered.
    let (id2, id3) = (id.clone(), id.clone());
    daemon.with_client(async move |client| {
        client
            .request::<skm::MarkSeen>(skm::MarkSeenParams {
                id: id2,
                revision: 1,
                elements: vec![
                    "refund-api".into(),
                    "policy".into(),
                    "old".into(),
                    "checks".into(),
                ],
            })
            .await
            .unwrap()
    });
    daemon.with_client(async move |client| {
        for (d, option, text) in [
            ("d1", Some("Settled only"), None),
            ("d2", None, Some("Per shop")),
        ] {
            client
                .request::<skm::Answer>(skm::AnswerDecisionParams {
                    id: id3.clone(),
                    revision: 1,
                    decision: d.into(),
                    option: option.map(str::to_owned),
                    text: text.map(str::to_owned),
                })
                .await
                .unwrap();
        }
    });
    ui.wait_for("ready", |ui| ui.blocked(&review).is_none());

    // A file the skeleton adds is there now: nothing is written (2305), and
    // the footer names it.
    write(&project, "src/policy.rs", "pub struct Mine;\n");
    ui.click("skeleton-approve");
    ui.wait_for("the daemon's answer", |ui| {
        ui.cx.read(|cx| {
            let r = review.read(cx);
            r.notice().is_some()
                || r.skeleton()
                    .is_some_and(|s| s.state != SkeletonState::Proposed)
        })
    });
    let notice = ui.cx.read(|cx| review.read(cx).notice().map(str::to_owned));
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.contains("src/policy.rs")),
        "{notice:?}"
    );
    assert_eq!(get(&daemon, &id, None).state, SkeletonState::Proposed);
    assert_eq!(
        std::fs::read_to_string(project.join("src/orders.rs")).unwrap(),
        ORDERS
    );

    // Out of the way, Approve writes the stubs.
    std::fs::remove_file(project.join("src/policy.rs")).unwrap();
    ui.click("skeleton-approve");
    ui.wait_for("approved", |ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .skeleton()
                .is_some_and(|s| s.state == SkeletonState::Approved)
        })
    });
    assert_eq!(
        std::fs::read_to_string(project.join("src/orders.rs")).unwrap(),
        ORDERS_STUB
    );
    assert_eq!(
        std::fs::read_to_string(project.join("src/policy.rs")).unwrap(),
        POLICY
    );
    assert!(!project.join("src/old.rs").exists());
    assert!(!ui.exists("skeleton-approve"));
}

#[test]
fn the_proposals_alert_opens_the_review() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    ui.wait_for("the proposal's toast", |ui| ui.exists("alerts-toast-open"));
    ui.click("alerts-toast-open");
    ui.wait_for("the review", |ui| ui.review(&id).is_some());
    let review = ui.review(&id).unwrap();
    ui.wait_for("its rows", |ui| {
        ui.cx.read(|cx| !review.read(cx).rows().rows.is_empty())
    });
    // Once: the action finds the open tab.
    let again = ui.open_review(&id);
    assert_eq!(again.entity_id(), review.entity_id());
}

#[test]
fn a_new_revision_clears_the_seen_marks_and_answers_of_changed_elements_only() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (session, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    ui.read_through(&review);
    ui.wait_for("every element seen", |ui| {
        ui.blocked(&review).as_deref() == Some("2 decisions to answer")
    });
    for (d, option, text) in [
        ("d1", Some("Settled only"), None),
        ("d2", None, Some("Per shop")),
    ] {
        let (id, d) = (id.clone(), d.to_owned());
        daemon.with_client(async move |client| {
            client
                .request::<skm::Answer>(skm::AnswerDecisionParams {
                    id,
                    revision: 1,
                    decision: d,
                    option: option.map(str::to_owned),
                    text: text.map(str::to_owned),
                })
                .await
                .unwrap()
        });
    }
    ui.wait_for("ready", |ui| ui.blocked(&review).is_none());

    // r2 changes the policy only.
    let policy = POLICY.replace("refunds already made", "refunds made or pending");
    propose(&mut ui, &daemon, &session, draft(&policy));
    ui.wait_for("r2", |ui| {
        ui.cx
            .read(|cx| review.read(cx).skeleton().is_some_and(|s| s.revision == 2))
    });
    ui.wait_for("r2's rows", |ui| {
        ui.cx.read(|cx| !review.read(cx).rows().rows.is_empty())
    });
    let s = ui
        .cx
        .read(|cx| review.read(cx).skeleton().cloned().unwrap());
    assert_eq!(s.review.changed, ["policy"]);
    for e in ["refund-api", "old", "checks"] {
        assert!(ui.seen(&review, e), "{e} keeps its seen mark");
    }
    assert!(
        !ui.seen(&review, "policy"),
        "the changed element is to be seen again"
    );
    assert!(
        s.decisions[0].answer.is_some(),
        "d1 is not about the policy"
    );
    assert!(s.decisions[1].answer.is_none(), "d2 is asked again");
    assert_eq!(
        ui.blocked(&review).as_deref(),
        Some("1 decision to answer · 1 changed element not seen yet")
    );

    // It compares with r1 at first: the policy's one changed line.
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).compare()),
        Compare::Previous
    );
    assert!(ui.exists("skeleton-compare-previous"));
    let files = ui.cx.read(|cx| review.read(cx).files().to_vec());
    let policy_file = files.iter().find(|f| f.path == "src/policy.rs").unwrap();
    assert_eq!(
        (policy_file.diff.additions, policy_file.diff.deletions),
        (1, 1)
    );
    let orders = files.iter().find(|f| f.path == "src/orders.rs").unwrap();
    assert_eq!(
        orders.diff.additions + orders.diff.deletions,
        0,
        "unchanged since r1"
    );
    assert!(
        ui.cx
            .read(|cx| is_changed(review.read(cx).skeleton().unwrap(), "policy"))
    );

    // Seeing the change is enough.
    ui.read_through(&review);
    ui.wait_for("policy seen", |ui| ui.seen(&review, "policy"));

    // Against the working tree, the whole stub again.
    ui.click("skeleton-compare-worktree");
    ui.wait_for("the worktree diff", |ui| {
        ui.cx.read(|cx| {
            let r = review.read(cx);
            r.compare() == Compare::WorkingTree
                && r.files()
                    .iter()
                    .any(|f| f.path == "src/policy.rs" && f.diff.deletions == 0)
        })
    });
}

#[test]
fn a_large_skeleton_suggests_a_split_but_never_blocks() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let session = session(&mut ui, &daemon, &project);
    let mut big = String::from("/// Many constants.\npub struct Big;\n");
    for i in 0..320 {
        big.push_str(&format!("pub const C{i}: u32 = {i};\n"));
    }
    let id = propose(&mut ui, &daemon, &session, draft(&big));
    let review = ui.open_review(&id);
    ui.wait_for("the banner", |ui| ui.exists("skeleton-size"));
    let banner = ui.cx.read(|cx| review.read(cx).size_text()).unwrap();
    assert!(banner.contains("3 files"), "{banner}");
    assert!(banner.contains("changed stub lines"), "{banner}");
    assert!(ui.cx.read(|cx| review.read(cx).suggests_split()));
    // The size is not a reason Approve gives.
    let reason = ui.blocked(&review).unwrap();
    assert!(!reason.contains("large"), "{reason}");
    // "Suggest a split" opens Send back with the note.
    ui.click("skeleton-suggest-split");
    ui.wait_for("the send-back field", |ui| {
        ui.exists("skeleton-send-back-form")
    });
    let note = ui
        .cx
        .read(|cx| review.read(cx).note_input().cloned().unwrap());
    assert_eq!(ui.cx.read(|cx| note.read(cx).text(cx)), SPLIT_NOTE);

    // A small one has no banner.
    let (_tmp2, project2, daemon2) = fixture();
    let mut ui2 = open_ui(&project2, &daemon2);
    let (_, id2) = proposed(&mut ui2, &daemon2, &project2);
    let review2 = ui2.open_review(&id2);
    assert!(!ui2.cx.read(|cx| review2.read(cx).suggests_split()));
    assert!(!ui2.exists("skeleton-size"));
}

#[test]
fn the_review_survives_a_layout_restore() {
    let state = json!({ "id": "partial-refunds-0a1b2c3d" });
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let restored = ui.frame(|window, cx| review::restore(&state, window, cx).is_some());
    assert!(restored);
}

/// Offscreen screenshots of the review (board 9): r1 with a pending
/// comment and decision d1's popover open, as `coqo-skeleton-{dark,light}.png`,
/// and its ready state, every decision answered and every element seen, as
/// `coqo-skeleton-ready-{dark,light}.png`, in `$COQO_SHOT_DIR` (default:
/// the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn skeleton_screenshots() {
    use std::sync::Arc;

    use coqo_ui::{
        CoqoAssets,
        gpui::{HeadlessAppContext, platform},
    };

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let (_tmp, project, daemon) = fixture();
    let mut made: Option<(SessionId, SkeletonId)>;
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut cx = HeadlessAppContext::with_platform(
            platform::current_platform(true).text_system(),
            Arc::new(CoqoAssets),
            platform::current_headless_renderer,
        );
        cx.allow_parking();
        let (paths, folder) = (daemon.paths.clone(), project.clone());
        let (handle, shell) = cx
            .update(|cx| {
                coqo_ui::init(appearance, cx);
                let mut config = DaemonConfig::at(paths);
                config.spawn = false;
                daemon::init(config, cx);
                workspace::init(Some(folder), cx);
                crate::shell::init(cx);
                coqo_ui::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Point::default(),
                            size: size(px(1440.), px(900.)),
                        })),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    cx,
                    |window, cx| {
                        let store = Rc::new(MemoryLayoutStore::default());
                        cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
                    },
                )
            })
            .expect("open window");
        let settle = |cx: &mut HeadlessAppContext, done: &dyn Fn(&App) -> bool| {
            let deadline = Instant::now() + TIMEOUT;
            loop {
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.run_until_parked();
                if cx.update(|cx| done(cx)) {
                    return;
                }
                assert!(Instant::now() < deadline, "timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let ws = |cx: &App| Some(Workspaces::global(cx)?.read(cx).current()?.id.clone());
        settle(&mut cx, &|cx| ws(cx).is_some());
        let ws = cx.update(|cx| ws(cx)).unwrap();
        // A fresh skeleton per appearance: the ready state answers it.
        made = None;
        let (_, id) = made
            .get_or_insert_with(|| {
                let cwd = project.to_string_lossy().into_owned();
                let (ws, ws_id) = (ws.clone(), ws.0.clone());
                let session = daemon.with_client(async move |client| {
                    client
                        .request::<agm::Create>(CreateSessionParams {
                            provider: "fake".into(),
                            cwd,
                            workspace: Some(ws_id),
                            title: Some("Partial refunds".into()),
                            mode: None,
                            from: None,
                        })
                        .await
                        .unwrap()
                        .id
                });
                let params = CreateSkeletonParams {
                    workspace: ws,
                    session: session.0.clone(),
                    skeleton: draft(POLICY),
                };
                let id = daemon.with_client(async move |client| {
                    client.request::<skm::Create>(params).await.unwrap().id
                });
                (session, id)
            })
            .clone();
        let dock = cx.update(|cx| shell.read(cx).dock().clone());
        let open = id.clone();
        cx.update_window(handle, |_, window, cx| {
            super::open(&dock, open, window, cx);
        })
        .unwrap();
        let review = |cx: &App| {
            let dock = dock.read(cx);
            let tab = dock.find_tab(review::KIND, &review::key(&id), cx)?;
            dock.tab(tab)?.downcast::<SkeletonReview>()
        };
        settle(&mut cx, &|cx| {
            review(cx).is_some_and(|r| !r.read(cx).rows().rows.is_empty())
        });
        let r = cx.update(|cx| review(cx)).unwrap();
        let shoot = |cx: &mut HeadlessAppContext, file: String| {
            for _ in 0..20 {
                settle(cx, &|_| true);
                std::thread::sleep(Duration::from_millis(20));
            }
            let image = cx.capture_screenshot(handle).expect("screenshot");
            let path = dir.join(file);
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        };

        // r1 under review: the second element seen, a pending comment on a
        // step, d1's popover open on the flow.
        let mark = skm::MarkSeenParams {
            id: id.clone(),
            revision: 1,
            elements: vec!["refund-api".into()],
        };
        daemon
            .with_client(async move |client| client.request::<skm::MarkSeen>(mark).await.unwrap());
        cx.update_window(handle, |_, window, cx| {
            r.update(cx, |r, cx| {
                r.open_composer(
                    CommentAt::Step {
                        element: "checks".into(),
                        step: "s2".into(),
                    },
                    None,
                    window,
                    cx,
                );
                if let Some(input) = r.composer_input().cloned() {
                    input.update(cx, |i, cx| {
                        i.set_text("Log the refund with its currency too", window, cx)
                    });
                }
                r.submit_composer(window, cx);
                r.open_decision("d1", window, cx);
            })
        })
        .unwrap();
        settle(&mut cx, &|cx| r.read(cx).comments().len() == 1);
        shoot(&mut cx, format!("coqo-skeleton-{name}.png"));

        // Ready: everything seen and answered.
        let (id2, id3) = (id.clone(), id.clone());
        daemon.with_client(async move |client| {
            client
                .request::<skm::MarkSeen>(skm::MarkSeenParams {
                    id: id2,
                    revision: 1,
                    elements: vec![
                        "refund-api".into(),
                        "policy".into(),
                        "old".into(),
                        "checks".into(),
                    ],
                })
                .await
                .unwrap()
        });
        daemon.with_client(async move |client| {
            for (d, option, text) in [
                ("d1", Some("Count pending and settled"), None),
                ("d2", None, Some("In the shop's settings, per currency")),
            ] {
                client
                    .request::<skm::Answer>(skm::AnswerDecisionParams {
                        id: id3.clone(),
                        revision: 1,
                        decision: d.into(),
                        option: option.map(str::to_owned),
                        text: text.map(str::to_owned),
                    })
                    .await
                    .unwrap();
            }
        });
        cx.update_window(handle, |_, window, cx| {
            r.update(cx, |r, cx| {
                r.close_decision(window, cx);
                r.discard_comment(1, cx);
            })
        })
        .unwrap();
        settle(&mut cx, &|cx| r.read(cx).approve_blocked().is_none());
        shoot(&mut cx, format!("coqo-skeleton-ready-{name}.png"));
    }
}
