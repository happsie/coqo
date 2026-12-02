// SPDX-License-Identifier: Apache-2.0

//! How fast a workspace shows (issue #608).
//!
//! `shows_the_tree_before_the_daemon_watches_it` guards the fast path: the
//! window shows the workspace and its tree while the daemon is still
//! setting up its watch (a walk of the whole tree, up to seconds on a large
//! repository), and lists again once the watch is up, so a file made in
//! between still shows.
//!
//! `switching_back_shows_the_kept_tree_and_git_status` guards #649:
//! switching back to a workspace in the rail shows its tree as it was
//! (expanded folders too) and its git status while the daemon holds every
//! `fs/list` and `git/status`, then catches up once they are answered.
//!
//! `measure_workspace_load`, against a real `coqod` served in-process,
//! times opening a folder, relaunching the UI on a running daemon,
//! relaunching both (the daemon restores the workspace cold), and switching
//! in the rail. It is a measurement, not a test: it opens the project
//! `COQO_PERF_PROJECT` names and prints, per scenario, when the workspace
//! became current, when the tree showed its first rows, and when git status
//! arrived; a switch back to a workspace shows its tree and status at once
//! (#649), so it also prints when they were listed and loaded again.
//! `measure_round_trips_during_first_index_build` times `git/status` and
//! `fs/list` while a daemon builds a project's first file and symbol
//! index, and after. Run them in release, alone, with `COQO_TIMING=1` for
//! the round trip of every request:
//!
//! ```sh
//! COQO_PERF_PROJECT=~/code/linux COQO_TIMING=1 \
//!   cargo test --release -p coqo workspace_load_tests::measure -- --ignored --nocapture
//! ```

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use coqo_client::{DaemonPaths, RuntimeDir};
use coqo_git::testing::Fixture as Repo;
use coqo_kernel::Registries;
use coqo_protocol::{
    Router, Server, ServerConfig,
    methods::{
        fs as fsm, git as gm, symbols as sm,
        workspace::{self as wsm, OpenParams, WorkspaceId},
    },
};
use coqo_storage::DataDirs;
use coqo_ui::{
    Appearance,
    dock::store::MemoryLayoutStore,
    gpui::{
        AnyWindowHandle, App, AppContext as _, Bounds, Entity, Point, Window, WindowBounds,
        WindowOptions, px, size,
    },
    test::{TestAppContext, TestWindowExt as _},
};
use coqod::{git::GitService, workspace::WorkspaceService};
use tokio::{runtime::Runtime, sync::watch};

use crate::{
    daemon::{self, DaemonConfig},
    files::tree::FileTree,
    git::model::GitModel,
    shell::{DEFAULT_WORKSPACE, Shell},
    test_support::{TIMEOUT, TestDaemon, wait_until, write},
    workspace::{self, Workspaces},
};

struct Ui {
    cx: TestAppContext,
    window: AnyWindowHandle,
    shell: Entity<Shell>,
}

