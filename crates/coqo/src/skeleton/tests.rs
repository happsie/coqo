// SPDX-License-Identifier: Apache-2.0

//! The skeleton review against a real `coqod` served in-process: the
//! skeleton is proposed with `skeletons/create` (what the bridge's
//! `propose_skeleton` sends) for a scripted agent's session, and reviewed
//! in the UI, its code in the shared diff view (ADR 0054).

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_agents::{model::CreateSessionParams, testing::ScriptedProvider};
use coqo_protocol::methods::{
    agents::{self as agm, SessionId},
    editor::LineRange as ProtocolLines,
    git::LineKind,
    skeletons::{
        self as skm, CreateSkeletonParams, Skeleton, SkeletonId, SkeletonParams, SkeletonState,
    },
    workspace::WorkspaceId,
};
use coqo_ui::serde_json::{Value, json};
use coqo_ui::{
    Appearance,
    diff::{LineRange, Side},
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, Bounds, Context, ElementId, Entity, Focusable as _, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    model::{self, CommentAt},
    review::{self, SEEN_AFTER, SkeletonReview, TICK},
    source::Compare,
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

/// What `refund-api` replaces in `src/orders.rs`.
const ORDERS_OLD: &str = "\
pub fn process_refund(order: &Order) -> Result<(), String> {
    let paid = order.paid;
";

/// And with what: the refund takes an amount, and a pseudo-code block says
/// what is left to write.
const ORDERS_NEW: &str = "\
/// Refunds part or all of what was paid.
pub fn process_refund(order: &Order, amount: u64) -> Result<(), String> {
    let paid = order.paid;
    // TODO(skeleton): reject an amount above what is left
    // to refund, then record the partial refund
";

/// `src/orders.rs` as proposed. Line 8 is the decision's `at`.
const ORDERS_STUB: &str = "\
pub struct Order {
    pub paid: u64,
}

/// Refunds part or all of what was paid.
pub fn process_refund(order: &Order, amount: u64) -> Result<(), String> {
    let paid = order.paid;
    // TODO(skeleton): reject an amount above what is left
    // to refund, then record the partial refund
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
        // TODO(skeleton): the paid total minus the settled refunds
        todo!()
    }
}
";

/// A skeleton for partial refunds: a changed file, a new one, a removed
/// one, and two decisions (one on a line, one on its file's first change).
fn draft(policy: &str) -> Value {
    json!({
        "title": "Partial refunds",
        "summary": "Refunds may be partial, never above what was paid.",
        "elements": [{
            "id": "refund-api",
            "role": "The refund takes an amount",
            "path": "src/orders.rs", "change": "modify",
            "edits": [{ "old_text": ORDERS_OLD, "new_text": ORDERS_NEW }],
        }, {
            "id": "policy",
            "role": "What is left to refund",
            "path": "src/policy.rs", "change": "add", "content": policy,
        }, {
            "id": "old",
            "role": "The full-refund check goes",
            "path": "src/old.rs", "change": "remove",
        }],
        "decisions": [{
            "id": "d1",
            "question": "Do pending refunds count against what is left?",
            "options": ["Count pending and settled", "Settled only"],
            "element_refs": ["refund-api"],
            "at": "// TODO(skeleton): reject an amount above what is left",
        }, {
            "id": "d2",
            "question": "Where should the policy be configured?",
            "options": [],
            "element_refs": ["policy"],
        }],
    })
}

const ELEMENTS: [&str; 3] = ["refund-api", "policy", "old"];

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open_ui(project: &Path, daemon: &AgentDaemon) -> Ui {
    open_ui_sized(project, daemon, size(px(1600.), px(1100.)))
}

