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
    // What [`server_script_with`] asks it to say once initialized.
    if let Ok(then) = std::env::var(ON_INITIALIZED) {
        let then: Vec<serde_json::Value> = serde_json::from_str(&then).unwrap_or_default();
        for n in then {
            args.extend(["--on-initialized".to_owned(), n.to_string()]);
        }
    }
    coqo_lsp_client::mock::run(&args);
    std::process::exit(0);
}

const CART: &str = "class Cart\nfn total\nval sum = total\n";
const ORDER: &str = "class Order\n  double total here\n";

/// The environment variable carrying the mock's `--on-initialized`
/// notifications (a JSON array) through the script.
const ON_INITIALIZED: &str = "COQO_TEST_MOCK_ON_INITIALIZED";

/// The script the daemon runs as Kotlin's server, which sends `then` (JSON
/// `{method, params}` notifications) once initialized.
fn server_script_with(dir: &Path, then: &[serde_json::Value]) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let exe = std::env::current_exe().unwrap();
    let script = dir.join("mock-kotlin-lsp");
    let then = serde_json::Value::from(then.to_vec()).to_string();
    assert!(!then.contains('\''));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexport {ON_INITIALIZED}='{then}'\nexec '{}' codenav::tests::mock_lsp_server --exact --nocapture --quiet --test-threads=1 {MARKER}\n",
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

fn open_ui() -> Ui {
    open_ui_with(&[])
}

/// [`open_ui`] with a server that sends `then` once initialized.
fn open_ui_with(then: &[serde_json::Value]) -> Ui {
    let fixture = Fixture::with_free_jvm_servers();
    write(&fixture.project, "pom.xml", "<project/>\n");
    write(&fixture.project, "src/main/kotlin/Cart.kt", CART);
    write(&fixture.project, "src/main/java/Order.java", ORDER);
    let script = server_script_with(fixture.tmp.path(), then);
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

    /// Start Kotlin's server by switching Kotlin on with the bolt. A server
    /// started with `lsp/start` behind the switch's back is stopped the next
    /// time the daemon applies the switches, which happens on any settings
    /// change, such as macOS's late event for the settings this fixture
    /// wrote (#543).
    fn start_server(&mut self) {
        turn_kotlin_on(self);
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
                                    window,
                                    cx,
                                ),
                                (_, Some(false)) => {
                                    nav.open_results(&origin, references, false, window, cx)
                                }
                                ("hierarchy", None) => {
                                    let mut origin = origin;
                                    origin.word = Some("PriceRules".into());
                                    nav.open_prepared_hierarchy(origin, hierarchy, window, cx)
                                }
                                _ => {
                                    nav.open_results(
                                        &origin,
                                        references.clone(),
                                        false,
                                        window,
                                        cx,
                                    );
                                    nav.show_peek(
                                        origin,
                                        vec![
                                            implementations[0].clone(),
                                            implementations[2].clone(),
                                        ],
                                        coqo_ui::gpui::point(px(760.), px(330.)),
                                        window,
                                        cx,
                                    )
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
    use coqo_protocol::methods::intellisense::LanguageState;
    let mut ui = open_ui();
    ui.cx
        .update(|cx| super::fallback::set_fallback(Rc::new(Fixed(vec![])), cx));
    // The mock never sends kotlin-lsp's ready signal: it stays loading.
    turn_kotlin_on(&mut ui);
    ui.wait_for("Kotlin indexing", |ui| {
        ui.kotlin()
            .is_some_and(|l| l.state == LanguageState::Indexing)
    });
    let cart = ui.open("src/main/kotlin/Cart.kt");
    // `total` in `fn total`: its own definition, so the server finds nothing.
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Definition);
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    assert_eq!(
        ui.notice().as_deref(),
        Some("No definition found yet. The Kotlin server is still loading the project")
    );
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
}

/// A ready server's empty answer says why when its server said so, and a
/// server's error is shown, not swallowed (#516).
#[test]
fn an_empty_answer_says_why_and_a_server_error_shows() {
    use coqo_protocol::methods::intellisense::LanguageState;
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
    turn_kotlin_on(&mut ui);
    ui.wait_for("Kotlin ready with a notice", |ui| {
        ui.kotlin()
            .is_some_and(|l| l.state == LanguageState::Ready && l.message.is_some())
    });
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.put_cursor(&cart, at(CART, "total") + 1);
    ui.navigate(&cart, NavKind::Definition);
    ui.wait_for("the notice", |ui| ui.notice().is_some());
    let notice = ui.notice().unwrap();
    assert!(
        notice.starts_with("No definition found. The Gradle import of the project failed"),
        "{notice}"
    );
    let broken = ui.open("src/main/kotlin/Broken.kt");
    ui.put_cursor(&broken, "val x = BR".len());
    ui.navigate(&broken, NavKind::Definition);
    ui.wait_for("the error", |ui| {
        ui.notice()
            .is_some_and(|n| n.starts_with("Could not find the definition: kotlin-lsp: "))
    });
    assert!(ui.notice().unwrap().contains("BROKEN"), "{:?}", ui.notice());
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
