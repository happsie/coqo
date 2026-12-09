// SPDX-License-Identifier: Apache-2.0

//! Code navigation (#451) against a real `coqod` with #47's scripted
//! language server behind `lsp/*`, headless.
//!
//! The server is `coqo_lsp_client::mock` run by this very test binary:
//! [`mock_lsp_server`] does nothing in a normal run, and serves stdio when
//! the binary is started with its marker argument. A small script is the
//! user's `lsp.kotlin-lsp.command`, so the daemon starts it as Kotlin's
//! server (the command setting takes a program, no arguments). The script
//! runs libtest `--quiet`, so the only thing it prints before the first
//! frame is its "running 1 test" line, which the client's header reader
//! skips (a non-quiet run prints the test's name on the frame's line).
//!
//! What the mock answers (around the word at the position): definition is
//! the word's first occurrence in an open document; implementation is a
//! `jar:` class plus the word's second occurrence; type definition is a
//! `jdt://` class; references are every occurrence, open or on disk.

#![allow(clippy::single_range_in_vec_init)] // selections are lists of ranges

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    intellisense::LanguageState,
    lsp::{self as lspm, Location, Pos, Target, TextRange},
    settings as setm,
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    editor::CodeEditor,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Modifiers, Point, VisualTestContext,
        Window, WindowBounds, WindowOptions, point, px, size,
    },
    serde_json::json,
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    NavKind, Navigator,
    hierarchy::{HierarchyKind, HierarchyTab, State as HierarchyState},
    readonly::{Body, ReadOnlyDoc},
    results::ResultsTab,
    source::{AnsweredBy, Why},
};
use crate::{
    daemon::{self, DaemonConfig},
    files::editor::FileEditor,
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{Fixture, TIMEOUT, write},
    workspace::{self, Workspaces},
};

/// The argument that makes this binary the mock server.
const MARKER: &str = "coqo-mock-lsp-server";

/// A normal run: nothing. Started with [`MARKER`]: the scripted language
/// server on stdio, until the client hangs up.
#[test]
fn mock_lsp_server() {
    if !std::env::args().any(|a| a == MARKER) {
        return;
    }
    let mut args = vec!["--name".to_owned(), "kotlin-lsp".to_owned()];
    // What [`server_script_with`] asks it to say once initialized, and
    // when a change inserts `READY_NOW`.
    for (var, flag) in [
        (ON_INITIALIZED, "--on-initialized"),
        (ON_READY_NOW, "--on-ready-now"),
    ] {
        if let Ok(then) = std::env::var(var) {
            let then: Vec<serde_json::Value> = serde_json::from_str(&then).unwrap_or_default();
            for n in then {
                args.extend([flag.to_owned(), n.to_string()]);
            }
        }
    }
    coqo_lsp_client::mock::run(&args);
    std::process::exit(0);
}

const CART: &str = "class Cart\nfn total\nval sum = total\n";
const ORDER: &str = "class Order\n  double total here\n";
/// The mock finds no definition for `NOWHERE`.
const LOST: &str = "val lost = NOWHERE\n";

/// The environment variables carrying the mock's `--on-initialized` and
/// `--on-ready-now` notifications (JSON arrays) through the script.
const ON_INITIALIZED: &str = "COQO_TEST_MOCK_ON_INITIALIZED";
const ON_READY_NOW: &str = "COQO_TEST_MOCK_ON_READY_NOW";

/// kotlin-lsp's ready signal: its project import is over (#520).
fn import_finished() -> serde_json::Value {
    json!({
        "method": "intellij/workspaceImportState",
        "params": {"phase": "FINISHED"},
    })
}

/// The script the daemon runs as Kotlin's server, which sends `then` (JSON
/// `{method, params}` notifications) once initialized, and `ready_now` when
/// a change inserts `READY_NOW`.
fn server_script_with(
    dir: &Path,
    then: &[serde_json::Value],
    ready_now: &[serde_json::Value],
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let exe = std::env::current_exe().unwrap();
    let script = dir.join("mock-kotlin-lsp");
    let then = serde_json::Value::from(then.to_vec()).to_string();
    let ready_now = serde_json::Value::from(ready_now.to_vec()).to_string();
    assert!(!then.contains('\'') && !ready_now.contains('\''));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexport {ON_INITIALIZED}='{then}'\nexport {ON_READY_NOW}='{ready_now}'\nexec '{}' codenav::tests::mock_lsp_server --exact --nocapture --quiet --test-threads=1 {MARKER}\n",
            exe.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

struct Ui {
    fixture: Fixture,
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

/// A window on a small Kotlin and Java project, whose Kotlin server is Ready
/// once on.
fn open_ui() -> Ui {
    open_ui_with(&[import_finished()])
}

/// [`open_ui`] with a server that sends `then` once initialized: without
/// its ready signal among them, it stays loading the project.
fn open_ui_with(then: &[serde_json::Value]) -> Ui {
    let fixture = Fixture::new();
    write(&fixture.project, "pom.xml", "<project/>\n");
    write(&fixture.project, "src/main/kotlin/Cart.kt", CART);
    write(&fixture.project, "src/main/java/Order.java", ORDER);
    open_ui_on(fixture, then, &[])
}

/// A window on `fixture`'s project, with the mock as Kotlin's server: it
/// sends `then` once initialized, and `ready_now` when a change inserts
/// `READY_NOW`.
fn open_ui_on(fixture: Fixture, then: &[serde_json::Value], ready_now: &[serde_json::Value]) -> Ui {
    let script = server_script_with(fixture.tmp.path(), then, ready_now);
    fixture.daemon.with_client(async |client| {
        client
            .request::<setm::Set>(setm::SetParams {
                key: "lsp.kotlin-lsp.command".into(),
                value: Some(json!(script.to_string_lossy())),
                workspace: None,
            })
            .await
            .unwrap();
    });
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = fixture.daemon.paths.clone();
    let folder = fixture.project.clone();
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
    let mut ui = Ui {
        fixture,
        cx,
        window,
        shell,
    };
    ui.wait_for("the workspace", |ui| ui.workspace().is_some());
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
            if Instant::now() >= deadline {
                let notice = self.notice();
                panic!("timed out waiting for {what} (notice: {notice:?})");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn workspace(&mut self) -> Option<(WorkspaceId, RootId)> {
        self.cx.read(|cx| {
            let w = Workspaces::global(cx)?;
            let current = w.read(cx).current()?;
            Some((current.id.clone(), current.roots[0].id))
        })
    }

    fn navigator(&mut self) -> Entity<Navigator> {
        self.frame(|window, cx| Navigator::for_window(window, cx).expect("a navigator"))
    }

    /// Start Kotlin's server by switching Kotlin on with the bolt, and wait
    /// until the window knows it is Ready: only a Ready server answers
    /// navigation (#620). A server started with `lsp/start` behind the
    /// switch's back is stopped the next time the daemon applies the
    /// switches, which happens on any settings change, such as macOS's late
    /// event for the settings this fixture wrote (#543).
    fn start_server(&mut self) {
        turn_kotlin_on(self);
        self.wait_for("Kotlin ready", |ui| {
            ui.kotlin().is_some_and(|l| l.state == LanguageState::Ready)
        });
    }

    /// Open `path` in a file tab and wait for its editor.
    fn open(&mut self, path: &str) -> Entity<FileEditor> {
        let (workspace, root) = self.workspace().unwrap();
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let tab = self
            .frame(|window, cx| {
                crate::questions::navigate::open_file(&dock, &workspace, root, path, window, cx)
            })
            .expect("a file tab");
        self.wait_for("the editor", |ui| ui.code(&tab).is_some());
        tab
    }

    fn code(&mut self, tab: &Entity<FileEditor>) -> Option<Entity<CodeEditor>> {
        self.cx.read(|cx| tab.read(cx).editor().cloned())
    }

    fn cursor(&mut self, tab: &Entity<FileEditor>) -> Option<Pos> {
        self.cx.read(|cx| tab.read(cx).cursor_pos(cx))
    }

    fn put_cursor(&mut self, tab: &Entity<FileEditor>, offset: usize) {
        let editor = self.code(tab).unwrap();
        self.frame(|window, cx| {
            editor.update(cx, |e, cx| {
                e.focus(window, cx);
                e.set_selections(&[offset..offset], cx)
            })
        });
    }

    fn navigate(&mut self, tab: &Entity<FileEditor>, kind: NavKind) {
        let tab = tab.clone();
        self.frame(|window, cx| tab.update(cx, |t, cx| t.navigate(kind, window, cx)));
    }

    fn active_tab<T: coqo_ui::dock::TabItem>(&mut self) -> Option<Entity<T>> {
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tab(dock.active_tab()?)?.downcast::<T>()
        })
    }

    fn notice(&mut self) -> Option<String> {
        let nav = self.navigator();
        self.cx
            .read(|cx| nav.read(cx).notice().map(|n| n.text.to_string()))
    }
}

fn at(text: &str, needle: &str) -> usize {
    text.find(needle).unwrap()
}

fn rat(text: &str, needle: &str) -> usize {
    text.rfind(needle).unwrap()
}

#[test]
fn ctrl_click_jumps_to_the_definition_and_back_and_forward_return() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = ui.code(&cart).unwrap();
    // `total` in `val sum = total`.
    let use_at = rat(CART, "total");
    ui.put_cursor(&cart, use_at + 2);
    let point = ui
        .cx
        .read(|cx| editor.read(cx).bounds_of(use_at..use_at + 5, cx))
        .expect("the word is on screen")
        .center();
    let secondary = ui.cx.update(|cx| Modifiers::secondary_key(cx));
    let mut vcx = VisualTestContext::from_window(ui.window, &ui.cx);
    vcx.simulate_mouse_move(point, None, secondary);
    ui.frame(|_, _| ());
    vcx.simulate_click(point, secondary);
    // The first `total`: `fn total`.
    ui.wait_for("the jump", |ui| ui.cursor(&cart) == Some(Pos::new(1, 3)));
    let nav = ui.navigator();
    assert!(ui.cx.read(|cx| nav.read(cx).history().can_back()));

    ui.frame(|window, cx| window.dispatch_action(Box::new(super::NavigateBack), cx));
    ui.wait_for("back", |ui| ui.cursor(&cart).is_some_and(|p| p.line == 2));
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::NavigateForward), cx));
    ui.wait_for("forward", |ui| ui.cursor(&cart) == Some(Pos::new(1, 3)));
}

