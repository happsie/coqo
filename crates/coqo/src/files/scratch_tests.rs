// SPDX-License-Identifier: Apache-2.0

//! Scratch files (#673) in a workbench window against a real `coqod`: new
//! from the palette and the tree's menu, typing kept by the daemon (never
//! in the repository), the tab and its text back after restarting the UI
//! and the daemon, closing without a prompt, the language picker, and
//! Save as… turning the tab into an ordinary file tab.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    codes,
    scratch::{self as sm, ScratchFile, ScratchId, ScratchParams},
    workspace::WorkspaceId,
};
use coqo_ui::{
    Appearance,
    dock::{Dock, store::MemoryLayoutStore},
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Point, Window, WindowBounds,
        WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{
    editor::{self, FileEditor},
    scratch::{self, Content, ScratchEditor, WRITE_QUIET},
    tree::FileTree,
};
use crate::{
    daemon::{self, DaemonConfig},
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{Fixture, TIMEOUT},
    workspace::{self, Workspaces},
};

#[cfg(target_os = "macos")]
const OPEN_COMMANDS: &str = "cmd-shift-p";
#[cfg(not(target_os = "macos"))]
const OPEN_COMMANDS: &str = "ctrl-shift-p";
#[cfg(target_os = "macos")]
const SAVE: &str = "cmd-s";
#[cfg(not(target_os = "macos"))]
const SAVE: &str = "ctrl-s";

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

/// A window on `fixture`'s project, with its layouts in `store`.
fn open_ui(fixture: &Fixture, store: MemoryLayoutStore) -> Ui {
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
            cx.new(|cx| Shell::new(Rc::new(store), DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    let mut ui = Ui { cx, window, shell };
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

    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.frame(|_, _| ());
        }
    }

    fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.settle();
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn press(&mut self, keys: &str) {
        self.frame(|window, cx| window.press(keys, cx));
        self.settle();
    }

    fn click(&mut self, id: impl Into<coqo_ui::gpui::ElementId>) {
        let id = id.into();
        self.frame(|window, cx| window.click(id, cx));
        self.settle();
    }

    fn has(&mut self, id: impl Into<coqo_ui::gpui::ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    fn workspace(&mut self) -> Option<WorkspaceId> {
        self.cx.read(|cx| {
            Workspaces::global(cx)?
                .read(cx)
                .current()
                .map(|w| w.id.clone())
        })
    }

    fn dock(&mut self) -> Entity<Dock> {
        self.cx.read(|cx| self.shell.read(cx).dock().clone())
    }

    fn scratch_tabs(&mut self) -> Vec<Entity<ScratchEditor>> {
        let dock = self.dock();
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == scratch::KIND)
                .filter_map(|t| dock.tab(t.id)?.downcast::<ScratchEditor>())
                .collect()
        })
    }

    fn file_tabs(&mut self) -> Vec<Entity<FileEditor>> {
        let dock = self.dock();
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == editor::KIND)
                .filter_map(|t| dock.tab(t.id)?.downcast::<FileEditor>())
                .collect()
        })
    }

    fn titles(&mut self) -> Vec<String> {
        self.scratch_tabs()
            .iter()
            .map(|t| self.cx.read(|cx| t.read(cx).title().to_owned()))
            .collect()
    }

    fn text(&mut self, tab: &Entity<ScratchEditor>) -> Option<String> {
        self.cx
            .read(|cx| Some(tab.read(cx).editor()?.read(cx).text(cx)))
    }

    /// Type `text` at the end of the tab's text.
    fn type_into(&mut self, tab: &Entity<ScratchEditor>, text: &str) {
        let editor = self
            .cx
            .read(|cx| tab.read(cx).editor().cloned())
            .expect("the editor");
        let text = text.to_owned();
        self.frame(|window, cx| {
            editor.update(cx, |editor, cx| {
                let end = editor.text(cx).len();
                editor.focus(window, cx);
                editor.set_selections(std::slice::from_ref(&(end..end)), cx);
                editor.type_text(&text, window, cx);
            })
        });
        self.settle();
    }

    /// Wait until the daemon has everything typed into `tab`.
    fn wait_written(&mut self, tab: &Entity<ScratchEditor>) {
        // The write waits for typing to pause, on GPUI's clock.
        self.cx.executor().advance_clock(WRITE_QUIET);
        self.wait_for("the text to reach the daemon", |ui| {
            ui.cx.read(|cx| tab.read(cx).is_written())
        });
    }

    fn new_scratch_from_palette(&mut self) {
        self.press(OPEN_COMMANDS);
        self.cx.simulate_input(self.window, "new scratch");
        self.wait_for("the command", |ui| {
            ui.cx.read(|cx| {
                ui.shell.read(cx).palette().is_some_and(|p| {
                    let p = p.read(cx);
                    !p.is_searching() && p.items().iter().any(|i| i.title == "New scratch file")
                })
            })
        });
        let shell = self.shell.clone();
        self.frame(|window, cx| {
            let palette = shell.read(cx).palette().unwrap().clone();
            palette.update(cx, |p, cx| {
                let ix = p
                    .items()
                    .iter()
                    .position(|i| i.title == "New scratch file")
                    .unwrap();
                p.select(ix, cx);
                p.confirm(window, cx);
            });
        });
        self.settle();
    }
}

