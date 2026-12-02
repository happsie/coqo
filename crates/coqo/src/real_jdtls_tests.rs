// SPDX-License-Identifier: Apache-2.0

//! JDT LS in the UI, against the real server (#621): the checklist of a
//! language issue the way the user meets it, through the shell, its bolt
//! and its editors, with a real `coqod` and a real JDT LS on a copy of
//! `fixtures/checkout-service`. The UI's other tests use the scripted mock
//! server; this one catches what only a real server does.
//!
//! Opt-in, as `crates/coqod/tests/real_servers.rs` is (docs/testing.md):
//!
//! ```sh
//! COQO_REAL_SERVERS=1 COQO_TEST_JDTLS=<an install's bin/jdtls> \
//!   cargo test -p coqo -- --ignored jdtls_in_the_ui --nocapture
//! ```
//!
//! `COQO_TEST_JDTLS` defaults to Coqo's own install under the user's data
//! folder (the bolt's, `language-servers/jdtls/<version>/bin/jdtls`).

#![allow(clippy::single_range_in_vec_init)] // selections are lists of ranges

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    intellisense::{self as ism, LanguageState},
    workspace::{RootId, WorkspaceId},
};
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    editor::CodeEditor,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Point, Window, WindowBounds,
        WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use crate::{
    codenav::{
        NavKind,
        readonly::{Body, ReadOnlyDoc},
        results::ResultsTab,
    },
    daemon::{self, DaemonConfig},
    files::editor::{FileEditor, Save},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::Fixture,
    workspace::{self, Workspaces},
};

/// How long JDT LS may take to import the fixture, and to answer.
const LOAD: Duration = Duration::from_secs(300);
const ANSWER: Duration = Duration::from_secs(60);

const SERVICE: &str = "checkout-app/src/main/java/com/acme/checkout/CheckoutService.java";
const REPO: &str = "checkout-app/src/main/java/com/acme/checkout/OrderRepository.java";
const LOYALTY: &str = "checkout-core/src/main/java/com/acme/checkout/loyalty/LoyaltyClient.java";
/// Java that uses no Kotlin: clean without #83's glue.
const MEMBERS: &str = "checkout-app/src/main/java/com/acme/checkout/InMemoryLoyaltyClient.java";

fn jdtls() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("COQO_TEST_JDTLS") {
        return Some(PathBuf::from(p));
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    let dir = data.join("coqo/language-servers/jdtls");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path().join("bin/jdtls"))
        .filter(|p| p.is_file())
        .collect();
    versions.sort();
    versions.pop()
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let name = entry.file_name();
        if matches!(name.to_str(), Some("target" | "build" | ".idea")) {
            continue;
        }
        let (src, dst) = (entry.path(), to.join(&name));
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

struct Ui {
    fixture: Fixture,
    project: PathBuf,
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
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