/// A definition asked on the symbol's own declaration shows its usages
/// (#1036), as IntelliJ does: several in a picker, the declaration left out;
/// the only one is gone to.
#[test]
fn a_definition_asked_on_the_declaration_shows_its_usages() {
    let mut ui = open_ui();
    write(
        &ui.fixture.project,
        "src/main/kotlin/Use.kt",
        "val cart = Cart\n",
    );
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = ui.code(&cart).unwrap();
    // `total` in `fn total`, by a Ctrl/Cmd+click: used in `val sum = total`
    // and in Order.java.
    let decl = at(CART, "total");
    let point = ui
        .cx
        .read(|cx| editor.read(cx).bounds_of(decl..decl + 5, cx))
        .expect("the word is on screen")
        .center();
    let secondary = ui.cx.update(|cx| Modifiers::secondary_key(cx));
    let mut vcx = VisualTestContext::from_window(ui.window, &ui.cx);
    vcx.simulate_mouse_move(point, None, secondary);
    ui.frame(|_, _| ());
    vcx.simulate_click(point, secondary);
    let nav = ui.navigator();
    ui.wait_for("the usages", |ui| {
        ui.cx.read(|cx| nav.read(cx).picker().is_some())
    });
    let picker = ui.cx.read(|cx| nav.read(cx).picker().cloned().unwrap());
    let found: Vec<(String, u32)> = ui.cx.read(|cx| {
        picker
            .read(cx)
            .locations()
            .iter()
            .map(|l| match &l.target {
                Target::Workspace { path, .. } => (path.clone(), l.range.start.line),
                other => panic!("{other:?}"),
            })
            .collect()
    });
    assert_eq!(
        found,
        [
            ("src/main/kotlin/Cart.kt".to_owned(), 2),
            ("src/main/java/Order.java".to_owned(), 1)
        ]
    );
    assert_eq!(ui.notice(), None);
    ui.frame(|window, cx| window.click(("nav-pick", 0usize), cx));
    ui.wait_for("the usage", |ui| {
        ui.cursor(&cart).is_some_and(|p| p.line == 2)
    });
    // Back is the declaration.
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::NavigateBack), cx));
    ui.wait_for("back", |ui| ui.cursor(&cart).is_some_and(|p| p.line == 1));

    // `Cart` in `class Cart` has one usage, in Use.kt: there at once.
    ui.put_cursor(&cart, at(CART, "Cart") + 1);
    ui.navigate(&cart, NavKind::Definition);
    ui.wait_for("the only usage", |ui| {
        ui.active_tab::<FileEditor>().is_some_and(|t| {
            ui.cx
                .read(|cx| t.read(cx).path() == "src/main/kotlin/Use.kt")
        })
    });
    assert!(ui.cx.read(|cx| nav.read(cx).picker().is_none()));

    // `sum` in `val sum` is used nowhere: said, not a click that does nothing.
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "sum") + 1);
    ui.navigate(&cart, NavKind::Definition);
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    assert_eq!(ui.notice().as_deref(), Some("No usages of sum found"));
}

/// Go to Declaration on the symbol's own declaration shows its usages too
/// (#1074), not "No declaration found".
#[test]
fn a_declaration_asked_on_the_declaration_shows_its_usages() {
    let mut ui = open_ui();
    // A line that uses it twice is one row.
    write(
        &ui.fixture.project,
        "src/main/kotlin/Twice.kt",
        "val twice = total + total\n",
    );
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    // `total` in `fn total`: used in `val sum = total` and in Order.java.
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Declaration);
    let nav = ui.navigator();
    ui.wait_for("the usages or a notice", |ui| {
        ui.notice().is_some() || ui.cx.read(|cx| nav.read(cx).picker().is_some())
    });
    assert_eq!(ui.notice(), None);
    let mut found: Vec<(String, u32)> = ui.cx.read(|cx| {
        let picker = nav.read(cx).picker().cloned().unwrap();
        picker
            .read(cx)
            .locations()
            .iter()
            .map(|l| match &l.target {
                Target::Workspace { path, .. } => (path.clone(), l.range.start.line),
                other => panic!("{other:?}"),
            })
            .collect()
    });
    found.sort();
    assert_eq!(
        found,
        [
            ("src/main/java/Order.java".to_owned(), 1),
            ("src/main/kotlin/Cart.kt".to_owned(), 2),
            ("src/main/kotlin/Twice.kt".to_owned(), 0),
        ]
    );
    // A use still goes to its declaration.
    ui.frame(|window, cx| nav.update(cx, |nav, cx| nav.dismiss(window, cx)));
    ui.put_cursor(&cart, rat(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Declaration);
    ui.wait_for("the declaration", |ui| {
        ui.cursor(&cart).is_some_and(|p| p.line == 1)
    });
}

/// Without a server the symbol index knows a declaration too: its usages,
/// labelled approximate (#1036).
#[test]
fn the_index_shows_a_declarations_usages_without_a_server() {
    let mut ui = open_ui();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    // The index: lines 1 (the declaration asked at), 0 and 2, for any kind.
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(Fixed(vec![1])), cx));
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Definition);
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    assert_eq!(ui.notice().as_deref(), Some("No usages of total found"));
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(Fixed(vec![1, 0, 2])), cx));
    ui.navigate(&cart, NavKind::Definition);
    let nav = ui.navigator();
    ui.wait_for("the approximate picker", |ui| {
        ui.cx.read(|cx| {
            nav.read(cx)
                .picker()
                .is_some_and(|p| p.read(cx).is_approximate())
        })
    });
    let lines: Vec<u32> = ui.cx.read(|cx| {
        let picker = nav.read(cx).picker().cloned().unwrap();
        picker
            .read(cx)
            .locations()
            .iter()
            .map(|l| l.range.start.line)
            .collect()
    });
    assert_eq!(lines, [0, 2]);
}

/// The status bar stays where it is (#1036) when a notice shows and goes,
/// and when the chip saying who answered does.
#[test]
fn a_notice_and_the_source_chip_leave_the_status_bar_where_it_is() {
    let mut ui = open_ui();
    let nav = ui.navigator();
    let idle = ui.frame(|window, _| window.find("status-bar").bounds());
    ui.frame(|window, cx| nav.update(cx, |nav, cx| nav.say("Said".into(), window, cx)));
    let with_notice = ui.frame(|window, _| {
        assert!(window.try_find("nav-notice").is_some());
        window.find("status-bar").bounds()
    });
    assert_eq!(with_notice, idle, "a notice moved the status bar");
    ui.frame(|window, cx| nav.update(cx, |nav, cx| nav.dismiss(window, cx)));
    ui.cx.update(|cx| {
        nav.update(cx, |nav, cx| {
            let source = AnsweredBy::Server {
                servers: vec!["kotlin-lsp".into()],
                problems: Vec::new(),
            };
            nav.set_last_source(NavKind::Definition, source, cx)
        })
    });
    let with_chip = ui.frame(|window, _| {
        assert!(window.try_find("status-nav-source").is_some());
        window.find("status-bar").bounds()
    });
    assert_eq!(with_chip, idle, "the chip moved the status bar");
}