fn get(fixture: &Fixture, workspace: &WorkspaceId, id: &ScratchId) -> Result<ScratchFile, i64> {
    let params = ScratchParams {
        workspace: workspace.clone(),
        id: id.clone(),
    };
    fixture.daemon.with_client(async |client| {
        client
            .request::<sm::Get>(params)
            .await
            .map_err(|e| match e {
                coqo_protocol::ProtocolError::Rpc(e) => e.code,
                other => panic!("scratch/get failed: {other}"),
            })
    })
}

/// Every file of the project, relative, sorted.
fn project_files(fixture: &Fixture) -> Vec<String> {
    fn walk(dir: &std::path::Path, base: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, base, out);
            } else {
                out.push(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
        }
    }
    let mut out = Vec::new();
    walk(&fixture.project, &fixture.project, &mut out);
    out.sort();
    out
}

#[test]
fn new_scratch_files_open_from_the_palette_and_the_tree_menu_and_stay_out_of_the_repo() {
    let fixture = Fixture::new();
    let before = project_files(&fixture);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());

    ui.new_scratch_from_palette();
    ui.wait_for("the scratch tab", |ui| ui.scratch_tabs().len() == 1);
    let first = ui.scratch_tabs().remove(0);
    ui.wait_for("its editor", |ui| ui.text(&first).is_some());
    assert_eq!(ui.text(&first).as_deref(), Some(""));
    assert!(ui.has("scratch-header"));
    assert_eq!(
        ui.cx
            .read(|cx| first.read(cx).language().map(str::to_owned)),
        None
    );

    // The tree's menu, on the empty space under the rows (the root).
    ui.wait_for("the tree", |ui| {
        ui.cx.read(|cx| {
            ui.shell
                .read(cx)
                .sidebar_pane("files")
                .and_then(|v| v.downcast::<FileTree>().ok())
                .is_some_and(|t| !t.read(cx).rows().is_empty())
        })
    });
    ui.frame(|window, cx| window.right_click(("file-row", 0usize), cx));
    ui.settle();
    assert!(ui.has("file-menu-new-scratch"));
    ui.click("file-menu-new-scratch");
    ui.wait_for("a second scratch tab", |ui| ui.scratch_tabs().len() == 2);
    assert_eq!(ui.titles(), ["Scratch 1", "Scratch 2"]);
    assert!(!ui.has("file-menu"));

    // Typing goes to the daemon's store, not the project.
    let second = ui.scratch_tabs().remove(1);
    ui.wait_for("its editor", |ui| ui.text(&second).is_some());
    ui.type_into(&second, "remember the milk");
    ui.wait_written(&second);
    let workspace = ui.workspace().unwrap();
    let id = ui.cx.read(|cx| second.read(cx).id().clone());
    let kept = get(&fixture, &workspace, &id).unwrap();
    assert_eq!(kept.text, "remember the milk");
    assert_eq!(kept.title, "Scratch 2");
    assert_eq!(project_files(&fixture), before, "nothing written to disk");

    // Closing the first frees its number.
    let dock = ui.dock();
    let first_id = ui.cx.read(|cx| {
        dock.read(cx)
            .find_tab(
                scratch::KIND,
                &format!("{workspace}/{}", first.read(cx).id()),
                cx,
            )
            .unwrap()
    });
    ui.frame(|_, cx| dock.update(cx, |d, cx| d.close_tab(first_id, cx)));
    ui.new_scratch_from_palette();
    ui.wait_for("a new scratch tab", |ui| ui.scratch_tabs().len() == 2);
    assert_eq!(ui.titles(), ["Scratch 2", "Scratch 1"]);
}