/// [`open_ui`] in a window of `window_size`.
fn open_ui_sized(
    project: &Path,
    daemon: &AgentDaemon,
    window_size: coqo_ui::gpui::Size<coqo_ui::gpui::Pixels>,
) -> Ui {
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
                size: window_size,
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
    // A fixed sidebar (the default grows with its tabs), so the diff keeps
    // its file list.
    ui.frame(|window, cx| {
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

    /// Open the review through its action, as the alert and the chat card
    /// do, and wait for its code in the diff.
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
        self.wait_for("the code", |ui| ui.shows_code(&review));
        review
    }

    /// [`Self::open_review`], then close the first decision it shows (#561).
    fn open_review_quiet(&mut self, id: &SkeletonId) -> Entity<SkeletonReview> {
        let review = self.open_review(id);
        self.wait_for("the first decision", |ui| {
            ui.cx.read(|cx| review.read(cx).shown_decision().is_some())
        });
        act(self, &review, |r, window, cx| r.close_decision(window, cx));
        self.cx.run_until_parked();
        review
    }

    /// Whether the diff shows every file of the revision shown.
    fn shows_code(&mut self, review: &Entity<SkeletonReview>) -> bool {
        self.cx.read(|cx| {
            let r = review.read(cx);
            let view = r.view().read(cx);
            !r.files().is_empty()
                && r.files()
                    .iter()
                    .all(|f| view.file_diff(&f.path) == Some(&f.diff))
        })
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

    /// Show `path` in the diff, as a click in its file list does.
    fn show_file(&mut self, review: &Entity<SkeletonReview>, path: &str) {
        let view = self.cx.read(|cx| review.read(cx).view().clone());
        self.frame(|_, cx| view.update(cx, |v, cx| v.select_file(path, cx)));
        self.frame(|_, _| ());
        self.frame(|_, _| ());
    }

    /// Stay on each file a little over a second (they fit the screen).
    fn read_through(&mut self, review: &Entity<SkeletonReview>) {
        let paths: Vec<String> = self.cx.read(|cx| {
            review
                .read(cx)
                .files()
                .iter()
                .map(|f| f.path.clone())
                .collect()
        });
        for path in paths {
            self.show_file(review, &path);
            self.pass(SEEN_AFTER + TICK * 2);
        }
        self.cx.run_until_parked();
    }

    /// The index of `path` in the diff's file list.
    fn file_row(&mut self, review: &Entity<SkeletonReview>, path: &str) -> usize {
        self.cx.read(|cx| {
            review
                .read(cx)
                .view()
                .read(cx)
                .files()
                .iter()
                .position(|f| f.path == path)
                .expect("the file's row")
        })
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

    fn viewed(&mut self, review: &Entity<SkeletonReview>, path: &str) -> bool {
        self.cx
            .read(|cx| review.read(cx).view().read(cx).is_viewed(path))
    }

    fn blocked(&mut self, review: &Entity<SkeletonReview>) -> Option<String> {
        self.cx.read(|cx| review.read(cx).approve_blocked())
    }
}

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
    session_in(ws, daemon, project)
}

/// A session of the fake agent in workspace `ws`.
fn session_in(ws: WorkspaceId, daemon: &AgentDaemon, project: &Path) -> SessionId {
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
                parent: None,
            })
            .await
            .unwrap()
            .id
    })
}

/// The agent proposes `draft` (the next revision of the session's skeleton).
fn propose(ui: &mut Ui, daemon: &AgentDaemon, session: &SessionId, draft: Value) -> SkeletonId {
    let ws = ui.workspace().unwrap();
    propose_in(ws, daemon, session, draft)
}

/// [`propose`] in workspace `ws`.
fn propose_in(
    ws: WorkspaceId,
    daemon: &AgentDaemon,
    session: &SessionId,
    draft: Value,
) -> SkeletonId {
    let params = CreateSkeletonParams {
        workspace: ws,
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

fn mark_seen(daemon: &AgentDaemon, id: &SkeletonId, elements: &[&str]) {
    let mark = skm::MarkSeenParams {
        id: id.clone(),
        revision: 1,
        elements: elements.iter().map(|e| (*e).to_owned()).collect(),
    };
    daemon.with_client(async move |client| client.request::<skm::MarkSeen>(mark).await.unwrap());
}

// ---- pure ---------------------------------------------------------------------------

#[test]
fn element_labels_name_the_symbol() {
    let element = |stub: &str, path: &str| -> coqo_protocol::methods::skeletons::Element {
        coqo_ui::serde_json::from_value(json!({
            "id": "e1", "role": "r", "kind": "shape",
            "shape": { "root": 0, "path": path, "change": "add", "stub": stub },
        }))
        .unwrap()
    };
    assert_eq!(
        element_label(&element(POLICY, "src/policy.rs")),
        ("RefundPolicy".to_owned(), "C")
    );
    assert_eq!(
        element_label(&element(
            "/// The type of a fn.\npub fn remaining() {}\n",
            "src/a.rs"
        )),
        ("remaining".to_owned(), "ƒ")
    );
    assert_eq!(
        element_label(&element("#[test]\nfn caps() {}\n", "tests/caps.rs")).1,
        "T"
    );
}

// ---- the review ---------------------------------------------------------------------

#[test]
fn the_code_is_reviewed_in_the_diff_with_the_intent_and_decisions_beside_it() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);

    // The diff's file list is the outline: a row per file, in proposal
    // order, each with its seen tick.
    let listed: Vec<String> = ui.cx.read(|cx| {
        review
            .read(cx)
            .view()
            .read(cx)
            .files()
            .iter()
            .map(|f| f.path.clone())
            .collect()
    });
    assert_eq!(listed, ["src/orders.rs", "src/policy.rs", "src/old.rs"]);
    for ix in 0..3usize {
        assert!(ui.exists(("diff-viewed", ix)));
    }
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).view().read(cx).viewed_count()),
        (0, 3)
    );
    // Old side the worktree, new side the proposal.
    let orders = ui.cx.read(|cx| review.read(cx).files()[0].clone());
    let new: String = orders
        .lines()
        .iter()
        .filter(|l| l.new_line.is_some())
        .map(|l| format!("{}\n", l.text))
        .collect();
    assert_eq!(new, ORDERS_STUB);
    assert_eq!((orders.diff.additions, orders.diff.deletions), (4, 1));

    // Beside it: the intent, its counts and the decisions.
    assert!(ui.exists("skeleton-overview-summary"));
    let counts = ui.cx.read(|cx| review.read(cx).overview_counts());
    assert_eq!(counts, "3 files · +14 −2 · 2 decisions");
    assert!(ui.exists(("skeleton-decision-card", 0usize)));
    assert!(ui.exists(("skeleton-decision-card", 1usize)));
    assert!(ui.exists("skeleton-decisions-count"));

    // The pseudo-code is set apart: the TODO block's two lines, tinted.
    let tinted = ui.cx.read(|cx| {
        let r = review.read(cx);
        let diff = r
            .view()
            .read(cx)
            .file_diff("src/orders.rs")
            .unwrap()
            .clone();
        let new = diff
            .hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter_map(|l| Some((l.new_line?, l.text.as_str())));
        model::todo_lines(new)
    });
    assert_eq!(tinted, [8, 9]);
}

