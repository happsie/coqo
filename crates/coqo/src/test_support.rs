// SPDX-License-Identifier: Apache-2.0

//! A real `coqod` served in-process on a temporary socket and data
//! directory, for the UI tests.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use coqo_agents::{
    ManagerOptions, SessionManager, SessionStore, StaticProviders, testing::ScriptedProvider,
};
use coqo_client::{DaemonPaths, RuntimeDir, connect};
use coqo_kernel::contrib::{AgentProviderInfo, AgentProviderKind};
use coqo_protocol::{
    Client, ClientConfig, Router, Server, ServerConfig,
    daemon::{Shutdown, ShutdownParams},
};
use coqo_storage::{DataDirs, GlobalDb, NewEvent, Retention, Timestamp};
use coqod::IdlePolicy;
use tempfile::TempDir;
use tokio::{runtime::Runtime, task::JoinHandle};
use tokio_util::sync::CancellationToken;

/// How long tests wait for the daemon.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Wait until `check` passes, and return what it returns.
///
/// `check` asserts the very state the test goes on to rely on, with
/// `assert_eq!`, `assert!` or `expect`, and only reads it. Until it stops
/// panicking, `settle` runs (run the executor until parked, render a frame)
/// and `check` is tried again. Once [`TIMEOUT`] has passed, `check` runs one
/// last time with its panic let through, so a timeout fails with the
/// assertion's own message: what was expected, and what the state was.
///
/// Prefer it to a `wait_for(.., |ui| condition)` followed by assertions on
/// related state: those assertions can run before that state caught up
/// (docs/testing.md).
pub fn wait_until<S, R>(
    state: &mut S,
    settle: impl FnMut(&mut S),
    check: impl FnMut(&mut S) -> R,
) -> R {
    wait_until_within(TIMEOUT, state, settle, check)
}

fn wait_until_within<S, R>(
    timeout: Duration,
    state: &mut S,
    mut settle: impl FnMut(&mut S),
    mut check: impl FnMut(&mut S) -> R,
) -> R {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        settle(state);
        if std::time::Instant::now() >= deadline {
            eprintln!("wait_until: still failing after {timeout:?}");
            return check(state);
        }
        let attempt =
            quietly(|| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(state))));
        if let Ok(value) = attempt {
            return value;
        }
        // Polling, not synchronisation: the daemon runs on real threads.
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Run `f` with this thread's panic messages silenced, so [`wait_until`]'s
/// failed attempts don't fill the test's output. Other threads still report
/// theirs.
fn quietly<R>(f: impl FnOnce() -> R) -> R {
    use std::cell::Cell;
    thread_local! {
        static QUIET: Cell<bool> = const { Cell::new(false) };
    }
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !QUIET.with(Cell::get) {
                report(info);
            }
        }));
    });
    QUIET.with(|quiet| quiet.set(true));
    let result = f();
    QUIET.with(|quiet| quiet.set(false));
    result
}

/// A `coqod` served on a background runtime.
pub struct TestDaemon {
    pub runtime: Runtime,
    pub paths: DaemonPaths,
    pub data: PathBuf,
    serving: Arc<Mutex<Option<JoinHandle<()>>>>,
    /// How many daemons [`Self::starter`] started.
    starts: Arc<AtomicUsize>,
    /// Where `mods/search` finds GitHub's API (a fake on loopback).
    github_api: Option<String>,
}

impl TestDaemon {
    pub fn start(run: PathBuf, data: PathBuf) -> Self {
        Self::start_with_github(run, data, None)
    }

    /// [`Self::start`], with `mods/search` asking `github_api` (the base
    /// URL of a fake GitHub on 127.0.0.1) instead of github.com.
    pub fn start_with_github(run: PathBuf, data: PathBuf, github_api: Option<String>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let mut daemon = Self {
            runtime,
            paths: DaemonPaths::at(run),
            data,
            serving: Arc::default(),
            starts: Arc::default(),
            github_api,
        };
        daemon.serve();
        daemon
    }

    pub fn serve(&mut self) {
        Self::serve_in(
            self.runtime.handle().clone(),
            self.paths.clone(),
            self.data.clone(),
            self.serving.clone(),
            self.github_api.clone(),
        );
    }