#[test]
fn closing_a_scratch_tab_forgets_it_without_asking() {
    let fixture = Fixture::new();
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.new_scratch_from_palette();
    ui.wait_for("the scratch tab", |ui| ui.scratch_tabs().len() == 1);
    let tab = ui.scratch_tabs().remove(0);
    ui.wait_for("its editor", |ui| ui.text(&tab).is_some());
    ui.type_into(&tab, "not empty");
    ui.wait_written(&tab);
    let workspace = ui.workspace().unwrap();
    let id = ui.cx.read(|cx| tab.read(cx).id().clone());
    assert!(get(&fixture, &workspace, &id).is_ok());

    // Typed but not yet written, then closed: the tab is gone at once (no
    // prompt), and so is the scratch file, the late write included.
    ui.type_into(&tab, " and more");
    let dock = ui.dock();
    let tab_id = ui.cx.read(|cx| dock.read(cx).active_tab().unwrap());
    ui.frame(|_, cx| dock.update(cx, |d, cx| d.close_tab(tab_id, cx)));
    ui.settle();
    assert!(ui.scratch_tabs().is_empty());
    assert!(!ui.has("scratch-editor"));
    ui.cx.executor().advance_clock(WRITE_QUIET * 2);
    let deadline = Instant::now() + TIMEOUT;
    while get(&fixture, &workspace, &id).is_ok() {
        assert!(Instant::now() < deadline, "the scratch file is still kept");
        ui.settle();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(get(&fixture, &workspace, &id), Err(codes::NOT_FOUND));
}

#[test]
fn a_scratch_tab_and_its_text_come_back_after_restarting_the_ui_and_the_daemon() {
    let mut fixture = Fixture::new();
    let store = MemoryLayoutStore::default();
    let mut ui = open_ui(&fixture, store.clone());
    ui.new_scratch_from_palette();
    ui.wait_for("the scratch tab", |ui| ui.scratch_tabs().len() == 1);
    let tab = ui.scratch_tabs().remove(0);
    ui.wait_for("its editor", |ui| ui.text(&tab).is_some());
    ui.click("scratch-language");
    ui.click("scratch-language-markdown");
    assert!(!ui.has("scratch-language-menu"));
    ui.type_into(&tab, "# Notes\n- one\n");
    ui.wait_written(&tab);
    ui.cx
        .update(|cx| ui.shell.update(cx, |s, cx| s.save_now(cx)));
    drop(tab);
    drop(ui);

    // The daemon restarts too.
    fixture.daemon.stop();
    fixture.daemon.serve();

    let mut ui = open_ui(&fixture, store);
    ui.wait_for("the scratch tab with its text", |ui| {
        ui.scratch_tabs()
            .first()
            .cloned()
            .is_some_and(|tab| ui.text(&tab).as_deref() == Some("# Notes\n- one\n"))
    });
    let tab = ui.scratch_tabs().remove(0);
    assert_eq!(ui.titles(), ["Scratch 1"]);
    assert_eq!(
        ui.cx
            .read(|cx| tab.read(cx).language().map(str::to_owned))
            .as_deref(),
        Some("markdown")
    );
    let editor = ui.cx.read(|cx| tab.read(cx).editor().cloned()).unwrap();
    assert_eq!(ui.cx.read(|cx| editor.read(cx).language(cx)), "markdown");
    assert_eq!(
        ui.cx.read(|cx| tab.read(cx).content().clone()),
        Content::Text
    );

    // A split of it doesn't open the same text twice.
    let dock = ui.dock();
    ui.frame(|window, cx| dock.update(cx, |d, cx| d.split(coqo_ui::dock::Edge::Right, window, cx)));
    ui.settle();
    assert_eq!(ui.scratch_tabs().len(), 1);
}

#[test]
fn save_as_writes_the_file_and_turns_the_tab_into_a_file_tab() {
    let fixture = Fixture::new();
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.new_scratch_from_palette();
    ui.wait_for("the scratch tab", |ui| ui.scratch_tabs().len() == 1);
    let tab = ui.scratch_tabs().remove(0);
    ui.wait_for("its editor", |ui| ui.text(&tab).is_some());
    ui.type_into(&tab, "fn main() {}\n");
    let workspace = ui.workspace().unwrap();
    let id = ui.cx.read(|cx| tab.read(cx).id().clone());
    assert!(!fixture.project.join("src/x.rs").exists());

    // The save key asks for a path; the field starts in the root.
    ui.press(SAVE);
    let input = ui
        .cx
        .read(|cx| tab.read(cx).save_as_input().cloned())
        .expect("the Save as… field");
    assert!(ui.has("scratch-save-as-field"));
    assert_eq!(ui.cx.read(|cx| input.read(cx).text(cx)), "");

    // A name that is taken is refused, and the tab stays.
    let set = |ui: &mut Ui, text: &str| {
        let text = text.to_owned();
        ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text(text, window, cx)));
        ui.press("enter");
    };
    set(&mut ui, "src/main.rs");
    ui.wait_for("the refusal", |ui| {
        ui.cx.read(|cx| tab.read(cx).save_as_error().is_some())
    });
    assert!(ui.has("scratch-save-as-error"));
    assert_eq!(ui.scratch_tabs().len(), 1);

    set(&mut ui, "src/x.rs");
    ui.wait_for("a file tab in its place", |ui| {
        ui.scratch_tabs().is_empty() && ui.file_tabs().len() == 1
    });
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("src/x.rs")).unwrap(),
        "fn main() {}\n"
    );
    let file = ui.file_tabs().remove(0);
    assert_eq!(ui.cx.read(|cx| file.read(cx).path().to_owned()), "src/x.rs");
    ui.wait_for("the file's editor", |ui| {
        ui.cx.read(|cx| file.read(cx).editor().is_some())
    });
    let editor = ui.cx.read(|cx| file.read(cx).editor().cloned()).unwrap();
    assert_eq!(ui.cx.read(|cx| editor.read(cx).language(cx)), "rust");
    let dock = ui.dock();
    assert_eq!(ui.cx.read(|cx| dock.read(cx).tree().tabs().len()), 1);
    assert_eq!(get(&fixture, &workspace, &id), Err(codes::NOT_FOUND));
}

