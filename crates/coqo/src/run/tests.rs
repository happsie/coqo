// SPDX-License-Identifier: Apache-2.0

//! The Run tab (ADR 0066, #1316) in a workbench window against a real
//! `coqod`: a run's output in the tab, Stop, Run, Restart and Clear, the
//! trust card for a shared file, Rerun from the palette's command, and the
//! tab back from a saved layout after restarting the UI (still running)
//! and the daemon (not running).

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use coqo_protocol::methods::{
    run::{RunInfo, RunState},
    workspace::WorkspaceId,
};
use coqo_ui::{
    Appearance,
    dock::{Dock, TabItem as _, store::MemoryLayoutStore},
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Point, Window, WindowBounds,
        WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::{KIND, RunActivity, RunTab, SELECTED_KEY};
use crate::{
    daemon::{self, Daemon, DaemonConfig},
    shell::{DEFAULT_WORKSPACE, Shell},
    terminal,
    test_support::{Fixture, TIMEOUT, write},
    workspace::{self, Workspaces},
};

/// Prints its port once, then waits.
const ECHO: &str = "[[config]]\nname = \"Echo\"\n\
    command = \"echo hello from ${PORT}; while :; do sleep 0.1; done\"\n";

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open_ui(fixture: &Fixture, store: MemoryLayoutStore) -> Ui {
    open_ui_at(fixture, fixture.project.clone(), store, (1440., 900.))
}

/// [`open_ui`] on `folder`, in a window of `(width, height)`.
fn open_ui_at(
    fixture: &Fixture,
    folder: std::path::PathBuf,
    store: MemoryLayoutStore,
    (width, height): (f32, f32),
) -> Ui {
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = fixture.daemon.paths.clone();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(Some(folder), cx);
        crate::shell::init(cx);
        let handle = Daemon::global(cx).unwrap().read(cx).handle();
        terminal::init(Rc::new(terminal::DaemonBackend::new(handle)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(width), px(height)),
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

    fn run_tabs(&mut self) -> Vec<Entity<RunTab>> {
        let dock = self.dock();
        self.cx.read(|cx| {
            let dock = dock.read(cx);
            dock.tree()
                .tabs()
                .into_iter()
                .filter(|t| t.kind == KIND)
                .filter_map(|t| dock.tab(t.id)?.downcast::<RunTab>())
                .collect()
        })
    }

    /// Run `config` the way the strip and the palette do.
    fn start(&mut self, config: &str) -> Entity<RunTab> {
        let ws = self.workspace().unwrap();
        let dock = self.dock();
        let config = config.to_owned();
        self.frame(|window, cx| super::start(&dock, &ws, &config, window, cx));
        self.settle();
        let tabs = self.run_tabs();
        tabs.into_iter()
            .find(|t| self.cx.read(|cx| t.read(cx).config() == config))
            .expect("its tab")
    }

    fn run(&mut self, tab: &Entity<RunTab>) -> Option<RunInfo> {
        self.cx.read(|cx| tab.read(cx).run_info(cx))
    }

    /// The text of the terminal the tab shows.
    fn output(&mut self, tab: &Entity<RunTab>) -> Option<String> {
        self.cx.read(|cx| {
            let view = tab.read(cx).output_view()?;
            Some(view.read(cx).screen().text())
        })
    }

    fn wait_running(&mut self, tab: &Entity<RunTab>) -> RunInfo {
        self.wait_for("the run is running and shown", |ui| {
            let run = ui.run(tab);
            run.as_ref().is_some_and(|r| r.state == RunState::Running)
                && ui.cx.read(|cx| tab.read(cx).shown_terminal()) == run.map(|r| r.terminal)
        });
        self.run(tab).unwrap()
    }

    fn wait_output(&mut self, tab: &Entity<RunTab>, text: &str) {
        let what = format!("{text:?} in the tab");
        self.wait_for(&what, |ui| ui.output(tab).is_some_and(|o| o.contains(text)));
    }
}

#[test]
fn the_run_tab_shows_the_output_and_stops_runs_restarts_and_clears() {
    let fixture = Fixture::new();
    write(&fixture.project, ".coqo/run.local.toml", ECHO);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let tab = ui.start("Echo");
    let run = ui.wait_running(&tab);
    let port = run.port.expect("a port");
    ui.wait_output(&tab, &format!("hello from {port}"));
    assert!(ui.has("run-tab-port"), "the port while it runs");
    assert!(ui.has("run-tab-stop") && !ui.has("run-tab-run"));
    assert_eq!(ui.cx.read(|cx| tab.read(cx).title(cx)), "Echo");
    // Running it chose it for the worktree.
    let selected = ui.cx.read(|cx| {
        Workspaces::global(cx)
            .unwrap()
            .read(cx)
            .state(SELECTED_KEY)
            .cloned()
    });
    assert_eq!(selected, Some(coqo_ui::serde_json::json!("Echo")));

    ui.click("run-tab-stop");
    ui.wait_for("stopped", |ui| {
        ui.run(&tab).is_some_and(|r| r.state == RunState::Stopped)
    });
    assert!(ui.has("run-tab-run") && !ui.has("run-tab-stop"));
    assert!(!ui.has("run-tab-port"), "no port once it stopped");

    ui.click("run-tab-run");
    ui.wait_for("a second run", |ui| {
        ui.run(&tab)
            .is_some_and(|r| r.terminal != run.terminal && r.state == RunState::Running)
    });
    let second = ui.wait_running(&tab);
    assert_eq!(second.port, Some(port), "the same port");
    ui.wait_output(&tab, &format!("hello from {port}"));

    ui.click("run-tab-restart");
    ui.wait_for("a third run", |ui| {
        ui.run(&tab)
            .is_some_and(|r| r.terminal != second.terminal && r.state == RunState::Running)
    });
    let third = ui.wait_running(&tab);
    ui.wait_output(&tab, "hello from");

    ui.click("run-tab-clear");
    ui.wait_for("the output cleared", |ui| {
        ui.output(&tab).is_some_and(|o| o.trim().is_empty())
    });
    assert_eq!(
        ui.run(&tab).unwrap().terminal,
        third.terminal,
        "still running"
    );

    // The palette's Rerun restarts the chosen configuration.
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::Rerun), cx));
    ui.wait_for("rerun", |ui| {
        ui.run(&tab)
            .is_some_and(|r| r.terminal != third.terminal && r.state == RunState::Running)
    });
    assert_eq!(ui.run_tabs().len(), 1, "the same tab");

    // A restart swapped the terminal under the focus: the tab keeps it.
    let focused = ui.frame(|window, cx| {
        tab.read(cx)
            .output_view()
            .and_then(|v| v.read(cx).focus_handle(cx))
            .is_some_and(|h| h.is_focused(window))
    });
    assert!(focused, "the new output has the focus");
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::StopRun), cx));
    ui.wait_for("stopped from the palette", |ui| {
        ui.run(&tab).is_some_and(|r| r.state == RunState::Stopped)
    });
}

