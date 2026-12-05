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
    lsp::{Pos, Target},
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

    /// The generation of the last diagnostics set Problems took for the
    /// workspace file ending in `name` (0 if none).
    fn generation_of(&mut self, name: &str) -> u64 {
        let Some((ws, _)) = self.workspace() else {
            return 0;
        };
        self.cx.read(|cx| {
            let problems = Problems::global(cx).unwrap();
            let problems = problems.read(cx);
            problems
                .files(&ws)
                .iter()
                .filter(
                    |f| matches!(&f.target, Target::Workspace { path, .. } if path.ends_with(name)),
                )
                .map(|f| f.generation)
                .max()
                .unwrap_or(0)
        })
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

    /// Wait until the bolt shows the server of `file` running. Format on
    /// save and the hover's docs ask the server only then; turned on, it
    /// first shows Installing while the daemon provides what the server
    /// needs, which takes a while under load (#859).
    fn wait_for_server(&mut self, file: &str) {
        let (ws, _) = self.workspace().unwrap();
        let name = file.rsplit('/').next().unwrap().to_owned();
        self.wait_for("the file's server", |ui| {
            ui.cx.read(|cx| {
                crate::intellisense::language_for_file(cx, &ws, &name).is_some_and(|l| {
                    matches!(
                        l.state,
                        ism::LanguageState::Ready | ism::LanguageState::Indexing
                    )
                })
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
    save_file_and_read(ui, tab, "src/main/kotlin/Cart.kt", done)
}

/// Save the tab of `file` and wait for it on disk to be `done`.
fn save_file_and_read(
    ui: &mut Ui,
    tab: &Entity<FileEditor>,
    file: &str,
    done: impl Fn(&str) -> bool,
) -> String {
    let path = ui.fixture.project.join(file);
    ui.wait_for_server(file);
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

// ---- #498: squiggles, hover, next problem, the file's indentation ---------

fn editor_of(ui: &mut Ui, tab: &Entity<FileEditor>) -> Entity<coqo_ui::editor::CodeEditor> {
    ui.cx.read(|cx| tab.read(cx).editor().cloned()).unwrap()
}

/// The text under each squiggle.
fn squiggled(ui: &mut Ui, editor: &Entity<coqo_ui::editor::CodeEditor>) -> Vec<String> {
    ui.cx.read(|cx| {
        let e = editor.read(cx);
        let text = e.text(cx);
        e.squiggles(cx)
            .into_iter()
            .map(|r| text[r].to_owned())
            .collect()
    })
}

/// The line of each diagnostic.
fn diagnostic_lines(ui: &mut Ui, editor: &Entity<coqo_ui::editor::CodeEditor>) -> Vec<usize> {
    ui.cx.read(|cx| {
        let e = editor.read(cx);
        let text = e.text(cx);
        e.diagnostics()
            .iter()
            .map(|d| text[..d.range.start].matches('\n').count())
            .collect()
    })
}

#[test]
fn diagnostics_are_squiggles_with_gutter_marks_that_follow_edits() {
    let mut ui = open_ui();
    ui.kotlin_on();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = editor_of(&mut ui, &cart);
    ui.wait_for("the squiggles", |ui| {
        squiggled(ui, &editor) == ["TODO", "TODO"]
    });
    let marks = ui.cx.read(|cx| editor.read(cx).diagnostic_gutter_marks(cx));
    assert_eq!(marks.len(), 2, "one mark per line");
    assert_eq!(diagnostic_lines(&mut ui, &editor), [2, 3]);
    let before = ui.generation_of("Cart.kt");
    // An edit above: they move with the text at once, and stay on it.
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.focus(window, cx);
            e.set_selections(&[0..0], cx);
            e.type_text("// new first line\n", window, cx);
        })
    });
    assert_eq!(squiggled(&mut ui, &editor), ["TODO", "TODO"]);
    assert_eq!(diagnostic_lines(&mut ui, &editor), [3, 4]);
    // The server's next push agrees: a new set for the file reaches the
    // editor, not only the shifted old one.
    ui.wait_for("the server's diagnostics", |ui| {
        ui.generation_of("Cart.kt") > before
            && ui.cx.read(|cx| cart.read(cx).is_synced())
            && squiggled(ui, &editor) == ["TODO", "TODO"]
    });
    assert_eq!(diagnostic_lines(&mut ui, &editor), [3, 4]);
}

#[test]
fn hover_shows_the_message_the_docs_and_a_quick_fix_that_applies() {
    let mut ui = open_ui();
    ui.kotlin_on();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = editor_of(&mut ui, &cart);
    ui.wait_for("the squiggles", |ui| squiggled(ui, &editor).len() == 2);
    ui.wait_for_server("src/main/kotlin/Cart.kt");
    let todo = CART.find("TODO").unwrap();
    ui.frame(|_, cx| editor.update(cx, |e, cx| e.show_hover(todo, cx)));
    ui.wait_for("the quick fix", |ui| {
        ui.cx.read(|cx| {
            editor
                .read(cx)
                .hover_card()
                .is_some_and(|c| !c.fixes.is_empty() && c.docs.is_some())
        })
    });
    let card = ui
        .cx
        .read(|cx| editor.read(cx).hover_card().cloned())
        .unwrap();
    assert_eq!(card.diagnostics[0].message.as_ref(), "found TODO");
    assert_eq!(card.diagnostics[0].source.as_deref(), Some("mock"));
    assert_eq!(card.diagnostics[0].code.as_deref(), Some("todo"));
    assert_eq!(card.fixes[0].title.as_ref(), "Fix TODO");
    assert!(
        card.docs.as_deref().unwrap().contains("**TODO**"),
        "{:?}",
        card.docs
    );
    ui.frame(|window, cx| {
        assert!(window.try_find(("hover-diagnostic", 0usize)).is_some());
        window.click(
            coqo_ui::gpui::ElementId::NamedInteger("hover-fix".into(), 0),
            cx,
        )
    });
    ui.wait_for("the fix", |ui| {
        ui.cx
            .read(|cx| editor.read(cx).text(cx).contains("// DONE one"))
    });
}

#[test]
fn hover_on_a_symbol_shows_the_servers_docs_only_while_the_language_is_on() {
    let mut ui = open_ui();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = editor_of(&mut ui, &cart);
    let total = CART.find("total").unwrap();
    // Off: nothing to show.
    ui.frame(|_, cx| editor.update(cx, |e, cx| e.show_hover(total, cx)));
    ui.wait_for("the closed card", |ui| {
        ui.cx.read(|cx| editor.read(cx).hover_card().is_none())
    });
    ui.kotlin_on();
    ui.frame(|_, cx| editor.update(cx, |e, cx| e.show_hover(total, cx)));
    ui.wait_for("the docs", |ui| {
        ui.cx.read(|cx| {
            editor
                .read(cx)
                .hover_card()
                .and_then(|c| c.docs.clone())
                .is_some_and(|d| d.contains("**total**"))
        })
    });
    ui.frame(|window, _| assert!(window.try_find("hover-docs").is_some()));
}

#[test]
fn next_and_previous_problem_move_the_cursor_and_wrap() {
    use crate::files::editor::problems::{NextProblem, PreviousProblem};
    let mut ui = open_ui();
    ui.kotlin_on();
    let cart = ui.open("src/main/kotlin/Cart.kt");
    let editor = editor_of(&mut ui, &cart);
    ui.wait_for("the squiggles", |ui| squiggled(ui, &editor).len() == 2);
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.focus(window, cx);
            e.set_selections(&[0..0], cx);
        })
    });
    let go = |ui: &mut Ui, next: bool| {
        ui.frame(|window, cx| {
            if next {
                window.dispatch_action(Box::new(NextProblem), cx)
            } else {
                window.dispatch_action(Box::new(PreviousProblem), cx)
            }
        });
        ui.frame(|_, _| ());
        ui.cx.read(|cx| cart.read(cx).cursor_pos(cx).unwrap().line)
    };
    assert_eq!(go(&mut ui, true), 2);
    // Its card is open, for its quick fixes.
    assert!(ui.cx.read(|cx| editor.read(cx).hover_card().is_some()));
    assert_eq!(go(&mut ui, true), 3);
    assert_eq!(go(&mut ui, true), 2, "wraps around");
    assert_eq!(go(&mut ui, false), 3, "wraps back");
    assert_eq!(go(&mut ui, false), 2);
}

