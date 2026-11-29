// SPDX-License-Identifier: Apache-2.0

//! Problems and format on save (#50) against a real `coqod` with #47's
//! scripted language server (it pushes a warning for each `TODO` and formats
//! by trimming trailing whitespace), headless. The server is run the way
//! `codenav`'s tests run it: this binary, started with a marker argument.

#![allow(clippy::single_range_in_vec_init)] // selections are lists of ranges

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    intellisense as ism,
    lsp::Pos,
    settings as setm,
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Point, Window, WindowBounds,
        WindowOptions, px, size,
    },
    serde_json::json,
    test::{TestAppContext, TestWindowExt as _},
};

use super::{Level, Problems, view::ProblemsTab};
use crate::{
    daemon::{self, DaemonConfig},
    files::editor::{FileEditor, Save},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{Fixture, TIMEOUT, write},
    workspace::{self, Workspaces},
};

const MARKER: &str = "coqo-mock-lsp-server";

/// A normal run: nothing. Started with [`MARKER`]: the scripted language
/// server on stdio, until the client hangs up.
#[test]
fn mock_lsp_server() {
    if !std::env::args().any(|a| a == MARKER) {
        return;
    }
    coqo_lsp_client::mock::run(&["--name".to_owned(), "kotlin-lsp".to_owned()]);
    std::process::exit(0);
}

const CART: &str = "class Cart\nfn total() {}   \n// TODO one\n// TODO two\n";
const ORDER: &str = "class Order\n";

fn server_script(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let exe = std::env::current_exe().unwrap();
    let script = dir.join("mock-kotlin-lsp");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec '{}' problems::tests::mock_lsp_server --exact --nocapture --quiet --test-threads=1 {MARKER}\n",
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
    let fixture = Fixture::new();
    write(&fixture.project, "pom.xml", "<project/>\n");
    write(&fixture.project, "src/main/kotlin/Cart.kt", CART);
    write(&fixture.project, "src/main/kotlin/Order.kt", ORDER);
    let script = server_script(fixture.tmp.path());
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
        crate::settings::init(cx);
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
                panic!("timed out waiting for {what}");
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

    /// Switch Kotlin on, as the bolt does.
    fn kotlin_on(&mut self) {
        let (workspace, _) = self.workspace().unwrap();
        self.fixture.daemon.with_client(async |client| {
            client
                .request::<ism::Set>(ism::SetParams {
                    workspace,
                    language: "kotlin".into(),
                    on: true,
                })
                .await
                .unwrap();
        });
        self.wait_for("the bolt", |ui| {
            let (ws, _) = ui.workspace().unwrap();
            ui.cx.read(|cx| {
                crate::intellisense::Bolt::global(cx)
                    .and_then(|b| {
                        b.read(cx)
                            .list(&ws)
                            .map(|l| l.languages.iter().any(crate::intellisense::is_running))
                    })
                    .unwrap_or(false)
            })
        });
    }

    fn open(&mut self, path: &str) -> Entity<FileEditor> {
        let (workspace, root) = self.workspace().unwrap();
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let tab = self
            .frame(|window, cx| {
                crate::questions::navigate::open_file(&dock, &workspace, root, path, window, cx)
            })
            .expect("a file tab");
        self.wait_for("the editor", |ui| {
            ui.cx.read(|cx| tab.read(cx).editor().is_some())
        });
        tab
    }

    fn counts(&mut self) -> super::Counts {
        let (ws, _) = self.workspace().unwrap();
        self.cx
            .read(|cx| Problems::global(cx).unwrap().read(cx).counts(&ws))
    }

    fn status_text(&mut self) -> Option<String> {
        self.counts();
        let (ws, _) = self.workspace().unwrap();
        Some(
            self.cx
                .read(|cx| Problems::global(cx).unwrap().read(cx).counts(&ws).label()),
        )
    }

    fn open_panel(&mut self) -> Entity<ProblemsTab> {
        let (ws, _) = self.workspace().unwrap();
        self.frame(|window, cx| super::view::open_tab(&ws, window, cx));
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tab(dock.active_tab().unwrap())
                .unwrap()
                .downcast::<ProblemsTab>()
                .expect("the problems tab is active")
        })
    }
}