#[test]
fn a_shared_file_asks_for_trust_in_the_tab_first() {
    let fixture = Fixture::new();
    write(&fixture.project, ".coqo/run.toml", ECHO);
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    let tab = ui.start("Echo");
    ui.wait_for("the trust card", |ui| ui.has("run-tab-trust"));
    assert!(ui.run(&tab).is_none(), "nothing ran");
    let request = ui
        .cx
        .read(|cx| tab.read(cx).trust_request().cloned())
        .unwrap();
    assert_eq!(request.commands.len(), 1);
    assert!(request.commands[0].command.starts_with("echo hello"));

    // Cancel runs nothing; the next Run asks again.
    ui.click("run-tab-trust-cancel");
    assert!(!ui.has("run-tab-trust"));
    ui.click("run-tab-run");
    ui.wait_for("the trust card again", |ui| ui.has("run-tab-trust"));

    ui.click("run-tab-trust-accept");
    ui.wait_running(&tab);
    ui.wait_output(&tab, "hello from");
    assert!(!ui.has("run-tab-trust"));
    assert_eq!(
        ui.cx.read(|cx| tab.read(cx).error().map(str::to_owned)),
        None
    );
}

#[test]
fn a_run_tab_comes_back_with_the_layout_running_then_not_running_after_a_daemon_restart() {
    let mut fixture = Fixture::new();
    write(&fixture.project, ".coqo/run.local.toml", ECHO);
    let store = MemoryLayoutStore::default();
    let mut ui = open_ui(&fixture, store.clone());
    let tab = ui.start("Echo");
    let run = ui.wait_running(&tab);
    ui.wait_output(&tab, "hello from");
    ui.cx
        .update(|cx| ui.shell.update(cx, |s, cx| s.save_now(cx)));
    drop(tab);
    drop(ui);

    // The UI restarts: the run went on, and the tab shows it again.
    let mut ui = open_ui(&fixture, store.clone());
    ui.wait_for("the run tab", |ui| ui.run_tabs().len() == 1);
    let tab = ui.run_tabs().remove(0);
    let again = ui.wait_running(&tab);
    assert_eq!(again.terminal, run.terminal, "the same run");
    ui.wait_output(&tab, "hello from");
    ui.cx
        .update(|cx| ui.shell.update(cx, |s, cx| s.save_now(cx)));
    drop(tab);
    drop(ui);

    // The daemon restarts: runs end with it, and the tab says so.
    fixture.daemon.stop();
    fixture.daemon.serve();
    let mut ui = open_ui(&fixture, store);
    ui.wait_for("the run tab", |ui| ui.run_tabs().len() == 1);
    ui.wait_for("not running", |ui| ui.has("run-tab-not-running"));
    let tab = ui.run_tabs().remove(0);
    assert!(ui.run(&tab).is_none());
    assert!(ui.has("run-tab-run"));
    ui.click("run-tab-run");
    ui.wait_running(&tab);
    ui.wait_output(&tab, "hello from");
    let runs = ui
        .cx
        .read(|cx| RunActivity::global(cx).unwrap().read(cx).all().count());
    assert_eq!(runs, 1);
}