/// #1170: one header row (the diff's own is folded into the review's: its
/// counts, the file stepper and the layout toggle) and one action bar that
/// names what blocks approval, with what Send back and Approve do in their
/// tooltips.
#[test]
fn the_review_has_one_header_row_and_one_action_bar() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    assert!(
        !ui.exists("diff-header"),
        "the diff's header is the review's"
    );
    for id in [
        "skeleton-title",
        "skeleton-facts",
        "skeleton-diff-summary",
        "diff-stepper",
        "diff-mode-split",
    ] {
        assert!(ui.exists(id), "{id} is in the header");
    }
    let header = ui.frame(|w, _| w.find("skeleton-header").bounds());
    for id in ["skeleton-title", "diff-stepper", "diff-mode-split"] {
        let b = ui.frame(|w, _| w.find(id).bounds());
        assert!(
            b.origin.y >= header.origin.y
                && b.origin.y + b.size.height <= header.origin.y + header.size.height,
            "{id} is inside the header row"
        );
    }
    assert!(header.size.height <= px(48.), "one row: {header:?}");
    // The stepper moves through the outline.
    let shown = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .view()
                .read(cx)
                .selected_file()
                .map(str::to_owned)
        })
    };
    let first = shown(&mut ui);
    ui.click("diff-step-next");
    assert_ne!(shown(&mut ui), first);
    // The action bar: the reason and the actions, nothing else.
    assert!(ui.exists("skeleton-reason"));
    assert!(!ui.exists("skeleton-changes"));
    assert!(ui.exists("skeleton-send-back") && ui.exists("skeleton-approve"));
}

#[test]
fn approve_waits_for_every_decision_and_every_file_seen() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    ui.dismiss_toast();
    assert!(ui.frame(|window, cx| review.read(cx).is_watched(window, cx)));

    // Nothing is answered or seen: Approve is disabled with the reason.
    assert_eq!(
        ui.blocked(&review).as_deref(),
        Some("2 decisions to answer · 3 files not seen yet")
    );
    assert!(ui.exists("skeleton-reason"));
    ui.click("skeleton-approve");
    ui.cx.run_until_parked();
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).busy()),
        None,
        "a disabled Approve sends nothing"
    );

    // Showing a file only goes there; its changed lines on screen for a
    // second make it seen, and less does not.
    ui.show_file(&review, "src/policy.rs");
    assert!(!ui.seen(&review, "policy"), "navigating is not seeing");
    ui.pass(SEEN_AFTER / 2);
    assert!(!ui.seen(&review, "policy"));
    ui.pass(SEEN_AFTER);
    ui.wait_for("policy seen", |ui| ui.seen(&review, "policy"));
    assert!(ui.viewed(&review, "src/policy.rs"), "its tick follows");
    assert!(
        get(&daemon, &id, None)
            .review
            .seen
            .contains(&"policy".to_owned()),
        "reported to the daemon"
    );

    // Not while the tab is out of focus.
    let focus = ui.cx.read(|cx| review.focus_handle(cx));
    ui.frame(|window, cx| window.blur(cx));
    ui.show_file(&review, "src/orders.rs");
    ui.pass(SEEN_AFTER * 2);
    assert!(!ui.frame(|window, cx| review.read(cx).is_watched(window, cx)));
    assert!(
        !ui.seen(&review, "refund-api"),
        "nothing is seen while the tab is not focused"
    );
    ui.frame(|window, cx| window.focus(&focus, cx));

    // The rest, read; a removed file is seen by its header.
    ui.read_through(&review);
    ui.wait_for("every file seen", |ui| {
        ELEMENTS.iter().all(|e| ui.seen(&review, e))
    });
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).view().read(cx).viewed_count()),
        (3, 3)
    );
    assert_eq!(
        ui.blocked(&review).as_deref(),
        Some("2 decisions to answer")
    );

    // The answers.
    act(&mut ui, &review, |r, window, cx| {
        r.open_decision("d1", window, cx)
    });
    ui.wait_for("the card", |ui| ui.exists("skeleton-decision"));
    ui.click(("skeleton-option", 0usize));
    ui.wait_for("d1 answered", |ui| {
        ui.blocked(&review).as_deref() == Some("1 decision to answer")
    });
    act(&mut ui, &review, |r, window, cx| {
        r.open_decision("d2", window, cx)
    });
    ui.wait_for("d2's card", |ui| {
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
        "Every decision answered and every file seen"
    );
    assert!(
        get(&daemon, &id, None).review_gaps().is_empty(),
        "the daemon's gate agrees"
    );
}