#[test]
fn several_implementations_open_a_picker_across_languages() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Implementation);
    let nav = ui.navigator();
    ui.wait_for("the picker", |ui| {
        ui.cx.read(|cx| nav.read(cx).picker().is_some())
    });
    let picker = ui.cx.read(|cx| nav.read(cx).picker().cloned().unwrap());
    let (languages, targets) = ui.cx.read(|cx| {
        let p = picker.read(cx);
        (
            p.locations()
                .iter()
                .map(|l| super::language_of(l).unwrap_or("?"))
                .collect::<Vec<_>>(),
            p.locations()
                .iter()
                .map(|l| l.target.clone())
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(languages, ["Java", "Kotlin"], "{targets:?}");
    assert!(matches!(targets[0], Target::Virtual { .. }), "{targets:?}");
    ui.wait_for("the previews", |ui| {
        ui.cx
            .read(|cx| picker.read(cx).previews().get(1).cloned().flatten())
            .as_deref()
            == Some("val sum = total")
    });
    // The jar's class opens read-only, with the server's text.
    ui.frame(|window, cx| window.click(("nav-pick", 0usize), cx));
    ui.wait_for("the read-only tab", |ui| {
        ui.active_tab::<ReadOnlyDoc>()
            .is_some_and(|t| ui.cx.read(|cx| *t.read(cx).body() == Body::Text))
    });
    let doc = ui.active_tab::<ReadOnlyDoc>().unwrap();
    let (text, read_only, label) = ui.cx.read(|cx| {
        let d = doc.read(cx);
        let e = d.editor().read(cx);
        (e.text(cx), e.is_read_only(), d.origin_label())
    });
    assert!(text.contains("generic content from kotlin-lsp"), "{text}");
    assert!(read_only);
    assert_eq!(label, "Read-only · from lib.jar");
    assert!(ui.cx.read(|cx| nav.read(cx).picker().is_none()));
    // Back returns to the Kotlin file.
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::NavigateBack), cx));
    ui.wait_for("back in Cart.kt", |ui| {
        ui.active_tab::<FileEditor>().is_some()
    });
}

#[test]
fn a_click_outside_the_picker_closes_it_and_one_inside_does_not() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Implementation);
    let nav = ui.navigator();
    ui.wait_for("the picker", |ui| {
        ui.cx.read(|cx| nav.read(cx).picker().is_some())
    });
    // On its padding, clear of the rows.
    ui.frame(|window, cx| window.click_at("nav-picker", point(px(2.), px(2.)), cx));
    assert!(ui.cx.read(|cx| nav.read(cx).picker().is_some()));
    ui.frame(|window, cx| window.click("sidebar", cx));
    ui.wait_for("the picker to close", |ui| {
        ui.cx.read(|cx| nav.read(cx).picker().is_none())
    });
}

#[test]
fn a_click_outside_the_peek_closes_it_and_losing_the_window_focus_does_too() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, rat(CART, "total") + 1);
    let nav = ui.navigator();
    for outside in ["click", "focus"] {
        ui.frame(|window, cx| window.dispatch_action(Box::new(super::PeekDefinition), cx));
        ui.wait_for("the peek", |ui| {
            ui.cx.read(|cx| nav.read(cx).peek_card().is_some())
        });
        ui.frame(|window, cx| window.click_at("nav-peek", point(px(2.), px(2.)), cx));
        assert!(
            ui.cx.read(|cx| nav.read(cx).peek_card().is_some()),
            "a click inside keeps it"
        );
        if outside == "click" {
            ui.frame(|window, cx| window.click("sidebar", cx));
        } else {
            ui.cx.update(coqo_ui::dismiss::window_deactivated);
        }
        ui.wait_for("the peek to close", |ui| {
            ui.cx.read(|cx| nav.read(cx).peek_card().is_none())
        });
    }
}

/// Restoring a saved layout replaces the dock; navigation must follow it.
#[test]
fn navigation_still_works_after_a_layout_is_restored() {
    let mut ui = open_ui();
    ui.start_server();
    let old = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    let shell = ui.shell.clone();
    ui.frame(|window, cx| shell.update(cx, |s, cx| s.apply_layout(None, window, cx)));
    let new = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
    assert_ne!(old, new);
    let nav = ui.navigator();
    assert_eq!(ui.cx.read(|cx| nav.read(cx).dock(cx)), Some(new));
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::References);
    ui.wait_for("the references", |ui| {
        ui.active_tab::<ResultsTab>().is_some()
    });
}

/// Asking again at the same spot shows the new answer, not the old tab.
#[test]
fn asking_for_references_again_replaces_the_tab() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::References);
    ui.wait_for("the references", |ui| {
        ui.active_tab::<ResultsTab>().is_some()
    });
    let first = ui.active_tab::<ResultsTab>().unwrap();
    ui.navigate(&cart, NavKind::References);
    ui.wait_for("a fresh tab", |ui| {
        ui.active_tab::<ResultsTab>().is_some_and(|t| t != first)
    });
    let tabs = ui.cx.read(|cx| {
        let dock = ui.shell.read(cx).dock().read(cx);
        dock.tree()
            .tabs()
            .into_iter()
            .filter(|t| t.kind == "nav-results")
            .count()
    });
    assert_eq!(tabs, 1);
}

#[test]
fn references_open_a_panel_grouped_by_file() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::References);
    ui.wait_for("the references", |ui| {
        ui.active_tab::<ResultsTab>().is_some()
    });
    let results = ui.active_tab::<ResultsTab>().unwrap();
    let groups: Vec<(String, usize)> = ui.cx.read(|cx| {
        results
            .read(cx)
            .groups()
            .iter()
            .map(|g| (g.name.clone(), g.items.len()))
            .collect()
    });
    assert_eq!(
        groups,
        [("Cart.kt".to_owned(), 2), ("Order.java".to_owned(), 1)]
    );
    // The Ready server answered, and the header says so (#620).
    assert_eq!(
        ui.cx.read(|cx| results.read(cx).source().clone()),
        AnsweredBy::Server {
            servers: vec!["kotlin-lsp".into()],
            problems: Vec::new(),
        }
    );
    ui.frame(|window, _| assert!(window.try_find("nav-results-source").is_some()));
    ui.wait_for("the preview lines", |ui| {
        ui.cx.read(|cx| results.read(cx).previews().len() == 3)
    });
    let previews = ui.cx.read(|cx| results.read(cx).previews().to_vec());
    assert_eq!(previews[2].as_deref(), Some("double total here"));
    // A reference opens its file there.
    let order_ix = ui.cx.read(|cx| results.read(cx).groups()[1].items[0]);
    ui.frame(|window, cx| window.click(("nav-ref", order_ix), cx));
    ui.wait_for("Order.java", |ui| {
        ui.active_tab::<FileEditor>().is_some_and(|t| {
            ui.cx
                .read(|cx| t.read(cx).path() == "src/main/java/Order.java")
                && ui.cursor(&t) == Some(Pos::new(1, 9))
        })
    });
}

#[test]
fn an_external_target_opens_read_only() {
    let mut ui = open_ui();
    let outside = ui.fixture.tmp.path().join("jdk/String.java");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::write(
        &outside,
        "package java.lang;\npublic final class String {}\n",
    )
    .unwrap();
    let (workspace, _) = ui.workspace().unwrap();
    let location = Location {
        target: Target::External {
            path: outside.to_string_lossy().into_owned(),
        },
        uri: format!("file://{}", outside.display()),
        range: TextRange::new(Pos::new(1, 19), Pos::new(1, 25)),
        selection: None,
        origin: None,
        server: "jdtls".into(),
    };
    let nav = ui.navigator();
    ui.frame(|window, cx| {
        nav.update(cx, |nav, cx| {
            nav.jump(&workspace, &location, None, window, cx)
        })
    });
    ui.wait_for("the text", |ui| {
        ui.active_tab::<ReadOnlyDoc>()
            .is_some_and(|t| ui.cx.read(|cx| *t.read(cx).body() == Body::Text))
    });
    let doc = ui.active_tab::<ReadOnlyDoc>().unwrap();
    let (text, read_only, selection, label) = ui.cx.read(|cx| {
        let d = doc.read(cx);
        let e = d.editor().read(cx);
        (
            e.text(cx),
            e.is_read_only(),
            e.selections(cx),
            d.origin_label(),
        )
    });
    assert!(text.contains("final class String"));
    assert!(read_only);
    let class_at = text.find("String {").unwrap();
    assert_eq!(selection, vec![class_at..class_at + 6]);
    assert!(
        label.starts_with("Read-only · outside the workspace"),
        "{label}"
    );
}