#[test]
fn save_as_defaults_to_the_folder_selected_in_the_tree() {
    let fixture = Fixture::new();
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    ui.wait_for("the tree", |ui| {
        ui.cx.read(|cx| {
            ui.shell
                .read(cx)
                .sidebar_pane("files")
                .and_then(|v| v.downcast::<FileTree>().ok())
                .is_some_and(|t| t.read(cx).rows().iter().any(|r| r.name.as_ref() == "src"))
        })
    });
    // `src` is the first row.
    ui.click(("file-row", 0usize));
    ui.new_scratch_from_palette();
    ui.wait_for("the scratch tab", |ui| ui.scratch_tabs().len() == 1);
    let tab = ui.scratch_tabs().remove(0);
    ui.wait_for("its editor", |ui| ui.text(&tab).is_some());
    ui.type_into(&tab, "# Notes\n");
    ui.click("scratch-save-as");
    let input = ui
        .cx
        .read(|cx| tab.read(cx).save_as_input().cloned())
        .expect("the Save as… field");
    assert_eq!(ui.cx.read(|cx| input.read(cx).text(cx)), "src/");
    ui.frame(|window, cx| input.update(cx, |i, cx| i.set_text("src/notes.md", window, cx)));
    ui.press("enter");
    ui.wait_for("the file tab", |ui| ui.file_tabs().len() == 1);
    let file = ui.file_tabs().remove(0);
    ui.wait_for("the file's editor", |ui| {
        ui.cx.read(|cx| file.read(cx).editor().is_some())
    });
    let editor = ui.cx.read(|cx| file.read(cx).editor().cloned()).unwrap();
    assert_eq!(ui.cx.read(|cx| editor.read(cx).language(cx)), "markdown");
    assert_eq!(
        std::fs::read_to_string(fixture.project.join("src/notes.md")).unwrap(),
        "# Notes\n"
    );

    // Escape cancels a Save as… on another scratch file.
    ui.new_scratch_from_palette();
    ui.wait_for("another scratch tab", |ui| ui.scratch_tabs().len() == 1);
    let tab = ui.scratch_tabs().remove(0);
    ui.wait_for("its editor", |ui| ui.text(&tab).is_some());
    ui.click("scratch-save-as");
    assert!(ui.has("scratch-save-as-field"));
    ui.press("escape");
    assert!(!ui.has("scratch-save-as-field"));
    assert!(ui.cx.read(|cx| tab.read(cx).save_as_input().is_none()));
}