#[test]
fn the_file_lists_tick_marks_a_file_seen_and_unseen_by_hand() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);

    let row = ui.file_row(&review, "src/policy.rs");
    ui.click(("diff-viewed", row));
    ui.wait_for("policy seen", |ui| ui.seen(&review, "policy"));
    ui.wait_for("in the daemon", |_| {
        get(&daemon, &id, None)
            .review
            .seen
            .contains(&"policy".to_owned())
    });
    assert!(ui.viewed(&review, "src/policy.rs"));

    // Unticked, it stays unseen, whatever is on screen, until ticked again
    // (#752).
    ui.click(("diff-viewed", row));
    ui.wait_for("policy unseen", |ui| !ui.seen(&review, "policy"));
    ui.wait_for("in the daemon", |_| {
        !get(&daemon, &id, None)
            .review
            .seen
            .contains(&"policy".to_owned())
    });
    ui.show_file(&review, "src/policy.rs");
    ui.pass(SEEN_AFTER * 2);
    assert!(!ui.seen(&review, "policy"));
    assert!(!ui.viewed(&review, "src/policy.rs"));
}

#[test]
fn next_unseen_marks_the_current_file_seen_and_goes_to_the_next() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    ui.dismiss_toast();
    ui.show_file(&review, "src/orders.rs");
    let current = |ui: &mut Ui| {
        ui.cx
            .read(|cx| review.read(cx).current().map(str::to_owned))
    };
    let shown = |ui: &mut Ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .view()
                .read(cx)
                .selected_file()
                .map(str::to_owned)
        })
    };
    assert_eq!(current(&mut ui).as_deref(), Some("refund-api"));

    ui.click("skeleton-next-unseen");
    ui.wait_for("on the policy", |ui| {
        shown(ui).as_deref() == Some("src/policy.rs")
    });
    assert!(ui.seen(&review, "refund-api"), "the one it left is seen");
    assert_eq!(current(&mut ui).as_deref(), Some("policy"));

    ui.click("skeleton-next-unseen");
    ui.wait_for("on the removed file", |ui| {
        shown(ui).as_deref() == Some("src/old.rs")
    });
    ui.click("skeleton-next-unseen");
    ui.wait_for("all seen", |ui| {
        ELEMENTS.iter().all(|e| ui.seen(&review, e))
    });
    assert!(!ui.exists("skeleton-next-unseen"), "nothing left to see");
}

#[test]
fn a_decision_opens_at_its_line_and_done_goes_on_to_the_next() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);

    // The first unanswered decision shows without a click, under the line
    // its `at` quotes, with its marker there.
    ui.wait_for("d1's card", |ui| ui.exists("skeleton-decision"));
    assert_eq!(
        ui.cx
            .read(|cx| review.read(cx).shown_decision().map(str::to_owned)),
        Some("d1".to_owned())
    );
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).decision_place("d1")),
        Some(("src/orders.rs".to_owned(), Some(8)))
    );
    assert!(ui.exists(("skeleton-decision-marker", 0usize)));
    ui.frame(|window, _| {
        let body = window.find("diff-body").bounds();
        let card = window.find("skeleton-decision").bounds();
        assert!(body.contains(&card.origin), "{card:?} in the diff {body:?}");
    });
    assert!(ui.exists("skeleton-decision-needed"));

    // Without `at`: the element's first change.
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).decision_place("d2")),
        Some(("src/policy.rs".to_owned(), Some(1)))
    );

    // An option, then Done: on to d2, in its file.
    ui.click(("skeleton-option", 1usize));
    ui.wait_for("d1 answered", |ui| {
        ui.cx.read(|cx| {
            review
                .read(cx)
                .skeleton()
                .is_some_and(|s| s.decisions[0].answer.is_some())
        })
    });
    ui.click("skeleton-decision-done");
    ui.wait_for("d2", |ui| {
        ui.cx
            .read(|cx| review.read(cx).shown_decision() == Some("d2"))
    });
    ui.wait_for("its file", |ui| {
        ui.cx
            .read(|cx| review.read(cx).view().read(cx).selected_file() == Some("src/policy.rs"))
    });
    // The close button closes it; its marker toggles it open again.
    ui.click("skeleton-card-close");
    ui.wait_for("closed", |ui| !ui.exists("skeleton-decision"));
    ui.click(("skeleton-decision-marker", 1usize));
    ui.wait_for("open again", |ui| ui.exists("skeleton-decision"));
    ui.click(("skeleton-decision-marker", 1usize));
    ui.wait_for("closed again", |ui| !ui.exists("skeleton-decision"));
}