#[test]
fn edit_creates_the_files_from_templates_and_excludes_the_personal_one() {
    use coqo_protocol::methods::workspace::{ProjectInfo, RootId, WorkspaceInfo, WorkspaceRoot};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("wt");
    let common = dir.path().join("repo.git");
    std::fs::create_dir_all(&root).unwrap();
    let info = WorkspaceInfo {
        id: WorkspaceId("w".into()),
        name: "wt".into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            path: root.to_string_lossy().into_owned(),
            name: "wt".into(),
        }],
        created_at: 0,
        last_opened_at: 0,
        open: true,
        project: Some(ProjectInfo {
            id: common.to_string_lossy().into_owned(),
            name: "repo".into(),
            main_worktree: None,
        }),
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    };
    assert_eq!(super::ensure_file(&info, false).unwrap(), ".coqo/run.toml");
    let shared = std::fs::read_to_string(root.join(".coqo/run.toml")).unwrap();
    assert_eq!(shared, super::SHARED_TEMPLATE);
    // An existing file is left as it is.
    std::fs::write(root.join(".coqo/run.toml"), "# mine\n").unwrap();
    super::ensure_file(&info, false).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join(".coqo/run.toml")).unwrap(),
        "# mine\n"
    );
    assert!(
        !common.join("info/exclude").exists(),
        "only for the personal file"
    );

    super::ensure_file(&info, true).unwrap();
    assert!(root.join(".coqo/run.local.toml").exists());
    super::ensure_file(&info, true).unwrap();
    let exclude = std::fs::read_to_string(common.join("info/exclude")).unwrap();
    assert_eq!(exclude, "/.coqo/run.local.toml\n", "listed once");
}

// ---- the strip's Run button (#1317) -----------------------------------------

impl Ui {
    fn button(&mut self) -> Entity<super::RunButton> {
        self.cx.read(|cx| {
            self.shell
                .read(cx)
                .switcher()
                .read(cx)
                .run_button()
                .cloned()
                .expect("the run button")
        })
    }

    fn chosen(&mut self) -> Option<String> {
        let button = self.button();
        self.cx.read(|cx| button.read(cx).chosen(cx))
    }

    fn menu_open(&mut self) -> bool {
        let button = self.button();
        self.cx.read(|cx| button.read(cx).is_open())
    }