/// The scratch tab with its language menu open, and its Save as… field,
/// in both appearances. Offscreen, needs a GPU:
/// `COQO_SHOT_DIR=<dir> cargo test -p coqo -- --ignored scratch_screenshots`.
#[test]
#[ignore = "renders offscreen with the GPU; run by hand for the design docs"]
fn scratch_screenshots() {
    use std::{path::PathBuf, sync::Arc};

    use coqo_ui::{
        CoqoAssets,
        gpui::{HeadlessAppContext, platform},
    };

    let dir = std::env::var_os("COQO_SHOT_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let fixture = Fixture::new();
    for (name, appearance) in [("dark", Appearance::Dark), ("light", Appearance::Light)] {
        let mut cx = HeadlessAppContext::with_platform(
            platform::current_platform(true).text_system(),
            Arc::new(CoqoAssets),
            platform::current_headless_renderer,
        );
        cx.allow_parking();
        let paths = fixture.daemon.paths.clone();
        let folder = fixture.project.clone();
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
        settle(&mut cx, &|cx| {
            Workspaces::global(cx).is_some_and(|w| w.read(cx).current().is_some())
                && shell
                    .read(cx)
                    .sidebar_pane("files")
                    .and_then(|v| v.downcast::<FileTree>().ok())
                    .is_some_and(|t| !t.read(cx).rows().is_empty())
        });
        let dock = cx.update(|cx| shell.read(cx).dock().downgrade());
        let new = dock.clone();
        cx.update_window(handle, move |_, window, cx| {
            scratch::new_scratch(new, window, cx)
        })
        .unwrap();
        let tab = move |cx: &App| {
            let dock = dock.upgrade()?;
            let dock = dock.read(cx);
            dock.tab(dock.active_tab()?)?.downcast::<ScratchEditor>()
        };
        settle(&mut cx, &|cx| {
            tab(cx).is_some_and(|t| t.read(cx).editor().is_some())
        });
        let scratch = cx.update(|cx| tab(cx)).unwrap();
        let notes = "# Standup\n\n- ask about the flaky palette test\n- pair on the LSP restart\n\n```rust\nlet ok = retry(3, fetch)?;\n```\n";
        cx.update_window(handle, |_, window, cx| {
            let editor = scratch.read(cx).editor().cloned().unwrap();
            editor.update(cx, |e, cx| {
                e.focus(window, cx);
                e.type_text(notes, window, cx)
            });
            scratch.update(cx, |s, cx| {
                s.set_language(Some("markdown".into()), window, cx);
                s.open_picker_for_tests(cx);
            });
        })
        .unwrap();
        for _ in 0..20 {
            settle(&mut cx, &|_| true);
            std::thread::sleep(Duration::from_millis(20));
        }
        let image = cx.capture_screenshot(handle).expect("screenshot");
        let path = dir.join(format!("coqo-scratch-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());

        cx.update_window(handle, |_, window, cx| {
            scratch.update(cx, |s, cx| {
                s.start_save_as(window, cx);
                let input = s.save_as_input().cloned().unwrap();
                input.update(cx, |i, cx| i.set_text("docs/standup.md", window, cx));
            })
        })
        .unwrap();
        for _ in 0..5 {
            settle(&mut cx, &|_| true);
        }
        let image = cx.capture_screenshot(handle).expect("screenshot");
        let path = dir.join(format!("coqo-scratch-save-as-{name}.png"));
        image.save(&path).expect("save png");
        println!("wrote {}", path.display());
    }
}