    fn serve_in(
        runtime: tokio::runtime::Handle,
        paths: DaemonPaths,
        data: PathBuf,
        serving: Arc<Mutex<Option<JoinHandle<()>>>>,
        github_api: Option<String>,
    ) {
        let (trash, config) = (data.with_file_name("trash"), data.with_file_name("config"));
        let data = DataDirs::at(&data);
        // Never the user's trash.
        let trash = coqod::workspace::Trash::Folder(trash);
        // Binding needs the runtime's reactor.
        let _entered = runtime.enter();
        let lock = coqod::daemon::acquire(&paths).unwrap();
        let listener = coqod::daemon::bind(&paths).unwrap();
        let policy = IdlePolicy {
            stop_services_after: None,
            exit_after: None,
        };
        // A crashing mod reaches `crashed` in milliseconds, not a minute.
        let mut mod_host = coqod::mods::HostConfig {
            github_api,
            ..coqod::mods::HostConfig::default()
        };
        mod_host.restart.backoff = coqo_kernel::Backoff {
            initial: Duration::from_millis(1),
            max: Duration::from_millis(4),
            multiplier: 2,
        };
        let handle = runtime.spawn(async move {
            coqod::daemon::serve_with_mod_host(
                paths, data, policy, lock, listener, trash, config, mod_host,
            )
            .await
            .unwrap();
        });
        *serving.lock().unwrap() = Some(handle);
    }

    /// What the UI runs, with `DaemonConfig::start`, where it would spawn
    /// `coqod`: wait for the daemon that was asked to exit, then serve a new
    /// one on the same socket and data.
    pub fn starter(&self) -> crate::daemon::Starter {
        let runtime = self.runtime.handle().clone();
        let (paths, data) = (self.paths.clone(), self.data.clone());
        let serving = self.serving.clone();
        let starts = self.starts.clone();
        let github_api = self.github_api.clone();
        crate::daemon::Starter::new(move || {
            let (runtime, paths, data, serving, github_api) = (
                runtime.clone(),
                paths.clone(),
                data.clone(),
                serving.clone(),
                github_api.clone(),
            );
            starts.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let old = serving.lock().unwrap().take();
                if let Some(old) = old {
                    old.await.unwrap();
                }
                Self::serve_in(runtime, paths, data, serving, github_api);
            })
        })
    }

    /// How many daemons the UI started through [`Self::starter`].
    pub fn starts(&self) -> usize {
        self.starts.load(Ordering::SeqCst)
    }

    /// Whether a daemon is being served.
    pub fn is_serving(&self) -> bool {
        self.serving.lock().unwrap().is_some()
    }

    /// The daemon's config directory (`settings.toml`): a folder next to the
    /// data.
    pub fn config_dir(&self) -> PathBuf {
        self.data.with_file_name("config")
    }

    /// Where `fs/delete` puts deleted entries: a folder next to the data.
    pub fn trash(&self) -> PathBuf {
        self.data.with_file_name("trash")
    }

    /// `daemon/shutdown`, and wait until it stopped.
    pub fn stop(&mut self) {
        let paths = self.paths.clone();
        let serving = self.serving.lock().unwrap().take().expect("serving");
        self.runtime.block_on(async move {
            let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
                .await
                .unwrap();
            client
                .request::<Shutdown>(ShutdownParams { force: true })
                .await
                .unwrap();
            serving.await.unwrap();
        });
    }

    /// Run `f` with a client of its own (another UI, the CLI).
    pub fn with_client<R>(&self, f: impl AsyncFnOnce(Client) -> R) -> R {
        let paths = self.paths.clone();
        self.runtime.block_on(async move {
            let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
                .await
                .unwrap();
            f(client).await
        })
    }

    /// While stopped: append `count` events after everything a client has
    /// seen, then let retention delete every event, so resuming from any
    /// earlier `seq` is a `RESUME_GAP`.
    pub fn prune_event_log(&self, count: usize) {
        assert!(!self.is_serving(), "stop the daemon first");
        let db = GlobalDb::open(&DataDirs::at(&self.data)).unwrap();
        let log = db.events();
        for _ in 0..count {
            log.append(&NewEvent {
                workspace: None,
                kind: "test.filler",
                payload: b"{}",
            })
            .unwrap();
        }
        let keep_none = Retention {
            max_events: Some(0),
            max_age: None,
        };
        log.prune(&keep_none, Timestamp::now()).unwrap();
        assert!(log.is_empty().unwrap());
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(serving) = self.serving.lock().unwrap().take() {
            serving.abort();
        }
    }
}

/// The daemon's workspace service and session manager, served on a socket,
/// with scripted agents as the providers (no language servers, buffers or
/// terminals).
pub struct ScriptedDaemon {
    pub runtime: Runtime,
    pub paths: DaemonPaths,
}

