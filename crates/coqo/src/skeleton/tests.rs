// SPDX-License-Identifier: Apache-2.0

//! The skeleton review against a real `coqod` served in-process: the
//! skeleton is proposed with `skeletons/create` (what the bridge's
//! `propose_skeleton` sends) for a scripted agent's session, and reviewed
//! in the UI.

use std::{
    cell::RefCell,
    collections::HashSet,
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
        AnyWindowHandle, App, Bounds, Context, ElementId, Entity, Focusable as _, Point, Window,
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
    // A fixed sidebar (the default grows with its tabs, and these tests click
    // by position in the review beside it).
    ui.frame(|window, cx| {
        use coqo_ui::test::TestWindowExt as _;
        let width = window.find("sidebar").bounds().size.width;
        let from = window.find("sidebar-handle").bounds().center();
        window.drag(
            from,
            coqo_ui::gpui::point(from.x - (width - px(260.)), from.y),
            cx,
        );
    });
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

    /// [`Self::open_review`], then close the first decision it shows (#561),
    /// for tests about the rows without a popover, scrolled to the top.
    fn open_review_quiet(&mut self, id: &SkeletonId) -> Entity<SkeletonReview> {
        let review = self.open_review(id);
        self.wait_for("the first decision", |ui| {
            ui.cx.read(|cx| review.read(cx).shown_decision().is_some())
        });
        self.frame(|window, cx| review.update(cx, |r, cx| r.close_decision(window, cx)));
        self.cx.run_until_parked();
        self.scroll_to_row(&review, 0);
        review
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

    /// Go to row `ix` of the diff: its file, its line in view.
    fn scroll_to_row(&mut self, review: &Entity<SkeletonReview>, ix: usize) {
        act(self, review, |r, window, cx| r.go_to_row(ix, window, cx));
        self.frame(|_, _| ());
        self.frame(|_, _| ());
    }

    /// Bring line `line` of the shown file's code into view.
    fn reveal_line(&mut self, review: &Entity<SkeletonReview>, line: usize) {
        let editor = self.cx.read(|cx| review.read(cx).editor().cloned());
        if let Some(editor) = editor {
            self.frame(|window, cx| {
                editor.update(cx, |e, cx| {
                    let at = e.line_start(line, cx);
                    e.reveal(at..at, window, cx);
                })
            });
        }
        self.frame(|_, _| ());
    }

    /// Read every file, a screenful at a time, staying on each a little
    /// over a second.
    fn read_through(&mut self, review: &Entity<SkeletonReview>) {
        let n = self.cx.read(|cx| review.read(cx).files().len());
        for fi in 0..n {
            act(self, review, |r, window, cx| r.open_file(fi, window, cx));
            self.frame(|_, _| ());
            let lines = self.cx.read(|cx| {
                review.read(cx).docs()[fi]
                    .as_ref()
                    .map_or(0, |d| d.lines.len())
            });
            let mut line = 0;
            loop {
                self.reveal_line(review, line.min(lines.saturating_sub(1)));
                self.pass(SEEN_AFTER + TICK * 2);
                if line + 1 >= lines {
                    break;
                }
                line = (line + 20).min(lines - 1);
            }
        }
        self.cx.run_until_parked();
    }

    /// Open `card` in the review and wait for it to draw.
    fn open_card(&mut self, review: &Entity<SkeletonReview>, card: review::Card) {
        act(self, review, |r, window, cx| r.open_card(card, window, cx));
        self.wait_for("the card", |ui| ui.exists("code-overlay"));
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
    let review = ui.open_review_quiet(&id);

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
    // One file at a time, as a file tab shows it.
    for fi in 0..3usize {
        act(&mut ui, &review, |r, window, cx| {
            r.open_file(fi, window, cx)
        });
        assert!(ui.exists(("skeleton-file", fi)), "file {fi}'s bar");
        assert_eq!(ui.cx.read(|cx| review.read(cx).shown_file()), fi);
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
    // The code is the diff with the steps as lines of their own, indented
    // as the code, with no number of the file's.
    let (text, labels) = ui.cx.read(|cx| {
        let r = review.read(cx);
        let doc = r.docs()[0].clone().unwrap();
        let labels = doc.labels(&r.files()[0]);
        (doc.text, labels)
    });
    let lines: Vec<&str> = text.lines().collect();
    let s1 = lines
        .iter()
        .position(|l| *l == "    Reject an amount above what is left to refund")
        .expect("s1 is a line of the code");
    assert_eq!(lines[s1 - 1], "    let paid = order.paid;");
    assert_eq!(labels[s1], "", "a step has no line number");
    assert!(
        labels[s1 - 1].trim_end().ends_with('7'),
        "{:?}",
        labels[s1 - 1]
    );

    // Its marker opens its card, with its words and its decision.
    ui.open_card(
        &review,
        review::Card::Step {
            element: "checks".into(),
            step: "s1".into(),
            change: StepChange::Same,
        },
    );
    assert!(ui.exists("skeleton-step-card"));
    assert!(ui.exists("skeleton-step-text"));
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

/// The shown file's editor line of step `step`.
fn step_line(ui: &mut Ui, review: &Entity<SkeletonReview>, step: &str) -> usize {
    ui.cx.read(|cx| {
        let r = review.read(cx);
        let doc = r.docs()[r.shown_file()].as_ref().unwrap();
        doc.lines
            .iter()
            .position(|l| matches!(&l.kind, super::doc::DocKind::Step(g) if g.step == step))
            .expect("the step's line")
    })
}

fn current(ui: &mut Ui, review: &Entity<SkeletonReview>) -> Option<String> {
    ui.cx
        .read(|cx| review.read(cx).current().map(str::to_owned))
}

fn unseen(ui: &mut Ui, review: &Entity<SkeletonReview>, id: &str) -> bool {
    ui.cx
        .read(|cx| review.read(cx).gaps().unseen.iter().any(|e| e == id))
}

#[test]
fn a_step_takes_a_comment_from_the_gutter_with_a_card_open() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    // The review opens on its first decision: a card is open (#561).
    ui.wait_for("the first decision", |ui| {
        ui.cx.read(|cx| review.read(cx).shown_decision().is_some())
    });
    // Step s1's line, which has its number badge in the gutter (#752).
    act(&mut ui, &review, |r, window, cx| {
        r.go_to_element("checks", window, cx)
    });
    ui.frame(|_, _| ());
    let line = step_line(&mut ui, &review, "s1");
    let editor = ui.cx.read(|cx| review.read(cx).editor().cloned().unwrap());
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            let at = e.line_start(line, cx);
            e.focus(window, cx);
            e.set_selections(&std::iter::once(at..at).collect::<Vec<_>>(), cx);
        })
    });
    ui.wait_for("the comment button", |ui| ui.exists("code-ask"));
    assert!(ui.exists("code-overlay"), "with the card open");
    ui.click("code-ask");
    ui.wait_for("the field", |ui| ui.exists("skeleton-composer"));
    let input = ui
        .cx
        .read(|cx| review.read(cx).composer_input().cloned().unwrap());
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text("Say how much", window, cx)));
    ui.click("skeleton-composer-save");
    ui.wait_for("the pending comment", |ui| {
        ui.cx.read(|cx| review.read(cx).comments().len() == 1)
    });
    let comments = ui.cx.read(|cx| review.read(cx).outgoing_comments());
    assert_eq!(
        (comments[0].element.as_deref(), comments[0].step.as_deref()),
        (Some("checks"), Some("s1"))
    );
}

