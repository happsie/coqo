// SPDX-License-Identifier: Apache-2.0

//! The file tab's overlay slot (#902): every overlay opened over every other
//! closes it through one function, the player's step waits behind a
//! question's and the ask popover only, and the keyboard follows.

use std::{
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_git::testing::Fixture as Repo;
use coqo_protocol::methods::{
    editor::LineRange as EditorLines,
    git::DiffSide,
    questions::{self as qm, NewAnchor, QuestionId, QuestionKind},
    threads::{self as tm, ThreadId, ThreadLines, ThreadSide},
    walkthroughs::WalkthroughId,
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    editor::OverlayAnchor,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Focusable as _,
        IntoElement, Point, Render, Window, WindowBounds, WindowOptions, div, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    FileEditor, MARKERS_PER_QUESTION, STEP_MARKER_BASE, overlays::OverlayKind,
    threads::THREAD_MARKER_BASE,
};
use crate::{
    daemon::{self, DaemonConfig},
    files::ops::{FileEvent, FileEvents},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{TIMEOUT, TestDaemon},
    walkthrough::marks::FileStep,
    workspace,
};

/// The player's step popover, as far as the file tab knows it.
struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    daemon: TestDaemon,
    _tmp: tempfile::TempDir,
}

impl Ui {
    fn open(folder: PathBuf, tmp: tempfile::TempDir) -> Self {
        let daemon = TestDaemon::start(tmp.path().join("run"), tmp.path().join("data"));
        let cx = TestAppContext::single();
        cx.executor().allow_parking();
        let paths = daemon.paths.clone();
        let (window, shell) = cx.update(|cx| {
            coqo_ui::init(Appearance::Dark, cx);
            let mut config = DaemonConfig::at(paths);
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
        Self {
            cx,
            window,
            shell,
            daemon,
            _tmp: tmp,
        }
    }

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
}

/// A file tab on `src/lib.rs` with a question on line 2 and a review
/// thread on line 5, both marked.
struct Tab {
    ui: Ui,
    tab: Entity<FileEditor>,
    workspace: WorkspaceId,
    root: RootId,
    question: QuestionId,
    thread: ThreadId,
}

fn tab_with_a_question_and_a_thread() -> Tab {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("demo-repo"));
    let lines: String = (1..=12).map(|i| format!("line {i}\n")).collect();
    repo.write("src/lib.rs", &lines);
    repo.commit_all("Twelve lines");
    repo.write("src/lib.rs", &lines.replace("line 8\n", "eight\n"));
    let mut ui = Ui::open(repo.path().to_owned(), tmp);
    ui.wait_for("the workspace", |ui| {
        ui.cx.read(|cx| {
            workspace::Workspaces::global(cx).is_some_and(|w| w.read(cx).current().is_some())
        })
    });
    let (ws, root) = ui.cx.read(|cx| {
        let current = workspace::Workspaces::global(cx)
            .and_then(|w| w.read(cx).current().cloned())
            .unwrap();
        (current.id.clone(), current.roots[0].id)
    });
    let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    let tab = ui
        .frame(|window, cx| {
            crate::questions::navigate::open_file(&dock, &ws, root, "src/lib.rs", window, cx)
        })
        .unwrap();
    ui.wait_for("the file", |ui| {
        ui.cx.read(|cx| tab.read(cx).editor().is_some())
    });

    let question = qm::CreateParams {
        origin: None,
        workspace: ws.clone(),
        session: "s-test".into(),
        kind: QuestionKind::Clarification,
        body: "Is two right?".into(),
        options: Vec::new(),
        severity: None,
        anchors: vec![NewAnchor {
            root,
            path: "src/lib.rs".into(),
            lines: EditorLines { start: 2, end: 2 },
        }],
    };
    let thread = tm::CreateParams {
        workspace: ws.clone(),
        root,
        path: "src/lib.rs".into(),
        side: ThreadSide::New,
        version: DiffSide::Worktree,
        lines: Some(ThreadLines { start: 5, end: 5 }),
        diff: Some(format!("git:{}:index..worktree", root.0)),
        body: "Why five?".into(),
        pending: false,
    };
    let (question, thread) = ui.daemon.with_client(async move |client| {
        let q = client.request::<qm::Create>(question).await.unwrap().id;
        let t = client.request::<tm::Create>(thread).await.unwrap().id;
        (q, t)
    });
    ui.wait_for("the question's and the thread's markers", |ui| {
        ui.cx.read(|cx| {
            let tab = tab.read(cx);
            let markers: Vec<u64> = tab
                .editor()
                .map(|code| code.read(cx).markers().iter().map(|m| m.id).collect())
                .unwrap_or_default();
            markers.contains(&(question.0 * MARKERS_PER_QUESTION))
                && markers.contains(&(THREAD_MARKER_BASE + thread.0))
        })
    });
    Tab {
        ui,
        tab,
        workspace: ws,
        root,
        question,
        thread,
    }
}

/// What opens and closes the overlays of a [`Tab`].
#[derive(Clone)]
struct Overlays {
    tab: Entity<FileEditor>,
    question: QuestionId,
    thread: ThreadId,
}

impl Overlays {
    /// Open `kind`, as its own path does.
    fn open(&self, kind: OverlayKind, window: &mut Window, cx: &mut App) {
        let (question, thread) = (self.question, self.thread);
        self.tab.update(cx, |tab, cx| match kind {
            OverlayKind::Question => tab.show_question(question, true, false, window, cx),
            OverlayKind::Ask => tab.ask_about(9..10, window, cx),
            OverlayKind::PlayerStep => {
                let view = cx.new(|_| Blank);
                tab.show_step(view.into(), None, false, None, window, cx)
            }
            OverlayKind::FileStep => {
                let step = FileStep {
                    id: STEP_MARKER_BASE + 7,
                    walkthrough: WalkthroughId("w-test".into()),
                    step: 0,
                    anchor: 0,
                    lines: 3..4,
                    label: "1".into(),
                };
                tab.open_file_step(&step, window, cx)
            }
            OverlayKind::ThreadCard => tab.open_thread_card(thread, window, cx),
            OverlayKind::Composer => tab.comment_on(10..11, window, cx),
        });
    }