impl ScriptedDaemon {
    /// Serve `providers`, as `(id, name, agent)`, with state under `dir`.
    #[allow(dead_code)]
    pub fn start(dir: &Path, providers: &[(&str, &str, &ScriptedProvider)]) -> Self {
        Self::start_with(dir, providers, |router| router)
    }

    /// [`Self::start`], with more methods: `extra` adds them to the router
    /// (a scripted `symbols/search`, say).
    pub fn start_with(
        dir: &Path,
        providers: &[(&str, &str, &ScriptedProvider)],
        extra: impl FnOnce(Router) -> Router,
    ) -> Self {
        Self::start_inner(dir, providers, false, extra)
    }

    /// [`Self::start`], with the Home workspace the real daemon makes at
    /// start-up (ADR 0057), in `<dir>/home`.
    pub fn start_with_home(dir: &Path, providers: &[(&str, &str, &ScriptedProvider)]) -> Self {
        Self::start_inner(dir, providers, true, |router| router)
    }

    fn start_inner(
        dir: &Path,
        providers: &[(&str, &str, &ScriptedProvider)],
        home: bool,
        extra: impl FnOnce(Router) -> Router,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let paths = DaemonPaths::at(dir.join("run"));
        let data = DataDirs::at(dir.join("data"));
        std::fs::create_dir_all(data.root()).unwrap();
        let entered = runtime.enter();
        let mut registry = StaticProviders::new();
        for (id, name, provider) in providers {
            let info = AgentProviderInfo {
                id: id.parse().unwrap(),
                name: (*name).into(),
                kind: AgentProviderKind::Acp,
                description: None,
            };
            registry = registry.with(info, Arc::new((*provider).clone()));
        }
        let store = SessionStore::open(&data.global_db()).unwrap();
        let manager =
            SessionManager::open(store, Arc::new(registry), ManagerOptions::default()).unwrap();
        let workspaces = Arc::new(coqod::workspace::WorkspaceService::open(data).unwrap());
        if home {
            workspaces.ensure_home(&dir.join("home")).unwrap();
        }
        let router = coqod::workspace::register(Router::new(), workspaces);
        let router = extra(coqo_agents::rpc::register(router, manager));
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        RuntimeDir::create(paths.runtime_dir()).unwrap();
        let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
        runtime.spawn(coqo_protocol::unix::serve_unix(server, listener));
        drop(entered);
        Self { runtime, paths }
    }

    /// Run `f` with a client of its own (another UI, the CLI).
    pub fn with_client<R>(&self, f: impl AsyncFnOnce(Client) -> R) -> R {
        let paths = self.paths.clone();
        self.runtime.block_on(async move {
            let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
                .await
                .unwrap();
            f(client).await
        })
    }
}

/// A project folder and a daemon.
pub struct Fixture {
    pub tmp: TempDir,
    pub project: PathBuf,
    pub daemon: TestDaemon,
}

/// Maven as installed by Coqo in the daemon's data folder `data`, so a
/// Maven project's server (the mock Kotlin server of the codenav and
/// problems tests, on a `pom.xml` project) starts without Coqo installing
/// Maven first. Without it, on a machine with no `mvn` on `PATH`, every
/// such test downloaded Maven from the internet before its server could
/// start, and timed out when the download was slow or there was no
/// network (#907). Tests never use the network. A folder with the runtime's
/// marker is all the daemon looks for; nothing in these tests runs `mvn`.
fn install_maven(data: &Path) {
    use coqo_lsp_client::{lang::jdk, runtimes};
    let version = runtimes::name_dir(data, jdk::MAVEN).join(jdk::MAVEN_VERSION);
    let home = format!("apache-maven-{}", jdk::MAVEN_VERSION);
    std::fs::create_dir_all(version.join(&home).join("bin")).unwrap();
    runtimes::write_marker(
        &version,
        &runtimes::Marker {
            release: jdk::MAVEN_VERSION.to_owned(),
            home,
        },
    )
    .unwrap();
    assert!(
        jdk::managed_maven(Some(data)).is_some(),
        "the daemon finds the Maven installed for the tests"
    );
}