#[test]
fn next_unseen_is_in_the_footer_and_walks_through_the_unseen_elements() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    ui.dismiss_toast();

    // Beside Send back and Approve, on their line (#752).
    let (next, send, approve) = ui.frame(|window, _| {
        (
            window.find("skeleton-next-unseen").bounds(),
            window.find("skeleton-send-back").bounds(),
            window.find("skeleton-approve").bounds(),
        )
    });
    assert_eq!(next.center().y, send.center().y);
    assert_eq!(next.center().y, approve.center().y);
    assert!(next.right() <= send.left(), "{next:?} before {send:?}");

    // Each press marks the element it leaves seen, even with nothing timed
    // seen (the clock does not move), and moves to another one.
    let mut visited = Vec::new();
    let mut left = current(&mut ui, &review);
    while ui.exists("skeleton-next-unseen") {
        assert!(visited.len() < 5, "it ends: {visited:?}");
        ui.click("skeleton-next-unseen");
        ui.frame(|_, _| ());
        if let Some(left) = &left {
            assert!(ui.seen(&review, left), "{left} is seen once left");
        }
        left = current(&mut ui, &review);
        visited.push(left.clone().expect("on an element"));
    }
    let distinct: HashSet<&String> = visited.iter().collect();
    assert!(distinct.len() >= 3, "it walks the elements: {visited:?}");
    assert!(
        ui.cx.read(|cx| review.read(cx).gaps().unseen.is_empty()),
        "every element seen, so Next unseen is gone"
    );
    ui.wait_for("the daemon's marks", |_| {
        get(&daemon, &id, None).review.seen.len() == 4
    });
}

#[test]
fn the_outline_seen_mark_toggles_by_hand() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    let before = current(&mut ui, &review);
    // `old` (the removed file) is element 2.
    assert!(!ui.seen(&review, "old"));
    ui.click(("skeleton-seen-mark", 2usize));
    assert!(ui.seen(&review, "old"));
    assert!(!unseen(&mut ui, &review, "old"));
    assert_eq!(
        current(&mut ui, &review),
        before,
        "it marks; it does not navigate"
    );
    ui.wait_for("the daemon's mark", |_| {
        get(&daemon, &id, None)
            .review
            .seen
            .iter()
            .any(|e| e == "old")
    });

    // And off again: unseen, and it stays so with its lines on screen.
    ui.click(("skeleton-seen-mark", 2usize));
    assert!(!ui.seen(&review, "old"));
    ui.wait_for("the daemon's mark cleared", |_| {
        !get(&daemon, &id, None)
            .review
            .seen
            .iter()
            .any(|e| e == "old")
    });
    act(&mut ui, &review, |r, window, cx| {
        r.go_to_element("old", window, cx)
    });
    ui.pass(SEEN_AFTER * 2);
    assert!(
        !ui.seen(&review, "old"),
        "a mark cleared by hand stays cleared"
    );
    assert!(unseen(&mut ui, &review, "old"));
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
    ui.open_card(&review, review::Card::Comment(1));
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
    ui.open_card(&review, review::Card::Comment(3));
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

// ---- editing (#279) -----------------------------------------------------------------

/// Run `f` on the review inside a window update.
fn act(
    ui: &mut Ui,
    review: &Entity<SkeletonReview>,
    f: impl FnOnce(&mut SkeletonReview, &mut Window, &mut Context<SkeletonReview>),
) {
    let window = ui.window;
    ui.cx.update(|cx| {
        cx.update_window(window, |_, window, cx| {
            review.update(cx, |r, cx| f(r, window, cx))
        })
        .unwrap()
    });
}

/// The stub editor's text replaced by `text`, as the user types it.
fn type_stub(ui: &mut Ui, review: &Entity<SkeletonReview>, text: &str) {
    let editor = ui.cx.read(|cx| {
        review
            .read(cx)
            .stub_editor()
            .cloned()
            .expect("the stub editor")
    });
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            let len = e.text(cx).len();
            let all = std::iter::once(0..len).collect::<Vec<_>>();
            e.set_selections(&all, cx);
            e.type_text(text, window, cx);
        })
    });
}

/// Edit shape `element`'s stub to `text` and save, as the user does.
fn edit_stub(ui: &mut Ui, review: &Entity<SkeletonReview>, element: &str, text: &str) {
    let id = element.to_owned();
    act(ui, review, |r, window, cx| {
        r.start_stub_edit(&id, window, cx)
    });
    ui.wait_for("the stub editor", |ui| ui.exists("skeleton-stub-editor"));
    type_stub(ui, review, text);
    ui.click("skeleton-stub-save");
    ui.wait_for("the stub saved", |ui| {
        ui.cx.read(|cx| {
            let r = review.read(cx);
            r.stub_editor().is_none() && r.stub_text(element).as_deref() == Some(text)
        })
    });
    // The rows follow the stub's new files.
    let want = text.to_owned();
    ui.wait_for("the new stub in the diff", |ui| {
        ui.cx.read(|cx| {
            let r = review.read(cx);
            let ix = r
                .skeleton()
                .unwrap()
                .elements
                .iter()
                .position(|e| e.id == element);
            r.files().iter().any(|f| {
                f.shape == ix
                    && f.lines()
                        .iter()
                        .filter(|l| l.new_line.is_some())
                        .map(|l| format!("{}\n", l.text))
                        .collect::<String>()
                        == want
            })
        })
    });
}

/// Type `text` in the step field and save it.
fn save_step(ui: &mut Ui, review: &Entity<SkeletonReview>, text: &str) {
    ui.wait_for("the step field", |ui| ui.exists("skeleton-step-field"));
    let input = ui.cx.read(|cx| {
        review
            .read(cx)
            .step_field()
            .map(|(_, _, i)| i.clone())
            .unwrap()
    });
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text(text, window, cx)));
    ui.click("skeleton-step-save");
    ui.wait_for("the step saved", |ui| {
        ui.cx.read(|cx| review.read(cx).step_field().is_none())
    });
}