    /// Open the dropdown and wait for its rows.
    fn open_menu(&mut self) {
        self.click("run-menu");
        self.wait_for("the configurations", |ui| {
            let button = ui.button();
            ui.cx.read(|cx| button.read(cx).configs(cx).is_some())
        });
    }

    fn bounds(&mut self, id: &'static str) -> Bounds<coqo_ui::gpui::Pixels> {
        self.frame(|window, _| window.find(id).bounds())
    }

    fn inside_window(&mut self, id: &'static str) {
        let b = self.bounds(id);
        let view = self.frame(|window, _| window.viewport_size());
        assert!(
            b.left() >= px(0.) && b.right() <= view.width && b.bottom() <= view.height,
            "{id} {b:?} in {view:?}"
        );
    }
}

#[test]
fn the_strip_button_runs_the_chosen_configuration_and_its_dropdown_lists_them() {
    let fixture = Fixture::new();
    write(
        &fixture.project,
        ".coqo/run.local.toml",
        format!("{ECHO}[[config]]\nname = \"Broken\"\n"),
    );
    let mut ui = open_ui(&fixture, MemoryLayoutStore::default());
    // A folder in no repository has it too, after the folder's name.
    ui.wait_for("the run button", |ui| ui.has("run-button"));
    assert!(ui.has("folder-header"));
    assert!(ui.has("run-menu"));
    assert_eq!(ui.chosen(), None);

    // With none chosen, the button opens the dropdown.
    ui.click("run-button");
    assert!(ui.menu_open());
    ui.wait_for("the rows", |ui| ui.has("run-menu-row-Echo"));
    // The file's problem shows, in words.
    assert!(
        ui.has(("run-menu-problem", 0usize)),
        "the bad configuration's problem"
    );
    assert!(ui.has("run-menu-edit") && ui.has("run-menu-edit-personal"));
    ui.inside_window("run-menu-card");

    // A row chooses its configuration, runs it and shows its tab.
    ui.click("run-menu-row-Echo");
    assert!(!ui.menu_open());
    ui.wait_for("its tab", |ui| ui.run_tabs().len() == 1);
    let tab = ui.run_tabs().remove(0);
    let run = ui.wait_running(&tab);
    ui.wait_for("the button names it", |ui| {
        ui.chosen().as_deref() == Some("Echo")
    });

    // The row shows it running, with its port and Stop.
    ui.open_menu();
    assert!(ui.has("run-menu-stop-Echo"));
    ui.click("run-menu-stop-Echo");
    ui.wait_for("stopped", |ui| {
        ui.run(&tab).is_some_and(|r| r.state == RunState::Stopped)
    });
    assert!(ui.menu_open(), "Stop leaves the dropdown open");
    assert!(!ui.has("run-menu-stop-Echo"));
    ui.click("run-menu");
    assert!(!ui.menu_open());

    // The button runs the chosen one again...
    ui.click("run-button");
    ui.wait_for("running again", |ui| {
        ui.run(&tab)
            .is_some_and(|r| r.terminal != run.terminal && r.state == RunState::Running)
    });
    let again = ui.run(&tab).unwrap();
    // ...and while it runs, shows it without starting another.
    ui.click("run-button");
    ui.settle();
    assert_eq!(ui.run(&tab).unwrap().terminal, again.terminal);
    assert_eq!(ui.run_tabs().len(), 1);

    // The palette's Run… opens the dropdown.
    ui.frame(|window, cx| window.dispatch_action(Box::new(super::RunMenu), cx));
    ui.settle();
    assert!(ui.menu_open());
}