    /// Close `kind` as its own close does (its close button or `Esc`).
    fn close(&self, kind: OverlayKind, window: &mut Window, cx: &mut App) {
        self.tab.update(cx, |tab, cx| match kind {
            OverlayKind::Question => tab.close_popover(window, cx),
            OverlayKind::Ask => tab.close_ask(window, cx),
            OverlayKind::PlayerStep => tab.clear_step(cx),
            OverlayKind::FileStep => tab.close_file_step(window, cx),
            OverlayKind::ThreadCard => tab.close_thread_card(window, cx),
            OverlayKind::Composer => tab.close_thread_composer(window, cx),
        });
    }
}

impl Tab {
    fn overlays(&self) -> Overlays {
        Overlays {
            tab: self.tab.clone(),
            question: self.question,
            thread: self.thread,
        }
    }

    /// Run `f` on the window, after a frame.
    fn with_overlays(&mut self, f: impl FnOnce(&Overlays, &mut Window, &mut App)) {
        let overlays = self.overlays();
        self.ui.frame(|window, cx| f(&overlays, window, cx));
    }

    /// Where the editor shows `kind`.
    fn anchor_of(&self, kind: OverlayKind) -> OverlayAnchor {
        match kind {
            OverlayKind::Question => OverlayAnchor::Marker(self.question.0 * MARKERS_PER_QUESTION),
            OverlayKind::Ask => OverlayAnchor::Tracked { start: 9, end: 10 },
            // Neither has a marker in the editor: at the top.
            OverlayKind::PlayerStep | OverlayKind::FileStep => OverlayAnchor::Top,
            OverlayKind::ThreadCard => OverlayAnchor::Marker(THREAD_MARKER_BASE + self.thread.0),
            OverlayKind::Composer => OverlayAnchor::Lines { start: 10, end: 11 },
        }
    }

    fn code_focused(&mut self) -> bool {
        let tab = self.tab.clone();
        self.ui.frame(|window, cx| {
            let code = tab.read(cx).editor().unwrap().read(cx).focus_handle(cx);
            code.contains_focused(window, cx)
        })
    }

    /// What owns the slot, whether the player's step waits, and where the
    /// editor's overlay is.
    fn state(&mut self) -> (Option<OverlayKind>, bool, Option<OverlayAnchor>) {
        self.ui.cx.read(|cx| {
            let tab = self.tab.read(cx);
            (
                tab.overlay_kind(),
                tab.has_player_step(),
                tab.editor().unwrap().read(cx).overlay_anchor(),
            )
        })
    }