#[test]
fn format_on_save_keeps_the_files_own_indentation() {
    let mut ui = open_ui();
    let two = "class Two {\n  fun a() {\n    b()   \n  }\n}\n";
    let tabs = "class Tabs {\n\tfun a() {\n\t\tb()   \n\t}\n}\n";
    let three = "class Three {\n  fun a() {\n    b()\n  }\n}\n";
    write(&ui.fixture.project, "src/main/kotlin/Two.kt", two);
    write(&ui.fixture.project, "src/main/kotlin/Tabs.kt", tabs);
    // .editorconfig wins over what the text uses.
    write(&ui.fixture.project, "src/main/kotlin/cfg/Three.kt", three);
    write(
        &ui.fixture.project,
        "src/main/kotlin/cfg/.editorconfig",
        "[*.kt]\nindent_style = space\nindent_size = 3\n",
    );
    ui.cx.update(|cx| {
        crate::settings::set(cx, crate::settings::FORMAT_ON_SAVE, Some(true.into()), None)
    });
    ui.kotlin_on();
    let file = "src/main/kotlin/Two.kt";
    let tab = ui.open(file);
    let got = save_file_and_read(&mut ui, &tab, file, |t| !t.contains("   \n"));
    assert_eq!(got, two.replace("   \n", "\n"), "two spaces stay two");
    let file = "src/main/kotlin/Tabs.kt";
    let tab = ui.open(file);
    let got = save_file_and_read(&mut ui, &tab, file, |t| !t.contains("   \n"));
    assert_eq!(got, tabs.replace("   \n", "\n"), "tabs stay tabs");
    let file = "src/main/kotlin/cfg/Three.kt";
    let tab = ui.open(file);
    let got = save_file_and_read(&mut ui, &tab, file, |t| t.contains("   fun"));
    assert_eq!(got, "class Three {\n   fun a() {\n      b()\n   }\n}\n");
}