/// Ctrl/Cmd+click goes on from a read-only document outside the workspace
/// (#949): the server that showed it answers, and back returns there.
#[test]
fn a_click_in_a_read_only_library_file_follows_it() {
    let mut ui = open_ui();
    ui.start_server();
    // The mock knows `class Cart` once its file is open.
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let outside = ui.fixture.tmp.path().join("lib/Shop.kt");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    let lib = "package shop\nclass Shop(val cart: Cart)\n";
    std::fs::write(&outside, lib).unwrap();
    let (workspace, _) = ui.workspace().unwrap();
    let location = Location {
        target: Target::External {
            path: outside.to_string_lossy().into_owned(),
        },
        uri: format!("file://{}", outside.display()),
        range: TextRange::new(Pos::new(1, 6), Pos::new(1, 10)),
        selection: None,
        origin: None,
        server: "kotlin-lsp".into(),
    };
    let nav = ui.navigator();
    ui.frame(|window, cx| {
        nav.update(cx, |nav, cx| {
            nav.jump(&workspace, &location, None, window, cx)
        })
    });
    ui.wait_for("the text", |ui| {
        ui.active_tab::<ReadOnlyDoc>()
            .is_some_and(|t| ui.cx.read(|cx| *t.read(cx).body() == Body::Text))
    });
    let doc = ui.active_tab::<ReadOnlyDoc>().unwrap();
    let editor = ui.cx.read(|cx| doc.read(cx).editor().clone());
    // Ctrl/Cmd+click `Cart` in `val cart: Cart`, the way a hand does.
    let word = lib.rfind("Cart").unwrap();
    let point = ui
        .cx
        .read(|cx| editor.read(cx).bounds_of(word..word + 4, cx))
        .expect("the word is on screen")
        .center();
    let secondary = ui.cx.update(|cx| Modifiers::secondary_key(cx));
    let mut vcx = VisualTestContext::from_window(ui.window, &ui.cx);
    vcx.simulate_mouse_move(point, None, Modifiers::none());
    ui.frame(|_, _| ());
    vcx.simulate_modifiers_change(secondary);
    ui.frame(|_, _| ());
    vcx.simulate_click(point, secondary);
    // `class Cart`, in the workspace's file tab.
    ui.wait_for("the jump", |ui| {
        ui.active_tab::<FileEditor>().is_some() && ui.cursor(&cart) == Some(Pos::new(0, 6))
    });
    assert_eq!(ui.notice(), None);
    // Back: the library file again.
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::NavigateBack), cx));
    ui.wait_for("back in the library", |ui| {
        ui.active_tab::<ReadOnlyDoc>().is_some()
    });
}

#[test]
fn a_type_in_a_server_only_document_opens_read_only_with_its_origin() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "Cart") + 1);
    ui.navigate(&cart, NavKind::TypeDefinition);
    ui.wait_for("the read-only tab", |ui| {
        ui.active_tab::<ReadOnlyDoc>()
            .is_some_and(|t| ui.cx.read(|cx| *t.read(cx).body() != Body::Loading))
    });
    let doc = ui.active_tab::<ReadOnlyDoc>().unwrap();
    let (target, label) = ui.cx.read(|cx| {
        let d = doc.read(cx);
        (d.location().target.clone(), d.origin_label())
    });
    assert!(
        matches!(target, Target::Virtual { ref scheme, .. } if scheme == "jdt"),
        "{target:?}"
    );
    assert!(label.starts_with("Decompiled"), "{label}");
}

#[test]
fn without_a_running_server_a_notice_says_intellisense_is_off() {
    let mut ui = open_ui();
    // No server started: the bolt is off.
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, rat(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Definition);
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    assert_eq!(
        ui.notice().as_deref(),
        Some("Intellisense is off for Kotlin")
    );
    // The cursor stayed.
    assert_eq!(ui.cursor(&cart).map(|p| p.line), Some(2));
    // Its link opens the ⚡ bolt, where the language is turned on.
    ui.frame(|window, cx| window.click("nav-notice-bolt", cx));
    let window = ui.window;
    ui.wait_for("the bolt", |ui| {
        ui.cx.read(|cx| {
            crate::intellisense::Bolt::global(cx).is_some_and(|b| b.read(cx).is_open_in(window))
        })
    });
}

/// The fallback (the symbol index, #301) answers when no server runs, and
/// its answers say they are approximate.
#[test]
fn the_fallback_answers_approximately_without_a_server() {
    struct ByName;
    impl super::fallback::ApproximateNav for ByName {
        fn locate(
            &self,
            _: NavKind,
            origin: &super::Origin,
            _: &mut App,
        ) -> coqo_ui::gpui::Task<Option<super::fallback::Approximate>> {
            let at = |line| Location {
                target: Target::Workspace {
                    root: origin.root,
                    path: origin.path.clone(),
                },
                uri: String::new(),
                range: TextRange::new(Pos::new(line, 3), Pos::new(line, 8)),
                selection: None,
                origin: None,
                server: "index".into(),
            };
            coqo_ui::gpui::Task::ready(Some(vec![at(1), at(0)].into()))
        }
    }
    let mut ui = open_ui();
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(ByName), cx));
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, rat(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Definition);
    let nav = ui.navigator();
    ui.wait_for("the approximate picker", |ui| {
        ui.cx.read(|cx| {
            nav.read(cx)
                .picker()
                .is_some_and(|p| p.read(cx).is_approximate())
        })
    });
    assert!(
        ui.notice().is_none(),
        "the picker replaces the notice while it shows"
    );
    ui.frame(|window, _| {
        assert!(window.try_find("nav-picker-approximate").is_some());
    });
}

/// A warm server's answer shows nothing in between: no "Finding…" chip
/// for the first 100 ms.
#[test]
fn a_quick_answer_shows_no_busy_chip() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, rat(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Definition);
    let nav = ui.navigator();
    assert!(!ui.cx.read(|cx| nav.read(cx).is_busy()));
    ui.wait_for("the jump", |ui| ui.cursor(&cart) == Some(Pos::new(1, 3)));
    assert!(!ui.cx.read(|cx| nav.read(cx).is_busy()));
}

#[test]
fn the_last_edit_location_is_remembered() {
    let mut ui = open_ui();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = ui.code(&cart).unwrap();
    let end = CART.len();
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.focus(window, cx);
            e.set_selections(&[end..end], cx);
            e.type_text("x", window, cx);
        })
    });
    ui.put_cursor(&cart, 0);
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::GoToLastEdit), cx));
    ui.wait_for("the last edit", |ui| {
        ui.cursor(&cart).is_some_and(|p| p.line == 3)
    });
}

/// Turn Kotlin on with the bolt, as the user would.
fn turn_kotlin_on(ui: &mut Ui) {
    use coqo_protocol::methods::intellisense as ism;
    let (workspace, _) = ui.workspace().unwrap();
    ui.fixture.daemon.with_client(async |client| {
        client
            .request::<ism::Set>(ism::SetParams {
                workspace,
                language: "kotlin".into(),
                on: true,
            })
            .await
            .unwrap();
    });
}

/// With Kotlin on (the bolt), the outline and breadcrumbs are the language
/// server's (#194's views read them through `CodeEditor::outline`).
#[test]
fn the_outline_comes_from_the_language_server_when_it_is_on() {
    let mut ui = open_ui();
    turn_kotlin_on(&mut ui);
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = ui.code(&cart).unwrap();
    // The mock nests `fn total` in `class Cart`.
    ui.wait_for("the server's outline", |ui| {
        ui.cx.read(|cx| {
            let outline = editor.read(cx).outline(cx);
            outline.len() == 1
                && outline[0].symbol.name == "Cart"
                && outline[0]
                    .children
                    .iter()
                    .map(|c| c.symbol.name.as_str())
                    .eq(["total"])
        })
    });
    // The breadcrumbs too (the mock's ranges cover a symbol's name only).
    let at = CART.find("total").unwrap() + 1;
    let crumbs: Vec<(String, Vec<String>)> = ui.cx.read(|cx| {
        editor
            .read(cx)
            .symbols_at(at, cx)
            .into_iter()
            .map(|s| (s.name, s.container))
            .collect()
    });
    assert_eq!(crumbs, [("total".to_owned(), vec!["Cart".to_owned()])]);
}