#[test]
fn a_decision_card_fits_the_diff_on_a_small_screen() {
    // A 1440×900 laptop screen (#871): the side panel folds on its own, and
    // a decision with four options (the most the skill asks for) shows its
    // Done without a scroll.
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui_sized(&project, &daemon, size(px(1440.), px(900.)));
    let session = session(&mut ui, &daemon, &project);
    let mut d = draft(POLICY);
    d["decisions"][0]["question"] =
        json!("Do pending refunds count against what is left to refund on the order?");
    d["decisions"][0]["options"] = json!([
        "Count pending and settled refunds",
        "Settled refunds only",
        "Pending ones only once they are older than a day",
        "Ask the payment gateway each time",
    ]);
    let id = propose(&mut ui, &daemon, &session, d);
    ui.open_review(&id);
    ui.wait_for("d1's card", |ui| ui.exists("skeleton-decision-done"));
    assert!(ui.exists("skeleton-side-folded"), "the side panel folds");
    ui.frame(|window, _| {
        let body = window.find("diff-body").bounds();
        let done = window.find("skeleton-decision-done").bounds();
        assert!(
            body.contains(&done.origin) && body.contains(&done.bottom_right()),
            "Done {done:?} is out of the diff body {body:?}"
        );
        // Open in chat sits on the field's row, beside Done: no caption
        // row above the field (#1225).
        let chat = window.find("skeleton-open-chat").bounds();
        assert!(
            chat.origin.y >= done.origin.y && chat.bottom_right().y <= done.bottom_right().y,
            "Open in chat {chat:?} is on Done's row {done:?}"
        );
    });

    // It unfolds by hand, and stays so while the window keeps its size.
    ui.click("skeleton-side-unfold");
    ui.wait_for("the side panel", |ui| ui.exists("skeleton-side"));
    ui.pass(Duration::from_millis(400));
    assert!(ui.exists("skeleton-side"));
    ui.click("skeleton-side-fold");
    ui.wait_for("folded again", |ui| ui.exists("skeleton-side-folded"));
}

#[test]
fn a_long_option_and_long_own_words_grow_instead_of_overlapping() {
    // An agent's option can run to two or three lines: it grows, padded,
    // and the next option starts below it (#1213, a 0.6.0 regression).
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui_sized(&project, &daemon, size(px(1440.), px(900.)));
    let session = session(&mut ui, &daemon, &project);
    let mut d = draft(POLICY);
    d["decisions"][0]["options"] = json!([
        "Count pending and settled refunds against what is left, and reject a refund \
         that would take the total above the paid amount even while the gateway has \
         not settled the earlier ones yet, so a fast double click can never refund twice",
        "Settled refunds only",
    ]);
    let id = propose(&mut ui, &daemon, &session, d);
    let review = ui.open_review(&id);
    ui.wait_for("d1's card", |ui| ui.exists("skeleton-decision-done"));
    let (long, next) = ui.frame(|w, _| {
        (
            w.find(("skeleton-option", 0usize)).bounds(),
            w.find(("skeleton-option", 1usize)).bounds(),
        )
    });
    let control = ui.cx.read(|cx| {
        use coqo_ui::ActiveTokens as _;
        cx.tokens().metrics.control_height
    });
    assert!(
        long.size.height > control * 1.5,
        "the long option wraps and grows: {long:?}"
    );
    assert!(
        long.bottom() <= next.origin.y,
        "the long option {long:?} ends before the next {next:?}"
    );
    assert!(next.size.height >= control, "a short one is a control high");

    // The own-words field grows with its lines too, and Done stays beside
    // it, below nothing.
    let words = ui
        .cx
        .read(|cx| review.read(cx).own_words().cloned().unwrap());
    let one = ui.frame(|w, _| w.find("skeleton-own-words").bounds());
    ui.frame(|window, cx| {
        words.update(cx, |w, cx| {
            w.set_text(
                "Count both.\nThe gateway settles late.\nA double click must not refund twice.",
                window,
                cx,
            )
        })
    });
    ui.frame(|_, _| ());
    let (three, done) = ui.frame(|w, _| {
        (
            w.find("skeleton-own-words").bounds(),
            w.find("skeleton-decision-done").bounds(),
        )
    });
    assert!(
        three.size.height > one.size.height * 2.,
        "three lines grow the field: {one:?} → {three:?}"
    );
    assert!(
        done.origin.y >= three.origin.y && done.bottom() <= three.bottom() + px(1.),
        "Done {done:?} sits at the field's foot {three:?}"
    );
}

#[test]
fn dragging_the_side_panel_edge_resizes_it_within_limits() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui_sized(&project, &daemon, size(px(1900.), px(900.)));
    let session = session(&mut ui, &daemon, &project);
    let id = propose(&mut ui, &daemon, &session, draft(POLICY));
    let review = ui.open_review(&id);
    ui.wait_for("the side panel", |ui| ui.exists("skeleton-side"));
    let width = |ui: &mut Ui| ui.cx.read(|cx| review.read(cx).side_width());
    let drag = |ui: &mut Ui, to: f32| {
        let from = ui.frame(|w, _| w.find("skeleton-side-handle").bounds().center());
        ui.frame(|w, cx| w.drag(from, coqo_ui::gpui::point(px(to), from.y), cx));
        ui.frame(|_, _| ());
    };
    assert_eq!(width(&mut ui), px(280.));
    let from = ui.frame(|w, _| w.find("skeleton-side-handle").bounds().center());
    drag(&mut ui, from.x.as_f32() + 100.);
    assert_eq!(width(&mut ui), px(380.));
    drag(&mut ui, 2.);
    assert_eq!(width(&mut ui), px(160.));
    drag(&mut ui, 5000.);
    assert_eq!(width(&mut ui), px(560.));
}

/// Comment `text` on new-side lines `lines` of `path`, through the diff's
/// "+" and the field, as the user does.
fn comment(
    ui: &mut Ui,
    review: &Entity<SkeletonReview>,
    range: LineRange,
    text: &str,
) -> CommentAt {
    let before = ui.cx.read(|cx| review.read(cx).comments().len());
    act(ui, review, |r, window, cx| r.comment_on(&range, window, cx));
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
    ui.cx
        .read(|cx| review.read(cx).comments().last().unwrap().at.clone())
}