/// A code editor on a panel, for the screenshots.
struct Shot {
    editor: Entity<coqo_ui::editor::CodeEditor>,
}

impl coqo_ui::gpui::Render for Shot {
    fn render(
        &mut self,
        _: &mut Window,
        cx: &mut coqo_ui::gpui::Context<Self>,
    ) -> impl coqo_ui::gpui::IntoElement {
        use coqo_ui::{
            ActiveTokens as _,
            gpui::{ParentElement as _, Styled as _, div},
        };
        div()
            .size_full()
            .p(px(16.))
            .bg(cx.tokens().palette.panel.hsla())
            .child(self.editor.clone())
    }
}

/// Renders squiggles and the hover card offscreen to PNGs for
/// docs/design/problems.md. Needs a GPU:
/// `cargo test -p coqo -- --ignored problems_screenshots`. Writes to
/// `$COQO_SHOT_DIR` (default: the system temp dir).
#[test]
#[ignore = "needs a GPU; run manually"]
fn problems_screenshots() {
    use coqo_ui::editor::{CodeEditor, Diagnostic, QuickFix, Severity};
    use coqo_ui::test::render_offscreen;

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let text = "package shop\n\nclass Checkout(private val rules: PriceRules) {\n    fun total(cart: Cart): Money {\n        val lines = cart.lines\n        return rules.totl(lines)\n    }\n\n    fun count(cart: Cart) = cart.lines.size\n}\n";
    let at = |needle: &str| {
        let start = text.find(needle).unwrap();
        start..start + needle.len()
    };
    let diagnostics = vec![
        Diagnostic {
            range: at("totl"),
            severity: Severity::Error,
            message: "Unresolved reference 'totl'.".into(),
            source: Some("kotlin".into()),
            code: Some("UNRESOLVED_REFERENCE".into()),
        },
        Diagnostic {
            range: at("count"),
            severity: Severity::Warning,
            message: "Function 'count' is never used.".into(),
            source: Some("kotlin".into()),
            code: Some("UNUSED".into()),
        },
    ];
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let diagnostics = diagnostics.clone();
        let image = render_offscreen(appearance, size(900., 420.), |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = CodeEditor::new(text, window, cx);
                editor.set_language(Some("kotlin"), cx);
                editor.set_diagnostics("kotlin-lsp", diagnostics, cx);
                editor.show_hover(at("totl").start, cx);
                let id = editor.hover_card().map(|c| c.id).unwrap();
                editor.set_hover_content(
                    id,
                    Some("```kotlin\nfun total(lines: List<Line>): Money\n```\nThe sum of the lines' prices, after the rules' discounts.".into()),
                    vec![QuickFix {
                        title: "Rename reference to 'total'".into(),
                        handle: "fix".into(),
                        preferred: true,
                    }],
                    cx,
                );
                editor
            });
            cx.new(|_| Shot { editor })
        })
        .expect("render");
        let path = dir.join(format!("problems-{name}.png"));
        image.save(&path).expect("save png");
        eprintln!("wrote {}", path.display());
    }
}