/// Renders the picker and the references tab offscreen to PNGs for
/// docs/design/navigation.md. Needs a GPU:
/// `cargo test -p coqo -- --ignored navigation_screenshots`. Writes to
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn navigation_screenshots() {
    use coqo_protocol::methods::workspace::{WorkspaceInfo, WorkspaceRoot};
    use coqo_ui::{gpui::size, test::render_offscreen};

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let project = tempfile::tempdir().unwrap();
    let kotlin = "src/main/kotlin/shop/Checkout.kt";
    let java = "src/main/java/shop/PriceRules.java";
    write(
        project.path(),
        kotlin,
        "package shop\n\nclass Checkout(private val rules: PriceRules) {\n    fun total(cart: Cart): Money = rules.total(cart.lines)\n}\n",
    );
    write(
        project.path(),
        java,
        "package shop;\n\npublic interface PriceRules {\n    Money total(List<Line> lines);\n}\nfinal class DefaultRules implements PriceRules {\n    public Money total(List<Line> lines) { return Money.sum(lines); }\n}\n",
    );
    let root = RootId(0);
    let ws = WorkspaceId("shots".into());
    let loc = |path: &str, line: u32, col: u32| Location {
        target: Target::Workspace {
            root,
            path: path.into(),
        },
        uri: format!("file:///{path}"),
        range: TextRange::new(Pos::new(line, col), Pos::new(line, col + 5)),
        selection: None,
        origin: None,
        server: "jdtls".into(),
    };
    let jar = Location {
        target: Target::Virtual {
            scheme: "jdt".into(),
            name: "PricingEngine.class".into(),
            binary_name: Some("com.acme.pricing.PricingEngine".into()),
            archive: Some("/home/you/.m2/repository/acme-pricing-2.4.jar".into()),
            fetchable: true,
        },
        uri: "jdt://contents/acme-pricing-2.4.jar/PricingEngine.class".into(),
        range: TextRange::new(Pos::new(12, 4), Pos::new(12, 9)),
        selection: None,
        origin: None,
        server: "jdtls".into(),
    };
    let implementations = vec![loc(java, 6, 17), jar, loc(kotlin, 3, 8)];
    let references = vec![loc(kotlin, 3, 47), loc(java, 3, 10), loc(java, 6, 17)];
    let origin = super::Origin {
        workspace: ws.clone(),
        root,
        path: kotlin.into(),
        at: Pos::new(3, 47),
        rev: None,
        word: Some("total".into()),
        line: "    fun total(cart: Cart): Money = rules.total(cart.lines)".into(),
        outside: None,
    };
    let info = WorkspaceInfo {
        id: ws.clone(),
        name: "checkout-service".into(),
        roots: vec![WorkspaceRoot {
            id: root,
            path: project.path().to_string_lossy().into_owned(),
            name: "checkout-service".into(),
        }],
        created_at: 0,
        last_opened_at: 0,
        open: true,
        project: None,
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    };
    let item = |name: &str, detail: &str, path: &str, line: u32| lspm::HierarchyItem {
        handle: name.into(),
        name: name.into(),
        kind: lspm::SymbolKind::Class,
        detail: Some(detail.into()),
        target: Target::Workspace {
            root,
            path: path.into(),
        },
        uri: String::new(),
        range: TextRange::new(Pos::new(line, 0), Pos::new(line, 5)),
        selection: TextRange::new(Pos::new(line, 0), Pos::new(line, 5)),
        server: "jdtls".into(),
    };
    let hierarchy = vec![
        (0, item("PriceRules", "shop", java, 2), Vec::new()),
        (1, item("DefaultRules", "shop", java, 5), Vec::new()),
        (
            1,
            item("HolidayRules", "shop.seasonal", kotlin, 2),
            Vec::new(),
        ),
        (
            2,
            item("BlackFridayRules", "shop.seasonal", kotlin, 9),
            Vec::new(),
        ),
    ];
    // Who answered (#620): jdtls the implementations; the symbol index the
    // references and the peek, while the Java server loads the project.
    let server = AnsweredBy::Server {
        servers: vec!["jdtls".into()],
        problems: Vec::new(),
    };
    let index = AnsweredBy::Index {
        why: Why::Indexing {
            language: "Java".into(),
        },
        problems: Vec::new(),
    };
    for (shot, picker) in [
        ("picker", Some(true)),
        ("references", Some(false)),
        ("hierarchy", None),
        ("peek", None),
    ] {
        for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
            let (origin, info) = (origin.clone(), info.clone());
            let (implementations, references) = (implementations.clone(), references.clone());
            let hierarchy = hierarchy.clone();
            let (server, index) = (server.clone(), index.clone());
            let image = render_offscreen(appearance, size(1440., 900.), |window, cx| {
                crate::workspace::init(None, cx);
                crate::shell::init(cx);
                cx.new(|cx| {
                    let shell = Shell::new(
                        Rc::new(MemoryLayoutStore::default()),
                        DEFAULT_WORKSPACE,
                        window,
                        cx,
                    );
                    if let Some(w) = Workspaces::for_window(window, cx) {
                        w.update(cx, |w, cx| w.set_current_for_tests(info, cx));
                    }
                    let nav = Navigator::for_window(window, cx).unwrap();
                    cx.spawn_in(window, async move |_, cx| {
                        cx.update(|window, cx| {
                            nav.update(cx, |nav, cx| match (shot, picker) {
                                (_, Some(true)) => nav.show_picker(
                                    NavKind::Implementation,
                                    origin,
                                    implementations,
                                    false,
                                    server.clone(),
                                    window,
                                    cx,
                                ),
                                (_, Some(false)) => nav.open_results(
                                    &origin,
                                    references,
                                    true,
                                    index.clone(),
                                    window,
                                    cx,
                                ),
                                ("hierarchy", None) => {
                                    let mut origin = origin;
                                    origin.word = Some("PriceRules".into());
                                    nav.open_prepared_hierarchy(origin, hierarchy, window, cx)
                                }
                                _ => {
                                    nav.open_results(
                                        &origin,
                                        references.clone(),
                                        true,
                                        index.clone(),
                                        window,
                                        cx,
                                    );
                                    nav.show_peek(
                                        origin,
                                        vec![
                                            implementations[0].clone(),
                                            implementations[2].clone(),
                                        ],
                                        index.clone(),
                                        coqo_ui::gpui::point(px(760.), px(330.)),
                                        window,
                                        cx,
                                    );
                                    // The status bar's chip, as after a jump.
                                    nav.set_last_source(NavKind::Definition, index.clone(), cx);
                                }
                            })
                        })
                        .ok();
                    })
                    .detach();
                    shell
                })
            })
            .expect("offscreen render");
            let path = dir.join(format!("navigation-{shot}-{name}.png"));
            image.save(&path).expect("save png");
            println!("wrote {}", path.display());
        }
    }
}

/// The rows a hierarchy tab shows: (depth, name).
fn rows(ui: &mut Ui, tab: &Entity<HierarchyTab>) -> Vec<(usize, String)> {
    ui.cx.read(|cx| {
        let t = tab.read(cx);
        t.visible()
            .into_iter()
            .map(|ix| (t.nodes()[ix].depth, t.nodes()[ix].item.name.clone()))
            .collect()
    })
}

fn row_ix(ui: &mut Ui, tab: &Entity<HierarchyTab>, name: &str) -> usize {
    ui.cx.read(|cx| {
        let t = tab.read(cx);
        t.visible()
            .into_iter()
            .find(|ix| t.nodes()[*ix].item.name == name)
            .unwrap_or_else(|| panic!("no row {name}"))
    })
}

fn show_hierarchy(
    ui: &mut Ui,
    file: &Entity<FileEditor>,
    kind: HierarchyKind,
) -> Entity<HierarchyTab> {
    let file = file.clone();
    ui.frame(|window, cx| file.update(cx, |f, cx| f.show_hierarchy(kind, window, cx)));
    ui.wait_for("the hierarchy tab", |ui| {
        ui.active_tab::<HierarchyTab>().is_some()
    });
    ui.active_tab::<HierarchyTab>().unwrap()
}

#[test]
fn the_type_hierarchy_expands_lazily_both_ways() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "Cart") + 1);
    let tab = show_hierarchy(&mut ui, &cart, HierarchyKind::Type);
    assert_eq!(
        ui.cx
            .read(|cx| coqo_ui::dock::TabItem::title(tab.read(cx), cx))
            .as_ref(),
        "Type hierarchy of Cart"
    );
    // Subtypes first: the type, opened one level.
    ui.wait_for("the subtypes", |ui| {
        rows(ui, &tab) == [(0, "Cart".to_owned()), (1, "Child".to_owned())]
    });
    // Nothing below `Child` is asked for until it is opened.
    let child = row_ix(&mut ui, &tab, "Child");
    assert!(
        ui.cx
            .read(|cx| tab.read(cx).nodes()[child].children.is_none())
    );
    ui.frame(|window, cx| window.click(("nav-hier-toggle", child), cx));
    ui.wait_for("Child's subtypes", |ui| rows(ui, &tab).len() == 3);
    // The other way.
    ui.frame(|window, cx| window.click(("nav-hier-direction", 1usize), cx));
    ui.wait_for("the supertypes", |ui| {
        rows(ui, &tab) == [(0, "Cart".to_owned()), (1, "Base".to_owned())]
    });
    // A row opens its type.
    let base = row_ix(&mut ui, &tab, "Base");
    ui.frame(|window, cx| window.click(("nav-hier-node", base), cx));
    ui.wait_for("Base's file", |ui| ui.active_tab::<FileEditor>().is_some());
}