    /// Nothing open, the keyboard in the code.
    fn reset(&mut self) {
        let tab = self.tab.clone();
        self.ui.frame(|window, cx| {
            tab.update(cx, |tab, cx| {
                tab.clear_step(cx);
                tab.close_popover(window, cx);
                tab.close_ask(window, cx);
                tab.close_file_step(window, cx);
                tab.close_thread_card(window, cx);
                tab.close_thread_composer(window, cx);
                let code = tab.editor().unwrap().clone();
                code.update(cx, |code, cx| code.focus(window, cx));
            })
        });
        self.ui.frame(|_, _| ());
        assert_eq!(self.state(), (None, false, None), "reset");
        assert!(self.code_focused(), "reset: the keyboard in the code");
    }
}

/// Every overlay opened over every other (#902): the new one owns the slot
/// and shows where it belongs; the old one is closed for good, except the
/// player's step under a question's or the ask popover; the keyboard is in
/// the new one, or in the code for the player's step (which takes none).
/// Closing the new one brings back the player's step if it waited, else
/// clears the editor's overlay, and gives the keyboard back to the code.
#[test]
fn each_overlay_opened_over_another_closes_it_in_one_place() {
    let mut t = tab_with_a_question_and_a_thread();
    for from in OverlayKind::ALL {
        for to in OverlayKind::ALL {
            let pair = format!("{from:?} then {to:?}");
            t.reset();
            t.with_overlays(|o, window, cx| {
                o.open(from, window, cx);
                assert_eq!(
                    o.tab.read(cx).overlay_kind(),
                    Some(from),
                    "{pair}: {from:?} opens"
                );
                o.open(to, window, cx);
            });
            t.ui.frame(|_, _| ());

            // Only a question's and the ask popover cover the player's step.
            let covered = from == OverlayKind::PlayerStep
                && matches!(to, OverlayKind::Question | OverlayKind::Ask);
            let waits = to == OverlayKind::PlayerStep || covered;
            assert_eq!(
                t.state(),
                (Some(to), waits, Some(t.anchor_of(to))),
                "{pair}: what owns the slot, the player's step, the editor's overlay"
            );
            assert_eq!(
                t.code_focused(),
                to == OverlayKind::PlayerStep,
                "{pair}: the keyboard"
            );
            if from == OverlayKind::Composer && to != OverlayKind::Composer {
                let draft = t.ui.cx.read(|cx| {
                    t.tab
                        .read(cx)
                        .review()
                        .is_some_and(|r| r.read(cx).composer_input().is_some())
                });
                assert!(!draft, "{pair}: the composer's draft is dropped");
            }

            t.with_overlays(|o, window, cx| o.close(to, window, cx));
            t.ui.frame(|_, _| ());
            let back = covered.then_some(OverlayKind::PlayerStep);
            let anchor = back.map(|_| OverlayAnchor::Top);
            assert_eq!(
                t.state(),
                (back, back.is_some(), anchor),
                "{pair}: closing {to:?}"
            );
            assert!(t.code_focused(), "{pair}: closed, the keyboard in the code");
        }
    }
}

/// A deleted file closes its overlays but the player's step (#902), which
/// shows again once the file is back and open in a new editor.
#[test]
fn a_deleted_file_keeps_only_the_players_step_for_its_return() {
    let mut t = tab_with_a_question_and_a_thread();
    t.with_overlays(|o, window, cx| {
        o.open(OverlayKind::PlayerStep, window, cx);
        o.open(OverlayKind::Question, window, cx);
    });
    assert_eq!(
        t.state().0,
        Some(OverlayKind::Question),
        "the question covers the step"
    );
    let old = t.ui.cx.read(|cx| t.tab.read(cx).editor().cloned()).unwrap();

    let (workspace, root) = (t.workspace.clone(), t.root);
    let announce = move |event: FileEvent, cx: &mut App| {
        let events = FileEvents::global(cx).unwrap();
        events.update(cx, |_, cx| cx.emit(event));
    };
    let deleted = FileEvent::Deleted {
        workspace: workspace.clone(),
        root,
        path: "src/lib.rs".into(),
    };
    let tab = t.tab.clone();
    t.ui.cx.update(|cx| announce(deleted, cx));
    t.ui.wait_for("the tab closed", |ui| {
        ui.cx.read(|cx| tab.read(cx).editor().is_none())
    });
    t.ui.cx.read(|cx| {
        let tab = tab.read(cx);
        assert_eq!(tab.overlay_kind(), Some(OverlayKind::PlayerStep));
        assert!(tab.has_player_step());
        assert!(!tab.shows_step(), "not placed without an editor");
        assert!(tab.popover().is_none());
    });

    let restored = FileEvent::Restored {
        workspace,
        root,
        path: "src/lib.rs".into(),
    };
    t.ui.cx.update(|cx| announce(restored, cx));
    t.ui.wait_for("the step in the new editor", |ui| {
        ui.cx.read(|cx| {
            let tab = tab.read(cx);
            tab.shows_step()
                && tab
                    .editor()
                    .is_some_and(|code| code.read(cx).overlay_anchor() == Some(OverlayAnchor::Top))
        })
    });
    let new = t.ui.cx.read(|cx| t.tab.read(cx).editor().cloned()).unwrap();
    assert_ne!(new, old, "a new editor");
}