/// The flow's steps, as the review shows them: (id, text, line).
fn steps(ui: &mut Ui, review: &Entity<SkeletonReview>) -> Vec<(String, String, u32)> {
    ui.cx.read(|cx| review.read(cx).step_lines("checks"))
}

/// The flow's steps in the daemon's draft: (id, text, 1-based line).
fn daemon_steps(daemon: &AgentDaemon, id: &SkeletonId) -> Vec<(String, String, u32)> {
    let s = get(daemon, id, None);
    s.elements[3]
        .flow
        .as_ref()
        .unwrap()
        .steps
        .iter()
        .map(|st| {
            (
                st.id.clone(),
                st.text.clone(),
                model::after_line(&st.after) + 1,
            )
        })
        .collect()
}

fn answer(
    daemon: &AgentDaemon,
    id: &SkeletonId,
    d: &str,
    option: Option<&str>,
    text: Option<&str>,
) {
    let params = skm::AnswerDecisionParams {
        id: id.clone(),
        revision: 1,
        decision: d.into(),
        option: option.map(str::to_owned),
        text: text.map(str::to_owned),
    };
    daemon.with_client(async move |client| client.request::<skm::Answer>(params).await.unwrap());
}

/// `ORDERS_STUB` with the amount optional.
fn optional_amount() -> String {
    ORDERS_STUB.replace("amount: u64", "amount: Option<u64>")
}

#[test]
fn an_edited_stub_shows_in_the_diff_is_seen_and_edited_and_approve_writes_it() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    ui.dismiss_toast();
    answer(&daemon, &id, "d1", Some("Settled only"), None);
    ui.wait_for("d1 answered", |ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .skeleton()
                .is_some_and(|s| s.decisions[0].answer.is_some())
        })
    });
    assert!(!ui.seen(&review, "refund-api"));
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).changes_text()),
        "no changes yet"
    );

    // **Edit stub** on the file's header swaps its rows for the editor.
    assert!(ui.exists(("skeleton-stub-edit", 0usize)));
    ui.click(("skeleton-stub-edit", 0usize));
    ui.wait_for("the stub editor", |ui| ui.exists("skeleton-stub-editor"));
    ui.cx.read(|cx| {
        let r = review.read(cx);
        assert_eq!(r.stub_text("refund-api").as_deref(), Some(ORDERS_STUB));
        assert!(
            r.rows()
                .rows
                .iter()
                .all(|row| !matches!(row.kind, RowKind::Line { file: 0, .. })),
            "the editor stands in for the file's rows"
        );
    });
    assert!(
        !ui.cx.read(|cx| review.read(cx).is_edited("refund-api")),
        "nothing is sent before Save"
    );
    let stub = optional_amount();
    type_stub(&mut ui, &review, &stub);
    ui.click("skeleton-stub-save");
    ui.wait_for("the edit", |ui| {
        ui.cx.read(|cx| review.read(cx).is_edited("refund-api"))
    });
    ui.wait_for("the edited stub in the diff", |ui| {
        ui.cx.read(|cx| {
            review.read(cx).files()[0].lines().iter().any(|l| {
                l.kind == LineKind::Added
                    && l.text == "pub fn process_refund(order: &Order, amount: Option<u64>) -> Result<(), String> {"
            })
        })
    });

    // Edited by the user, and seen by editing it: in the daemon and the tab.
    let s = get(&daemon, &id, None);
    assert_eq!(s.review.edited, ["refund-api"]);
    assert!(s.review.seen.contains(&"refund-api".to_owned()));
    assert!(ui.seen(&review, "refund-api"));
    assert_eq!(
        s.elements[0].shape.as_ref().unwrap().stub.as_deref(),
        Some(stub.as_str())
    );
    assert!(ui.exists(("skeleton-edited", 0usize)), "the diff's mark");
    assert!(
        ui.exists(("skeleton-outline-edited", 0usize)),
        "the outline's"
    );
    assert!(ui.exists(("skeleton-revert", 0usize)));
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).changes_text()),
        "1 element edited"
    );
    assert!(
        s.decisions[0].answer.is_some(),
        "an edit never clears an answer"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("src/orders.rs")).unwrap(),
        ORDERS,
        "nothing is written before approval"
    );

    // Approve writes the edited stub, and the agent gets the edit.
    let mark = skm::MarkSeenParams {
        id: id.clone(),
        revision: 1,
        elements: vec!["policy".into(), "old".into(), "checks".into()],
    };
    daemon.with_client(async move |client| client.request::<skm::MarkSeen>(mark).await.unwrap());
    answer(&daemon, &id, "d2", None, Some("Per shop"));
    ui.wait_for("ready", |ui| ui.blocked(&review).is_none());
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
        stub
    );
    let edits = get(&daemon, &id, None).outcome.unwrap().edits;
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].element, "refund-api");
    assert!(
        edits[0]
            .diff
            .contains("+pub fn process_refund(order: &Order, amount: Option<u64>)"),
        "{}",
        edits[0].diff
    );
}

#[test]
fn revert_to_proposal_drops_the_edit() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    // The toast sits over the stub editor's Save.
    ui.dismiss_toast();

    // **Revert to proposal**.
    edit_stub(&mut ui, &review, "refund-api", &optional_amount());
    assert_eq!(get(&daemon, &id, None).review.edited, ["refund-api"]);
    ui.click(("skeleton-revert", 0usize));
    ui.wait_for("the edit dropped", |ui| {
        ui.cx.read(|cx| !review.read(cx).is_edited("refund-api"))
    });
    assert!(get(&daemon, &id, None).review.edited.is_empty());
    ui.wait_for("the proposal's stub", |ui| {
        ui.cx
            .read(|cx| review.read(cx).stub_text("refund-api").as_deref() == Some(ORDERS_STUB))
    });
    assert!(!ui.exists(("skeleton-edited", 0usize)));
    assert!(!ui.exists(("skeleton-revert", 0usize)));
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).changes_text()),
        "no changes yet"
    );

    // Editing it back to the proposal's text drops it too.
    edit_stub(&mut ui, &review, "refund-api", &optional_amount());
    edit_stub(&mut ui, &review, "refund-api", ORDERS_STUB);
    ui.wait_for("the edit dropped", |ui| {
        ui.cx.read(|cx| !review.read(cx).is_edited("refund-api"))
    });
    assert!(get(&daemon, &id, None).review.edited.is_empty());

    // Cancel changes nothing.
    act(&mut ui, &review, |r, window, cx| {
        r.start_stub_edit("refund-api", window, cx)
    });
    ui.wait_for("the stub editor", |ui| ui.exists("skeleton-stub-editor"));
    type_stub(&mut ui, &review, "pub struct Nothing;\n");
    ui.click("skeleton-stub-cancel");
    ui.wait_for("the editor closed", |ui| !ui.exists("skeleton-stub-editor"));
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).stub_text("refund-api")),
        Some(ORDERS_STUB.to_owned())
    );
    assert!(get(&daemon, &id, None).review.edited.is_empty());
}