#[test]
fn the_call_hierarchy_shows_callers_and_callees() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    let tab = show_hierarchy(&mut ui, &cart, HierarchyKind::Call);
    ui.wait_for("the callers", |ui| {
        rows(ui, &tab) == [(0, "total".to_owned()), (1, "caller".to_owned())]
    });
    let caller = row_ix(&mut ui, &tab, "caller");
    assert_eq!(ui.cx.read(|cx| tab.read(cx).nodes()[caller].calls.len()), 1);
    ui.frame(|window, cx| window.click(("nav-hier-direction", 1usize), cx));
    ui.wait_for("the callees", |ui| {
        rows(ui, &tab) == [(0, "total".to_owned()), (1, "callee".to_owned())]
    });
    // A callee opens too, lazily.
    let callee = row_ix(&mut ui, &tab, "callee");
    ui.frame(|window, cx| window.click(("nav-hier-toggle", callee), cx));
    ui.wait_for("the callee's callees", |ui| rows(ui, &tab).len() == 3);
}

#[test]
fn a_hierarchy_without_a_server_says_intellisense_is_off() {
    let mut ui = open_ui();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "Cart") + 1);
    let tab = show_hierarchy(&mut ui, &cart, HierarchyKind::Type);
    ui.wait_for("the notice", |ui| {
        ui.cx.read(|cx| {
            *tab.read(cx).state() == HierarchyState::Off("Intellisense is off for Kotlin".into())
        })
    });
    ui.frame(|window, _| assert!(window.try_find("nav-hier-bolt").is_some()));
}

const SHOP: &str =
    "package shop\n\nclass Shop {\n    fun größe(): Int = 1\n    fun total(): Int = größe()\n}\n";

/// With intellisense off, the symbol index (#301) answers: a definition
/// it resolved (#574) jumps with no label (UTF-8 columns after a non-ASCII
/// name), references open labelled approximate.
#[test]
fn without_a_server_the_symbol_index_answers_approximately() {
    use coqo_protocol::methods::symbols as symm;
    let mut ui = open_ui();
    write(&ui.fixture.project, "src/main/kotlin/Shop.kt", SHOP);
    let (workspace, _) = ui.workspace().unwrap();
    let shop = ui.open("src/main/kotlin/Shop.kt");
    // Wait for the index to know the file.
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let ws = workspace.clone();
        let found = ui.fixture.daemon.with_client(async |client| {
            client
                .request::<symm::Search>(symm::SearchParams {
                    workspace: ws,
                    query: "größe".into(),
                    kinds: None,
                    path: None,
                    limit: None,
                })
                .await
                .is_ok_and(|r| !r.symbols.is_empty())
        });
        if found {
            break;
        }
        assert!(Instant::now() < deadline, "the index never found größe");
        std::thread::sleep(Duration::from_millis(50));
    }
    // `größe()` in `total`.
    ui.put_cursor(&shop, SHOP.rfind("größe").unwrap() + 1);
    ui.navigate(&shop, NavKind::Definition);
    let def = SHOP.find("größe").unwrap();
    let line_start = SHOP[..def].rfind('\n').unwrap() + 1;
    ui.wait_for("the resolved jump", |ui| {
        ui.cursor(&shop) == Some(Pos::new(3, (def - line_start) as u32))
    });
    assert_eq!(ui.notice(), None, "a resolved definition is no guess");
    ui.navigate(&shop, NavKind::References);
    ui.wait_for("the approximate references", |ui| {
        ui.active_tab::<ResultsTab>().is_some()
    });
    ui.frame(|window, _| assert!(window.try_find("nav-results-approximate").is_some()));
    let results = ui.active_tab::<ResultsTab>().unwrap();
    let count: usize = ui.cx.read(|cx| {
        results
            .read(cx)
            .groups()
            .iter()
            .map(|g| g.items.len())
            .sum()
    });
    assert_eq!(count, 2);
}

#[test]
fn peek_shows_the_definition_inline_and_opens_it() {
    let mut ui = open_ui();
    ui.start_server();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, rat(CART, "total") + 1);
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::PeekDefinition), cx));
    let nav = ui.navigator();
    ui.wait_for("the peek's lines", |ui| {
        ui.cx.read(|cx| {
            nav.read(cx)
                .peek_card()
                .and_then(|p| p.read(cx).snippet(0).cloned())
                .is_some()
        })
    });
    let snippet = ui.cx.read(|cx| {
        nav.read(cx)
            .peek_card()
            .unwrap()
            .read(cx)
            .snippet(0)
            .cloned()
            .unwrap()
    });
    assert_eq!(snippet.first, 0);
    assert_eq!(snippet.lines[1], "fn total");
    // Its header says the Ready server answered (#620).
    let source = ui.cx.read(|cx| {
        nav.read(cx)
            .peek_card()
            .map(|p| p.read(cx).source().label())
    });
    assert_eq!(source.as_deref(), Some("kotlin-lsp"));
    ui.frame(|window, _| assert!(window.try_find("nav-peek-source").is_some()));
    // The cursor has not moved.
    assert_eq!(ui.cursor(&cart).map(|p| p.line), Some(2));
    // Escape closes it.
    let mut vcx = VisualTestContext::from_window(ui.window, &ui.cx);
    vcx.simulate_keystrokes("escape");
    ui.wait_for("the peek to close", |ui| {
        ui.cx.read(|cx| nav.read(cx).peek_card().is_none())
    });
    // Open goes there, remembered for back.
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::PeekDefinition), cx));
    ui.wait_for("the peek", |ui| {
        ui.cx.read(|cx| nav.read(cx).peek_card().is_some())
    });
    ui.frame(|window, cx| window.click("nav-peek-open", cx));
    ui.wait_for("the definition", |ui| {
        ui.cursor(&cart) == Some(Pos::new(1, 3))
    });
    assert!(ui.cx.read(|cx| nav.read(cx).history().can_back()));
}

/// The index's labels (#574): a resolved definition jumps with none, a
/// ranked one is "a best guess", and one in a library says it is outside
/// the workspace.
#[test]
fn the_index_labels_its_answers_honestly() {
    struct Answer(Vec<u32>, bool, bool);
    impl super::fallback::ApproximateNav for Answer {
        fn locate(
            &self,
            _: NavKind,
            origin: &super::Origin,
            cx: &mut App,
        ) -> coqo_ui::gpui::Task<Option<super::fallback::Approximate>> {
            let found = Fixed(self.0.clone()).locate(NavKind::Definition, origin, cx);
            let (resolved, external) = (self.1, self.2);
            cx.background_spawn(async move {
                let mut found = found.await?;
                found.resolved = resolved;
                found.external = external;
                Some(found)
            })
        }
    }
    let mut ui = open_ui();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let ask = |ui: &mut Ui, answer: Answer| {
        ui.cx
            .update(|cx| super::fallback::set_fallback(Rc::new(answer), cx));
        ui.put_cursor(&cart, rat(CART, "total") + 1);
        ui.navigate(&cart, NavKind::Definition);
    };
    // Resolved: there, no notice.
    ask(&mut ui, Answer(vec![0], true, false));
    ui.wait_for("the jump", |ui| ui.cursor(&cart) == Some(Pos::new(0, 3)));
    assert_eq!(ui.notice(), None);
    // Ranked by name: there, a best guess.
    ask(&mut ui, Answer(vec![1], false, false));
    ui.wait_for("the guess", |ui| ui.notice().is_some());
    assert_eq!(
        ui.notice().as_deref(),
        Some("Intellisense is off for Kotlin: a best guess")
    );
    // A library's: nowhere to go.
    ask(&mut ui, Answer(vec![], false, true));
    ui.wait_for("the library notice", |ui| {
        ui.notice().is_some_and(|n| n.contains("outside"))
    });
    assert_eq!(
        ui.notice().as_deref(),
        Some("Intellisense is off for Kotlin: it is defined outside the workspace")
    );
}

/// A fallback answering lines of the origin's file (#301's place).
struct Fixed(Vec<u32>);

impl super::fallback::ApproximateNav for Fixed {
    fn locate(
        &self,
        _: NavKind,
        origin: &super::Origin,
        _: &mut App,
    ) -> coqo_ui::gpui::Task<Option<super::fallback::Approximate>> {
        let at = |line| Location {
            target: Target::Workspace {
                root: origin.root,
                path: origin.path.clone(),
            },
            uri: String::new(),
            range: TextRange::new(Pos::new(line, 3), Pos::new(line, 8)),
            selection: None,
            origin: None,
            server: "index".into(),
        };
        coqo_ui::gpui::Task::ready(Some(
            self.0.iter().map(|l| at(*l)).collect::<Vec<_>>().into(),
        ))
    }
}

impl Ui {
    /// Kotlin's row in the bolt.
    fn kotlin(&mut self) -> Option<coqo_protocol::methods::intellisense::LanguageInfo> {
        let (workspace, _) = self.workspace()?;
        self.cx
            .read(|cx| crate::intellisense::language_for_file(cx, &workspace, "Cart.kt"))
    }
}