#[test]
fn comments_on_lines_stay_pending_and_go_back_with_the_note() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    ui.dismiss_toast();

    // Any lines of the proposed text take a comment; it shows under them.
    let at = comment(
        &mut ui,
        &review,
        LineRange::lines("src/orders.rs", Side::New, 8, 9),
        "Say how much is left",
    );
    assert_eq!(
        at,
        CommentAt {
            path: "src/orders.rs".into(),
            lines: Some((8, 9))
        }
    );
    assert!(ui.exists(("skeleton-comment", 1usize)));
    // Old lines alone are on the file.
    let at = comment(
        &mut ui,
        &review,
        LineRange::lines("src/orders.rs", Side::Old, 5, 5),
        "Keep the old signature too?",
    );
    assert_eq!(at.lines, None);

    // Send back works at any time, Approve disabled or not.
    assert!(ui.blocked(&review).is_some());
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
    let outcome = get(&daemon, &id, None).outcome.expect("an outcome");
    assert_eq!(outcome.note.as_deref(), Some("Split the policy out"));
    assert_eq!(outcome.comments.len(), 2);
    let first = &outcome.comments[0];
    assert_eq!(first.element.as_deref(), Some("refund-api"));
    assert_eq!(first.lines, Some(ProtocolLines { start: 7, end: 8 }));
    assert_eq!(first.text, "Say how much is left");
    assert_eq!(outcome.comments[1].lines, None);
    assert!(
        ui.cx.read(|cx| review.read(cx).comments().is_empty()),
        "they went with it"
    );
    assert!(!ui.exists("skeleton-approve"), "a closed revision has none");
    assert_eq!(
        std::fs::read_to_string(project.join("src/orders.rs")).unwrap(),
        ORDERS
    );
}

#[test]
fn approve_writes_the_code_once_reviewed_and_shows_the_daemons_refusals() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review(&id);
    ui.dismiss_toast();

    // The daemon's gate holds whatever the tab thinks.
    let s = ui
        .cx
        .read(|cx| review.read(cx).skeleton().cloned().unwrap());
    act(&mut ui, &review, |r, window, cx| {
        r.request_approve(&s, window, cx)
    });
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

    mark_seen(&daemon, &id, &ELEMENTS);
    answer(&daemon, &id, "d1", Some("Settled only"), None);
    answer(&daemon, &id, "d2", None, Some("Per shop"));
    ui.wait_for("ready", |ui| ui.blocked(&review).is_none());

    // A file the skeleton adds is there now: nothing is written, and the
    // notice names it.
    write(&project, "src/policy.rs", "pub struct Mine;\n");
    ui.click("skeleton-approve");
    ui.wait_for("the daemon's answer", |ui| {
        ui.cx.read(|cx| review.read(cx).notice().is_some())
    });
    let notice = ui.cx.read(|cx| review.read(cx).notice().map(str::to_owned));
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.contains("src/policy.rs")),
        "{notice:?}"
    );
    assert_eq!(get(&daemon, &id, None).state, SkeletonState::Proposed);

    // Out of the way, Approve writes the code.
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
fn a_revision_in_the_older_text_form_can_only_be_sent_back() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    ui.dismiss_toast();
    mark_seen(&daemon, &id, &ELEMENTS);
    answer(&daemon, &id, "d1", Some("Settled only"), None);
    answer(&daemon, &id, "d2", None, Some("Per shop"));
    ui.wait_for("ready", |ui| ui.blocked(&review).is_none());

    // What a revision stored before ADR 0054 has: a changed file with no
    // code (the daemon no longer takes one).
    let mut s = ui
        .cx
        .read(|cx| review.read(cx).skeleton().cloned().unwrap());
    s.elements[0].shape.as_mut().unwrap().stub = None;
    assert!(model::is_text_form(&s));
    ui.cx
        .update(|cx| review.update(cx, |r, cx| r.replace_skeleton(s, cx)));
    ui.frame(|_, _| ());
    let reason = ui.blocked(&review).expect("Approve disabled");
    assert!(reason.contains("older Coqo"), "{reason}");
    assert!(ui.exists("skeleton-text-form"));
    ui.click("skeleton-approve");
    ui.cx.run_until_parked();
    assert_eq!(ui.cx.read(|cx| review.read(cx).busy()), None);
    assert!(ui.exists("skeleton-send-back"), "it can be sent back");
}

// ---- editing ------------------------------------------------------------------------