/// A UI on the daemon at `paths` with one window, opening `folder` (or,
/// without one, restoring the last workspace, as a launch does).
fn open_ui(paths: &DaemonPaths, folder: Option<PathBuf>) -> Ui {
    let cx = TestAppContext::single();
    cx.executor().allow_parking();
    let paths = paths.clone();
    let (window, shell) = cx.update(|cx| {
        coqo_ui::init(Appearance::Dark, cx);
        let mut config = DaemonConfig::at(paths);
        config.spawn = false;
        daemon::init(config, cx);
        workspace::init(folder, cx);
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
    Ui { cx, window, shell }
}

/// What a window shows of its workspace.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Shown {
    current: bool,
    rows: bool,
    git: bool,
    /// No listing or status is in flight any more: what shows is fresh.
    listed: bool,
    loaded: bool,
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
        self.cx.run_until_parked();
        self.frame(|_, _| ());
    }

    fn wait_until<R>(&mut self, check: impl FnMut(&mut Self) -> R) -> R {
        wait_until(self, Self::settle, check)
    }

    fn workspaces(&self) -> Entity<Workspaces> {
        self.cx.read(|cx| self.shell.read(cx).workspaces().clone())
    }

    fn current(&self) -> Option<WorkspaceId> {
        let workspaces = self.workspaces();
        self.cx
            .read(|cx| workspaces.read(cx).current().map(|w| w.id.clone()))
    }

    fn is_watching(&self) -> bool {
        let workspaces = self.workspaces();
        self.cx.read(|cx| workspaces.read(cx).is_watching())
    }

    fn tree(&mut self) -> Entity<FileTree> {
        let shell = self.shell.clone();
        self.frame(|_, cx| {
            shell
                .read(cx)
                .sidebar_pane("files")
                .and_then(|view| view.downcast::<FileTree>().ok())
                .expect("the files pane is shown")
        })
    }

    /// Expand or collapse the folder at `path`.
    fn toggle(&mut self, path: &str) {
        let tree = self.tree();
        let path = path.to_owned();
        self.cx.update(|cx| {
            tree.update(cx, |t, cx| {
                let root = t.rows().iter().find(|r| r.path == path).unwrap().root;
                t.toggle(root, &path, cx);
            });
        });
    }

    /// The git letter of the row at `path`.
    fn letter(&mut self, path: &str) -> Option<char> {
        let tree = self.tree();
        self.frame(|_, cx| {
            let tree = tree.read(cx);
            let ix = tree.rows().iter().position(|r| r.path == path)?;
            tree.decoration(ix, cx).badge.map(|b| b.letter)
        })
    }

    /// The paths in the window's git status, if it has one and it isn't
    /// loading for the first time.
    fn git_paths(&mut self) -> Option<Vec<String>> {
        self.frame(|window, cx| {
            let git = GitModel::for_window(window, cx);
            let git = git.read(cx);
            let root = git.roots().first()?;
            if git.is_loading(root.root) {
                return None;
            }
            let status = root.status.as_ref()?;
            Some(status.entries.iter().map(|e| e.path.clone()).collect())
        })
    }

    fn switch_to(&mut self, id: &WorkspaceId) {
        let workspaces = self.workspaces();
        let id = id.clone();
        self.cx
            .update(|cx| workspaces.update(cx, |w, cx| w.switch_to(id, cx)));
    }

    /// The names of the tree's rows.
    fn rows(&mut self) -> Vec<String> {
        let shell = self.shell.clone();
        self.frame(|_, cx| {
            shell
                .read(cx)
                .sidebar_pane("files")
                .and_then(|view| view.downcast::<FileTree>().ok())
                .map(|t| {
                    t.read(cx)
                        .rows()
                        .iter()
                        .map(|r| r.name.to_string())
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    fn shown(&mut self, id: Option<&WorkspaceId>) -> Shown {
        let shell = self.shell.clone();
        let current = self.current();
        let is_it = current.is_some() && id.is_none_or(|id| current.as_ref() == Some(id));
        let (rows, git, listed, loaded) = self.frame(|window, cx| {
            let tree = shell
                .read(cx)
                .sidebar_pane("files")
                .and_then(|view| view.downcast::<FileTree>().ok());
            let rows = tree.as_ref().is_some_and(|t| !t.read(cx).rows().is_empty());
            let listed = tree.is_some_and(|t| !t.read(cx).is_listing());
            let git = GitModel::for_window(window, cx);
            let git = git.read(cx);
            let loaded = !git.is_loading_status();
            let git = git.workspace().map(|w| &w.id) == current.as_ref()
                && !git.roots().is_empty()
                && git.roots().iter().all(|r| !git.is_loading(r.root));
            (rows, git, listed, loaded)
        });
        Shown {
            current: is_it,
            rows: is_it && rows,
            git: is_it && git,
            listed: is_it && rows && listed,
            loaded: is_it && git && loaded,
        }
    }

    /// Poll until the window shows workspace `id` (any, without one) with
    /// rows and git status, both fresh, and print when each part first
    /// showed, from `started`.
    fn time_until_shown(&mut self, what: &str, id: Option<&WorkspaceId>, started: Instant) {
        let mut first: [Option<Duration>; 5] = [None; 5];
        loop {
            self.cx.run_until_parked();
            let shown = self.shown(id);
            let parts = [
                shown.current,
                shown.rows,
                shown.git,
                shown.listed,
                shown.loaded,
            ];
            for (slot, on) in first.iter_mut().zip(parts) {
                if on && slot.is_none() {
                    *slot = Some(started.elapsed());
                }
            }
            if first.iter().all(Option::is_some) {
                break;
            }
            assert!(
                started.elapsed() < TIMEOUT * 6,
                "{what}: timed out, shown {shown:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let ms = |d: Option<Duration>| d.map_or(0., |d| d.as_secs_f64() * 1000.);
        println!(
            "LOAD {what}: current {:.0} ms, tree rows {:.0} ms, git status {:.0} ms \
             (listed again {:.0} ms, status loaded again {:.0} ms)",
            ms(first[0]),
            ms(first[1]),
            ms(first[2]),
            ms(first[3]),
            ms(first[4]),
        );
    }
}

/// The daemon's workspace and git services, served with an `fs/changes`
/// that waits for [`GatedDaemon::open_gate`] before the service starts
/// watching, as when a large tree keeps the watcher's set-up busy, and an
/// `fs/list` and `git/status` that wait while [`GatedDaemon::hold`] holds
/// them.
struct GatedDaemon {
    _runtime: Runtime,
    paths: DaemonPaths,
    gate: watch::Sender<bool>,
    /// `fs/changes` subscriptions answered.
    answered: Arc<AtomicUsize>,
    /// Whether `fs/list` and `git/status` wait.
    held: watch::Sender<bool>,
    /// `fs/list` and `git/status` calls waiting while held.
    waiting: Arc<AtomicUsize>,
}

/// Wait while `held` holds, counting the wait in `waiting`.
async fn unless_held(mut held: watch::Receiver<bool>, waiting: Arc<AtomicUsize>) {
    if *held.borrow_and_update() {
        waiting.fetch_add(1, Ordering::SeqCst);
        let _ = held.wait_for(|held| !*held).await;
        waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

impl GatedDaemon {
    fn start(dir: &Path) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let paths = DaemonPaths::at(dir.join("run"));
        let data = DataDirs::at(dir.join("data"));
        std::fs::create_dir_all(data.root()).unwrap();
        let entered = runtime.enter();
        let svc = Arc::new(WorkspaceService::open(data).unwrap());
        let gate = watch::channel(false).0;
        let answered = Arc::new(AtomicUsize::new(0));
        let s = Arc::clone(&svc);
        let router = Router::new().method::<wsm::Open, _, _>(move |_, p| {
            let s = Arc::clone(&s);
            async move { s.open_workspace(p).await }
        });
        let s = Arc::clone(&svc);
        let router = router.method::<wsm::List, _, _>(move |_, ()| {
            let s = Arc::clone(&s);
            async move { s.list().await }
        });
        let s = Arc::clone(&svc);
        let router = router.method::<wsm::GetState, _, _>(move |_, p| {
            let s = Arc::clone(&s);
            async move { s.get_state(p).await }
        });
        let held = watch::channel(false).0;
        let waiting = Arc::new(AtomicUsize::new(0));
        let (s, h, w) = (Arc::clone(&svc), held.subscribe(), Arc::clone(&waiting));
        let router = router.method::<fsm::ListDir, _, _>(move |_, p| {
            let (s, h, w) = (Arc::clone(&s), h.clone(), Arc::clone(&w));
            async move {
                unless_held(h, w).await;
                s.list_dir(p).await
            }
        });
        let mods = Registries::new();
        coqo_git::register(&mods, coqo_git::GitOptions::default()).unwrap();
        let git = GitService::new(Arc::clone(&svc), mods);
        let (g, h, w) = (Arc::clone(&git), held.subscribe(), Arc::clone(&waiting));
        let router = router.method::<gm::Status, _, _>(move |_, p| {
            let (g, h, w) = (Arc::clone(&g), h.clone(), Arc::clone(&w));
            async move {
                unless_held(h, w).await;
                g.status(p).await
            }
        });
        let g = Arc::clone(&git);
        let router = router.method::<gm::Branches, _, _>(move |_, p| {
            let g = Arc::clone(&g);
            async move { g.branches(p).await }
        });
        let g = Arc::clone(&git);
        let router = router.method::<gm::StashList, _, _>(move |_, p| {
            let g = Arc::clone(&g);
            async move { g.stash_list(p).await }
        });
        let g = Arc::clone(&git);
        let router = router.topic::<gm::Changes, _, _>(move |_, p, since| {
            let g = Arc::clone(&g);
            async move { g.changes(p, since).await }
        });
        let s = Arc::clone(&svc);
        let router = router.topic::<wsm::Events, _, _>(move |_, p, since| {
            let s = Arc::clone(&s);
            async move { s.events(p, since).await }
        });
        let (s, open, count) = (Arc::clone(&svc), gate.subscribe(), Arc::clone(&answered));
        let router = router.topic::<fsm::Changes, _, _>(move |_, p, since| {
            let (s, mut open, count) = (Arc::clone(&s), open.clone(), Arc::clone(&count));
            async move {
                let _ = open.wait_for(|open| *open).await;
                let feed = s.fs_changes(p, since).await;
                count.fetch_add(1, Ordering::SeqCst);
                feed
            }
        });
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        RuntimeDir::create(paths.runtime_dir()).unwrap();
        let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
        runtime.spawn(coqo_protocol::unix::serve_unix(server, listener));
        drop(entered);
        Self {
            _runtime: runtime,
            paths,
            gate,
            answered,
            held,
            waiting,
        }
    }

    fn open_gate(&self) {
        self.gate.send_replace(true);
    }

    /// Hold (or, with `false`, answer) `fs/list` and `git/status`.
    fn hold(&self, held: bool) {
        self.held.send_replace(held);
    }

    /// How many `fs/list` and `git/status` calls wait.
    fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }
}

#[test]
fn shows_the_tree_before_the_daemon_watches_it() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("large-repo");
    write(&project, "a.txt", "a\n");
    let project = project.canonicalize().unwrap();
    let daemon = GatedDaemon::start(tmp.path());
    let mut ui = open_ui(&daemon.paths, Some(project.clone()));

    // The tree shows while the daemon has not answered `fs/changes`.
    ui.wait_until(|ui| assert_eq!(ui.rows(), ["a.txt"]));
    assert_eq!(daemon.answered.load(Ordering::SeqCst), 0);
    assert!(!ui.is_watching());

    // A file made before the watch is up is in no batch: the tree lists
    // again once the daemon watches.
    write(&project, "b.txt", "b\n");
    daemon.open_gate();
    ui.wait_until(|ui| {
        assert!(ui.is_watching());
        assert_eq!(ui.rows(), ["a.txt", "b.txt"]);
    });
    assert_eq!(daemon.answered.load(Ordering::SeqCst), 1);

    // From then on, it follows the watcher.
    write(&project, "c.txt", "c\n");
    ui.wait_until(|ui| assert_eq!(ui.rows(), ["a.txt", "b.txt", "c.txt"]));
    drop(ui);
    drop(daemon);
}

#[test]
fn switching_back_shows_the_kept_tree_and_git_status() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::init(&tmp.path().join("shop"));
    repo.write("src/a.rs", "fn a() {}\n");
    repo.commit_all("first");
    repo.write("src/a.rs", "fn a() { 1 }\n");
    let shop = repo.path().canonicalize().unwrap();
    let notes = tmp.path().join("notes");
    write(&notes, "b.txt", "b\n");
    let notes = notes.canonicalize().unwrap();
    let daemon = GatedDaemon::start(tmp.path());
    daemon.open_gate();
    let mut ui = open_ui(&daemon.paths, Some(shop.clone()));

    // The shop, with `src` expanded and its change's letter.
    ui.wait_until(|ui| assert_eq!(ui.rows(), [".git", "src"]));
    let shop_id = ui.current().unwrap();
    ui.toggle("src");
    ui.wait_until(|ui| {
        assert_eq!(ui.rows(), [".git", "src", "a.rs"]);
        assert_eq!(ui.letter("src/a.rs"), Some('M'));
        assert!(ui.is_watching());
    });

    // Switch to the notes.
    let workspaces = ui.workspaces();
    ui.cx
        .update(|cx| workspaces.update(cx, |w, cx| w.open_path(notes, cx)));
    ui.wait_until(|ui| {
        assert_ne!(ui.current(), Some(shop_id.clone()));
        assert_eq!(ui.rows(), ["b.txt"]);
        assert_eq!(ui.git_paths(), None);
    });

    // The daemon holds every listing and status from now on, and a file
    // turns up in the shop while it is not shown.
    daemon.hold(true);
    repo.write("src/b.rs", "fn b() {}\n");

    // Switching back shows the shop as it was, expanded, with its status,
    // without a listing or a status answered.
    ui.switch_to(&shop_id);
    ui.wait_until(|ui| assert_eq!(ui.current(), Some(shop_id.clone())));
    assert_eq!(ui.rows(), [".git", "src", "a.rs"]);
    assert_eq!(ui.letter("src/a.rs"), Some('M'));
    assert_eq!(ui.git_paths(), Some(vec!["src/a.rs".to_owned()]));
    // It asked again behind them.
    ui.wait_until(|_| assert!(daemon.waiting() >= 2, "{}", daemon.waiting()));

    // Once answered, the tree and the status catch up.
    daemon.hold(false);
    ui.wait_until(|ui| {
        assert_eq!(ui.rows(), [".git", "src", "a.rs", "b.rs"]);
        assert_eq!(ui.letter("src/b.rs"), Some('?'));
        assert_eq!(ui.letter("src/a.rs"), Some('M'));
    });
    drop(ui);
    drop(daemon);
}

fn open_in_daemon(daemon: &TestDaemon, path: &Path) -> WorkspaceId {
    let path = path.to_string_lossy().into_owned();
    daemon.with_client(async move |client| {
        client
            .request::<wsm::Open>(OpenParams {
                path: Some(path),
                ..OpenParams::default()
            })
            .await
            .unwrap()
            .id
    })
}

#[test]
#[ignore = "a measurement: needs COQO_PERF_PROJECT, run in release"]
fn measure_workspace_load() {
    let Some(project) = std::env::var_os("COQO_PERF_PROJECT").map(PathBuf::from) else {
        println!("skipped: set COQO_PERF_PROJECT to a project to measure");
        return;
    };
    let project = project.canonicalize().unwrap();
    let small = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut daemon = TestDaemon::start(tmp.path().join("run"), tmp.path().join("data"));

    // 1. Open a folder the daemon has never seen.
    let started = Instant::now();
    let mut ui = open_ui(&daemon.paths, Some(project.clone()));
    ui.time_until_shown("open a new folder", None, started);
    let large = ui.current().unwrap();
    drop(ui);

    // 2. Relaunch the UI; the daemon still runs, the workspace is open.
    let started = Instant::now();
    let mut ui = open_ui(&daemon.paths, None);
    ui.time_until_shown("relaunch, daemon running", Some(&large), started);
    drop(ui);

    // 3. Relaunch both: the daemon restores the workspace cold.
    daemon.stop();
    daemon.serve();
    let started = Instant::now();
    let mut ui = open_ui(&daemon.paths, None);
    ui.time_until_shown("relaunch, daemon restarted", Some(&large), started);

    // 4. Switch in the rail to a small workspace and back.
    let other = open_in_daemon(&daemon, &small);
    for (what, id) in [
        ("switch to a small workspace (first time)", &other),
        ("switch back to the large workspace", &large),
        ("switch to the small workspace again", &other),
        ("switch back to the large workspace again", &large),
    ] {
        let workspaces = ui.workspaces();
        let started = Instant::now();
        let to = id.clone();
        ui.cx
            .update(|cx| workspaces.update(cx, |w, cx| w.switch_to(to, cx)));
        ui.time_until_shown(what, Some(id), started);
    }
}

/// Round trips, in ms: how many, the median, the 90th percentile and the
/// slowest.
fn summary(what: &str, mut ms: Vec<f64>) {
    if ms.is_empty() {
        println!("{what}: no samples");
        return;
    }
    ms.sort_by(f64::total_cmp);
    let at = |q: f64| ms[((ms.len() - 1) as f64 * q).round() as usize];
    println!(
        "{what}: n {}, median {:.0} ms, p90 {:.0} ms, max {:.0} ms",
        ms.len(),
        at(0.5),
        at(0.9),
        ms[ms.len() - 1],
    );
}

/// How slow `git/status` and `fs/list` get while a daemon that has never
/// seen the project builds its first file and symbol index (#649), and
/// once the index is built. The symbol index is built while
/// `symbols/search` says `indexing`.
#[test]
#[ignore = "a measurement: needs COQO_PERF_PROJECT, run in release"]
fn measure_round_trips_during_first_index_build() {
    let Some(project) = std::env::var_os("COQO_PERF_PROJECT").map(PathBuf::from) else {
        println!("skipped: set COQO_PERF_PROJECT to a project to measure");
        return;
    };
    let project = project.canonicalize().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let daemon = TestDaemon::start(tmp.path().join("run"), tmp.path().join("data"));
    let path = project.to_string_lossy().into_owned();
    daemon.with_client(async move |client| {
        let started = Instant::now();
        let info = client
            .request::<wsm::Open>(OpenParams {
                path: Some(path),
                ..OpenParams::default()
            })
            .await
            .unwrap();
        let (workspace, root) = (info.id.clone(), info.roots[0].id);
        let building = std::sync::atomic::AtomicBool::new(true);
        let built = async {
            loop {
                let result = client
                    .request::<sm::Search>(sm::SearchParams {
                        workspace: workspace.clone(),
                        query: "main".into(),
                        kinds: None,
                        path: None,
                        limit: Some(1),
                    })
                    .await
                    .unwrap();
                if !result.indexing {
                    building.store(false, Ordering::SeqCst);
                    println!(
                        "symbol index built in {:.1} s: {} files, {} definitions",
                        started.elapsed().as_secs_f64(),
                        result.files,
                        result.indexed,
                    );
                    return;
                }
                if started.elapsed() > Duration::from_secs(600) {
                    building.store(false, Ordering::SeqCst);
                    println!("the symbol index was still building after 600 s");
                    return;
                }
            }
        };
        let sample = |stop: Option<usize>| {
            let (workspace, building) = (workspace.clone(), &building);
            let client = &client;
            async move {
                let (mut git, mut list) = (Vec::new(), Vec::new());
                while stop.map_or(building.load(Ordering::SeqCst), |n| git.len() < n) {
                    let t = Instant::now();
                    client
                        .request::<gm::Status>(gm::StatusParams {
                            workspace: workspace.clone(),
                            root,
                            collapse_untracked: true,
                        })
                        .await
                        .unwrap();
                    git.push(t.elapsed().as_secs_f64() * 1000.);
                    let t = Instant::now();
                    client
                        .request::<fsm::ListDir>(fsm::PathParams {
                            workspace: workspace.clone(),
                            root,
                            path: String::new(),
                        })
                        .await
                        .unwrap();
                    list.push(t.elapsed().as_secs_f64() * 1000.);
                }
                (git, list)
            }
        };
        let ((), (git, list)) = futures_util::future::join(built, sample(None)).await;
        summary("git/status while the first index builds", git);
        summary("fs/list while the first index builds", list);
        let (git, list) = sample(Some(20)).await;
        summary("git/status once built", git);
        summary("fs/list once built", list);
    });
}
