// SPDX-License-Identifier: Apache-2.0

//! The workspace rail against the daemon's workspace service and session
//! manager, served in-process, with `ScriptedProvider` as the agent: the
//! rail lists every workspace, switching swaps the file tree and the
//! layout, background agents badge their workspace, and the context menu
//! renames, removes and opens in a new window.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use coqo_agents::{
    PermissionAsk,
    model::{
        ContentBlock, Create, CreateSessionParams, PermissionOption, PermissionOptionKind, Prompt,
        PromptParams,
    },
    testing::{ScriptedProvider, Step},
};
use coqo_protocol::methods::workspace::{self as ws, OpenParams, WorkspaceId};
use coqo_ui::{
    Appearance,
    dock::{
        store::{MemoryLayoutStore, WorkbenchLayout},
        tree::PaneTree,
    },
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Keystroke, Pixels,
        ScrollDelta, Window, point, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use tempfile::TempDir;
use tokio::sync::Notify;

use super::{Badge, Dot, Rail};
use crate::{
    activity::AgentActivity,
    daemon::{self, DaemonConfig},
    files::tree::FileTree,
    layout::DaemonLayoutStore,
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{ScriptedDaemon, TIMEOUT, write},
    welcome, windows,
    workspace::{self, KnownWorkspaces, Workspaces},
};

#[cfg(target_os = "macos")]
const MOD: &str = "cmd";
#[cfg(not(target_os = "macos"))]
const MOD: &str = "ctrl";

struct Fixture {
    tmp: TempDir,
    project: PathBuf,
    daemon: ScriptedDaemon,
}

impl Fixture {
    fn new(provider: &ScriptedProvider) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("demo-project");
        write(&project, "README.md", "# Demo\n");
        write(&project, "src/main.rs", "fn main() {}\n");
        let project = project.canonicalize().unwrap();
        let daemon =
            ScriptedDaemon::start_with_home(tmp.path(), &[("fake", "Fake agent", provider)]);
        Self {
            tmp,
            project,
            daemon,
        }
    }

    /// Another project folder, `name`, with a `README.md`.
    fn folder(&self, name: &str) -> PathBuf {
        let path = self.tmp.path().join(name);
        write(&path, "README.md", format!("# {name}\n"));
        path.canonicalize().unwrap()
    }

    /// Open `path` from another client, as the CLI would.
    fn open_in_daemon(&self, path: &Path) -> WorkspaceId {
        let path = path.to_string_lossy().into_owned();
        let id = self.daemon.with_client(async move |client| {
            client
                .request::<ws::Open>(OpenParams {
                    path: Some(path),
                    ..OpenParams::default()
                })
                .await
                .unwrap()
                .id
        });
        // Distinct creation times, so the rail's order is the order here.
        std::thread::sleep(Duration::from_millis(3));
        id
    }

    /// Start a session in `workspace` and send it a prompt.
    fn start_turn(&self, workspace: &WorkspaceId, cwd: &Path) {
        let (workspace, cwd) = (workspace.0.clone(), cwd.to_string_lossy().into_owned());
        self.daemon.with_client(async move |client| {
            let info = client
                .request::<Create>(CreateSessionParams {
                    provider: "fake".into(),
                    cwd,
                    workspace: Some(workspace),
                    title: None,
                    mode: None,
                    from: None,
                    parent: None,
                })
                .await
                .unwrap();
            client
                .request::<Prompt>(PromptParams {
                    session: info.id,
                    content: vec![ContentBlock::text("Run the tests")],
                })
                .await
                .unwrap();
        });
    }
}

struct Ui {
    cx: TestAppContext,
    windows: Vec<(AnyWindowHandle, Entity<Shell>)>,
}

/// A UI on `fixture`'s daemon with its first window, opening `folder`.
fn start_ui(fixture: &Fixture, folder: Option<PathBuf>) -> Ui {
    let cx = TestAppContext::single();
    // The daemon connection wakes GPUI tasks from its own threads.
    cx.executor().allow_parking();
    let paths = fixture.daemon.paths.clone();
    let first = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(folder, cx);
        crate::shell::init(cx);
        let fallback = Rc::new(MemoryLayoutStore::default());
        let store = DaemonLayoutStore::install(fallback, DEFAULT_WORKSPACE, cx);
        windows::init_for_tests(store, cx);
        windows::open(cx).expect("open the first window")
    });
    Ui {
        cx,
        windows: vec![first],
    }
}

impl Ui {
    fn window(&self, ix: usize) -> AnyWindowHandle {
        self.windows[ix].0
    }

    fn shell(&self, ix: usize) -> Entity<Shell> {
        self.windows[ix].1.clone()
    }