    /// Wait up to `within` for `done`; fail saying what the bolt's Java row
    /// shows.
    fn wait_for(&mut self, what: &str, within: Duration, done: impl Fn(&mut Self) -> bool) {
        let t0 = Instant::now();
        loop {
            self.cx.run_until_parked();
            self.frame(|_, _| ());
            if done(self) {
                eprintln!("[{:6.1}s] {what}", t0.elapsed().as_secs_f64());
                return;
            }
            if t0.elapsed() >= within {
                let row = self.java_row();
                panic!("timed out waiting for {what}; the bolt's Java row: {row:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn workspace(&mut self) -> Option<(WorkspaceId, RootId)> {
        self.cx.read(|cx| {
            let w = Workspaces::global(cx)?;
            let current = w.read(cx).current()?;
            Some((current.id.clone(), current.roots[0].id))
        })
    }

    /// The bolt's Java row, as the popover shows it.
    fn java_row(&mut self) -> Option<ism::LanguageInfo> {
        let (ws, _) = self.workspace()?;
        self.cx.read(|cx| {
            crate::intellisense::Bolt::global(cx)?
                .read(cx)
                .list(&ws)?
                .languages
                .iter()
                .find(|l| l.id == "java")
                .cloned()
        })
    }

    fn open(&mut self, path: &str) -> Entity<FileEditor> {
        let (workspace, root) = self.workspace().unwrap();
        let dock = self.cx.read(|cx| self.shell.read(cx).dock().clone());
        let tab = self
            .frame(|window, cx| {
                crate::questions::navigate::open_file(&dock, &workspace, root, path, window, cx)
            })
            .expect("a file tab");
        self.wait_for(&format!("{path} open"), ANSWER, |ui| {
            ui.cx.read(|cx| tab.read(cx).editor().is_some())
        });
        tab
    }

    fn editor(&mut self, tab: &Entity<FileEditor>) -> Entity<CodeEditor> {
        self.cx.read(|cx| tab.read(cx).editor().cloned()).unwrap()
    }

    fn put_cursor(&mut self, tab: &Entity<FileEditor>, offset: usize) {
        let editor = self.editor(tab);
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

    fn active_path(&mut self) -> Option<String> {
        let tab = self.active_tab::<FileEditor>()?;
        Some(self.cx.read(|cx| tab.read(cx).path().to_owned()))
    }
}

fn open_ui(program: &Path) -> Ui {
    let settings = format!(
        "[lsp.jdtls]\ncommand = \"{}\"\n\n[editor]\nformat_on_save = true\n",
        program.display()
    );
    let fixture = Fixture::with_user_settings(Some(&settings));
    let project = fixture.tmp.path().join("checkout-service");
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/checkout-service"),
        &project,
    );
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = fixture.daemon.paths.clone();
    let folder = project.clone();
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
        project,
        cx,
        window,
        shell,
    };
    ui.wait_for("the workspace", ANSWER, |ui| ui.workspace().is_some());
    ui
}

fn at(text: &str, needle: &str, plus: usize) -> usize {
    text.find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in the text"))
        + plus
}

/// The checklist of #621 in the UI. Prints a `UI` line per item.
#[test]
#[ignore = "a real JDT LS; COQO_REAL_SERVERS=1 (see docs/testing.md)"]
fn jdtls_in_the_ui() {
    if std::env::var_os("COQO_REAL_SERVERS").is_none() {
        eprintln!("skipped: set COQO_REAL_SERVERS=1");
        return;
    }
    let Some(program) = jdtls() else {
        eprintln!("skipped: JDT LS is not installed (set COQO_TEST_JDTLS)");
        return;
    };
    let mut ui = open_ui(&program);

    // The bolt: Java on, then every state it shows until Ready.
    let (workspace, _) = ui.workspace().unwrap();
    ui.fixture.daemon.with_client(async |client| {
        client
            .request::<ism::Set>(ism::SetParams {
                workspace,
                language: "java".into(),
                on: true,
            })
            .await
            .unwrap();
    });
    let t0 = Instant::now();
    let mut seen: Vec<(LanguageState, Option<String>)> = Vec::new();
    loop {
        ui.cx.run_until_parked();
        ui.frame(|_, _| ());
        let row = ui.java_row();
        if let Some(r) = &row {
            let now = (r.state, r.message.clone());
            if seen.last() != Some(&now) {
                eprintln!(
                    "[{:6.1}s] the bolt: {} {:?} {:?}",
                    t0.elapsed().as_secs_f64(),
                    r.server,
                    r.state,
                    r.message
                );
                seen.push(now);
            }
            match r.state {
                LanguageState::Ready => break,
                LanguageState::Failed | LanguageState::Missing => {
                    panic!("Java ended {:?}: {:?}", r.state, r.message)
                }
                _ => {}
            }
        }
        assert!(t0.elapsed() < LOAD, "the bolt never showed Ready: {row:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    println!(
        "UI bolt: Ready after {:.1}s, through {:?}",
        t0.elapsed().as_secs_f64(),
        seen.iter().map(|s| s.0).collect::<Vec<_>>()
    );

    // Outline.
    let service = ui.open(SERVICE);
    let editor = ui.editor(&service);
    let text = ui.cx.read(|cx| editor.read(cx).text(cx));
    ui.wait_for("the outline", ANSWER, |ui| {
        ui.cx.read(|cx| {
            editor
                .read(cx)
                .outline(cx)
                .first()
                .is_some_and(|o| o.symbol.name == "CheckoutService" && !o.children.is_empty())
        })
    });
    println!("UI outline: pass");

    // Hover on `orders.create`.
    let create = at(&text, "orders.create(req)", "orders.".len());
    ui.frame(|_, cx| editor.update(cx, |e, cx| e.show_hover(create + 1, cx)));
    ui.wait_for("the hover's docs", ANSWER, |ui| {
        ui.cx.read(|cx| {
            editor
                .read(cx)
                .hover_card()
                .and_then(|c| c.docs.clone())
                .is_some_and(|d| d.contains("OrderRepository.create"))
        })
    });
    let docs = ui.cx.read(|cx| {
        editor
            .read(cx)
            .hover_card()
            .and_then(|c| c.docs.clone())
            .unwrap()
    });
    println!("UI hover: pass ({:?})", docs.lines().next());

    // Definition, into the project.
    ui.put_cursor(&service, create + 1);
    ui.navigate(&service, NavKind::Definition);
    ui.wait_for("OrderRepository.java", ANSWER, |ui| {
        ui.active_path().as_deref() == Some(REPO)
    });
    println!("UI definition in the project: pass");

    // Definition into the JDK: a read-only class.
    let service = ui.open(SERVICE);
    let big = at(&text, "BigDecimal discount", 1);
    ui.put_cursor(&service, big);
    ui.navigate(&service, NavKind::Definition);
    ui.wait_for("BigDecimal, read-only", ANSWER, |ui| {
        ui.active_tab::<ReadOnlyDoc>().is_some_and(|t| {
            ui.cx.read(|cx| {
                let d = t.read(cx);
                *d.body() == Body::Text && d.editor().read(cx).text(cx).contains("class BigDecimal")
            })
        })
    });
    let doc = ui.active_tab::<ReadOnlyDoc>().unwrap();
    let label = ui.cx.read(|cx| doc.read(cx).origin_label());
    println!("UI definition into the JDK: pass ({label})");

    // Definition into a library jar: `LoggerFactory.getLogger`.
    let service = ui.open(SERVICE);
    let logger = at(&text, "LoggerFactory.getLogger", "LoggerFactory.".len() + 1);
    ui.put_cursor(&service, logger);
    ui.navigate(&service, NavKind::Definition);
    ui.wait_for("LoggerFactory, read-only", ANSWER, |ui| {
        ui.active_tab::<ReadOnlyDoc>().is_some_and(|t| {
            ui.cx.read(|cx| {
                let d = t.read(cx);
                *d.body() == Body::Text
                    && d.editor().read(cx).text(cx).contains("class LoggerFactory")
            })
        })
    });
    let doc = ui.active_tab::<ReadOnlyDoc>().unwrap();
    let (label, source) = ui.cx.read(|cx| {
        let d = doc.read(cx);
        (
            d.origin_label(),
            crate::codenav::readonly::is_source(&d.editor().read(cx).text(cx)),
        )
    });
    // Its header says which it is: the jar's sources, or decompiled.
    assert_eq!(
        label.starts_with("Source · from slf4j-api"),
        source,
        "{label}"
    );
    println!("UI definition into a library: pass ({label})");

    // References of `create`: a panel with its call and declaration.
    let service = ui.open(SERVICE);
    ui.put_cursor(&service, create + 1);
    ui.navigate(&service, NavKind::References);
    ui.wait_for("the references", ANSWER, |ui| {
        ui.active_tab::<ResultsTab>().is_some_and(|r| {
            ui.cx.read(|cx| {
                r.read(cx)
                    .groups()
                    .iter()
                    .map(|g| g.items.len())
                    .sum::<usize>()
                    >= 1
            })
        })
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
    println!("UI references: pass ({groups:?})");

    // Implementation of an interface: its one implementation opens.
    let loyalty = ui.open(LOYALTY);
    let leditor = ui.editor(&loyalty);
    let ltext = ui.cx.read(|cx| leditor.read(cx).text(cx));
    ui.put_cursor(
        &loyalty,
        at(&ltext, "interface LoyaltyClient", "interface ".len() + 1),
    );
    ui.navigate(&loyalty, NavKind::Implementation);
    ui.wait_for("InMemoryLoyaltyClient.java", ANSWER, |ui| {
        ui.active_path().as_deref() == Some(MEMBERS)
    });
    println!("UI implementation: pass");

    // Diagnostics on unsaved text, then clear after the fix.
    let members = ui.open(MEMBERS);
    let editor = ui.editor(&members);
    let mtext = ui.cx.read(|cx| editor.read(cx).text(cx));
    let anchor = at(&mtext, "        this.extraMembers = extraMembers;\n", 0);
    let bad = "        int broken = \"no\";\n";
    let has_error = |ui: &mut Ui, editor: &Entity<CodeEditor>| {
        ui.cx.read(|cx| {
            editor
                .read(cx)
                .diagnostics()
                .iter()
                .any(|d| d.message.contains("String") && d.message.contains("int"))
        })
    };
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.focus(window, cx);
            e.set_selections(&[anchor..anchor], cx);
            e.type_text(bad, window, cx);
        })
    });
    ui.wait_for("the type error", ANSWER, |ui| has_error(ui, &editor));
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.set_selections(&[anchor..anchor + bad.len()], cx);
            e.type_text("\n", window, cx);
        })
    });
    ui.wait_for("the error cleared", ANSWER, |ui| !has_error(ui, &editor));
    println!("UI diagnostics appear and clear: pass");

    // Format on save, with JDT LS's formatter: an over-indented statement
    // comes back.
    // The fix left a blank line at `anchor`; the statement is below it.
    let line = anchor + 1;
    ui.frame(|window, cx| {
        editor.update(cx, |e, cx| {
            e.set_selections(&[line..line], cx);
            e.type_text("      ", window, cx);
        })
    });
    let path = ui.project.join(MEMBERS);
    ui.frame(|window, cx| window.dispatch_action(Box::new(Save), cx));
    ui.wait_for("the formatted file", ANSWER, |_| {
        std::fs::read_to_string(&path).is_ok_and(|t| {
            // Saved (the fix left a blank line), and formatted.
            t != mtext
                && t.contains("\n        this.extraMembers = extraMembers;")
                && !t.contains("              this.extraMembers")
                && !t.contains("int broken")
        })
    });
    println!("UI format on save: pass");
}