/// A server still loading the project that finds nothing says so, and the
/// index answers meanwhile (#516): never a click that does nothing.
#[test]
fn a_server_still_loading_says_so_and_the_index_answers() {
    let mut ui = open_ui_with(&[]);
    write(&ui.fixture.project, "src/main/kotlin/Lost.kt", LOST);
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(Fixed(vec![])), cx));
    // The mock never sends kotlin-lsp's ready signal: it stays loading.
    turn_kotlin_on(&mut ui);
    ui.wait_for("Kotlin indexing", |ui| {
        ui.kotlin()
            .is_some_and(|l| l.state == LanguageState::Indexing)
    });
    // A name the server finds no definition for.
    let lost = ui.open("src/main/kotlin/Lost.kt");
    ui.put_cursor(&lost, at(LOST, "NOWHERE") + 1);
    ui.navigate(&lost, NavKind::Definition);
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    assert_eq!(
        ui.notice().as_deref(),
        Some("No definition found yet. The Kotlin server is still loading the project")
    );
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    // With an index answer, it is shown, approximate.
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(Fixed(vec![0, 2])), cx));
    ui.navigate(&cart, NavKind::Definition);
    let nav = ui.navigator();
    ui.wait_for("the approximate picker", |ui| {
        ui.cx.read(|cx| {
            nav.read(cx)
                .picker()
                .is_some_and(|p| p.read(cx).is_approximate())
        })
    });
    // It says the index answered, and why.
    let source = ui
        .cx
        .read(|cx| nav.read(cx).picker().map(|p| p.read(cx).source().clone()));
    assert_eq!(
        source,
        Some(AnsweredBy::Index {
            why: Why::Indexing {
                language: "Kotlin".into()
            },
            problems: Vec::new(),
        })
    );
    ui.frame(|window, _| assert!(window.try_find("nav-picker-source").is_some()));
}

/// A server still loading the project that already knows the answer is
/// believed: rust-analyzer answers while it builds proc macros, and JDT LS
/// and kotlin-lsp answer about files they have read while the import runs.
/// The index's guesses are only for when it knows nothing yet.
#[test]
fn a_server_still_loading_that_knows_the_answer_wins_over_the_index() {
    let mut ui = open_ui_with(&[]);
    // The index would guess another line: it must not be asked to.
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(Fixed(vec![0])), cx));
    turn_kotlin_on(&mut ui);
    ui.wait_for("Kotlin indexing", |ui| {
        ui.kotlin()
            .is_some_and(|l| l.state == LanguageState::Indexing)
    });
    let cart = ui.open("src/main/kotlin/Cart.kt");
    // `total` in `val sum = total`: the server's answer is `fn total`.
    ui.put_cursor(&cart, rat(CART, "total") + 2);
    ui.navigate(&cart, NavKind::Definition);
    ui.wait_for("the jump", |ui| ui.cursor(&cart) == Some(Pos::new(1, 3)));
    let nav = ui.navigator();
    let source = ui
        .cx
        .read(|cx| nav.read(cx).last_source().map(|(_, s)| s.clone()));
    assert!(
        matches!(source, Some(AnsweredBy::Server { .. })),
        "{source:?}"
    );
    assert_eq!(ui.notice(), None);
}

/// A click on a row of the index's picker opens it (#595).
#[test]
fn a_click_on_an_index_candidate_opens_it() {
    let mut ui = open_ui();
    // No server: the index answers, with two candidates.
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(Fixed(vec![0, 2])), cx));
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, rat(CART, "total") + 2);
    ui.navigate(&cart, NavKind::Definition);
    let nav = ui.navigator();
    ui.wait_for("the approximate picker", |ui| {
        ui.cx.read(|cx| {
            nav.read(cx)
                .picker()
                .is_some_and(|p| p.read(cx).is_approximate())
        })
    });
    ui.frame(|window, cx| window.click(("nav-pick", 1usize), cx));
    ui.wait_for("the second candidate", |ui| {
        ui.cursor(&cart) == Some(Pos::new(2, 3))
    });
    assert!(ui.cx.read(|cx| nav.read(cx).picker().is_none()));
}

/// A ready server's empty answer says why when its server said so, and a
/// server's error is shown, not swallowed (#516).
#[test]
fn an_empty_answer_says_why_and_a_server_error_shows() {
    // Ready, but the import failed (#522).
    let mut ui = open_ui_with(&[json!({
        "method": "intellij/workspaceImportState",
        "params": {"phase": "FAILED", "folders": [{"tool": "gradle"}]},
    })]);
    write(
        &ui.fixture.project,
        "src/main/kotlin/Broken.kt",
        "val x = BROKEN\n",
    );
    write(&ui.fixture.project, "src/main/kotlin/Lost.kt", LOST);
    turn_kotlin_on(&mut ui);
    ui.wait_for("Kotlin ready with a notice", |ui| {
        ui.kotlin()
            .is_some_and(|l| l.state == LanguageState::Ready && l.message.is_some())
    });
    let lost = ui.open("src/main/kotlin/Lost.kt");
    ui.put_cursor(&lost, at(LOST, "NOWHERE") + 1);
    ui.navigate(&lost, NavKind::Definition);
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    let notice = ui.notice().unwrap();
    assert!(
        notice.starts_with("No definition found. The Gradle import of the project failed"),
        "{notice}"
    );
    // A request the server fails: the row's reason first, then the server's
    // error, cleaned (#694).
    let broken = ui.open("src/main/kotlin/Broken.kt");
    ui.put_cursor(&broken, "val x = BR".len());
    ui.navigate(&broken, NavKind::Definition);
    ui.wait_for("the error", |ui| {
        ui.notice().is_some_and(|n| n.contains("BROKEN"))
    });
    let notice = ui.notice().unwrap();
    assert!(
        notice.starts_with("No definition found. The Gradle import of the project failed"),
        "{notice}"
    );
    assert!(
        notice.ends_with("(kotlin-lsp: internal error: BROKEN)"),
        "{notice}"
    );
}

/// A Ready server with nothing to say that fails a request: its error,
/// without the client's prefix or the JSON-RPC code (#694).
#[test]
fn a_server_error_reads_cleanly() {
    let mut ui = open_ui();
    write(
        &ui.fixture.project,
        "src/main/kotlin/Broken.kt",
        "val x = BROKEN\n",
    );
    ui.start_server();
    let broken = ui.open("src/main/kotlin/Broken.kt");
    ui.put_cursor(&broken, "val x = BR".len());
    ui.navigate(&broken, NavKind::Definition);
    ui.wait_for("the error", |ui| ui.notice().is_some());
    assert_eq!(
        ui.notice().as_deref(),
        Some("Could not find the definition: kotlin-lsp: internal error: BROKEN")
    );
}

/// "Show language server log" opens the server's log read-only, and
/// "Restart language server" says it restarts it (#516).
#[test]
fn the_language_server_log_opens_and_the_server_restarts() {
    let mut ui = open_ui();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    // Off: nothing to restart, and it says so, once the bolt knows the
    // workspace's languages (before, it says it is still finding them: #545).
    ui.wait_for("the bolt's languages", |ui| ui.kotlin().is_some());
    ui.put_cursor(&cart, 0);
    ui.frame(|window, cx| window.dispatch_action(Box::new(crate::intellisense::RestartServer), cx));
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    assert_eq!(
        ui.notice().as_deref(),
        Some("Intellisense is off for Kotlin")
    );
    turn_kotlin_on(&mut ui);
    ui.wait_for("Kotlin's log", |ui| {
        ui.kotlin().is_some_and(|l| l.log.is_some())
    });
    let log = ui.kotlin().unwrap().log.unwrap();
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("--> request initialize"),
        "{log}"
    );
    ui.put_cursor(&cart, 0);
    ui.frame(|window, cx| window.dispatch_action(Box::new(crate::intellisense::ShowServerLog), cx));
    ui.wait_for("the log's tab", |ui| {
        let tab = ui.active_tab::<ReadOnlyDoc>();
        tab.is_some_and(|t| {
            ui.cx
                .read(|cx| t.read(cx).location().target == Target::External { path: log.clone() })
        })
    });
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, 0);
    ui.frame(|window, cx| window.dispatch_action(Box::new(crate::intellisense::RestartServer), cx));
    ui.wait_for("the restart", |ui| {
        ui.notice().as_deref() == Some("Restarting the Kotlin server")
    });
}

/// The bolt's popover closes when its window loses focus, like every
/// transient popup (#540).
#[test]
fn the_bolt_closes_when_the_window_loses_focus() {
    let ui = open_ui();
    let window: coqo_ui::gpui::AnyWindowHandle = ui.window;
    let bolt = ui
        .cx
        .read(crate::intellisense::Bolt::global)
        .expect("the bolt");
    ui.cx
        .update(|cx| bolt.update(cx, |b, cx| b.toggle(window, cx)));
    assert!(ui.cx.read(|cx| bolt.read(cx).is_open_in(window)));
    ui.cx.update(coqo_ui::dismiss::window_deactivated);
    assert!(!ui.cx.read(|cx| bolt.read(cx).is_open_in(window)));
}

