// SPDX-License-Identifier: Apache-2.0

//! The worktree strip (#1230) on fixed workspaces, without a daemon: what
//! it says for Home, a folder and no workspace, that it stays with the
//! sidebar closed, its order, and that six worktrees fit a small window.

use std::{rc::Rc, time::Duration};

use coqo_protocol::methods::{
    git::{Head, RepoInfo, StatusResult, Worktree, WorktreesResult},
    workspace::{ProjectInfo, RootId, WorkspaceId, WorkspaceInfo, WorkspaceRoot},
};
use coqo_ui::{
    ActiveTokens as _, Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, ElementId, Entity, Pixels, Point, Window,
        WindowBounds, WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};

use super::strip_order;
use crate::{
    git::model::{GitModel, RootGit},
    shell::{DEFAULT_WORKSPACE, Shell},
    workspace::{self, KnownWorkspaces},
};

const MAIN: &str = "/home/you/code/checkout-service";

/// A workspace on `path`; in the checkout-service project when `project`.
fn workspace(ix: i64, name: &str, path: &str, project: bool) -> WorkspaceInfo {
    WorkspaceInfo {
        id: WorkspaceId(format!("ws-{ix}")),
        name: name.into(),
        roots: vec![WorkspaceRoot {
            id: RootId(0),
            path: path.into(),
            name: name.into(),
        }],
        created_at: ix,
        last_opened_at: ix,
        open: true,
        project: project.then(|| ProjectInfo::from_common_dir(&format!("{MAIN}/.git"))),
        rail_position: None,
        home: false,
        color: None,
        icon: None,
    }
}

/// The main worktree's workspace, then one per branch.
fn project(branches: &[&str]) -> Vec<WorkspaceInfo> {
    std::iter::once(workspace(0, "checkout-service", MAIN, true))
        .chain(branches.iter().enumerate().map(|(ix, b)| {
            let folder = b.replace('/', "-");
            workspace(
                ix as i64 + 1,
                &folder,
                &format!("{MAIN}-worktrees/{folder}"),
                true,
            )
        }))
        .collect()
}

fn row(path: &str, branch: &str, main: bool) -> Worktree {
    Worktree {
        path: path.into(),
        branch: Some(branch.into()),
        head: Some("4f1c2ab".into()),
        main,
        locked: false,
        lock_reason: None,
        lock_pid_alive: false,
        prunable: false,
        changes: Some(if main { 0 } else { 3 }),
    }
}

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

fn open(width: f32, height: f32) -> Ui {
    let cx = TestAppContext::single();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        workspace::init(None, cx);
        crate::shell::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(width), px(height)),
            })),
            ..Default::default()
        };
        coqo_ui::open_window(options, cx, |window, cx| {
            let store = Rc::new(MemoryLayoutStore::default());
            cx.new(|cx| Shell::new(store, DEFAULT_WORKSPACE, window, cx))
        })
        .expect("open shell window")
    });
    Ui { cx, window, shell }
}