    fn frame<R>(&mut self, ix: usize, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx
            .update_window(self.window(ix), |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    /// Run until `done` holds, letting real time pass for the daemon.
    fn wait_for(&mut self, what: &str, done: impl Fn(&mut Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            self.cx.run_until_parked();
            for ix in 0..self.windows.len() {
                self.frame(ix, |_, _| ());
            }
            if done(self) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn rail(&self, ix: usize) -> Entity<Rail> {
        self.cx.read(|cx| self.shell(ix).read(cx).rail().clone())
    }

    fn workspaces(&self, ix: usize) -> Entity<Workspaces> {
        self.cx
            .read(|cx| self.shell(ix).read(cx).workspaces().clone())
    }

    /// The rail's workspaces, top to bottom.
    fn rail_names(&self, ix: usize) -> Vec<String> {
        let rail = self.rail(ix);
        self.cx
            .read(|cx| rail.read(cx).list(cx).into_iter().map(|w| w.name).collect())
    }

    /// How many workspace buttons the rail draws.
    fn rail_buttons(&mut self, ix: usize) -> usize {
        self.frame(ix, |window, _| {
            (0..64usize)
                .take_while(|i| window.try_find(("workspace", *i)).is_some())
                .count()
        })
    }

    fn current(&self, ix: usize) -> Option<(WorkspaceId, String)> {
        let workspaces = self.workspaces(ix);
        self.cx.read(|cx| {
            workspaces
                .read(cx)
                .current()
                .map(|w| (w.id.clone(), w.name.clone()))
        })
    }

    fn current_name(&self, ix: usize) -> Option<String> {
        self.current(ix).map(|(_, name)| name)
    }

    fn rows(&mut self, ix: usize) -> Vec<String> {
        self.frame(ix, |_, _| ());
        let shell = self.shell(ix);
        let tree = self
            .cx
            .read(|cx| shell.read(cx).sidebar_pane("files"))
            .and_then(|view| view.downcast::<FileTree>().ok());
        let Some(tree) = tree else {
            return Vec::new();
        };
        self.cx.read(|cx| {
            tree.read(cx)
                .rows()
                .iter()
                .map(|r| r.name.to_string())
                .collect()
        })
    }

    fn layout(&self, ix: usize) -> WorkbenchLayout {
        let shell = self.shell(ix);
        self.cx.read(|cx| shell.read(cx).layout(cx))
    }

    fn tab_kinds(&self, ix: usize) -> Vec<String> {
        PaneTree::from_root(self.layout(ix).dock)
            .tabs()
            .iter()
            .map(|t| t.kind.to_string())
            .collect()
    }

    fn open_welcome_tab(&mut self, ix: usize) {
        let shell = self.shell(ix);
        self.cx
            .update_window(self.window(ix), |_, window, cx| {
                let tab = welcome::new(cx);
                let dock = shell.read(cx).dock().clone();
                dock.update(cx, |dock, cx| dock.open_tab(tab, window, cx));
            })
            .unwrap();
        self.cx
            .update(|cx| shell.update(cx, |s, cx| s.save_now(cx)));
    }

    fn shows(&mut self, ix: usize, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(ix, |window, _| window.try_find(id).is_some())
    }

    fn click(&mut self, ix: usize, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(ix, |window, cx| window.click(id, cx));
    }

    fn right_click(&mut self, ix: usize, id: impl Into<ElementId>) {
        let id = id.into();
        self.frame(ix, |window, cx| window.right_click(id, cx));
    }

    fn press(&mut self, ix: usize, keys: &str) {
        // Parsing wants a static string.
        let keys: &'static str = Box::leak(keys.to_owned().into_boxed_str());
        self.frame(ix, |window, cx| {
            window.dispatch_keystroke(Keystroke::parse(keys).unwrap(), cx);
        });
    }

    /// The rail button of the workspace called `name`.
    fn button_of(&self, ix: usize, name: &str) -> usize {
        self.rail_names(ix)
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("{name} is not on the rail"))
    }

    fn badge(&self, id: &WorkspaceId) -> (Option<Badge>, Option<Dot>) {
        self.cx.read(|cx| {
            let activity = AgentActivity::global(cx).unwrap().read(cx).of(&id.0);
            (Badge::of(activity), Dot::of(activity))
        })
    }
}

fn ask() -> PermissionAsk {
    PermissionAsk {
        title: "Run cargo test".into(),
        tool_call: None,
        options: vec![PermissionOption {
            id: "allow-once".into(),
            name: "Allow once".into(),
            kind: PermissionOptionKind::AllowOnce,
        }],
        questions: Vec::new(),
    }
}

#[test]
fn lists_every_workspace_and_switches_with_clicks_and_keys() {
    let fixture = Fixture::new(&ScriptedProvider::new());
    let alpha = fixture.folder("alpha");
    let beta = fixture.folder("beta-service");
    fixture.open_in_daemon(&alpha);
    fixture.open_in_daemon(&beta);
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    ui.wait_for("the workspace and the rail", |ui| {
        ui.current_name(0).as_deref() == Some("demo-project")
            && ui.rail_buttons(0) == 3
            && ui.rows(0).contains(&"src".to_owned())
    });
    // In the order they were added, with their initials.
    assert_eq!(ui.rail_names(0), ["alpha", "beta-service", "demo-project"]);
    ui.frame(0, |window, _| {
        for ix in 0..3usize {
            let button = window.find(("workspace", ix)).bounds();
            assert_eq!(button.size.width.as_f32(), 36.);
            assert_eq!(button.size.height.as_f32(), 36.);
        }
    });
    // Three projects fit: no fade, and + follows the last project.
    assert!(!ui.shows(0, "rail-fade-top") && !ui.shows(0, "rail-fade-bottom"));
    let last = ui.bounds(0, ("workspace", 2usize));
    let add = ui.bounds(0, "add-workspace");
    assert_eq!((add.top() - last.bottom()).as_f32(), 8.);
    ui.open_welcome_tab(0);
    assert_eq!(ui.tab_kinds(0), ["welcome"]);

    // A click switches the window: the tree and the layout follow.
    // Timed from the click (after the harness's hover and press frames) to
    // the new layout's first frame, polling tightly.
    ui.click(0, ("workspace", 0usize));
    let started = Instant::now();
    while ui.current_name(0).as_deref() != Some("alpha") {
        assert!(started.elapsed() < TIMEOUT, "timed out switching");
        ui.cx.run_until_parked();
        std::thread::yield_now();
    }
    ui.frame(0, |_, _| ());
    let switched = started.elapsed();
    ui.wait_for("alpha's tree", |ui| ui.rows(0) == ["README.md"]);
    assert!(ui.tab_kinds(0).is_empty(), "alpha has a layout of its own");
    // The rail keeps its order while switching.
    assert_eq!(ui.rail_names(0), ["alpha", "beta-service", "demo-project"]);
    println!("switched workspaces in {switched:?}");
    // The budget is 100 ms, held in optimised builds
    // (`cargo test --release -p coqo -- rail::tests::lists`). An unoptimised
    // build on a busy CI runner draws frames many times slower, so it's only
    // reported there.
    if !cfg!(debug_assertions) {
        assert!(
            switched < Duration::from_millis(100),
            "switching took {switched:?}"
        );
    }

    // Ctrl/Cmd+2 and +3 switch too, and the first workspace's layout comes
    // back.
    ui.press(0, &format!("{MOD}-2"));
    ui.wait_for("beta", |ui| {
        ui.current_name(0).as_deref() == Some("beta-service") && ui.rows(0) == ["README.md"]
    });
    ui.press(0, &format!("{MOD}-3"));
    ui.wait_for("the project again", |ui| {
        ui.current_name(0).as_deref() == Some("demo-project")
            && ui.rows(0).contains(&"src".to_owned())
    });
    assert_eq!(ui.tab_kinds(0), ["welcome"]);
    // A key past the end does nothing.
    ui.press(0, &format!("{MOD}-9"));
    ui.cx.run_until_parked();
    assert_eq!(ui.current_name(0).as_deref(), Some("demo-project"));

    // A workspace another window shows is focused there, not taken over.
    let second = {
        let opened = ui.cx.update(windows::open).expect("open a window");
        ui.windows.push(opened);
        ui.windows.len() - 1
    };
    ui.click(second, ("workspace", 0usize));
    ui.wait_for("alpha in the second window", |ui| {
        ui.current_name(second).as_deref() == Some("alpha")
    });
    ui.cx
        .update_window(ui.window(0), |_, window, _| window.activate_window())
        .unwrap();
    ui.click(0, ("workspace", 0usize));
    ui.cx.run_until_parked();
    assert_eq!(ui.cx.read(|cx| cx.active_window()), Some(ui.window(second)));
    assert_eq!(ui.current_name(0).as_deref(), Some("demo-project"));
}

#[test]
fn background_agents_badge_their_workspace() {
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([Step::Wait(release.clone()), Step::Permission(ask())])
        .turn([Step::Fail("npm ERR! ERESOLVE".into())]);
    let fixture = Fixture::new(&provider);
    let other = fixture.folder("other-service");
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    ui.wait_for("the workspace", |ui| ui.current(0).is_some());
    let (project, _) = ui.current(0).unwrap();
    let other_id = fixture.open_in_daemon(&other);
    ui.wait_for("both on the rail", |ui| ui.rail_buttons(0) == 2);
    assert_eq!(ui.badge(&project), (None, None));

    // A turn runs: the workspace's button shows a working dot.
    fixture.start_turn(&project, &fixture.project);
    let mine = ui.button_of(0, "demo-project");
    ui.wait_for("the working dot", |ui| {
        ui.shows(0, ("workspace-dot-working", mine))
    });
    assert_eq!(ui.badge(&project), (None, Some(Dot::Working)));

    // Switch away; the agent keeps going in the background and asks for
    // permission: the rail badges the workspace in sand.
    ui.click(0, ("workspace", ui.button_of(0, "other-service")));
    ui.wait_for("the other workspace", |ui| {
        ui.current_name(0).as_deref() == Some("other-service")
    });
    release.notify_one();
    ui.wait_for("the waiting badge", |ui| {
        ui.shows(0, ("workspace-badge-waiting", mine))
    });
    assert_eq!(ui.badge(&project), (Some(Badge::Waiting(1)), None));
    let theirs = ui.button_of(0, "other-service");
    assert!(!ui.shows(0, ("workspace-badge-waiting", theirs)));

    // A failed agent badges its workspace in rose.
    fixture.start_turn(&other_id, &other);
    ui.wait_for("the error badge", |ui| {
        ui.shows(0, ("workspace-badge-error", theirs))
    });
    assert_eq!(ui.badge(&other_id).0, Some(Badge::Error));
    // The waiting badge is still there.
    assert!(ui.shows(0, ("workspace-badge-waiting", mine)));
}

#[test]
fn the_context_menu_renames_removes_and_opens_in_a_new_window() {
    let fixture = Fixture::new(&ScriptedProvider::new());
    let alpha = fixture.folder("alpha");
    let beta = fixture.folder("beta-service");
    let alpha_id = fixture.open_in_daemon(&alpha);
    fixture.open_in_daemon(&beta);
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    ui.wait_for("the rail", |ui| {
        ui.current(0).is_some() && ui.rail_buttons(0) == 3
    });

    // Right-click opens the menu; a click outside closes it.
    ui.right_click(0, ("workspace", 0usize));
    assert!(ui.shows(0, "workspace-menu"));
    assert_eq!(
        ui.cx.read(|cx| ui.rail(0).read(cx).menu().cloned()),
        Some(alpha_id.clone())
    );
    ui.click(0, "main");
    assert!(!ui.shows(0, "workspace-menu"));

    // Rename: the field starts with the name; Enter sends the new one.
    ui.right_click(0, ("workspace", 0usize));
    ui.click(0, "workspace-menu-rename");
    assert!(ui.shows(0, "workspace-rename"));
    let rail = ui.rail(0);
    let input = ui
        .cx
        .read(|cx| rail.read(cx).rename_input().cloned())
        .unwrap();
    assert_eq!(ui.cx.read(|cx| input.read(cx).text(cx)), "alpha");
    ui.cx
        .update_window(ui.window(0), |_, window, cx| {
            input.update(cx, |input, cx| input.set_text("Alpha app", window, cx));
        })
        .unwrap();
    // The field has the focus, so the menu's click didn't reach the tree
    // behind it.
    let focused = ui.frame(0, |window, cx| {
        coqo_ui::gpui::Focusable::focus_handle(input.read(cx), cx).is_focused(window)
    });
    assert!(focused);
    ui.press(0, "enter");
    ui.wait_for("the new name", |ui| {
        ui.rail_names(0)[0] == "Alpha app" && !ui.shows(0, "workspace-rename")
    });

    // Esc cancels a rename.
    ui.right_click(0, ("workspace", 0usize));
    ui.click(0, "workspace-menu-rename");
    ui.press(0, "escape");
    assert!(!ui.shows(0, "workspace-rename"));
    assert_eq!(ui.rail_names(0)[0], "Alpha app");

    // Open in a new window: only for a workspace no window shows.
    ui.right_click(0, ("workspace", 2usize));
    ui.click(0, "workspace-menu-new-window");
    assert_eq!(ui.cx.windows().len(), 1, "demo-project is shown here");
    ui.click(0, "main");
    ui.right_click(0, ("workspace", 1usize));
    ui.click(0, "workspace-menu-new-window");
    ui.cx.run_until_parked();
    assert_eq!(ui.cx.windows().len(), 2);
    let second = ui.cx.update(|cx| {
        let handle = cx.windows()[1];
        let shell = handle
            .update(cx, |root, _, cx| {
                let root = root.downcast::<coqo_ui::gpui::base::Root>().unwrap();
                root.read(cx).view().clone().downcast::<Shell>().unwrap()
            })
            .unwrap();
        (handle, shell)
    });
    ui.windows.push(second);
    ui.wait_for("beta in the new window", |ui| {
        ui.current_name(1).as_deref() == Some("beta-service") && ui.rows(1) == ["README.md"]
    });

    // Remove from list: gone from every rail, the folder untouched.
    ui.right_click(0, ("workspace", 0usize));
    ui.click(0, "workspace-menu-remove");
    ui.wait_for("alpha to leave the rails", |ui| {
        ui.rail_names(0) == ["beta-service", "demo-project"]
            && ui.rail_names(1) == ["beta-service", "demo-project"]
    });
    assert!(alpha.join("README.md").exists());
    let known = fixture.daemon.with_client(async |client| {
        client
            .request::<ws::List>(())
            .await
            .unwrap()
            .workspaces
            .into_iter()
            .map(|w| w.id)
            .collect::<Vec<_>>()
    });
    assert!(!known.contains(&alpha_id));

    // Removing the window's own workspace leaves it with none.
    ui.open_welcome_tab(1);
    ui.right_click(1, ("workspace", 0usize));
    ui.click(1, "workspace-menu-remove");
    ui.wait_for("the second window to show no workspace", |ui| {
        ui.current(1).is_none() && ui.rail_names(1) == ["demo-project"]
    });
    assert!(beta.join("README.md").exists());
    assert!(ui.tab_kinds(1).is_empty());
    assert_eq!(
        ui.cx
            .read(|cx| ui.shell(1).read(cx).layout_key().to_string()),
        DEFAULT_WORKSPACE
    );
    ui.frame(1, |window, _| {
        assert!(window.find("workspace-name").visible());
    });
    // The first window still shows its own.
    assert_eq!(ui.current_name(0).as_deref(), Some("demo-project"));
    assert!(
        ui.cx.read(|cx| KnownWorkspaces::global(cx)
            .unwrap()
            .read(cx)
            .all()
            .iter()
            .filter(|w| !w.home)
            .count())
            == 1
    );
}

/// The colour and icon picker (#1150): a colour, an icon and an emoji
/// show on the button in every window, through the daemon; *none* brings
/// the initials back and *default* the plain button.
#[test]
fn the_context_menu_gives_a_project_a_colour_and_an_icon() {
    let fixture = Fixture::new(&ScriptedProvider::new());
    let alpha = fixture.folder("alpha");
    let alpha_id = fixture.open_in_daemon(&alpha);
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    let second = ui.cx.update(windows::open).expect("open a window");
    ui.windows.push(second);
    ui.wait_for("the rails", |ui| {
        ui.current(0).is_some() && ui.rail_buttons(0) == 2 && ui.rail_buttons(1) == 2
    });
    assert!(ui.shows(0, ("workspace-initials", 0usize)));
    // What the daemon says alpha looks like, in window `ix`'s rail.
    let look = |ui: &Ui, ix: usize| {
        let rail = ui.rail(ix);
        ui.cx.read(|cx| {
            let project = rail.read(cx).list(cx).remove(0);
            (project.color, project.icon)
        })
    };
    let both = |ui: &Ui, want: (Option<&str>, Option<&str>)| {
        (0..2).all(|ix| {
            let (color, icon) = look(ui, ix);
            (color.as_deref(), icon.as_deref()) == want
        })
    };

    ui.right_click(0, ("workspace", 0usize));
    ui.click(0, "workspace-menu-look");
    assert!(ui.shows(0, "workspace-look"));
    assert!(!ui.shows(0, "workspace-menu"));

    // Rose (the fifth swatch), then the rocket (the first icon): the
    // picker stays open, and every window follows.
    ui.click(0, ("workspace-look-color", 4usize));
    ui.click(0, ("workspace-look-icon", 0usize));
    assert!(ui.shows(0, "workspace-look"));
    ui.wait_for("rose and the rocket in both windows", |ui| {
        both(ui, (Some("rose"), Some("rocket")))
    });
    for ix in 0..2 {
        assert!(ui.shows(ix, ("workspace-icon", 0usize)));
        assert!(!ui.shows(ix, ("workspace-initials", 0usize)));
    }
    let stored = fixture.daemon.with_client(async move |client| {
        client
            .request::<ws::Get>(ws::WorkspaceParams { id: alpha_id })
            .await
            .unwrap()
    });
    assert_eq!(stored.color.as_deref(), Some("rose"));
    assert_eq!(stored.icon.as_deref(), Some("rocket"));

    // Another icon replaces it; the colour stays.
    ui.click(0, ("workspace-look-icon", 7usize));
    ui.wait_for("the coffee", |ui| both(ui, (Some("rose"), Some("coffee"))));

    // None brings the initials back, and default the plain button.
    ui.click(0, "workspace-look-icon-none");
    ui.click(0, "workspace-look-color-default");
    ui.wait_for("the plain button", |ui| both(ui, (None, None)));
    assert!(ui.shows(1, ("workspace-initials", 0usize)));

    // A click outside closes the picker.
    assert!(ui.cx.read(|cx| ui.rail(0).read(cx).styling_open()));
    ui.click(0, "main");
    assert!(!ui.shows(0, "workspace-look"));
}

/// Dragging a button moves its project on the rail of every window, and
/// `Ctrl/Cmd+1..9` follow; a project added later goes at the bottom (#193).
#[test]
fn dragging_a_button_reorders_every_rail() {
    let fixture = Fixture::new(&ScriptedProvider::new());
    let alpha = fixture.folder("alpha");
    let beta = fixture.folder("beta-service");
    fixture.open_in_daemon(&alpha);
    fixture.open_in_daemon(&beta);
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    ui.wait_for("the rail", |ui| {
        ui.current_name(0).as_deref() == Some("demo-project") && ui.rail_buttons(0) == 3
    });
    let second = {
        let opened = ui.cx.update(windows::open).expect("open a window");
        ui.windows.push(opened);
        ui.windows.len() - 1
    };
    ui.wait_for("the second rail", |ui| ui.rail_buttons(second) == 3);
    assert_eq!(ui.rail_names(0), ["alpha", "beta-service", "demo-project"]);

    // Alpha, dragged onto the last button, goes to the bottom.
    ui.frame(0, |window, cx| {
        window.drag_to(("workspace", 0usize), ("workspace", 2usize), cx)
    });
    let moved = ["beta-service", "demo-project", "alpha"];
    assert_eq!(ui.rail_names(0), moved, "the rail moves at once");
    assert_eq!(ui.cx.read(|cx| ui.rail(0).read(cx).drop_at()), None);
    ui.wait_for("every rail to follow", |ui| ui.rail_names(second) == moved);
    // The window kept its workspace: a move isn't a switch.
    assert_eq!(ui.current_name(0).as_deref(), Some("demo-project"));

    ui.press(0, &format!("{MOD}-1"));
    ui.wait_for("beta", |ui| {
        ui.current_name(0).as_deref() == Some("beta-service")
    });

    // A project opened later goes at the bottom.
    fixture.open_in_daemon(&fixture.folder("gamma"));
    ui.wait_for("gamma", |ui| ui.rail_buttons(0) == 4);
    assert_eq!(
        ui.rail_names(0),
        ["beta-service", "demo-project", "alpha", "gamma"]
    );
}

impl Ui {
    /// The Home workspace, once the window's list has it.
    fn home(&self, ix: usize) -> Option<coqo_protocol::methods::workspace::WorkspaceInfo> {
        let rail = self.rail(ix);
        self.cx.read(|cx| rail.read(cx).home(cx))
    }
}

#[test]
fn the_home_button_is_first_apart_and_shows_home() {
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new()
        .turn([Step::Wait(release.clone()), Step::Permission(ask())])
        .turn([Step::Wait(release.clone()), Step::Permission(ask())]);
    let fixture = Fixture::new(&provider);
    let alpha = fixture.folder("alpha");
    fixture.open_in_daemon(&alpha);
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    ui.wait_for("the rail and Home", |ui| {
        ui.current_name(0).as_deref() == Some("demo-project")
            && ui.rail_buttons(0) == 2
            && ui.home(0).is_some()
            && ui.shows(0, "rail-home")
    });
    // Home is not a project: two buttons, in the order they were added.
    assert_eq!(ui.rail_names(0), ["alpha", "demo-project"]);
    ui.frame(0, |window, _| {
        let home = window.find("rail-home").bounds();
        let first = window.find(("workspace", 0usize)).bounds();
        // A core button's size, as the boards draw Home (#1223).
        assert_eq!(
            (home.size.width.as_f32(), home.size.height.as_f32()),
            (30., 30.)
        );
        assert!(home.bottom() < first.top(), "Home is above the projects");
        // Pull requests under Home, its pair (#1231): the same size, 8 px
        // under it, then the hairline over the projects.
        let inbox = window.find("rail-inbox").bounds();
        assert_eq!(inbox.size, home.size);
        assert_eq!(inbox.left(), home.left());
        assert_eq!((inbox.top() - home.bottom()).as_f32(), 8.);
        let line = window.find("rail-home-separator").bounds();
        assert!(inbox.bottom() < line.top() && line.bottom() < first.top());
        assert_eq!(line.size.width.as_f32(), 20.);
        // 8 px round the hairline.
        assert_eq!((line.top() - inbox.bottom()).as_f32(), 8.);
        assert_eq!((first.top() - line.bottom()).as_f32(), 8.);
        // The core buttons below the list don't hold it any more.
        let sidebar = window.find("rail-sidebar").bounds();
        let agents = window.find("rail-agents").bounds();
        assert_eq!((agents.top() - sidebar.bottom()).as_f32(), 8.);
    });
    // Ctrl/Cmd+1 still goes to the first project.
    ui.press(0, &format!("{MOD}-1"));
    ui.wait_for("alpha", |ui| ui.current_name(0).as_deref() == Some("alpha"));

    // A waiting session in a project does not badge Home; one in Home does.
    let project = ui
        .cx
        .read(|cx| KnownWorkspaces::global(cx).unwrap().read(cx).all().to_vec())
        .into_iter()
        .find(|w| w.name == "demo-project")
        .unwrap()
        .id;
    fixture.start_turn(&project, &fixture.project);
    release.notify_one();
    ui.wait_for("a waiting session in the project", |ui| {
        ui.badge(&project).0 == Some(Badge::Waiting(1))
    });
    let home = ui.home(0).unwrap();
    assert_eq!(ui.badge(&home.id), (None, None));
    assert!(!ui.shows(0, ("workspace-badge-waiting", usize::MAX)));
    let home_folder = PathBuf::from(&home.roots[0].path);
    fixture.start_turn(&home.id, &home_folder);
    release.notify_one();
    ui.wait_for("the Home badge", |ui| {
        ui.shows(0, ("workspace-badge-waiting", usize::MAX))
    });
    assert_eq!(ui.badge(&home.id).0, Some(Badge::Waiting(1)));

    // A click shows Home in this window: its sidebar header, no switcher.
    ui.click(0, "rail-home");
    ui.wait_for("Home", |ui| {
        ui.current(0).is_some_and(|(id, _)| id == home.id)
    });
    ui.wait_for("the Home header", |ui| ui.shows(0, "home-header"));
    assert!(!ui.shows(0, "worktree-switcher"));
    assert_eq!(ui.rail_names(0), ["alpha", "demo-project"]);
    // Home has no context menu.
    ui.right_click(0, "rail-home");
    ui.cx.run_until_parked();
    assert!(ui.cx.read(|cx| ui.rail(0).read(cx).menu().is_none()));
}

#[test]
fn the_home_button_focuses_the_window_that_shows_home() {
    let fixture = Fixture::new(&ScriptedProvider::new());
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    ui.wait_for("Home on the rail", |ui| {
        ui.home(0).is_some() && ui.shows(0, "rail-home")
    });
    let home = ui.home(0).unwrap();
    ui.click(0, "rail-home");
    ui.wait_for("Home", |ui| {
        ui.current(0).is_some_and(|(id, _)| id == home.id)
    });
    let second = {
        let opened = ui.cx.update(windows::open).expect("open a window");
        ui.windows.push(opened);
        ui.windows.len() - 1
    };
    ui.wait_for("Home in the second rail", |ui| {
        ui.home(second).is_some() && ui.shows(second, "rail-home")
    });
    ui.click(second, "rail-home");
    ui.cx.run_until_parked();
    assert_eq!(ui.cx.read(|cx| cx.active_window()), Some(ui.window(0)));
    assert_ne!(ui.current(second).map(|(id, _)| id), Some(home.id));
}

/// What a stored icon draws (#1150): a bundled icon by its Lucide name,
/// and the initials for none or anything this build doesn't bundle (an
/// emoji another client stored included).
#[test]
fn a_stored_icon_is_an_icon_or_the_initials() {
    use super::RailGlyph;
    use coqo_ui::widgets::Icon;

    let of = |icon| RailGlyph::of("checkout-service", icon);
    assert_eq!(of(None), RailGlyph::Initials("CS".into()));
    assert_eq!(of(Some("")), RailGlyph::Initials("CS".into()));
    assert_eq!(of(Some("rocket")), RailGlyph::Icon(Icon::Rocket));
    assert_eq!(of(Some("not-an-icon")), RailGlyph::Initials("CS".into()));
    assert_eq!(of(Some("🦀")), RailGlyph::Initials("CS".into()));
    // Every icon the picker offers reads back as itself.
    for icon in Icon::PROJECT {
        assert_eq!(of(Some(icon.name())), RailGlyph::Icon(icon));
    }
}

impl Ui {
    /// The wheel over `id`; a positive `dy` scrolls towards the top.
    fn wheel(&mut self, ix: usize, id: &'static str, dy: f32) {
        self.frame(ix, |window, cx| {
            window.scroll(id, ScrollDelta::Pixels(point(px(0.), px(dy))), cx)
        });
    }

    fn bounds(&mut self, ix: usize, id: impl Into<ElementId>) -> Bounds<Pixels> {
        let id = id.into();
        self.frame(ix, |window, _| window.find(id).bounds())
    }
}

/// Whether `inner` lies inside `outer` (a pixel of slack for rounding).
fn within(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    let slack = px(1.);
    inner.left() >= outer.left() - slack
        && inner.right() <= outer.right() + slack
        && inner.top() >= outer.top() - slack
        && inner.bottom() <= outer.bottom() + slack
}

/// With twenty projects in a window 600 px high the project list scrolls
/// and the core buttons below it stay whole and clickable; the lit project
/// is scrolled into view, a hidden project that waits shows at the cut edge,
/// a drag reorders, and `Ctrl/Cmd+9` still switches and reveals (#1163).
#[test]
fn a_short_window_scrolls_the_projects_and_keeps_the_core_buttons() {
    let release = Arc::new(Notify::new());
    let provider =
        ScriptedProvider::new().turn([Step::Wait(release.clone()), Step::Permission(ask())]);
    let fixture = Fixture::new(&provider);
    for n in 0..19 {
        fixture.open_in_daemon(&fixture.folder(&format!("proj-{n:02}")));
    }
    let mut ui = start_ui(&fixture, Some(fixture.project.clone()));
    ui.wait_for("twenty projects", |ui| {
        ui.current_name(0).as_deref() == Some("demo-project") && ui.rail_buttons(0) == 20
    });
    ui.frame(0, |window, _| window.resize(size(px(1100.), px(600.))));
    ui.wait_for("the short window", |ui| ui.shows(0, "rail-projects"));

    // The lit project (the last one) is scrolled into view.
    ui.wait_for("the lit project in view", |ui| {
        let list = ui.bounds(0, "rail-projects");
        within(ui.bounds(0, ("workspace", 19usize)), list)
    });

    // Home and Pull requests are whole above the list, the hairline
    // between (#1231).
    let top = ["rail-home", "rail-inbox", "rail-home-separator"];
    let list = ui.bounds(0, "rail-projects");
    let mut below = px(0.);
    for id in top {
        let b = ui.bounds(0, id);
        assert!(b.top() >= below, "{id} overlaps the one above: {b:?}");
        assert!(b.bottom() <= list.top(), "{id} runs into the list: {b:?}");
        below = b.bottom();
    }
    let inbox = ui.bounds(0, "rail-inbox");

    // Every core button is whole, inside the window, in order and clear of
    // the list and of the + under it.
    let core = ["rail-sidebar", "rail-agents", "alerts", "settings"];
    let window = ui.frame(0, |window, _| window.viewport_size());
    let list = ui.bounds(0, "rail-projects");
    let add = ui.bounds(0, "add-workspace");
    assert!(
        list.size.height < px(20. * 44.),
        "the list does not fit: {list:?}"
    );
    assert!(add.top() >= list.bottom() - px(1.), "+ is under the list");
    let mut above = add.bottom();
    for id in core {
        let b = ui.bounds(0, id);
        assert_eq!((b.size.width.as_f32(), b.size.height.as_f32()), (30., 30.));
        assert!(b.top() >= above, "{id} overlaps the one above: {b:?}");
        assert!(b.bottom() <= window.height, "{id} leaves the window: {b:?}");
        above = b.bottom();
    }
    // They are clickable: the settings button asks the window for Settings.
    ui.click(0, "settings");
    ui.wait_for("Settings", |ui| {
        let shell = ui.shell(0);
        ui.cx.read(|cx| shell.read(cx).settings_shown(cx))
    });

    // A badge on a project beside the cut edge is not clipped at the sides.
    let eighteen = ui.rail_names(0)[18].clone();
    let id = ui
        .cx
        .read(|cx| KnownWorkspaces::global(cx).unwrap().read(cx).all().to_vec())
        .into_iter()
        .find(|w| w.name == eighteen)
        .unwrap()
        .id;
    fixture.start_turn(&id, &fixture.project);
    release.notify_one();
    ui.wait_for("a waiting project", |ui| {
        ui.shows(0, ("workspace-badge-waiting", 18usize))
    });
    let badge = ui.bounds(0, ("workspace-badge-waiting", 18usize));
    let list = ui.bounds(0, "rail-projects");
    assert!(
        badge.left() >= list.left() && badge.right() <= list.right(),
        "the badge {badge:?} is clipped by {list:?}"
    );
    // It sits on the tile's corner, over little of its 16 px centre.
    let tile = ui.bounds(0, ("workspace", 18usize));
    crate::test_support::assert_badge_off_icon(tile, 16., badge, 0.1);
    assert!(!ui.shows(0, ("rail-more-waiting", 0usize)));

    // Scrolled to the top: more below, and the waiting project is told at
    // the bottom edge; nothing above.
    ui.wheel(0, "rail-projects", 5000.);
    ui.wait_for("the top of the list", |ui| {
        let list = ui.bounds(0, "rail-projects");
        within(ui.bounds(0, ("workspace", 0usize)), list)
            && ui.shows(0, "rail-fade-bottom")
            && !ui.shows(0, "rail-fade-top")
    });
    // The edge's mark is a chevron, never a dot, and a click on it scrolls
    // the waiting project into view.
    assert!(ui.shows(0, ("rail-more-waiting", 0usize)));
    assert!(!ui.shows(0, ("rail-more-error", 0usize)));
    ui.click(0, ("rail-more-waiting", 0usize));
    ui.wait_for("the waiting project in view", |ui| {
        let list = ui.bounds(0, "rail-projects");
        within(ui.bounds(0, ("workspace", 18usize)), list)
    });
    ui.wheel(0, "rail-projects", 5000.);
    ui.wait_for("the top of the list again", |ui| {
        let list = ui.bounds(0, "rail-projects");
        within(ui.bounds(0, ("workspace", 0usize)), list)
    });
    let list = ui.bounds(0, "rail-projects");
    assert!(!within(ui.bounds(0, ("workspace", 19usize)), list));
    // Scrolled, Pull requests stays where it was, whole and clickable.
    assert_eq!(ui.bounds(0, "rail-inbox"), inbox);

    // Dragging a button onto another reorders, scrolled or not.
    let names = ui.rail_names(0);
    ui.frame(0, |window, cx| {
        window.drag_to(("workspace", 0usize), ("workspace", 2usize), cx)
    });
    let moved = ui.rail_names(0);
    assert_eq!(moved[2], names[0]);
    assert_eq!(moved[0], names[1]);
    // Held near the list's bottom edge, a drag scrolls the list.
    let from = ui.bounds(0, ("workspace", 0usize)).center();
    ui.frame(0, |window, cx| {
        window.drag(from, point(from.x, list.bottom() - px(6.)), cx)
    });
    ui.wait_for("the list to scroll under the drag", |ui| {
        ui.shows(0, "rail-fade-top")
    });
    ui.wheel(0, "rail-projects", 5000.);

    // Ctrl/Cmd+9 switches to the ninth project, and scrolls it into view.
    let ninth = ui.rail_names(0)[8].clone();
    ui.press(0, &format!("{MOD}-9"));
    ui.wait_for("the ninth project", |ui| {
        ui.current_name(0).as_deref() == Some(ninth.as_str())
    });
    ui.wait_for("it in view", |ui| {
        let list = ui.bounds(0, "rail-projects");
        within(ui.bounds(0, ("workspace", 8usize)), list)
    });
}

#[test]
fn a_cut_edge_names_the_nearest_project_that_needs_the_user() {
    use super::{Hidden, hidden_past};
    let (tile, pitch, view) = (px(36.), px(42.), px(200.));
    let w = Some(Badge::Waiting(1));
    let e = Some(Badge::Error);
    // Ten projects, scrolled down by 150 px: 0..=2 are above, 8..=9 below.
    let at = px(-150.);
    let list = |marks: &[(usize, Option<Badge>)]| {
        let mut l = vec![None; 10];
        for (ix, b) in marks {
            l[*ix] = *b;
        }
        l
    };
    // Nothing needs the user: nothing shows.
    assert_eq!(hidden_past(&list(&[]), true, at, view, pitch, tile), None);
    // A project in view is not hidden.
    assert_eq!(
        hidden_past(&list(&[(5, w)]), true, at, view, pitch, tile),
        None
    );
    // Waiting wins over failed, and the nearest to the edge is the target.
    let above = hidden_past(
        &list(&[(0, w), (1, e), (2, w)]),
        true,
        at,
        view,
        pitch,
        tile,
    );
    assert_eq!(
        above,
        Some(Hidden {
            badge: Badge::Waiting(1),
            ix: 2,
            n: 2
        })
    );
    assert_eq!(above.unwrap().tip(true), "2 projects waiting above");
    // Only failed ones: rose, and singular.
    let below = hidden_past(&list(&[(8, e)]), false, at, view, pitch, tile).unwrap();
    assert_eq!(below.badge, Badge::Error);
    assert_eq!(below.tip(false), "1 project failed below");
    // Past the other edge, nothing.
    assert_eq!(
        hidden_past(&list(&[(8, e)]), true, at, view, pitch, tile),
        None
    );
}