#[test]
fn steps_are_reworded_added_moved_and_deleted() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    let first = |text: &str| -> (String, String, u32) { ("s1".into(), text.into(), 6) };
    assert_eq!(
        steps(&mut ui, &review),
        [
            first("Reject an amount above what is left to refund"),
            (
                "s2".into(),
                "Record the partial refund with the order's currency".into(),
                7
            ),
        ]
    );
    // The flow's code is lines 5 to 9; the stub replaces line 5 (the
    // signature), so a step cannot go after it.
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).anchor_lines("checks")),
        [6, 7, 8, 9]
    );

    // Reword s1 in place.
    act(&mut ui, &review, |r, window, cx| {
        r.start_reword("checks", "s1", window, cx)
    });
    ui.wait_for("the field on s1", |ui| {
        ui.cx.read(|cx| {
            review.read(cx).step_field().is_some_and(|(e, t, _)| {
                e == "checks" && *t == review::StepTarget::Reword("s1".into())
            })
        })
    });
    save_step(&mut ui, &review, "Reject an amount above what is left");
    ui.wait_for("s1 reworded", |ui| {
        steps(ui, &review)[0].1 == "Reject an amount above what is left"
    });
    assert_eq!(
        daemon_steps(&daemon, &id)[0],
        first("Reject an amount above what is left"),
        "the step keeps its line"
    );
    let s = get(&daemon, &id, None);
    assert_eq!(s.review.edited, ["checks"]);
    assert!(
        s.review.seen.contains(&"checks".to_owned()),
        "editing a step is seeing its flow"
    );
    assert!(ui.seen(&review, "checks"));
    let card = |step: &str| review::Card::Step {
        element: "checks".into(),
        step: step.into(),
        change: StepChange::Same,
    };
    ui.open_card(&review, card("s1"));
    assert!(ui.exists("skeleton-step-edited"), "edited by you");
    assert!(ui.exists(("skeleton-edited", 3usize)), "on the file's bar");
    assert!(ui.exists(("skeleton-outline-edited", 3usize)));

    // "+ Add a step after it" on the last step's card opens the field
    // after it.
    ui.open_card(&review, card("s2"));
    ui.click("skeleton-add-step");
    ui.wait_for("the new step's field", |ui| ui.exists("skeleton-new-step"));
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).step_field().map(|(_, t, _)| t.clone())),
        Some(review::StepTarget::Add { index: 2, after: 7 })
    );
    ui.click("skeleton-step-cancel");
    ui.wait_for("no field", |ui| !ui.exists("skeleton-new-step"));
    assert_eq!(daemon_steps(&daemon, &id).len(), 2, "Cancel adds nothing");

    // Add a step after line 8 (`Ok(())`): third, after s2.
    act(&mut ui, &review, |r, window, cx| {
        r.add_step_after_line("checks", 8, window, cx)
    });
    ui.wait_for("the new step's field", |ui| ui.exists("skeleton-new-step"));
    ui.cx.read(|cx| {
        let r = review.read(cx);
        let ix = r
            .rows()
            .rows
            .iter()
            .position(|row| matches!(row.kind, RowKind::NewStep { .. }))
            .unwrap();
        assert_eq!(line_text(r, ix - 1).as_deref(), Some("    Ok(())"));
    });
    save_step(&mut ui, &review, "Return what is left");
    ui.wait_for("three steps", |ui| steps(ui, &review).len() == 3);
    let added = daemon_steps(&daemon, &id)[2].clone();
    assert_eq!((added.1.as_str(), added.2), ("Return what is left", 8));
    ui.cx.read(|cx| {
        let r = review.read(cx);
        let row = ghost_row(r, &added.0);
        assert_eq!(line_text(r, row - 1).as_deref(), Some("    Ok(())"));
        let RowKind::Ghost(g) = &r.rows().rows[row].kind else {
            panic!("a ghost row");
        };
        assert_eq!(g.number, 3);
        assert!(r.step_edited("checks", &added.0));
    });

    // "+ Step" on a line of the flow's code goes there; not outside it.
    ui.cx.read(|cx| {
        let r = review.read(cx);
        let s2 = ghost_row(r, "s2");
        assert_eq!(
            r.line_step_place(s2 - 1),
            Some(("checks".to_owned(), 7)),
            "record(paid)?;"
        );
        let struct_line = (0..r.rows().rows.len())
            .find(|&ix| line_text(r, ix).as_deref() == Some("pub struct Order {"))
            .unwrap();
        assert_eq!(r.line_step_place(struct_line), None, "line 1 is outside");
    });

    // Move s1 down a line: after line 7, still first. Up, it has nowhere
    // to go.
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).move_target("checks", "s1", false)),
        None
    );
    act(&mut ui, &review, |r, window, cx| {
        r.move_step("checks", "s1", true, window, cx)
    });
    ui.wait_for("s1 moved", |ui| steps(ui, &review)[0].2 == 7);
    let ids = |v: Vec<(String, String, u32)>| -> Vec<(String, u32)> {
        v.into_iter().map(|(id, _, l)| (id, l)).collect()
    };
    assert_eq!(
        ids(daemon_steps(&daemon, &id)),
        [
            ("s1".to_owned(), 7),
            ("s2".to_owned(), 7),
            (added.0.clone(), 8)
        ]
    );
    // Again: past s2 on the same line, so they swap.
    act(&mut ui, &review, |r, window, cx| {
        r.move_step("checks", "s1", true, window, cx)
    });
    ui.wait_for("s1 after s2", |ui| steps(ui, &review)[0].0 == "s2");
    assert_eq!(
        ids(daemon_steps(&daemon, &id)),
        [
            ("s2".to_owned(), 7),
            ("s1".to_owned(), 7),
            (added.0.clone(), 8)
        ]
    );
    ui.cx.read(|cx| {
        let r = review.read(cx);
        assert!(
            ghost_row(r, "s2") < ghost_row(r, "s1"),
            "the rows follow the order"
        );
        let RowKind::Ghost(g) = &r.rows().rows[ghost_row(r, "s1")].kind else {
            panic!("a ghost row");
        };
        assert_eq!(g.number, 2);
    });
    // The last step cannot go past the flow's last line.
    act(&mut ui, &review, |r, window, cx| {
        r.move_step("checks", &added.0, true, window, cx)
    });
    ui.wait_for("moved to the last line", |ui| steps(ui, &review)[2].2 == 9);
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).move_target("checks", &added.0, true)),
        None
    );

    // Delete s2.
    act(&mut ui, &review, |r, window, cx| {
        r.delete_step("checks", "s2", window, cx)
    });
    ui.wait_for("s2 deleted", |ui| steps(ui, &review).len() == 2);
    assert_eq!(
        ids(daemon_steps(&daemon, &id)),
        [("s1".to_owned(), 7), (added.0.clone(), 9)]
    );
    ui.cx.read(|cx| {
        let r = review.read(cx);
        assert!(!r.rows().steps.contains_key("s2"));
        assert!(r.rows().steps.contains_key("s1"));
    });
    assert!(ui.exists("skeleton-outline-step-checks-1"));
    assert!(
        !ui.exists("skeleton-outline-step-checks-2"),
        "the outline follows"
    );

    // Reverting the flow brings the proposal's steps back.
    ui.click(("skeleton-revert", 3usize));
    ui.wait_for("the proposal's steps", |ui| {
        ids(steps(ui, &review)) == [("s1".to_owned(), 6), ("s2".to_owned(), 7)]
    });
    assert!(get(&daemon, &id, None).review.edited.is_empty());
    ui.open_card(&review, card("s1"));
    assert!(ui.exists("skeleton-step-card"));
    assert!(!ui.exists("skeleton-step-edited"));
}