/// The editor's text replaced by `text`, as the user types it.
fn type_code(ui: &mut Ui, review: &Entity<SkeletonReview>, text: &str) {
    let editor = ui.cx.read(|cx| {
        review
            .read(cx)
            .stub_editor()
            .cloned()
            .expect("the code editor")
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

/// `ORDERS_STUB` with the amount optional.
fn optional_amount() -> String {
    ORDERS_STUB.replace("amount: u64", "amount: Option<u64>")
}

#[test]
fn edit_puts_the_proposed_code_in_an_editor_and_approve_writes_the_edit() {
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
    ui.show_file(&review, "src/orders.rs");
    assert!(!ui.seen(&review, "refund-api"));

    // **Edit** in the file's header swaps the diff for the editor.
    ui.click("skeleton-edit");
    ui.wait_for("the editor", |ui| ui.exists("skeleton-stub-editor"));
    assert!(!ui.exists("skeleton-diff"), "the editor stands in for it");
    let text = ui
        .cx
        .read(|cx| review.read(cx).stub_editor().unwrap().read(cx).text(cx));
    assert_eq!(text, ORDERS_STUB);
    let stub = optional_amount();
    type_code(&mut ui, &review, &stub);
    assert!(
        !ui.cx.read(|cx| review.read(cx).is_edited("refund-api")),
        "nothing is sent before Save"
    );
    ui.click("skeleton-stub-save");
    ui.wait_for("the edit", |ui| {
        ui.cx.read(|cx| review.read(cx).is_edited("refund-api"))
    });
    // Back to the diff, the edit in it.
    ui.wait_for("the edit in the diff", |ui| {
        ui.shows_code(&review)
            && ui.cx.read(|cx| {
                review.read(cx).files()[0].lines().iter().any(|l| {
                    l.kind == LineKind::Added
                        && l.text
                            == "pub fn process_refund(order: &Order, amount: Option<u64>) -> Result<(), String> {"
                })
            })
    });
    assert!(ui.exists("skeleton-diff"));
    assert!(ui.exists("skeleton-edited"));
    assert!(ui.exists("skeleton-revert"));
    assert!(ui.seen(&review, "refund-api"), "seen by editing it");
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).changes_text()),
        "1 file edited"
    );
    let s = get(&daemon, &id, None);
    assert_eq!(s.review.edited, ["refund-api"]);
    assert!(s.decisions[0].answer.is_some(), "an edit keeps the answers");
    assert_eq!(
        std::fs::read_to_string(project.join("src/orders.rs")).unwrap(),
        ORDERS,
        "nothing is written before approval"
    );

    // Approve writes the edited code.
    mark_seen(&daemon, &id, &["policy", "old"]);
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
}

#[test]
fn revert_drops_the_edit_and_cancel_changes_nothing() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    ui.dismiss_toast();
    ui.show_file(&review, "src/orders.rs");

    act(&mut ui, &review, |r, window, cx| {
        r.start_stub_edit("refund-api", window, cx)
    });
    ui.wait_for("the editor", |ui| ui.exists("skeleton-stub-editor"));
    type_code(&mut ui, &review, &optional_amount());
    ui.click("skeleton-stub-save");
    ui.wait_for("the edit", |ui| {
        ui.cx.read(|cx| review.read(cx).is_edited("refund-api")) && ui.exists("skeleton-revert")
    });
    ui.click("skeleton-revert");
    ui.wait_for("the edit dropped", |ui| {
        ui.cx.read(|cx| {
            let r = review.read(cx);
            !r.is_edited("refund-api") && r.stub_text("refund-api").as_deref() == Some(ORDERS_STUB)
        })
    });
    assert!(get(&daemon, &id, None).review.edited.is_empty());
    assert!(!ui.exists("skeleton-edited"));

    // Cancel changes nothing.
    ui.click("skeleton-edit");
    ui.wait_for("the editor", |ui| ui.exists("skeleton-stub-editor"));
    type_code(&mut ui, &review, "pub struct Nothing;\n");
    ui.click("skeleton-stub-cancel");
    ui.wait_for("the diff", |ui| !ui.exists("skeleton-stub-editor"));
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).stub_text("refund-api")),
        Some(ORDERS_STUB.to_owned())
    );
    assert!(get(&daemon, &id, None).review.edited.is_empty());
}

// ---- revisions and size -------------------------------------------------------------