impl Ui {
    fn frame<R>(&mut self, f: impl FnOnce(&mut Window, &mut App) -> R) -> R {
        self.cx.run_until_parked();
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.render_frame(cx);
                f(window, cx)
            })
            .unwrap()
    }

    fn bounds(&mut self, id: impl Into<ElementId>) -> Bounds<Pixels> {
        let id = id.into();
        self.frame(|window, _| window.find(id).bounds())
    }

    fn shows(&mut self, id: impl Into<ElementId>) -> bool {
        let id = id.into();
        self.frame(|window, _| window.try_find(id).is_some())
    }

    /// Show `current`, with `known` as every workspace and `rows` as what
    /// git lists.
    fn show(&mut self, current: WorkspaceInfo, known: Vec<WorkspaceInfo>, rows: Vec<Worktree>) {
        let shell = self.shell.clone();
        self.cx
            .update_window(self.window, |_, window, cx| {
                let known_all = KnownWorkspaces::global(cx).unwrap();
                known_all.update(cx, |k, cx| k.set_for_tests(known, cx));
                let (workspaces, switcher) = {
                    let shell = shell.read(cx);
                    (shell.workspaces().clone(), shell.switcher().clone())
                };
                workspaces.update(cx, |w, cx| w.set_current_for_tests(current.clone(), cx));
                if current.project.is_some() {
                    let branch = rows
                        .iter()
                        .find(|r| r.path == current.roots[0].path)
                        .and_then(|r| r.branch.clone());
                    let mut root = RootGit::new(RootId(0));
                    root.status = Some(StatusResult {
                        repo: RepoInfo {
                            workdir: current.roots[0].path.clone(),
                            prefix: String::new(),
                        },
                        head: Head {
                            branch,
                            ..Head::default()
                        },
                        entries: Vec::new(),
                    });
                    GitModel::for_window(window, cx)
                        .update(cx, |m, cx| m.set_for_tests(current.clone(), vec![root], cx));
                }
                let list = WorktreesResult {
                    worktrees: rows,
                    worktrees_dir: format!("{MAIN}-worktrees"),
                };
                switcher.update(cx, |s, cx| s.set_for_tests(list, false, cx));
            })
            .unwrap();
    }

    /// Show the project of `branches`, the window on the `shown`th.
    fn show_project(&mut self, branches: &[&str], shown: usize) {
        let known = project(branches);
        let rows = std::iter::once(row(MAIN, "main", true))
            .chain(
                known[1..]
                    .iter()
                    .zip(branches)
                    .map(|(w, b)| row(&w.roots[0].path, b, false)),
            )
            .collect();
        self.show(known[shown].clone(), known, rows);
    }

    fn tooltip_of(&mut self, id: impl Into<ElementId>) -> Option<String> {
        let id = id.into();
        self.frame(|window, cx| window.hover(id, cx));
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.frame(|window, _| window.find("tooltip").label().map(str::to_owned))
    }
}

/// The strip is on the ground over the sidebar and the dock, and the panels
/// start under it.
fn assert_over_the_panels(ui: &mut Ui) {
    let strip = ui.bounds("worktree-strip");
    let main = ui.bounds("main");
    let rail = ui.bounds("workspace-rail");
    assert!(strip.left() >= rail.right(), "{strip:?} {rail:?}");
    assert!(strip.bottom() <= main.top(), "{strip:?} {main:?}");
    if ui.shows("sidebar") {
        let sidebar = ui.bounds("sidebar");
        assert!(strip.bottom() <= sidebar.top());
        assert!(strip.left() <= sidebar.left() && strip.right() >= main.right() - px(1.));
    }
}

#[test]
fn home_a_folder_and_no_workspace_say_so_where_the_strip_is() {
    let mut ui = open(1440., 900.);
    // No workspace.
    assert!(ui.shows("no-workspace-header"));
    assert_eq!(
        ui.frame(|window, _| window.find("workspace-name").label().map(str::to_owned)),
        Some("No workspace open".into())
    );
    let strip = ui.bounds("worktree-strip");
    assert!(strip.contains(&ui.bounds("workspace-name").center()));
    assert_over_the_panels(&mut ui);

    // A folder in no repository: its icon and name, no worktree controls.
    let folder = workspace(7, "notes", "/home/you/notes", false);
    ui.show(folder.clone(), vec![folder], Vec::new());
    assert!(ui.shows("folder-header"));
    assert_eq!(
        ui.frame(|window, _| window.find("workspace-name").label().map(str::to_owned)),
        Some("notes".into())
    );
    assert!(!ui.shows("worktree-switcher") && !ui.shows("worktree-add"));
    assert!(strip.contains(&ui.bounds("folder-header").center()));

    // Home.
    let home = WorkspaceInfo {
        home: true,
        ..workspace(8, "Home", "/home/you/.coqo/home", false)
    };
    ui.show(home.clone(), vec![home], Vec::new());
    assert!(ui.shows("home-header"));
    assert!(!ui.shows("worktree-switcher"));
    assert!(strip.contains(&ui.bounds("home-header").center()));

    // The sidebar's header is its pane tab strip, its close cross at the
    // end of that row.
    let (sidebar, close, files) = (
        ui.bounds("sidebar"),
        ui.bounds("sidebar-close"),
        ui.bounds("sidebar-files"),
    );
    assert!(sidebar.contains(&close.center()));
    assert!((close.center().y - files.center().y).abs() < px(1.));
    assert!(sidebar.right() - close.right() < px(16.));
}