/// Whether the review's files and rows are its skeleton's own: each stub is
/// the new side of its file and, against the working tree, the ghost rows
/// are the flows' steps, in order.
fn matches_skeleton(r: &SkeletonReview) -> Result<(), String> {
    let Some(s) = r.skeleton() else {
        return Ok(());
    };
    for f in r.files() {
        let Some(ix) = f.shape else {
            continue;
        };
        let Some(e) = s.elements.get(ix) else {
            return Err(format!("{}: r{} has no element {ix}", f.path, s.revision));
        };
        let Some(stub) = e.shape.as_ref().and_then(|sh| sh.stub.as_deref()) else {
            continue;
        };
        let new: Vec<&str> = f
            .lines()
            .iter()
            .filter(|l| l.kind != LineKind::Removed)
            .map(|l| l.text.as_str())
            .collect();
        if new != stub.lines().collect::<Vec<_>>() {
            return Err(format!("{}: not r{}'s stub", f.path, s.revision));
        }
    }
    if r.compare() != Compare::WorkingTree {
        return Ok(());
    }
    let mut all = HashSet::new();
    for e in &s.elements {
        let Some(flow) = &e.flow else {
            continue;
        };
        let rows: Vec<Option<usize>> = flow
            .steps
            .iter()
            .map(|st| r.rows().steps.get(&st.id).copied())
            .collect();
        if rows.iter().any(Option::is_none) || !rows.windows(2).all(|w| w[0] < w[1]) {
            return Err(format!("{}: the rows are not its steps: {rows:?}", e.id));
        }
        all.extend(flow.steps.iter().map(|st| st.id.as_str()));
    }
    match r.rows().steps.keys().find(|k| !all.contains(k.as_str())) {
        Some(k) => Err(format!("step {k} has a row but is not in r{}", s.revision)),
        None => Ok(()),
    }
}

/// An edit's result and a new revision show together with their files:
/// at every notify, the rows and files are the skeleton's own (#680). The
/// revision before stays until then; a mix of the two made the rows lag
/// on a slow file read.
#[test]
fn the_rows_and_files_are_the_shown_revisions_own_at_every_notify() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (session, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    let mismatches = Rc::new(RefCell::new(Vec::new()));
    let _check = ui.cx.update(|cx| {
        let mismatches = mismatches.clone();
        cx.observe(&review, move |review, cx| {
            if let Err(e) = matches_skeleton(review.read(cx)) {
                mismatches.borrow_mut().push(e);
            }
        })
    });
    assert_eq!(ui.cx.read(|cx| matches_skeleton(review.read(cx))), Ok(()));

    // Edits: s1 a line down, then past s2.
    act(&mut ui, &review, |r, window, cx| {
        r.move_step("checks", "s1", true, window, cx)
    });
    ui.wait_for("s1 moved", |ui| steps(ui, &review)[0].2 == 7);
    act(&mut ui, &review, |r, window, cx| {
        r.move_step("checks", "s1", true, window, cx)
    });
    ui.wait_for("s1 after s2", |ui| steps(ui, &review)[0].0 == "s2");
    ui.cx.read(|cx| {
        let r = review.read(cx);
        assert!(ghost_row(r, "s2") < ghost_row(r, "s1"));
    });

    // A new revision: its policy shows with it.
    let policy = POLICY.replace("refunds already made", "refunds made or pending");
    propose(&mut ui, &daemon, &session, draft(&policy));
    ui.wait_for("r2", |ui| {
        ui.cx
            .read(|cx| review.read(cx).skeleton().is_some_and(|s| s.revision == 2))
    });
    let files = ui.cx.read(|cx| review.read(cx).files().to_vec());
    let policy_file = files.iter().find(|f| f.path == "src/policy.rs").unwrap();
    assert_eq!(
        (policy_file.diff.additions, policy_file.diff.deletions),
        (1, 1)
    );
    assert_eq!(*mismatches.borrow(), Vec::<String>::new());
}

#[test]
fn send_back_carries_the_edits_and_keeps_the_answers() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    ui.dismiss_toast();
    answer(&daemon, &id, "d1", Some("Count pending and settled"), None);

    edit_stub(&mut ui, &review, "refund-api", &optional_amount());
    act(&mut ui, &review, |r, window, cx| {
        r.start_reword("checks", "s2", window, cx)
    });
    save_step(&mut ui, &review, "Record the partial refund");
    ui.wait_for("s2 reworded", |ui| {
        steps(ui, &review)[1].1 == "Record the partial refund"
    });
    comment(
        &mut ui,
        &review,
        CommentAt::Step {
            element: "checks".into(),
            step: "s1".into(),
        },
        "Say how much is left",
    );
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).changes_text()),
        "1 comment · 2 elements edited"
    );
    let s = get(&daemon, &id, None);
    assert_eq!(
        s.decisions[0]
            .answer
            .as_ref()
            .and_then(|a| a.option.as_deref()),
        Some("Count pending and settled"),
        "edits never clear answers"
    );

    ui.click("skeleton-send-back");
    ui.wait_for("the send-back field", |ui| {
        ui.exists("skeleton-send-back-form")
    });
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
    let outcome = s.outcome.clone().expect("an outcome");
    let edited: Vec<&str> = outcome.edits.iter().map(|e| e.element.as_str()).collect();
    assert_eq!(edited, ["refund-api", "checks"]);
    assert!(outcome.edits[0].diff.contains("amount: Option<u64>"));
    assert!(
        outcome.edits[1]
            .diff
            .contains("+Record the partial refund (after line 7)"),
        "{}",
        outcome.edits[1].diff
    );
    assert_eq!(outcome.comments.len(), 1);
    assert!(s.decisions[0].answer.is_some());
    assert!(
        !ui.exists(("skeleton-stub-edit", 0usize)),
        "a closed revision"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("src/orders.rs")).unwrap(),
        ORDERS
    );
}