/// Write `contents` to `root/path`, creating folders.
pub fn write(root: &Path, path: &str, contents: impl AsRef<[u8]>) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_user_settings(None)
    }

    /// With the daemon's user `settings.toml` as `settings`, read at start.
    pub fn with_user_settings(settings: Option<&str>) -> Self {
        Self::with_options(settings, None)
    }

    /// With the daemon's `mods/search` asking the fake GitHub at
    /// `github_api` (its base URL, on 127.0.0.1).
    pub fn with_github_api(github_api: &str) -> Self {
        Self::with_options(None, Some(github_api.to_owned()))
    }

    fn with_options(settings: Option<&str>, github_api: Option<String>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("demo-project");
        write(&project, ".gitignore", "target/\n");
        write(&project, "README.md", "# Demo\n");
        write(
            &project,
            "src/main.rs",
            "fn main() {\n\tprintln!(\"hi\");\n}\n",
        );
        write(&project, "src/lib.rs", "pub fn f() {}\n");
        write(&project, "target/out.txt", "build output\n");
        write(
            &project,
            "logo.png",
            [0x89, b'P', b'N', b'G', 0x00, 0xff, 0xfe, 0x00],
        );
        if let Some(text) = settings {
            let config = tmp.path().join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("settings.toml"), text).unwrap();
        }
        let data = tmp.path().join("data");
        install_maven(&data);
        let daemon = TestDaemon::start_with_github(tmp.path().join("run"), data, github_api);
        Self {
            tmp,
            project,
            daemon,
        }
    }

    /// Another project folder, `name`, with a `README.md`.
    pub fn folder(&self, name: &str) -> PathBuf {
        let path = self.tmp.path().join(name);
        write(&path, "README.md", format!("# {name}\n"));
        path
    }
}

/// The services of an [`AgentDaemon`] that [`AgentDaemon::with_routes`]
/// adds routes over.
pub struct AgentServices {
    pub workspaces: Arc<coqod::workspace::WorkspaceService>,
    pub walkthroughs: Arc<coqod::walkthroughs::WalkthroughService>,
    /// The review threads (with the git mod): the AI review's (#110).
    pub threads: Option<Arc<coqod::threads::ThreadService>>,
    /// The git service (with the git mod): opening a pull request's (#756).
    pub git: Option<Arc<coqod::git::GitService>>,
}

type ExtraRoutes<'a> = Box<dyn FnOnce(Router, &AgentServices) -> Router + 'a>;

/// The daemon's workspace, session, buffer, question, walkthrough and alert
/// services on a socket, with a scripted agent as the provider "fake".
pub struct AgentDaemon {
    pub runtime: Runtime,
    pub paths: DaemonPaths,
    _stop: CancellationToken,
}

impl AgentDaemon {
    /// Serve `provider` as the "fake" agent, with state under `dir`.
    pub fn start(dir: &Path, provider: &ScriptedProvider) -> Self {
        Self::serve(dir, provider, false)
    }

    /// [`Self::start`], plus the git mod and the review threads
    /// (`git/*`, `threads/*`, `review/*`), for sending a review (#95); the
    /// walkthroughs' coverage is checked with it too (#264).
    pub fn with_review(dir: &Path, provider: &ScriptedProvider) -> Self {
        Self::serve(dir, provider, true)
    }

    /// [`Self::with_review`], plus the routes `extra` adds over the
    /// daemon's services (the PR walkthrough's, #109).
    pub fn with_routes(
        dir: &Path,
        provider: &ScriptedProvider,
        extra: impl FnOnce(Router, &AgentServices) -> Router,
    ) -> Self {
        Self::serve_with(dir, provider, true, Some(Box::new(extra)), false)
    }

    /// [`Self::start`], with a daemon that refuses every change to alerts
    /// (mark read, dismiss, settings) but still lists them and feeds their
    /// changes.
    pub fn refusing_alert_edits(dir: &Path, provider: &ScriptedProvider) -> Self {
        Self::serve_with(dir, provider, false, None, true)
    }

    fn serve(dir: &Path, provider: &ScriptedProvider, review: bool) -> Self {
        Self::serve_with(dir, provider, review, None, false)
    }