#[test]
fn the_strip_stays_with_the_sidebar_closed() {
    let mut ui = open(1440., 900.);
    ui.show_project(&["feature/volume-discount", "fix-flaky-it"], 1);
    assert_over_the_panels(&mut ui);
    ui.frame(|window, cx| window.click("sidebar-close", cx));
    assert!(!ui.shows("sidebar"));
    for ix in 0..3usize {
        assert!(ui.shows(("worktree-item", ix)));
    }
    // Three fit: "main worktree" shows, and nothing is cut.
    assert!(ui.shows(("worktree-item-main", 0usize)));
    assert!(!ui.shows("worktree-fade-right") && !ui.shows("worktree-fade-left"));
    assert!(ui.shows("worktree-switcher"));
    assert_over_the_panels(&mut ui);
    let items = ui.cx.read(|cx| {
        ui.shell
            .read(cx)
            .switcher()
            .read(cx)
            .strip_items(cx)
            .into_iter()
            .map(|i| (i.branch, i.main, i.shown))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        items,
        [
            ("main".to_owned(), true, false),
            ("feature/volume-discount".to_owned(), false, true),
            ("fix-flaky-it".to_owned(), false, false),
        ]
    );
    // The tooltip says what the list's row does.
    let tip = ui.tooltip_of(("worktree-item", 1usize)).unwrap();
    assert!(
        tip.starts_with("feature-volume-discount\nfeature/volume-discount · 3 changed files"),
        "{tip}"
    );
}

/// The main worktree first, then the pinned, then the order they were
/// first opened: a switch (which only touches `last_opened_at`) moves
/// nothing.
#[test]
fn the_strip_order_is_main_pinned_then_first_opened() {
    let mut list = project(&["a", "b", "c"]);
    list.reverse();
    list[0].last_opened_at = 1_000;
    let order = |list: Vec<WorkspaceInfo>, pinned: &str| {
        strip_order(list, Some(MAIN), |p| p.ends_with(pinned))
            .into_iter()
            .map(|w| w.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(list.clone(), "-none"),
        ["checkout-service", "a", "b", "c"]
    );
    assert_eq!(order(list, "/c"), ["checkout-service", "c", "a", "b"]);
}

/// Six worktrees: the pills keep their natural width (a long branch is cut
/// at the cap only); at 900 × 600 "main worktree" goes first and the pills
/// scroll between the name and the chevron, which stay in the window, with
/// a fade at the cut edge. The lit pill is scrolled into view on a switch.
#[test]
fn six_worktrees_keep_their_width_and_scroll_in_a_small_window() {
    let branches = [
        "feature/volume-discount",
        "fix-flaky-it",
        "chore/bump-the-http-client",
        "feature/loyalty-points-for-returning-customers",
        "spike/new-checkout-flow",
    ];
    for (w, h) in [(1440., 900.), (900., 600.)] {
        let mut ui = open(w, h);
        ui.show_project(&branches, 1);
        // Below 1100 px the sidebar folds on its own; open it by hand too.
        for sidebar in [false, true] {
            if sidebar && !ui.shows("sidebar") {
                ui.frame(|window, cx| window.click("rail-sidebar", cx));
            }
            let view = ui.frame(|window, _| window.viewport_size());
            let strip = ui.bounds("worktree-strip");
            let items = ui.bounds("worktree-items");
            let name = ui.bounds("workspace-name");
            let (chevron, plus) = (ui.bounds("worktree-switcher"), ui.bounds("worktree-add"));
            for (id, b) in [("strip", strip), ("chevron", chevron), ("plus", plus)] {
                assert!(
                    b.right() <= view.width && b.bottom() <= view.height,
                    "{w}x{h}: {id} {b:?} leaves the window"
                );
            }
            assert!(name.right() <= items.left());
            assert!(items.right() <= chevron.left(), "{items:?} {chevron:?}");
            assert!(chevron.right() <= plus.left());
            assert!(strip.contains(&chevron.center()) && strip.contains(&plus.center()));
            // Each pill at its natural width, capped; apart; 28 px high.
            let switcher = ui.cx.read(|cx| ui.shell.read(cx).switcher().clone());
            let label = ui.shows(("worktree-item-main", 0usize));
            let mut right = px(f32::MIN);
            for ix in 0..6usize {
                let b = ui.bounds(("worktree-item", ix));
                let natural = ui.frame(|window, cx| {
                    let item = switcher.read(cx).strip_items(cx).remove(ix);
                    super::pill_width(&item, label, window, cx)
                });
                assert!(
                    (b.size.width - natural).abs() < px(1.),
                    "{w}x{h}: pill {ix} is {:?}, not {natural:?}",
                    b.size.width
                );
                let branch = ui.bounds(("worktree-item-branch", ix));
                assert!(branch.size.width <= px(220.) + px(0.5));
                assert!(b.left() >= right - px(0.5), "{w}x{h}: pill {ix} overlaps");
                assert_eq!(b.size.height, px(28.));
                right = b.right();
            }
            // "main" and "fix-flaky-it" are whole.
            for (ix, text) in [(0usize, "main"), (2, "fix-flaky-it")] {
                let (b, need) = ui.frame(|window, cx| {
                    let b = window.find(("worktree-item-branch", ix)).bounds();
                    (
                        b.size.width,
                        super::text_width(text, false, cx.tokens().metrics.text_md, window),
                    )
                });
                assert!(b >= need - px(0.5), "{w}x{h}: {text} is cut: {b:?}");
            }
            if w < 1000. {
                assert!(!label, "\"main worktree\" goes first");
                assert!(ui.shows("worktree-fade-right"), "a fade marks the cut");
            }
            assert_over_the_panels(&mut ui);
        }
        // The last worktree, lit: scrolled into view.
        ui.show_project(&branches, 5);
        ui.frame(|_, _| ());
        let (items, last) = (
            ui.bounds("worktree-items"),
            ui.bounds(("worktree-item", 5usize)),
        );
        assert!(
            last.left() >= items.left() - px(0.5) && last.right() <= items.right() + px(0.5),
            "{w}x{h}: {last:?} is out of {items:?}"
        );
    }
}

/// The cap is the branch's alone: the main worktree on a long branch, with
/// room to spare, shows the branch whole and "main worktree" after it, as
/// the rail's many-projects window does.
#[test]
fn the_cap_is_the_branchs_and_the_label_comes_on_top() {
    for (w, h) in [(1440., 900.), (900., 600.)] {
        let mut ui = open(w, h);
        let known = vec![workspace(0, "checkout-service", MAIN, true)];
        let rows = vec![row(MAIN, "feature/volume-discount", true)];
        ui.show(known[0].clone(), known, rows);
        assert!(
            ui.shows(("worktree-item-main", 0usize)),
            "{w}x{h}: the label shows"
        );
        let (branch, need) = ui.frame(|window, cx| {
            let size = cx.tokens().metrics.text_md;
            (
                window
                    .find(("worktree-item-branch", 0usize))
                    .bounds()
                    .size
                    .width,
                super::text_width("feature/volume-discount", true, size, window),
            )
        });
        assert!(
            branch >= need - px(0.5),
            "{w}x{h}: the branch is cut: {branch:?} of {need:?}"
        );
        assert!(!ui.shows("worktree-fade-right"));
    }
}