#[test]
fn the_review_opens_with_the_intent_and_a_one_line_outline() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);

    // The overview: the proposal's summary and the counts, once.
    assert!(ui.exists("skeleton-overview"));
    assert!(ui.exists("skeleton-overview-summary"));
    assert!(ui.exists("skeleton-overview-counts"));
    let counts = ui.cx.read(|cx| review.read(cx).overview_counts());
    assert_eq!(counts, "3 files · 4 elements · 2 flow steps · 2 decisions");
    let s = ui
        .cx
        .read(|cx| review.read(cx).skeleton().cloned().unwrap());
    assert!(!s.summary.trim().is_empty(), "the draft carries a summary");
    // The header no longer repeats the counts.
    assert!(!ui.exists("skeleton-seen-count"));
    assert!(!ui.exists("skeleton-decisions-count"));

    // The outline has a row per element, step and decision (the role is in
    // the tooltip, not on the row).
    for ix in 0..4usize {
        assert!(ui.exists(("skeleton-outline-element", ix)));
        assert!(ui.exists(("skeleton-seen-mark", ix)));
    }
    assert!(ui.exists("skeleton-outline-step-checks-0"));
    assert!(ui.exists(("skeleton-decision-card", 1usize)));
}

#[test]
fn the_open_decision_marks_its_range_and_closing_it_clears_the_mark() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    assert!(ui.cx.read(|cx| review.read(cx).marked_rows().is_empty()));
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.open_decision("d1", window, cx))
        })
        .unwrap()
    });
    ui.wait_for("the popover", |ui| ui.exists("skeleton-decision"));
    let marked = ui.cx.read(|cx| review.read(cx).marked_rows());
    assert_eq!(marked.len(), 2, "both of the flow's steps are marked");
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.close_decision(window, cx))
        })
        .unwrap()
    });
    ui.wait_for("the popover to close", |ui| !ui.exists("skeleton-decision"));
    assert!(ui.cx.read(|cx| review.read(cx).marked_rows().is_empty()));
}

/// A multi-row decision marks every row of its range as one box (the first
/// row has the top edge, the last the bottom), and closing the popover
/// clears it.
#[test]
fn a_multi_row_decision_marks_every_row_of_its_range() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.open_decision("d2", window, cx))
        })
        .unwrap()
    });
    ui.wait_for("the popover", |ui| ui.exists("skeleton-decision"));
    let (added, edges) = ui.cx.read(|cx| {
        let r = review.read(cx);
        let host = &r.rows().rows[r.rows().decisions["d2"]];
        let file = match host.kind {
            RowKind::Line { file, .. } => file,
            _ => panic!("d2 sits on a line"),
        };
        let added = r.files()[file]
            .lines()
            .iter()
            .filter(|l| l.kind == coqo_protocol::methods::git::LineKind::Added)
            .count();
        let edges: Vec<_> = r.rows().rows.iter().filter_map(|row| row.range).collect();
        (added, edges)
    });
    assert!(added > 1, "the policy stub has several lines");
    assert_eq!(edges.len(), added, "every changed row is in the range");
    assert_eq!(edges.iter().filter(|e| e.0).count(), 1, "one first row");
    assert_eq!(edges.iter().filter(|e| e.1).count(), 1, "one last row");
    assert!(edges.first().unwrap().0 && edges.last().unwrap().1);
    // A flow's range is all its current steps.
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.open_decision("d1", window, cx))
        })
        .unwrap()
    });
    ui.wait_for("d1", |ui| {
        ui.cx
            .read(|cx| review.read(cx).shown_decision() == Some("d1"))
    });
    ui.cx.read(|cx| {
        let r = review.read(cx);
        let (s1, s2) = (r.rows().steps["s1"], r.rows().steps["s2"]);
        assert!(r.rows().rows[s1].range.is_some_and(|e| e.0 && !e.1));
        assert!(r.rows().rows[s2].range.is_some_and(|e| !e.0 && e.1));
    });
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.close_decision(window, cx))
        })
        .unwrap()
    });
    ui.wait_for("the popover to close", |ui| !ui.exists("skeleton-decision"));
    assert!(ui.cx.read(|cx| review.read(cx).marked_rows().is_empty()));
}

/// A decision about a one-line element marks that one row, with all edges.
#[test]
fn a_single_row_decision_marks_its_one_row() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let session = session(&mut ui, &daemon, &project);
    let id = propose(&mut ui, &daemon, &session, draft("pub fn one() {}\n"));
    let review = ui.open_review(&id);
    ui.cx.update(|cx| {
        cx.update_window(ui.window, |_, window, cx| {
            review.update(cx, |r, cx| r.open_decision("d2", window, cx))
        })
        .unwrap()
    });
    ui.wait_for("the popover", |ui| ui.exists("skeleton-decision"));
    let edges: Vec<_> = ui.cx.read(|cx| {
        let rows = review.read(cx).rows();
        rows.rows.iter().filter_map(|row| row.range).collect()
    });
    assert_eq!(edges, vec![(true, true)]);
}

/// The stub diff uses the editor's highlight theme, and follows it: after
/// the appearance changes its colours are the new theme's, not the ones it
/// was loaded with (dark-theme colours left on the light panel was the bug).
#[test]
fn the_stub_diff_follows_the_editors_syntax_theme() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    let keyword = |ui: &mut Ui| {
        ui.cx
            .read(|cx| coqo_ui::ActiveTokens::tokens(cx).palette.lavender.hsla())
    };
    let dark_keyword = keyword(&mut ui);
    let colors = ui.cx.read(|cx| review.read(cx).syntax_colors());
    assert!(
        colors.contains(&dark_keyword),
        "keywords use the theme's lavender"
    );

    ui.cx
        .update(|cx| coqo_ui::theme::apply(Appearance::Light, None, cx));
    ui.wait_for("the colours to follow", |ui| {
        let light = keyword(ui);
        light != dark_keyword
            && ui
                .cx
                .read(|cx| review.read(cx).syntax_colors().contains(&light))
    });
    let colors = ui.cx.read(|cx| review.read(cx).syntax_colors());
    assert!(
        !colors.contains(&dark_keyword),
        "no colour of the old theme is left"
    );
}