#[test]
fn a_diagnostic_shows_in_the_count_and_the_panel_and_a_click_jumps() {
    let mut ui = open_ui();
    // Before any server speaks: nothing wrong.
    assert_eq!(ui.status_text().as_deref(), Some("0 problems"));
    ui.kotlin_on();
    let _cart = ui.open("src/main/kotlin/Cart.kt");
    ui.wait_for("the diagnostics", |ui| ui.counts().warnings == 2);
    assert_eq!(ui.status_text().as_deref(), Some("2 problems"));

    let panel = ui.open_panel();
    ui.frame(|_, _| ());
    // One file row, two problems; click the second.
    ui.frame(|window, cx| window.click(("problem", 1usize), cx));
    ui.wait_for("the jump", |ui| {
        let dock = ui.cx.read(|cx| ui.shell.read(cx).dock().clone());
        ui.cx.read(|cx| {
            let dock = dock.read(cx);
            let Some(tab) = dock
                .active_tab()
                .and_then(|id| dock.tab(id))
                .and_then(|t| t.downcast::<FileEditor>())
            else {
                return false;
            };
            tab.read(cx).cursor_pos(cx).is_some_and(|p| p.line == 3)
        })
    });
    drop(panel);
}

#[test]
fn filters_hide_a_severity() {
    let mut ui = open_ui();
    ui.kotlin_on();
    let _cart = ui.open("src/main/kotlin/Cart.kt");
    ui.wait_for("the diagnostics", |ui| ui.counts().warnings == 2);
    let panel = ui.open_panel();
    ui.frame(|_, _| ());
    let rows = |ui: &mut Ui| {
        ui.frame(|window, _cx| {
            (0..4usize)
                .filter(|i| window.try_find(("problem", *i)).is_some())
                .count()
        })
    };
    assert_eq!(rows(&mut ui), 2);
    // Warnings off.
    ui.frame(|window, cx| window.click(("problems-filter", 1usize), cx));
    ui.frame(|_, _| ());
    assert!(!ui.cx.read(|cx| panel.read(cx).shows(Level::Warning)));
    assert_eq!(rows(&mut ui), 0);
    ui.frame(|window, cx| window.click(("problems-filter", 1usize), cx));
    ui.frame(|_, _| ());
    assert_eq!(rows(&mut ui), 2);
    let _ = Pos::new(0, 0);
}

/// Save the tab and wait for the file on disk to be `done`.
fn save_and_read(ui: &mut Ui, tab: &Entity<FileEditor>, done: impl Fn(&str) -> bool) -> String {
    let path = ui.fixture.project.join("src/main/kotlin/Cart.kt");
    // An edit, so the save has something to write.
    let editor = ui.cx.read(|cx| tab.read(cx).editor().cloned()).unwrap();
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.focus(window, cx);
            e.set_selections(&[0..0], cx);
        });
        window.dispatch_action(Box::new(Save), cx);
    });
    ui.wait_for("the saved file", |_| {
        std::fs::read_to_string(&path).is_ok_and(|t| done(&t))
    });
    std::fs::read_to_string(&path).unwrap()
}

#[test]
fn format_on_save_trims_when_on_and_leaves_the_file_when_off() {
    // Off (the default): the trailing spaces stay.
    let mut ui = open_ui();
    ui.kotlin_on();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    ui.wait_for("the diagnostics", |ui| ui.counts().warnings == 2);
    let off = save_and_read(&mut ui, &cart, |_| true);
    assert!(off.contains("fn total() {}   \n"), "{off:?}");
    // On: saving formats first.
    ui.cx.update(|cx| {
        crate::settings::set(cx, crate::settings::FORMAT_ON_SAVE, Some(true.into()), None)
    });
    let on = save_and_read(&mut ui, &cart, |t| !t.contains("   \n"));
    assert!(on.contains("fn total() {}\n"), "{on:?}");
}
