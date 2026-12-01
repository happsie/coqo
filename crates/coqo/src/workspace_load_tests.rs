// SPDX-License-Identifier: Apache-2.0

//! How fast a workspace shows (issue #608).
//!
//! `shows_the_tree_before_the_daemon_watches_it` guards the fast path: the
//! window shows the workspace and its tree while the daemon is still
//! setting up its watch (a walk of the whole tree, up to seconds on a large
//! repository), and lists again once the watch is up, so a file made in
//! between still shows.
//!
//! `measure_workspace_load`, against a real `coqod` served in-process,
//! times opening a folder, relaunching the UI on a running daemon,
//! relaunching both (the daemon restores the workspace cold), and switching
//! in the rail. It is a measurement, not a test: it opens the project
//! `COQO_PERF_PROJECT` names and prints, per scenario, when the workspace
//! became current, when the tree showed its first rows, and when git status
//! arrived. Run it in release, alone, with `COQO_TIMING=1` for the round
//! trip of every request:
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
use coqo_protocol::{
    Router, Server, ServerConfig,
    methods::{
        fs as fsm,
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
use coqod::workspace::WorkspaceService;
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
        let (rows, git) = self.frame(|window, cx| {
            let tree = shell
                .read(cx)
                .sidebar_pane("files")
                .and_then(|view| view.downcast::<FileTree>().ok());
            let rows = tree.is_some_and(|t| !t.read(cx).rows().is_empty());
            let git = GitModel::for_window(window, cx);
            let git = git.read(cx);
            let git = git.workspace().map(|w| &w.id) == current.as_ref()
                && !git.roots().is_empty()
                && git.roots().iter().all(|r| !git.is_loading(r.root));
            (rows, git)
        });
        Shown {
            current: is_it,
            rows: is_it && rows,
            git: is_it && git,
        }
    }

    /// Poll until the window shows workspace `id` (any, without one) with
    /// rows and git status, and print when each part first showed, from
    /// `started`.
    fn time_until_shown(&mut self, what: &str, id: Option<&WorkspaceId>, started: Instant) {
        let mut first: [Option<Duration>; 3] = [None; 3];
        loop {
            self.cx.run_until_parked();
            let shown = self.shown(id);
            for (slot, on) in first.iter_mut().zip([shown.current, shown.rows, shown.git]) {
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
            "LOAD {what}: current {:.0} ms, tree rows {:.0} ms, git status {:.0} ms",
            ms(first[0]),
            ms(first[1]),
            ms(first[2]),
        );
    }
}

/// The daemon's workspace service, served with an `fs/changes` that waits
/// for [`GatedDaemon::open_gate`] before the service starts watching, as
/// when a large tree keeps the watcher's set-up busy.
struct GatedDaemon {
    _runtime: Runtime,
    paths: DaemonPaths,
    gate: watch::Sender<bool>,
    /// `fs/changes` subscriptions answered.
    answered: Arc<AtomicUsize>,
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
        let s = Arc::clone(&svc);
        let router = router.method::<fsm::ListDir, _, _>(move |_, p| {
            let s = Arc::clone(&s);
            async move { s.list_dir(p).await }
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
        }
    }

    fn open_gate(&self) {
        self.gate.send_replace(true);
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