// ---- which source answers (#620, ADR 0049) ----------------------------------

const DISCOUNT_SERVICE: &str = "checkout-app/src/main/kotlin/com/acme/checkout/DiscountService.kt";
const PRICING_CONFIG: &str = "checkout-app/src/main/kotlin/com/acme/checkout/PricingConfig.kt";
const CHECKOUT_SERVICE: &str = "checkout-app/src/main/java/com/acme/checkout/CheckoutService.java";
const LOYALTY_CLIENT: &str =
    "checkout-core/src/main/java/com/acme/checkout/loyalty/LoyaltyClient.java";
const BROKEN_KT: &str = "checkout-core/src/main/kotlin/com/acme/checkout/Broken.kt";
/// A class the mock server fails to find the definition of.
const BROKEN: &str = "package com.acme.checkout\n\nclass BROKEN\n\nval broken = BROKEN()\n";

/// Copy `from`'s files into `to`, recursively.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// A fixture whose project is `fixtures/checkout-service` (Java and Kotlin,
/// which the symbol index resolves across, #574), plus [`BROKEN_KT`].
fn checkout_service() -> Fixture {
    let fixture = Fixture::new();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/checkout-service");
    copy_tree(&source, &fixture.project);
    write(&fixture.project, BROKEN_KT, BROKEN);
    fixture
}

impl Ui {
    /// Wait until the symbol index has indexed a definition named `name`.
    fn wait_for_index(&mut self, name: &str) {
        use coqo_protocol::methods::symbols as symm;
        let (workspace, _) = self.workspace().unwrap();
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let ws = workspace.clone();
            let indexed = self.fixture.daemon.with_client(async |client| {
                client
                    .request::<symm::Search>(symm::SearchParams {
                        workspace: ws,
                        query: name.into(),
                        kinds: None,
                        path: None,
                        limit: None,
                    })
                    .await
                    .is_ok_and(|r| r.symbols.iter().any(|s| s.name == name))
            });
            if indexed {
                return;
            }
            assert!(Instant::now() < deadline, "the index never found {name}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The file and line the active file tab's cursor is on.
    fn at_line(&mut self) -> Option<(String, u32)> {
        let tab = self.active_tab::<FileEditor>()?;
        let line = self.cursor(&tab)?.line;
        Some((self.cx.read(|cx| tab.read(cx).path().to_owned()), line))
    }

    /// Who answered the last request that found something.
    fn last_source(&mut self) -> Option<AnsweredBy> {
        let nav = self.navigator();
        self.cx
            .read(|cx| nav.read(cx).last_source().map(|(_, s)| s.clone()))
    }

    /// Go to the definition of the first `word` on 0-based `line` of `path`,
    /// and wait until an answer that found something is in.
    fn go_to_definition(&mut self, path: &str, line: u32, word: &str) {
        let tab = self.open(path);
        let editor = self.code(&tab).unwrap();
        let text = self.cx.read(|cx| editor.read(cx).text(cx));
        let start: usize = text
            .split_inclusive('\n')
            .take(line as usize)
            .map(str::len)
            .sum();
        let col = text[start..].find(word).expect("the word on the line");
        self.put_cursor(&tab, start + col + 1);
        self.navigate(&tab, NavKind::Definition);
        self.wait_for("the answer", |ui| ui.last_source().is_some());
    }
}

/// With Java off, go to definition in a Java file of the checkout-service
/// fixture answers from the symbol index, and the status bar says so (#620's
/// first criterion).
#[test]
fn with_java_off_go_to_definition_answers_from_the_symbol_index() {
    let mut ui = open_ui_on(checkout_service(), &[import_finished()], &[]);
    ui.wait_for_index("DiscountService");
    // `DiscountService discounts;`: the Kotlin class, in the same package.
    ui.go_to_definition(CHECKOUT_SERVICE, 16, "DiscountService");
    ui.wait_for("DiscountService.kt", |ui| {
        ui.at_line() == Some((DISCOUNT_SERVICE.to_owned(), 12))
    });
    assert_eq!(
        ui.last_source(),
        Some(AnsweredBy::Index {
            why: Why::Off {
                what: "Java".into()
            },
            problems: Vec::new(),
        })
    );
    assert_eq!(ui.notice(), None, "a resolved definition is no guess");
    ui.frame(|window, _| assert!(window.try_find("status-nav-source").is_some()));
}

/// Kotlin's server in each state, in the checkout-service fixture. Off, and
/// loading the project, the index answers at once (`LoyaltyClient`, a Java
/// interface); Ready, the server answers (the mock: the word's first
/// occurrence, its import); failing the request, the index answers it and
/// the server's error is kept.
#[test]
fn navigation_follows_the_kotlin_servers_state() {
    let mut ui = open_ui_on(checkout_service(), &[], &[import_finished()]);
    ui.wait_for_index("LoyaltyClient");
    ui.wait_for_index("BROKEN");
    let kotlin = || "Kotlin".to_owned();
    // `private val loyalty: LoyaltyClient,`
    let ask = |ui: &mut Ui| ui.go_to_definition(DISCOUNT_SERVICE, 14, "LoyaltyClient");
    let in_loyalty_client = |ui: &mut Ui| ui.at_line() == Some((LOYALTY_CLIENT.to_owned(), 3));

    // Off.
    ui.wait_for("Kotlin's row", |ui| ui.kotlin().is_some());
    ask(&mut ui);
    ui.wait_for("LoyaltyClient.java", in_loyalty_client);
    assert_eq!(
        ui.last_source(),
        Some(AnsweredBy::Index {
            why: Why::Off { what: kotlin() },
            problems: Vec::new(),
        })
    );

    // On, loading the project: the mock sends no ready signal yet, but it
    // answers, and what it finds wins over the index's guess.
    turn_kotlin_on(&mut ui);
    ui.wait_for("Kotlin indexing", |ui| {
        ui.kotlin()
            .is_some_and(|l| l.state == LanguageState::Indexing)
    });
    ask(&mut ui);
    // `import com.acme.checkout.loyalty.LoyaltyClient`.
    ui.wait_for("the import", |ui| {
        ui.at_line() == Some((DISCOUNT_SERVICE.to_owned(), 2))
    });
    assert_eq!(
        ui.last_source(),
        Some(AnsweredBy::Server {
            servers: vec!["kotlin-lsp".into()],
            problems: Vec::new(),
        })
    );

    // Ready: a change inserting `READY_NOW` makes the mock send its signal.
    let tab = ui.open(DISCOUNT_SERVICE);
    let editor = ui.code(&tab).unwrap();
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            let end = e.text(cx).len();
            e.focus(window, cx);
            e.set_selections(&[end..end], cx);
            e.type_text("// READY_NOW", window, cx);
        })
    });
    ui.wait_for("Kotlin ready", |ui| {
        ui.kotlin().is_some_and(|l| l.state == LanguageState::Ready)
    });
    ask(&mut ui);
    // `import com.acme.checkout.loyalty.LoyaltyClient`.
    ui.wait_for("the import", |ui| {
        ui.at_line() == Some((DISCOUNT_SERVICE.to_owned(), 2))
    });
    assert_eq!(
        ui.last_source(),
        Some(AnsweredBy::Server {
            servers: vec!["kotlin-lsp".into()],
            problems: Vec::new(),
        })
    );
    ui.frame(|window, _| assert!(window.try_find("status-nav-source").is_some()));

    // Finding nothing (#83): `private val config: PricingConfig,` is the
    // word's only place in what the mock has open, so its answer is the
    // symbol itself, no answer. The index answers, saying the server found
    // nothing.
    ui.wait_for_index("PricingConfig");
    ui.go_to_definition(DISCOUNT_SERVICE, 15, "PricingConfig");
    ui.wait_for("data class PricingConfig", |ui| {
        ui.at_line() == Some((PRICING_CONFIG.to_owned(), 7))
    });
    assert_eq!(
        ui.last_source(),
        Some(AnsweredBy::Index {
            why: Why::ServerFoundNothing {
                server: Some("kotlin-lsp".into())
            },
            problems: Vec::new(),
        })
    );

    // Failing the request: the index answers it, keeping the error.
    ui.go_to_definition(BROKEN_KT, 4, "BROKEN");
    ui.wait_for("class BROKEN", |ui| {
        ui.at_line() == Some((BROKEN_KT.to_owned(), 2))
    });
    let source = ui.last_source();
    assert!(
        matches!(
            &source,
            Some(AnsweredBy::Index {
                why: Why::ServerFailed { server: Some(s) },
                problems,
            }) if s == "kotlin-lsp" && problems.iter().any(|p| p.message.contains("BROKEN"))
        ),
        "{source:?}"
    );
}