/// #417: the decision card changes an answer by picking another option and
/// clears it with **Clear answer**, which shows only while answered.
#[test]
fn the_card_changes_and_clears_the_answer() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    ui.wait_for("d1 shown", |ui| {
        ui.cx
            .read(|cx| review.read(cx).shown_decision() == Some("d1"))
    });
    let option = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            review.read(cx).skeleton().and_then(|s| {
                s.decisions[0]
                    .answer
                    .as_ref()
                    .map(|a| a.option.clone().unwrap_or_default())
            })
        })
    };
    assert!(
        !ui.exists("skeleton-decision-clear"),
        "nothing to clear yet"
    );
    ui.click(("skeleton-option", 0usize));
    ui.wait_for("d1 answered", |ui| option(ui).is_some());
    // Changing: another option replaces it.
    ui.click(("skeleton-option", 1usize));
    ui.wait_for("d1 changed", |ui| {
        option(ui).is_some_and(|o| o != "Count pending and settled")
    });
    // Clearing: no answer again, and the card stays open.
    ui.wait_for("Clear answer shown", |ui| {
        ui.exists("skeleton-decision-clear")
    });
    ui.click("skeleton-decision-clear");
    ui.wait_for("d1 cleared", |ui| option(ui).is_none());
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).shown_decision().map(str::to_owned))
            .as_deref(),
        Some("d1")
    );
    ui.wait_for("Clear answer gone", |ui| {
        !ui.exists("skeleton-decision-clear")
    });
}

/// #561: the agent's decisions show where the user reads, without a click
/// in the outline: the first unanswered one is open when the review opens
/// (board 9), and Done on an answered one goes on to the next.
#[test]
fn the_first_unanswered_decision_shows_without_a_click_and_done_goes_on() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    ui.wait_for("d1 shown", |ui| {
        ui.cx
            .read(|cx| review.read(cx).shown_decision() == Some("d1"))
    });
    assert!(ui.exists("skeleton-decision"));
    assert!(ui.exists("skeleton-decision-question"));
    // It does not take the keyboard from the tab.
    let words = ui
        .cx
        .read(|cx| review.read(cx).own_words().cloned().unwrap());
    assert!(!ui.frame(|window, cx| words.read(cx).focus_handle(cx).is_focused(window)));

    // An option answers it and leaves it open; Done goes on to d2.
    ui.click(("skeleton-option", 0usize));
    ui.wait_for("d1 answered", |ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .skeleton()
                .is_some_and(|s| s.decisions[0].answer.is_some())
        })
    });
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).shown_decision().map(str::to_owned))
            .as_deref(),
        Some("d1")
    );
    ui.click("skeleton-decision-done");
    ui.wait_for("d2 shown", |ui| {
        ui.cx
            .read(|cx| review.read(cx).shown_decision() == Some("d2"))
    });

    // The last one answered with Done: nothing is left to show.
    let words = ui
        .cx
        .read(|cx| review.read(cx).own_words().cloned().unwrap());
    ui.frame(|window, cx| words.update(cx, |w, cx| w.set_text("In settings", window, cx)));
    ui.click("skeleton-decision-done");
    ui.wait_for("both answered", |ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .skeleton()
                .is_some_and(|s| s.decisions.iter().all(|d| d.answer.is_some()))
        })
    });
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).shown_decision().map(str::to_owned)),
        None
    );
}

/// #561: the proposing session's open questions pinned to code show in the
/// review: under their line when the file is in it, counted in the header,
/// and listed in the outline, and are answered right there.
#[test]
fn the_proposing_sessions_questions_show_in_the_review() {
    use coqo_protocol::methods::{
        editor::LineRange,
        questions::{self as qm, NewAnchor, NewOption, QuestionKind, QuestionStatus},
    };

    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (session, id) = proposed(&mut ui, &daemon, &project);
    let ws = ui.workspace().unwrap();
    let root = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .current()
            .unwrap()
            .roots[0]
            .id
    });
    let ask = |path: &str, line: u32, body: &str| qm::CreateParams {
        origin: None,
        workspace: ws.clone(),
        session: session.0.clone(),
        kind: QuestionKind::Decision,
        body: body.into(),
        options: vec![
            NewOption {
                label: "Yes".into(),
                description: None,
            },
            NewOption {
                label: "No".into(),
                description: None,
            },
        ],
        severity: None,
        anchors: vec![NewAnchor {
            root,
            path: path.into(),
            lines: LineRange {
                start: line,
                end: line,
            },
        }],
    };
    // One on a line of a file in the review, one elsewhere.
    let mut here = ask("src/orders.rs", 5, "Can `paid` be zero here?");
    // Two lines: `let paid` and `record(paid)?`.
    here.anchors[0].lines.end = 6;
    let elsewhere = ask("src/lib.rs", 0, "Keep the old module public?");
    let (here, elsewhere) = daemon.with_client(async move |client| {
        (
            client.request::<qm::Create>(here).await.unwrap().id,
            client.request::<qm::Create>(elsewhere).await.unwrap().id,
        )
    });

    let review = ui.open_review(&id);
    ui.wait_for("the question's row", |ui| {
        ui.cx
            .read(|cx| review.read(cx).rows().questions.contains_key(&here))
    });
    let (row, line_above, elsewhere_row, count) = ui.cx.read(|cx| {
        let r = review.read(cx);
        let row = r.rows().questions[&here];
        let above = (0..row).rev().find_map(|ix| line_text(r, ix));
        (
            row,
            above,
            r.rows().questions.get(&elsewhere).copied(),
            r.session_questions(cx).len(),
        )
    });
    assert_eq!(
        line_above.as_deref(),
        Some("    let paid = order.paid;"),
        "under the line it is pinned to"
    );
    assert_eq!(elsewhere_row, None, "its file is not in the review");
    assert_eq!(count, 2);
    assert!(ui.exists("skeleton-questions-count"));
    assert!(ui.exists(("skeleton-question-card", 0usize)));
    assert!(ui.exists(("skeleton-question-card", 1usize)));

    // Its marker covers every line of its range.
    let marked = ui.cx.read(|cx| {
        let r = review.read(cx);
        let doc = r.docs()[0].clone().unwrap();
        let marker = r
            .editor()
            .unwrap()
            .read(cx)
            .markers()
            .into_iter()
            .find(|m| r.marker_target(m.id) == Some(&review::Target::Question(here)))
            .expect("the question's marker");
        doc.text[marker.range].to_owned()
    });
    for line in ["let paid = order.paid;", "record(paid)?;"] {
        assert!(marked.contains(line), "{line:?} in {marked:?}");
    }
    ui.scroll_to_row(&review, row);

    // Answered in the review, in the file tab's question card: its marker
    // goes, the count with it.
    ui.open_card(&review, review::Card::Question(here));
    assert!(ui.exists("question-popover"));
    ui.click(("question-option", 0usize));
    ui.click("question-send");
    ui.wait_for("the question answered", |ui| {
        ui.cx
            .read(|cx| !review.read(cx).rows().questions.contains_key(&here))
    });
    let status = daemon.with_client(async move |client| {
        client
            .request::<qm::Get>(qm::QuestionParams { id: here })
            .await
            .unwrap()
            .status
    });
    assert_eq!(status, QuestionStatus::Answered);
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).session_questions(cx).len()),
        1
    );
    assert!(!ui.exists(("skeleton-question-card", 1usize)));
    assert!(!ui.exists("question-popover"), "its card closed with it");
}