// ---- #487: organize imports on save ------------------------------------------

#[test]
fn organize_imports_on_save_runs_before_format_and_is_skipped_without_one() {
    let mut ui = open_ui();
    let imports = "import b.B\nimport a.A\nimport b.B\n\nclass Imp {   \n}\n";
    let plain = "class Plain {   \n}\n";
    write(&ui.fixture.project, "src/main/kotlin/Imp.kt", imports);
    write(&ui.fixture.project, "src/main/kotlin/Kept.kt", imports);
    write(&ui.fixture.project, "src/main/kotlin/Plain.kt", plain);
    let set = |ui: &mut Ui, key: &str, on: bool| {
        ui.cx
            .update(|cx| crate::settings::set(cx, key, Some(on.into()), None))
    };
    set(&mut ui, crate::settings::FORMAT_ON_SAVE, true);
    ui.kotlin_on();
    // Off (the default): the imports are left as they are.
    let file = "src/main/kotlin/Kept.kt";
    let tab = ui.open(file);
    let got = save_file_and_read(&mut ui, &tab, file, |t| !t.contains("   \n"));
    assert_eq!(got, imports.replace("   \n", "\n"));
    // On: sorted and deduplicated, then formatted.
    set(&mut ui, crate::settings::ORGANIZE_IMPORTS_ON_SAVE, true);
    let file = "src/main/kotlin/Imp.kt";
    let tab = ui.open(file);
    let got = save_file_and_read(&mut ui, &tab, file, |t| !t.contains("   \n"));
    assert_eq!(got, "import a.A\nimport b.B\n\nclass Imp {\n}\n");
    // A file the server has no organize imports for still formats and
    // saves.
    let file = "src/main/kotlin/Plain.kt";
    let tab = ui.open(file);
    let got = save_file_and_read(&mut ui, &tab, file, |t| !t.contains("   \n"));
    assert_eq!(got, "class Plain {\n}\n");
    // Without format on save, organize imports runs alone.
    set(&mut ui, crate::settings::FORMAT_ON_SAVE, false);
    write(&ui.fixture.project, "src/main/kotlin/Alone.kt", imports);
    let file = "src/main/kotlin/Alone.kt";
    let tab = ui.open(file);
    let got = save_file_and_read(&mut ui, &tab, file, |t| t.starts_with("import a.A"));
    assert_eq!(got, "import a.A\nimport b.B\n\nclass Imp {   \n}\n");
}

fn pushed(
    path: &str,
    server: &str,
    severities: &[Option<coqo_protocol::methods::lsp::Severity>],
) -> coqo_protocol::methods::lsp::FileDiagnostics {
    use coqo_protocol::methods::lsp::{Diagnostic, FileDiagnostics, TextRange};
    FileDiagnostics {
        target: Target::Workspace {
            root: RootId(1),
            path: path.into(),
        },
        uri: format!("file:///{path}"),
        server: server.into(),
        rev: None,
        diagnostics: severities
            .iter()
            .map(|severity| Diagnostic {
                range: TextRange {
                    start: Pos { line: 0, col: 0 },
                    end: Pos { line: 0, col: 1 },
                },
                severity: *severity,
                code: None,
                source: None,
                message: "m".into(),
                tags: Vec::new(),
                related: Vec::new(),
                server: server.into(),
            })
            .collect(),
    }
}