    fn serve_with(
        dir: &Path,
        provider: &ScriptedProvider,
        review: bool,
        extra: Option<ExtraRoutes<'_>>,
        refuse_alert_edits: bool,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let paths = DaemonPaths::at(dir.join("run"));
        let data = DataDirs::at(dir.join("data"));
        std::fs::create_dir_all(data.root()).unwrap();
        let stop = CancellationToken::new();
        let entered = runtime.enter();
        let registry = StaticProviders::new().with(
            AgentProviderInfo {
                id: "fake".parse().unwrap(),
                name: "Fake agent".into(),
                kind: AgentProviderKind::Acp,
                description: None,
            },
            Arc::new(provider.clone()),
        );
        let db = data.global_db();
        let store = SessionStore::open(&db).unwrap();
        // Who changed which file (#286), from the sessions' tool calls.
        let (signals, signal_rx) = coqod::provenance::channel();
        let options = ManagerOptions {
            observer: Some(signals.observer()),
            ..ManagerOptions::default()
        };
        let manager = SessionManager::open(store, Arc::new(registry), options).unwrap();
        let workspaces = Arc::new(coqod::workspace::WorkspaceService::open(data.clone()).unwrap());
        let graph_data = data.clone();
        let buffers = coqod::buffers::BufferService::new(
            Arc::clone(&workspaces),
            data,
            coqod::buffers::BufferConfig::default(),
        );
        let questions = coqod::questions::QuestionService::open(
            &db,
            Arc::clone(&workspaces),
            Arc::clone(&buffers),
            Some(manager.clone()),
        )
        .unwrap();
        // Skeletons (#274) and their review (#278).
        let skeletons = coqod::skeletons::SkeletonService::open(
            &db,
            Arc::clone(&workspaces),
            Some(manager.clone()),
            Some(Arc::clone(&questions)),
        )
        .unwrap();
        skeletons.on_resolved(coqod::skeletons::Approver::new(Some(manager.clone())));
        // The code graph a skeleton's boxes are checked against (ADR 0064).
        {
            let registries = coqo_kernel::Registries::new();
            coqo_git::register(&registries, coqo_git::GitOptions::default()).unwrap();
            let graph_git = coqod::git::GitService::new(Arc::clone(&workspaces), registries);
            let symbols = coqod::symbols::SymbolService::new(
                Arc::clone(&workspaces),
                Arc::clone(&buffers),
                Some(graph_data),
                stop.clone(),
            );
            skeletons.link_graph(coqod::change_map::ChangeMaps::new(graph_git, symbols, None));
        }
        // With `review`, the git service: for the review threads and the
        // walkthroughs' coverage (#264).
        let git = review.then(|| {
            let registries = coqo_kernel::Registries::new();
            coqo_git::register(&registries, coqo_git::GitOptions::default()).unwrap();
            coqod::git::GitService::new(Arc::clone(&workspaces), registries)
        });
        let walkthroughs = coqod::walkthroughs::WalkthroughService::open(
            &db,
            Arc::clone(&workspaces),
            Arc::clone(&buffers),
            Some(manager.clone()),
            // Without the git mod, coverage says it is not checked.
            git.clone(),
        )
        .unwrap();
        let provenance = coqod::provenance::Provenance::open(
            &db,
            Arc::clone(&workspaces),
            Some(Arc::clone(&buffers)),
            manager.clone(),
            &signals,
            signal_rx,
        )
        .unwrap();
        let alerts = coqod::alerts::AlertService::open(&db, None).unwrap();
        coqod::alerts::agents::AgentSource::new(
            Arc::clone(&alerts),
            manager.clone(),
            Some(questions.clone()),
        )
        .with_skeletons(skeletons.clone())
        .spawn(stop.clone());
        let git_service = git.clone();
        let (router, threads) = match git {
            Some(git) => {
                let threads = coqod::threads::ThreadService::open(
                    &db,
                    Arc::clone(&workspaces),
                    Arc::clone(&git),
                    Some(manager.clone()),
                )
                .unwrap();
                let router = coqod::git::register(Router::new(), git);
                (
                    coqod::threads::register(router, Arc::clone(&threads)),
                    Some(threads),
                )
            }
            None => (Router::new(), None),
        };
        let router = match extra {
            Some(extra) => extra(
                router,
                &AgentServices {
                    workspaces: Arc::clone(&workspaces),
                    walkthroughs: Arc::clone(&walkthroughs),
                    threads,
                    git: git_service,
                },
            ),
            None => router,
        };
        let router = coqod::workspace::register(router, workspaces);
        let router = coqo_agents::rpc::register(router, manager);
        let router = coqod::provenance::register(router, provenance);
        let router = coqod::questions::register(router, questions);
        let router = coqod::skeletons::register(router, skeletons);
        let router = coqod::walkthroughs::register(router, walkthroughs);
        let router = coqod::buffers::register(router, buffers);
        let router = if refuse_alert_edits {
            refuse_alert_edits_on(coqod::alerts::register_reads(router, alerts))
        } else {
            coqod::alerts::register(router, alerts)
        };
        let server = Server::new(router, ServerConfig::new("coqod", "test"));
        RuntimeDir::create(paths.runtime_dir()).unwrap();
        let listener = tokio::net::UnixListener::bind(paths.socket()).unwrap();
        runtime.spawn(coqo_protocol::unix::serve_unix(server, listener));
        drop(entered);
        Self {
            runtime,
            paths,
            _stop: stop,
        }
    }