#[test]
fn r2_compares_with_r1_and_asks_again_only_about_what_changed() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (session, id) = proposed(&mut ui, &daemon, &project);
    let review = ui.open_review_quiet(&id);
    mark_seen(&daemon, &id, &ELEMENTS);
    answer(&daemon, &id, "d1", Some("Settled only"), None);
    answer(&daemon, &id, "d2", None, Some("Per shop"));
    ui.wait_for("ready", |ui| ui.blocked(&review).is_none());

    // r2 changes the policy only.
    let policy = POLICY.replace("refunds already made", "refunds made or pending");
    propose(&mut ui, &daemon, &session, draft(&policy));
    ui.wait_for("r2", |ui| {
        ui.cx
            .read(|cx| review.read(cx).skeleton().is_some_and(|s| s.revision == 2))
    });
    ui.wait_for("r2's code", |ui| ui.shows_code(&review));
    let s = ui
        .cx
        .read(|cx| review.read(cx).skeleton().cloned().unwrap());
    assert_eq!(s.review.changed, ["policy"]);
    for e in ["refund-api", "old"] {
        assert!(ui.seen(&review, e), "{e} keeps its seen mark");
    }
    assert!(!ui.seen(&review, "policy"), "to be seen again");
    assert!(s.decisions[0].answer.is_some());
    assert!(s.decisions[1].answer.is_none(), "d2 is asked again");
    assert_eq!(
        ui.blocked(&review).as_deref(),
        Some("1 decision to answer · 1 changed file not seen yet")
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
    assert_eq!(orders.diff.additions + orders.diff.deletions, 0);
    assert_eq!(
        ui.cx.read(|cx| review.read(cx).probes()["policy"].len()),
        2,
        "the changed line, both sides"
    );

    // Seeing the change is enough.
    ui.show_file(&review, "src/policy.rs");
    ui.pass(SEEN_AFTER + TICK * 2);
    ui.wait_for("policy seen", |ui| ui.seen(&review, "policy"));

    // Against the working tree, the whole proposal again.
    ui.click("skeleton-compare-worktree");
    ui.wait_for("the worktree diff", |ui| {
        ui.shows_code(&review)
            && ui.cx.read(|cx| {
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
    for i in 0..SPLIT_LINES {
        big.push_str(&format!("pub const C{i}: u32 = {i};\n"));
    }
    let id = propose(&mut ui, &daemon, &session, draft(&big));
    let review = ui.open_review(&id);
    ui.wait_for("the banner", |ui| ui.exists("skeleton-size"));
    let banner = ui.cx.read(|cx| review.read(cx).size_text()).unwrap();
    assert!(banner.contains("3 files"), "{banner}");
    assert!(banner.contains("changed lines"), "{banner}");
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

// ---- around the review --------------------------------------------------------------

#[test]
fn the_proposals_alert_opens_the_review() {
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let (_, id) = proposed(&mut ui, &daemon, &project);
    ui.wait_for("the proposal's toast", |ui| ui.exists("alerts-toast-open"));
    ui.click("alerts-toast-open");
    ui.wait_for("the review", |ui| ui.review(&id).is_some());
    let review = ui.review(&id).unwrap();
    ui.wait_for("its code", |ui| ui.shows_code(&review));
    // Once: the action finds the open tab.
    let again = ui.open_review(&id);
    assert_eq!(again.entity_id(), review.entity_id());
}

#[test]
fn the_review_survives_a_layout_restore() {
    let state = json!({ "id": "partial-refunds-0a1b2c3d" });
    let (_tmp, project, daemon) = fixture();
    let mut ui = open_ui(&project, &daemon);
    let restored = ui.frame(|window, cx| review::restore(&state, window, cx).is_some());
    assert!(restored);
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
fn the_proposing_sessions_questions_show_beside_the_code() {
    use coqo_protocol::methods::{
        editor::LineRange,
        questions::{self as qm, NewAnchor, NewOption, QuestionKind},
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
    let ask = qm::CreateParams {
        origin: None,
        workspace: ws,
        session: session.0.clone(),
        kind: QuestionKind::Decision,
        body: "Can `paid` be zero here?".into(),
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
            path: "src/orders.rs".into(),
            lines: LineRange { start: 5, end: 5 },
        }],
    };
    daemon.with_client(async move |client| client.request::<qm::Create>(ask).await.unwrap());
    let review = ui.open_review(&id);
    ui.wait_for("the question", |ui| {
        ui.cx
            .read(|cx| review.read(cx).session_questions(cx).len() == 1)
    });
    assert!(ui.exists("skeleton-questions-count"));
    assert!(ui.exists(("skeleton-question-card", 0usize)));
}

// ---- screenshots ----------------------------------------------------------------------

/// Renders the review on a 1440×900 screen, its first decision open, offscreen
/// to PNGs for `docs/design/screenshots/` (#871). Needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo --bin coqo -- --ignored skeleton_screenshots`.
#[test]
#[ignore = "needs a GPU; run manually"]
fn skeleton_screenshots() {
    use std::sync::Arc;

    use coqo_ui::{
        CoqoAssets,
        gpui::{AppContext as _, HeadlessAppContext, platform},
    };

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let (_tmp, project, daemon) = fixture();
        let mut cx = HeadlessAppContext::with_platform(
            platform::current_platform(true).text_system(),
            Arc::new(CoqoAssets),
            platform::current_headless_renderer,
        );
        cx.allow_parking();
        let paths = daemon.paths.clone();
        let folder = project.clone();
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
        let session = session_in(ws.clone(), &daemon, &project);
        let mut d = draft(POLICY);
        d["decisions"][0]["options"] = json!([
            "Count pending and settled refunds",
            "Settled refunds only",
            "Ask the payment gateway each time",
        ]);
        let id = propose_in(ws, &daemon, &session, d);
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_action(Box::new(OpenSkeletonReview { id: id.0.clone() }), cx)
        })
        .unwrap();
        let dock = cx.update(|cx| shell.read(cx).dock().clone());
        let review = |cx: &App| {
            let dock = dock.read(cx);
            let tab = dock.find_tab(review::KIND, &review::key(&id), cx)?;
            dock.tab(tab)?.downcast::<SkeletonReview>()
        };
        settle(&mut cx, &|cx| {
            review(cx).is_some_and(|r| r.read(cx).shown_decision().is_some())
        });
        // The proposal's toast would cover the footer.
        cx.update_window(handle, |_, window, cx| {
            if window.try_find("alerts-toast-later").is_some() {
                window.click("alerts-toast-later", cx);
            }
        })
        .unwrap();
        for _ in 0..20 {
            settle(&mut cx, &|_| true);
            std::thread::sleep(Duration::from_millis(20));
        }
        let image = cx.capture_screenshot(handle).expect("screenshot");
        let path = dir.join(format!("skeleton-review-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