#[test]
fn pushes_keep_the_files_in_path_order_and_the_counts_current() {
    use coqo_protocol::methods::lsp::Severity;
    let mut cx = TestAppContext::single();
    let problems = cx.new(|_| Problems::default());
    let ws = WorkspaceId("w".into());
    cx.update(|cx| {
        let holder = problems.entity_id();
        problems.update(cx, |p, cx| {
            p.watch(ws.clone(), holder, cx);
            p.received(
                &ws,
                pushed("b.kt", "s", &[None, Some(Severity::Warning)]),
                cx,
            );
            p.received(&ws, pushed("a.kt", "s", &[Some(Severity::Hint)]), cx);
            p.received(&ws, pushed("a.kt", "other", &[None]), cx);
        });
        let p = problems.read(cx);
        let order: Vec<_> = p
            .files(&ws)
            .iter()
            .map(|f| (f.uri.clone(), f.server.clone()))
            .collect();
        assert_eq!(
            order,
            [
                ("file:///a.kt".to_owned(), "other".to_owned()),
                ("file:///a.kt".to_owned(), "s".to_owned()),
                ("file:///b.kt".to_owned(), "s".to_owned()),
            ]
        );
        let c = p.counts(&ws);
        assert_eq!((c.errors, c.warnings, c.info), (2, 1, 1));

        // A replaced set and a cleared one adjust the counts.
        problems.update(cx, |p, cx| {
            p.received(&ws, pushed("b.kt", "s", &[Some(Severity::Warning)]), cx);
            p.received(&ws, pushed("a.kt", "other", &[]), cx);
        });
        let c = problems.read(cx).counts(&ws);
        assert_eq!((c.errors, c.warnings, c.info), (0, 1, 1));
        assert_eq!(problems.read(cx).files(&ws).len(), 2);
    });
}

#[test]
fn a_workspace_is_followed_until_its_last_view_lets_go() {
    let mut cx = TestAppContext::single();
    let problems = cx.new(|_| Problems::default());
    let ws = WorkspaceId("w".into());
    let other = WorkspaceId("x".into());
    cx.update(|cx| {
        let (one, two) = (cx.new(|_| ()).entity_id(), cx.new(|_| ()).entity_id());
        problems.update(cx, |p, cx| {
            p.watch(ws.clone(), one, cx);
            p.watch(ws.clone(), two, cx);
            p.watch(other.clone(), one, cx);
        });
        assert!(problems.read(cx).is_watching(&ws));
        problems.update(cx, |p, cx| p.unwatch(&ws, one, cx));
        assert!(
            problems.read(cx).is_watching(&ws),
            "one view still holds it"
        );
        problems.update(cx, |p, cx| p.unwatch(&ws, two, cx));
        assert!(!problems.read(cx).is_watching(&ws), "the last let go");
        assert!(problems.read(cx).is_watching(&other));
    });
}

/// A tab's lookup of its own file's sets finds what a walk over every
/// file found: each server's set of that target, and none of a target whose
/// key starts the same (a longer path, another root, an external file).
#[test]
fn a_targets_sets_are_found_by_key() {
    let mut cx = TestAppContext::single();
    let problems = cx.new(|_| Problems::default());
    let ws = WorkspaceId("w".into());
    let at = |root: u32, path: &str| Target::Workspace {
        root: RootId(root),
        path: path.into(),
    };
    let targets = [
        at(1, "a.kt"),
        at(1, "a.kt.bak"),
        at(1, "a"),
        at(1, "2/a.kt"),
        at(12, "a.kt"),
        Target::External {
            path: "1/a.kt".into(),
        },
    ];
    cx.update(|cx| {
        let holder = problems.entity_id();
        problems.update(cx, |p, cx| {
            p.watch(ws.clone(), holder, cx);
            for (ix, target) in targets.iter().enumerate() {
                for server in ["s", "other", ""] {
                    if ix % 2 == 1 && server == "other" {
                        continue;
                    }
                    let mut fd = pushed("x", server, &[None]);
                    fd.target = target.clone();
                    p.received(&ws, fd, cx);
                }
            }
        });
        let p = problems.read(cx);
        for target in &targets {
            let found: Vec<_> = p
                .files_for(&ws, target)
                .map(|f| (f.target.clone(), f.server.clone()))
                .collect();
            let walked: Vec<_> = p
                .files(&ws)
                .into_iter()
                .filter(|f| f.target == *target)
                .map(|f| (f.target.clone(), f.server.clone()))
                .collect();
            assert!(!found.is_empty(), "{target:?}");
            assert_eq!(found, walked, "{target:?}");
        }
        assert_eq!(p.files_for(&ws, &at(1, "a.kt")).count(), 3);
        assert_eq!(p.files_for(&ws, &at(1, "b.kt")).count(), 0);
        let none = WorkspaceId("none".into());
        assert_eq!(p.files_for(&none, &at(1, "a.kt")).count(), 0);
    });
}