    /// Run `f` with a client of its own (another UI, the CLI, an agent's
    /// bridge).
    pub fn with_client<R>(&self, f: impl AsyncFnOnce(Client) -> R) -> R {
        let paths = self.paths.clone();
        self.runtime.block_on(async move {
            let (client, _) = connect(&paths, ClientConfig::new("coqo-tests", "test"))
                .await
                .unwrap();
            f(client).await
        })
    }
}

/// The alert edits, every one refused.
fn refuse_alert_edits_on(router: Router) -> Router {
    use coqo_protocol::{Access, ErrorObject, methods::alerts as am};
    let refuse = || ErrorObject::internal("the daemon refuses this change");
    router
        .method_with::<am::MarkRead, _, _>(Access::daemon(), move |_, _| {
            std::future::ready(Err(refuse()))
        })
        .method_with::<am::Dismiss, _, _>(Access::daemon(), move |_, _| {
            std::future::ready(Err(refuse()))
        })
        .method_with::<am::DismissAll, _, _>(Access::daemon(), move |_, _| {
            std::future::ready(Err(refuse()))
        })
        .method_with::<am::SetSettings, _, _>(Access::daemon(), move |_, _| {
            std::future::ready(Err(refuse()))
        })
}

/// Every diff and walkthrough shortcut letter, typed one key at a time into
/// a text field (#266).
pub const TYPED_KEYS: &str = "j k v m J K space n p u d";
/// What [`TYPED_KEYS`] types.
pub const TYPED_TEXT: &str = "jkvmJK npud";

/// The names of the actions key presses resolve to, from now on, for as
/// long as the subscription lives.
pub fn record_key_actions(
    cx: &mut coqo_ui::test::TestAppContext,
) -> (
    std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    coqo_ui::gpui::Subscription,
) {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = seen.clone();
    let subscription = cx.update(|cx| {
        cx.observe_keystrokes(move |event, _, _| {
            if let Some(action) = &event.action {
                sink.borrow_mut().push(action.name().to_owned());
            }
        })
    });
    (seen, subscription)
}

/// Assert that a count `badge` sits on the top-right corner of its icon
/// `button` and hides little of the `icon` (a square of `icon_size` centred
/// in the button): at most `max_share` of the icon's area.
pub fn assert_badge_off_icon(
    button: coqo_ui::gpui::Bounds<coqo_ui::gpui::Pixels>,
    icon_size: f32,
    badge: coqo_ui::gpui::Bounds<coqo_ui::gpui::Pixels>,
    max_share: f32,
) {
    let inset = (f32::from(button.size.width) - icon_size) / 2.;
    let icon = button.inset(coqo_ui::gpui::px(inset));
    let hidden = icon.intersect(&badge).size;
    let covered = f32::from(hidden.width.max(coqo_ui::gpui::px(0.)))
        * f32::from(hidden.height.max(coqo_ui::gpui::px(0.)));
    let whole = f32::from(icon.size.width) * f32::from(icon.size.height);
    assert!(
        covered <= whole * max_share,
        "the badge {badge:?} covers {covered} of the {whole} px icon in {button:?}"
    );
    assert!(
        badge.center().x > button.center().x && badge.center().y < button.center().y,
        "the badge is at the top right: {badge:?} over {button:?}"
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{wait_until, wait_until_within};

    #[test]
    fn waits_until_the_assertion_holds_and_returns_its_value() {
        let mut polls = 0;
        let seen = wait_until(
            &mut polls,
            |polls| *polls += 1,
            |polls| {
                assert!(*polls >= 3, "only {polls} polls");
                *polls
            },
        );
        assert_eq!(seen, 3);
    }

    #[test]
    #[should_panic(expected = "assertion `left == right` failed: the count\n  left: 1\n right: 2")]
    fn a_timeout_fails_with_the_last_assertion() {
        wait_until_within(
            Duration::from_millis(50),
            &mut 1,
            |_| (),
            |n| assert_eq!(*n, 2, "the count"),
        );
    }
}