#[test]
fn the_strip_button_fits_a_small_window_and_a_shared_file_asks_for_trust() {
    let fixture = Fixture::new();
    let repo = coqo_git::testing::Fixture::init(&fixture.tmp.path().join("shop"));
    repo.write("README.md", "# Shop\n");
    repo.write(".coqo/run.toml", ECHO);
    repo.commit_all("feat: run the shop");
    let mut ui = open_ui_at(
        &fixture,
        repo.path().to_owned(),
        MemoryLayoutStore::default(),
        (900., 600.),
    );
    ui.wait_for("the strip with the run button", |ui| {
        ui.has(("worktree-item", 0usize)) && ui.has("run-button")
    });
    // After the pills and the all-worktrees chevron, inside the window.
    let chevron = ui.bounds("worktree-switcher");
    let button = ui.bounds("run-button");
    assert!(button.left() > chevron.right(), "{chevron:?} {button:?}");
    ui.inside_window("run-button");
    ui.inside_window("run-menu");

    ui.open_menu();
    ui.wait_for("the shared row", |ui| ui.has("run-menu-row-Echo"));
    ui.inside_window("run-menu-card");
    ui.click("run-menu-row-Echo");
    ui.wait_for("the trust card in its tab", |ui| ui.has("run-tab-trust"));
    let tab = ui.run_tabs().remove(0);
    assert!(ui.run(&tab).is_none());
    ui.click("run-tab-trust-accept");
    ui.wait_running(&tab);
    ui.wait_output(&tab, "hello from");
}

// ---- the worktree pills (#1318) ---------------------------------------------

impl Ui {
    fn pill_runs(&mut self, ws: &WorkspaceId) -> Option<super::activity::PillRuns> {
        self.cx.read(|cx| super::activity::PillRuns::of(ws, cx))
    }
}

#[test]
fn a_worktree_pill_shows_what_its_worktree_runs() {
    let fixture = Fixture::new();
    let repo = coqo_git::testing::Fixture::init(&fixture.tmp.path().join("shop"));
    repo.write("README.md", "# Shop\n");
    repo.commit_all("feat: start the shop");
    // Personal: the linked worktree uses the main worktree's.
    write(
        repo.path(),
        ".coqo/run.local.toml",
        format!("{ECHO}[[config]]\nname = \"Fail\"\ncommand = \"exit 3\"\n"),
    );
    let feature = fixture.tmp.path().join("shop-feature");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "feature",
        feature.to_str().unwrap(),
    ]);
    let mut ui = open_ui_at(
        &fixture,
        repo.path().to_owned(),
        MemoryLayoutStore::default(),
        (900., 600.),
    );
    let main = ui.workspace().unwrap();
    let workspaces = ui.cx.read(|cx| ui.shell.read(cx).workspaces().clone());
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.open_path(feature.clone(), cx)));
    ui.wait_for("the feature worktree", |ui| {
        ui.workspace().is_some_and(|w| w != main) && ui.has(("worktree-item", 1usize))
    });
    let feature_ws = ui.workspace().unwrap();
    assert!(!ui.has(("worktree-item-run", 0usize)));
    assert!(!ui.has(("worktree-item-run", 1usize)));

    // A failure in the feature worktree: rose, with its code.
    let tab = ui.start("Fail");
    ui.wait_for("it failed", |ui| {
        ui.run(&tab).is_some_and(|r| r.state.failed())
    });
    ui.wait_for("the glyph on its pill", |ui| {
        ui.has(("worktree-item-run", 1usize))
    });
    let runs = ui.pill_runs(&feature_ws).unwrap();
    assert!(runs.failed && !runs.running);
    assert_eq!(runs.lines, ["Fail exited with code 3"]);
    assert!(
        !ui.has(("worktree-item-run", 0usize)),
        "not on the main pill"
    );

    // A run in the main worktree: green, with its port; the other pill
    // keeps its own.
    ui.click(("worktree-item", 0usize));
    ui.wait_for("the main worktree", |ui| {
        ui.workspace() == Some(main.clone())
    });
    let tab = ui.start("Echo");
    let run = ui.wait_running(&tab);
    ui.wait_for("the glyph on the main pill", |ui| {
        ui.has(("worktree-item-run", 0usize))
    });
    let runs = ui.pill_runs(&main).unwrap();
    assert!(runs.running && !runs.failed);
    assert_eq!(
        runs.lines,
        [format!("Running: Echo · :{}", run.port.unwrap())]
    );
    assert!(ui.has(("worktree-item-run", 1usize)));

    // Stopped by the user: nothing shows.
    ui.click("run-tab-stop");
    ui.wait_for("the main pill's glyph gone", |ui| {
        !ui.has(("worktree-item-run", 0usize))
    });
    assert_eq!(ui.pill_runs(&main), None);
    // The pills and the Run button still fit the small window.
    ui.inside_window("run-menu");
}