/// #610: a decision opens in the code's own card (the file tab's, at its
/// marker), and while it is open its marker covers every line it is
/// about.
#[test]
fn a_decision_opens_as_the_in_code_card_over_its_whole_range() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    assert_eq!(ui.cx.read(|cx| review.read(cx).card().cloned()), None);
    act(&mut ui, &review, |r, window, cx| {
        r.open_decision("d2", window, cx)
    });
    ui.wait_for("the card", |ui| ui.exists("skeleton-decision"));

    // In the policy's file, as the editor's overlay at d2's marker.
    let (fi, anchor, marker, text, added) = ui.cx.read(|cx| {
        let r = review.read(cx);
        let fi = r.shown_file();
        let editor = r.editor().unwrap().read(cx);
        let anchor = editor.overlay_anchor();
        let Some(coqo_ui::editor::OverlayAnchor::Marker(m)) = anchor else {
            panic!("the card is at a marker: {anchor:?}");
        };
        let marker = editor.markers().into_iter().find(|k| k.id == m).unwrap();
        let doc = r.docs()[fi].clone().unwrap();
        let added: Vec<String> = r.files()[fi]
            .lines()
            .iter()
            .filter(|l| l.kind == LineKind::Added)
            .map(|l| l.text.clone())
            .collect();
        (fi, anchor, marker, doc.text, added)
    });
    assert_eq!(fi, 1, "src/policy.rs");
    assert!(anchor.is_some());
    assert!(ui.exists("code-overlay"));
    let window = ui.window;
    ui.cx.update(|cx| {
        cx.update_window(window, |_, window, _| {
            let card = window.find("skeleton-decision").bounds();
            let overlay = window.find("code-overlay").bounds();
            assert!(
                overlay.contains(&card.origin),
                "the decision is in the code's card: {card:?} in {overlay:?}"
            );
        })
        .unwrap()
    });
    // Every line of the new file, first to last.
    assert!(added.len() > 1);
    let range = &text[marker.range.clone()];
    for line in &added {
        assert!(range.contains(line.as_str()), "{line:?} in the range");
    }
    assert!(marker.outline.is_some(), "the open range is outlined");

    // Closed, the marker is d2's line again.
    act(&mut ui, &review, |r, window, cx| {
        r.close_decision(window, cx)
    });
    ui.wait_for("the card to close", |ui| !ui.exists("skeleton-decision"));
    let lines = ui.cx.read(|cx| {
        let r = review.read(cx);
        let editor = r.editor().unwrap().read(cx);
        assert_eq!(editor.overlay_anchor(), None);
        let doc = r.docs()[r.shown_file()].clone().unwrap();
        editor
            .markers()
            .into_iter()
            .map(|m| doc.text[m.range].lines().count())
            .max()
            .unwrap_or(0)
    });
    assert!(lines <= 1, "no range is marked once it closes");
}

/// Offscreen screenshots of the review (board 9): r1 with a pending
/// comment and decision d1's popover open, as `coqo-skeleton-{dark,light}.png`,
/// and its ready state, every decision answered and every element seen, as
/// `coqo-skeleton-ready-{dark,light}.png`, and between them the editing
/// state (#279: a step reworded, a stub in the editor) as
/// `coqo-skeleton-edit-{dark,light}.png`, in `$COQO_SHOT_DIR` (default:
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

        // Editing (#279): a step reworded, and the policy's stub open in
        // the editor.
        cx.update_window(handle, |_, window, cx| {
            r.update(cx, |r, cx| {
                r.close_decision(window, cx);
                r.start_reword("checks", "s1", window, cx);
                if let Some((_, _, input)) = r.step_field() {
                    let input = input.clone();
                    input.update(cx, |i, cx| {
                        i.set_text("Reject an amount above what is left", window, cx)
                    });
                }
                r.save_step_field(window, cx);
            })
        })
        .unwrap();
        settle(&mut cx, &|cx| r.read(cx).is_edited("checks"));
        cx.update_window(handle, |_, window, cx| {
            r.update(cx, |r, cx| r.start_stub_edit("policy", window, cx))
        })
        .unwrap();
        settle(&mut cx, &|cx| r.read(cx).stub_editor().is_some());
        shoot(&mut cx, format!("coqo-skeleton-edit-{name}.png"));
        cx.update_window(handle, |_, window, cx| {
            r.update(cx, |r, cx| {
                r.cancel_stub_edit(cx);
                r.revert("checks", window, cx);
            })
        })
        .unwrap();
        settle(&mut cx, &|cx| !r.read(cx).is_edited("checks"));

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

#[test]
fn the_intent_renders_as_markdown() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let session = session(&mut ui, &daemon, &project);
    let mut d = draft(POLICY);
    d["summary"] = json!("## Plan\n\n- first\n- second\n- third\n\nUse `refund()` and **cap** it.");
    let id = propose(&mut ui, &daemon, &session, d);
    ui.open_review(&id);
    // Raw, the text would be a line or two; rendered, the heading, the
    // three list items and the paragraph stack.
    ui.frame(|window, _| {
        let b = window.find("skeleton-overview-summary").bounds();
        assert!(b.size.height > px(90.), "the intent is not rendered: {b:?}");
    });
}

#[test]
fn the_outline_rows_keep_their_height_and_the_panel_scrolls() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let _review = ui.open_review_quiet(&id);
    // The outline's rows and decision cards are taller than the panel: they
    // keep their height and the panel scrolls. They used to be squeezed
    // (28 px rows to 20) and painted over each other.
    ui.frame(|window, _| {
        let rows: Vec<(ElementId, Bounds<coqo_ui::gpui::Pixels>)> = (0..4usize)
            .map(|ix| ElementId::from(("skeleton-outline-element", ix)))
            .chain(
                [
                    "refund-api-0",
                    "policy-0",
                    "policy-1",
                    "old-0",
                    "checks-0",
                    "checks-1",
                ]
                .map(|s| ElementId::Name(format!("skeleton-outline-step-{s}").into())),
            )
            .filter_map(|id| Some((id.clone(), window.try_find(id)?.bounds())))
            .collect();
        assert!(rows.len() >= 8, "drawn: {rows:?}");
        let mut sorted = rows.clone();
        sorted.sort_by(|a, b| a.1.top().partial_cmp(&b.1.top()).unwrap());
        for (id, b) in &sorted {
            assert!(b.size.height >= px(25.5), "{id:?} squeezed to {b:?}");
        }
        for pair in sorted.windows(2) {
            assert!(
                pair[0].1.bottom() <= pair[1].1.top() + px(0.5),
                "{:?} {:?} paints over {:?} {:?}",
                pair[0].0,
                pair[0].1,
                pair[1].0,
                pair[1].1
            );
        }
    });
}
